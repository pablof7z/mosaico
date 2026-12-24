use super::persist::ops::PersistOp;
use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StandingState {
    Member,
    Absent,
}

impl StandingState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Member => "member",
            Self::Absent => "absent",
        }
    }

    pub(super) fn parse(value: &str) -> Result<Self> {
        match value {
            "member" => Ok(Self::Member),
            "absent" => Ok(Self::Absent),
            _ => anyhow::bail!("unknown StandingState value {value:?}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionStanding {
    pub pubkey: String,
    pub channel_h: String,
    pub state: StandingState,
    pub standing_epoch: u64,
    pub session_lifecycle_epoch: u64,
    pub updated_at: u64,
}

impl Store {
    pub fn get_session_standing(
        &self,
        pubkey: &str,
        channel_h: &str,
    ) -> Result<Option<SessionStanding>> {
        Ok(self.read_mem(|mem| {
            mem.session_standing
                .get(&(pubkey.to_string(), channel_h.to_string()))
                .cloned()
        }))
    }

    pub fn list_session_standing(&self, pubkey: &str) -> Result<Vec<SessionStanding>> {
        Ok(self.read_mem(|mem| {
            let mut rows: Vec<SessionStanding> = mem
                .session_standing
                .values()
                .filter(|s| s.pubkey == pubkey)
                .cloned()
                .collect();
            rows.sort_by(|a, b| a.channel_h.cmp(&b.channel_h));
            rows
        }))
    }

    /// Apply confirmed relay admission only while the same lifecycle still
    /// owns the request. Runtime stop does not revoke channel membership.
    pub fn mark_session_standing_member_if_running(
        &self,
        pubkey: &str,
        channel_h: &str,
        expected_lifecycle_epoch: u64,
        now: u64,
    ) -> Result<Option<u64>> {
        self.write_mem(|mem, ops| {
            let Some(session) = mem.sessions.get(pubkey) else {
                return Ok(None);
            };
            if session.runtime_state != RuntimeState::Running
                || session.lifecycle_epoch != expected_lifecycle_epoch
                || session.recovery_state == RecoveryState::Revoked
            {
                return Ok(None);
            }
            let key = (pubkey.to_string(), channel_h.to_string());
            let next_epoch = match mem.session_standing.get_mut(&key) {
                Some(existing) => {
                    existing.state = StandingState::Member;
                    existing.standing_epoch = existing.standing_epoch.saturating_add(1);
                    existing.session_lifecycle_epoch = expected_lifecycle_epoch;
                    existing.updated_at = now;
                    let epoch = existing.standing_epoch;
                    ops.push(PersistOp::UpsertSessionStanding(existing.clone()));
                    epoch
                }
                None => {
                    let row = SessionStanding {
                        pubkey: pubkey.to_string(),
                        channel_h: channel_h.to_string(),
                        state: StandingState::Member,
                        standing_epoch: 1,
                        session_lifecycle_epoch: expected_lifecycle_epoch,
                        updated_at: now,
                    };
                    mem.session_standing.insert(key, row.clone());
                    ops.push(PersistOp::UpsertSessionStanding(row));
                    1
                }
            };
            Ok(Some(next_epoch))
        })
    }

    /// Relay membership that has no matching session route is compensation
    /// work from a failed or stale admission commit.
    pub fn list_cleanup_due_member_standing(&self) -> Result<Vec<SessionStanding>> {
        Ok(self.read_mem(|mem| {
            let mut rows: Vec<SessionStanding> = mem
                .session_standing
                .values()
                .filter(|standing| {
                    standing.state == StandingState::Member
                        && !mem
                            .session_channels
                            .contains_key(&(standing.pubkey.clone(), standing.channel_h.clone()))
                })
                .cloned()
                .collect();
            rows.sort_by(|a, b| {
                a.updated_at
                    .cmp(&b.updated_at)
                    .then_with(|| a.pubkey.cmp(&b.pubkey))
                    .then_with(|| a.channel_h.cmp(&b.channel_h))
            });
            rows
        }))
    }

    pub fn mark_member_standing_absent_if_epoch(
        &self,
        pubkey: &str,
        channel_h: &str,
        standing_epoch: u64,
        session_lifecycle_epoch: u64,
        now: u64,
    ) -> Result<bool> {
        self.write_mem(|mem, ops| {
            let key = (pubkey.to_string(), channel_h.to_string());
            let Some(existing) = mem.session_standing.get_mut(&key) else {
                return Ok(false);
            };
            if existing.state != StandingState::Member
                || existing.standing_epoch != standing_epoch
                || existing.session_lifecycle_epoch != session_lifecycle_epoch
            {
                return Ok(false);
            }
            existing.state = StandingState::Absent;
            existing.standing_epoch = existing.standing_epoch.saturating_add(1);
            existing.updated_at = now;
            ops.push(PersistOp::UpsertSessionStanding(existing.clone()));
            Ok(true)
        })
    }
}

#[cfg(test)]
#[path = "session_standing/tests.rs"]
mod tests;
