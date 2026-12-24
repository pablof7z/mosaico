//! Durable exact-session channel affinity, independent of fabric standing.

use super::memory::{MemoryState, SessionChannelRow};
use super::persist::ops::PersistOp;
use super::*;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfirmedAdmissionCommit {
    Committed,
    CleanupDue(SessionStanding),
    Superseded,
}

impl Store {
    pub(crate) fn joined_event_sequence(
        &self,
        pubkey: &str,
        channel_h: &str,
    ) -> Result<Option<u64>> {
        Ok(self.read_mem(|mem| {
            mem.session_channels
                .get(&(pubkey.to_string(), channel_h.to_string()))
                .map(|row| row.joined_event_seq as u64)
        }))
    }

    pub fn commit_confirmed_session_admission(
        &self,
        pubkey: &str,
        channel_h: &str,
        runtime_generation: u64,
        lifecycle_epoch: u64,
        now: u64,
    ) -> Result<ConfirmedAdmissionCommit> {
        self.write_mem(|mem, ops| {
            let joined_event_seq = mem.latest_arrival_sequence();
            let owning_lifecycle = mem
                .sessions
                .get(pubkey)
                .filter(|s| {
                    s.runtime_generation == runtime_generation
                        && s.recovery_state != RecoveryState::Revoked
                })
                .map(|s| s.lifecycle_epoch);
            let Some(owning_lifecycle) = owning_lifecycle else {
                return Ok(schedule_cleanup_in_mem(
                    mem,
                    ops,
                    pubkey,
                    channel_h,
                    lifecycle_epoch,
                    now,
                ));
            };
            let key = (pubkey.to_string(), channel_h.to_string());
            #[cfg(test)]
            if mem.fault_fail_join_route_channel.as_deref() == Some(channel_h) {
                anyhow::bail!("forced route failure");
            }
            if !mem.session_channels.contains_key(&key) {
                let row = SessionChannelRow {
                    pubkey: pubkey.to_string(),
                    channel_h: channel_h.to_string(),
                    joined_at: now,
                    joined_event_seq,
                };
                mem.insert_session_channel(row.clone());
                ops.push(PersistOp::UpsertSessionChannel(row));
            }
            let standing = match mem.session_standing.get_mut(&key) {
                Some(existing) => {
                    existing.state = StandingState::Member;
                    existing.standing_epoch = existing.standing_epoch.saturating_add(1);
                    existing.session_lifecycle_epoch = owning_lifecycle;
                    existing.updated_at = now;
                    existing.clone()
                }
                None => {
                    let row = SessionStanding {
                        pubkey: pubkey.to_string(),
                        channel_h: channel_h.to_string(),
                        state: StandingState::Member,
                        standing_epoch: 1,
                        session_lifecycle_epoch: owning_lifecycle,
                        updated_at: now,
                    };
                    mem.session_standing.insert(key, row.clone());
                    row
                }
            };
            ops.push(PersistOp::UpsertSessionStanding(standing));
            Ok(ConfirmedAdmissionCommit::Committed)
        })
    }

    /// Persist compensation for relay admission whose primary commit failed.
    /// If the exact admission actually committed, or a newer lifecycle owns the
    /// member row, the result prevents a destructive stale removal.
    pub fn schedule_confirmed_admission_cleanup(
        &self,
        pubkey: &str,
        channel_h: &str,
        runtime_generation: u64,
        lifecycle_epoch: u64,
        now: u64,
    ) -> Result<ConfirmedAdmissionCommit> {
        self.write_mem(|mem, ops| {
            let key = (pubkey.to_string(), channel_h.to_string());
            let committed = mem.sessions.get(pubkey).is_some_and(|session| {
                session.runtime_generation == runtime_generation
                    && session.recovery_state != RecoveryState::Revoked
                    && mem.session_channels.contains_key(&key)
                    && mem.session_standing.get(&key).is_some_and(|standing| {
                        standing.state == StandingState::Member
                            && standing.session_lifecycle_epoch == session.lifecycle_epoch
                    })
            });
            if committed {
                return Ok(ConfirmedAdmissionCommit::Committed);
            }
            Ok(schedule_cleanup_in_mem(
                mem,
                ops,
                pubkey,
                channel_h,
                lifecycle_epoch,
                now,
            ))
        })
    }

