//! Explicit leave as a durable two-phase transition.
//!
//! Phase one removes the route but keeps the relay-confirmed `member`
//! standing. That pair is exactly the durable "relay removal is due" state
//! the standing cleanup already retries, and with the route gone presence no
//! longer projects the channel. Phase two records the confirmed relay
//! removal; a failed removal restores the original route.

use super::memory::SessionChannelRow;
use super::persist::ops::PersistOp;
use super::*;

/// The route a leave removed, kept so a failed relay removal can restore it
/// exactly (history cursor included), fenced on the state it was taken from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeavingRoute {
    joined_at: u64,
    joined_event_seq: i64,
    runtime_generation: u64,
    standing_epoch: Option<u64>,
}

impl LeavingRoute {
    /// The leave's standing was `member` when it began.
    pub fn was_member(&self) -> bool {
        self.standing_epoch.is_some()
    }
}

impl Store {
    /// Remove `channel_h` from the session's routes while its relay standing
    /// is still `member`. Returns `None` when the session has no such route.
    pub fn begin_route_leave(&self, pubkey: &str, channel_h: &str) -> Result<Option<LeavingRoute>> {
        self.write_mem(|mem, ops| {
            let Some(session) = mem.sessions.get(pubkey) else {
                return Ok(None);
            };
            let runtime_generation = session.runtime_generation;
            let key = (pubkey.to_string(), channel_h.to_string());
            let Some(route) = mem.session_channels.get(&key).cloned() else {
                return Ok(None);
            };
            let standing_epoch = mem
                .session_standing
                .get(&key)
                .filter(|s| s.state == StandingState::Member)
                .map(|s| s.standing_epoch);
            mem.remove_session_channel(pubkey, channel_h);
            ops.push(PersistOp::DeleteSessionChannel {
                pubkey: pubkey.to_string(),
                channel_h: channel_h.to_string(),
            });
            Ok(Some(LeavingRoute {
                joined_at: route.joined_at,
                joined_event_seq: route.joined_event_seq,
                runtime_generation,
                standing_epoch,
            }))
        })
    }

    /// Restore the route a leave removed because the relay removal failed,
    /// only while nothing newer owns this session and channel: the same
    /// runtime generation, not revoked (forget), no route re-added by a
    /// concurrent join, and the standing epoch the leave began from. Returns
    /// whether the route was restored.
    pub fn restore_route_after_failed_leave(
        &self,
        pubkey: &str,
        channel_h: &str,
        route: &LeavingRoute,
    ) -> Result<bool> {
        self.write_mem(|mem, ops| {
            let Some(session) = mem.sessions.get(pubkey) else {
                return Ok(false);
            };
            if session.runtime_generation != route.runtime_generation
                || session.recovery_state == RecoveryState::Revoked
            {
                return Ok(false);
            }
            let key = (pubkey.to_string(), channel_h.to_string());
            if mem.session_channels.contains_key(&key) {
                return Ok(false);
            }
            let current_standing_epoch = mem
                .session_standing
                .get(&key)
                .filter(|s| s.state == StandingState::Member)
                .map(|s| s.standing_epoch);
            if current_standing_epoch != route.standing_epoch {
                return Ok(false);
            }
            let restored = SessionChannelRow {
                pubkey: pubkey.to_string(),
                channel_h: channel_h.to_string(),
                joined_at: route.joined_at,
                joined_event_seq: route.joined_event_seq,
            };
            mem.insert_session_channel(restored.clone());
            ops.push(PersistOp::UpsertSessionChannel(restored));
            Ok(true)
        })
    }

    /// Record the relay-confirmed removal of a left channel.
    pub fn finish_route_leave(&self, pubkey: &str, channel_h: &str, now: u64) -> Result<()> {
        self.revoke_route_and_mark_absent(pubkey, channel_h, now)?;
        Ok(())
    }
}

#[cfg(test)]
#[path = "leave/tests.rs"]
mod tests;
