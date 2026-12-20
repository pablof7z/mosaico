use super::persist::ops::PersistOp;
use super::*;

pub const COMPLETED_LEDGER_RETENTION_SECS: u64 = 7 * 24 * 60 * 60;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct RetentionPruneReport {
    pub delivered_inbox: usize,
    pub completed_event_claims: usize,
    pub native_turn_attempts: usize,
    pub channel_readiness_attempts: usize,
}

impl RetentionPruneReport {
    pub fn total(self) -> usize {
        self.delivered_inbox
            + self.completed_event_claims
            + self.native_turn_attempts
            + self.channel_readiness_attempts
    }
}

impl Store {
    pub fn prune_retained_state(&self, now: u64) -> Result<RetentionPruneReport> {
        self.prune_retained_state_before(now.saturating_sub(COMPLETED_LEDGER_RETENTION_SECS))
    }

    pub fn prune_retained_state_before(
        &self,
        completed_ledgers_before: u64,
    ) -> Result<RetentionPruneReport> {
        self.write_mem(|mem, ops| {
            let inbox_keys: Vec<(String, String)> = mem
                .inbox
                .iter()
                .filter(|(_, row)| {
                    matches!(
                        row.state.as_str(),
                        "delivered" | "submitted" | "injected" | "echo_consumed"
                    ) && row.delivered_at > 0
                        && row.delivered_at < completed_ledgers_before
                })
                .map(|(k, _)| k.clone())
                .collect();
            let delivered_inbox = inbox_keys.len();
            for (event_id, target_pubkey) in inbox_keys {
                mem.remove_inbox(&event_id, &target_pubkey);
                ops.push(PersistOp::DeleteInbox {
                    event_id,
                    target_pubkey,
                });
            }

            let claim_keys: Vec<(String, String)> = mem
                .event_claims
                .iter()
                .filter(|(_, row)| {
                    matches!(row.state.as_str(), "completed" | "failed")
                        && row.updated_at > 0
                        && row.updated_at < completed_ledgers_before
                })
                .map(|(k, _)| k.clone())
                .collect();
            let completed_event_claims = claim_keys.len();
            for (event_id, claim_key) in claim_keys {
                mem.event_claims
                    .remove(&(event_id.clone(), claim_key.clone()));
                ops.push(PersistOp::DeleteEventClaim {
                    event_id,
                    claim_key,
                });
            }

            let native_ids: Vec<i64> = mem
                .native_turn_attempts
                .values()
                .filter(|row| row.finished_at > 0 && row.finished_at < completed_ledgers_before)
                .map(|row| row.id)
                .collect();
            let native_turn_attempts = native_ids.len();
            if !native_ids.is_empty() {
                for id in &native_ids {
                    mem.native_turn_attempts.remove(id);
                }
                ops.push(PersistOp::DeleteNativeTurnAttempts(native_ids));
            }

            let readiness_ids: Vec<i64> = mem
                .channel_readiness_attempts
                .values()
                .filter(|row| row.created_at > 0 && row.created_at < completed_ledgers_before)
                .map(|row| row.id)
                .collect();
            let channel_readiness_attempts = readiness_ids.len();
            if !readiness_ids.is_empty() {
                for id in &readiness_ids {
                    mem.channel_readiness_attempts.remove(id);
                }
                ops.push(PersistOp::DeleteChannelReadinessAttempts(readiness_ids));
            }

            Ok(RetentionPruneReport {
                delivered_inbox,
                completed_event_claims,
                native_turn_attempts,
                channel_readiness_attempts,
            })
        })
    }
}
