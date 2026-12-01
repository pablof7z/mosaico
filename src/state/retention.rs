use super::*;

pub const COMPLETED_LEDGER_RETENTION_SECS: u64 = 7 * 24 * 60 * 60;
const MAX_RETAINED_EVENT_ARRIVALS: i64 = 100_000;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct RetentionPruneReport {
    pub delivered_inbox: usize,
    pub completed_event_claims: usize,
    pub native_turn_attempts: usize,
    pub receipts: usize,
    pub channel_readiness_attempts: usize,
    pub event_arrivals: usize,
}

impl RetentionPruneReport {
    pub fn total(self) -> usize {
        self.delivered_inbox
            + self.completed_event_claims
            + self.native_turn_attempts
            + self.receipts
            + self.channel_readiness_attempts
            + self.event_arrivals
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
        let delivered_inbox = self.conn.execute(
            "DELETE FROM inbox
             WHERE state IN (
                 'delivered', 'submitted', 'injected', 'echo_consumed'
             )
               AND delivered_at > 0 AND delivered_at < ?1",
            params![completed_ledgers_before],
        )?;
        let completed_event_claims = self.conn.execute(
            "DELETE FROM event_claims
             WHERE state IN ('completed', 'failed') AND updated_at>0 AND updated_at<?1",
            params![completed_ledgers_before],
        )?;
        let native_turn_attempts = self.conn.execute(
            "DELETE FROM native_turn_attempts
             WHERE finished_at>0 AND finished_at<?1",
            params![completed_ledgers_before],
        )?;
        let receipts = self.conn.execute(
            "DELETE FROM receipts WHERE created_at > 0 AND created_at < ?1",
            params![completed_ledgers_before],
        )?;
        let channel_readiness_attempts = self.conn.execute(
            "DELETE FROM channel_readiness_attempts WHERE created_at > 0 AND created_at < ?1",
            params![completed_ledgers_before],
        )?;
        let event_arrivals = self.conn.execute(
            "DELETE FROM event_arrivals
             WHERE sequence < COALESCE((SELECT MAX(sequence) FROM event_arrivals), 0) - ?1",
            params![MAX_RETAINED_EVENT_ARRIVALS],
        )?;
        Ok(RetentionPruneReport {
            delivered_inbox,
            completed_event_claims,
            native_turn_attempts,
            receipts,
            channel_readiness_attempts,
            event_arrivals,
        })
    }
}