    pub fn revoke_route_and_mark_absent(
        &self,
        pubkey: &str,
        channel_h: &str,
        now: u64,
    ) -> Result<bool> {
        self.write_mem(|mem, ops| {
            let removed = mem.remove_session_channel(pubkey, channel_h).is_some();
            if removed {
                ops.push(PersistOp::DeleteSessionChannel {
                    pubkey: pubkey.to_string(),
                    channel_h: channel_h.to_string(),
                });
            }
            let key = (pubkey.to_string(), channel_h.to_string());
            if let Some(existing) = mem.session_standing.get_mut(&key) {
                existing.state = StandingState::Absent;
                existing.standing_epoch = existing.standing_epoch.saturating_add(1);
                existing.updated_at = now;
                ops.push(PersistOp::UpsertSessionStanding(existing.clone()));
            } else if let Some(session) = mem.sessions.get(pubkey) {
                let row = SessionStanding {
                    pubkey: pubkey.to_string(),
                    channel_h: channel_h.to_string(),
                    state: StandingState::Absent,
                    standing_epoch: 1,
                    session_lifecycle_epoch: session.lifecycle_epoch,
                    updated_at: now,
                };
                mem.session_standing.insert(key, row.clone());
                ops.push(PersistOp::UpsertSessionStanding(row));
            }
            Ok(removed)
        })
    }

    pub fn grant_session_route(&self, pubkey: &str, channel_h: &str, joined_at: u64) -> Result<()> {
        if channel_h.trim().is_empty() {
            return Ok(());
        }
        self.write_mem(|mem, ops| {
            let key = (pubkey.to_string(), channel_h.to_string());
            if mem.session_channels.contains_key(&key) {
                return Ok(());
            }
            let row = SessionChannelRow {
                pubkey: pubkey.to_string(),
                channel_h: channel_h.to_string(),
                joined_at,
                joined_event_seq: mem.latest_arrival_sequence(),
            };
            mem.insert_session_channel(row.clone());
            ops.push(PersistOp::UpsertSessionChannel(row));
            Ok(())
        })
    }

    pub fn has_session_route(&self, pubkey: &str, channel_h: &str) -> Result<bool> {
        Ok(self.read_mem(|mem| {
            mem.session_channels
                .contains_key(&(pubkey.to_string(), channel_h.to_string()))
        }))
    }

    /// Whether a stored event is eligible for automatic body delivery to this
    /// exact session membership.
    ///
    /// Both fences are required: local arrival order prevents a future-dated
    /// event observed before the join from replaying afterward, while signed
    /// time rejects backdated events first observed after the join. A missing
    /// event or membership row returns `false`.
    pub fn session_membership_admits_event(
        &self,
        pubkey: &str,
        channel_h: &str,
        event: &crate::state::RelayEvent,
    ) -> Result<bool> {
        Ok(self.read_mem(|mem| {
            let Some(route) = mem
                .session_channels
                .get(&(pubkey.to_string(), channel_h.to_string()))
            else {
                return false;
            };
            let Some(&arrival_sequence) = mem.arrival_by_event.get(&event.id) else {
                return false;
            };
            event.channel_h == channel_h
                && arrival_sequence > route.joined_event_seq
                && event.created_at >= route.joined_at
        }))
    }

    pub fn list_session_routes(&self, pubkey: &str) -> Result<Vec<(String, u64)>> {
        Ok(self.read_mem(|mem| {
            let mut rows: Vec<(String, u64)> = mem
                .channels_by_pubkey
                .get(pubkey)
                .into_iter()
                .flat_map(|channels| channels.iter())
                .filter_map(|channel_h| {
                    mem.session_channels
                        .get(&(pubkey.to_string(), channel_h.clone()))
                        .map(|row| (row.channel_h.clone(), row.joined_at))
                })
                .collect();
            rows.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
            rows
        }))
    }
}

fn schedule_cleanup_in_mem(
    mem: &mut MemoryState,
    ops: &mut Vec<PersistOp>,
    pubkey: &str,
    channel_h: &str,
    lifecycle_epoch: u64,
    now: u64,
) -> ConfirmedAdmissionCommit {
    let key = (pubkey.to_string(), channel_h.to_string());
    if mem.session_standing.get(&key).is_some_and(|standing| {
        standing.state == StandingState::Member
            && standing.session_lifecycle_epoch != lifecycle_epoch
    }) {
        return ConfirmedAdmissionCommit::Superseded;
    }
    let row = match mem.session_standing.get_mut(&key) {
        Some(existing) => {
            existing.state = StandingState::Member;
            existing.standing_epoch = existing.standing_epoch.saturating_add(1);
            existing.session_lifecycle_epoch = lifecycle_epoch;
            existing.updated_at = now;
            existing.clone()
        }
        None => {
            let row = SessionStanding {
                pubkey: pubkey.to_string(),
                channel_h: channel_h.to_string(),
                state: StandingState::Member,
                standing_epoch: 1,
                session_lifecycle_epoch: lifecycle_epoch,
                updated_at: now,
            };
            mem.session_standing.insert(key, row.clone());
            row
        }
    };
    ops.push(PersistOp::UpsertSessionStanding(row.clone()));
    ConfirmedAdmissionCommit::CleanupDue(row)
}

#[path = "session_routes/leave.rs"]
mod leave;
pub use leave::LeavingRoute;

#[cfg(test)]
#[path = "session_routes/tests.rs"]
mod tests;
