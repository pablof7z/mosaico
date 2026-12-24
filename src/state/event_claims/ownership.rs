//! Run ownership of event claims: the generation a claim records, the lease
//! renewal a run makes before each side effect, and the finish fence that
//! keeps a superseded run from overwriting the run that took over.

use super::persist::ops::PersistOp;
use super::*;

impl Store {
    /// Whether the run that claimed at `generation` still owns the claim.
    pub(crate) fn owns_claim(
        &self,
        event_id: &str,
        claim_key: &str,
        generation: u32,
    ) -> Result<bool> {
        Ok(self.read_mem(|mem| {
            mem.event_claims
                .get(&(event_id.to_string(), claim_key.to_string()))
                .is_some_and(|row| {
                    row.state == "processing" && row.attempts == u64::from(generation)
                })
        }))
    }

    /// Renew a run's lease on its current target and on every target it still
    /// holds queued behind it, atomically.
    pub(crate) fn renew_held_claims(
        &self,
        event_id: &str,
        held: &[(&str, u32)],
        now: u64,
    ) -> Result<bool> {
        self.write_mem(|mem, ops| {
            let mut owns_current = false;
            for (position, (claim_key, generation)) in held.iter().enumerate() {
                let key = (event_id.to_string(), (*claim_key).to_string());
                let renewed = if let Some(row) = mem.event_claims.get_mut(&key) {
                    if row.state == "processing" && row.attempts == u64::from(*generation) {
                        row.updated_at = now;
                        ops.push(PersistOp::UpsertEventClaim(row.clone()));
                        true
                    } else {
                        false
                    }
                } else {
                    false
                };
                if position == 0 {
                    owns_current = renewed;
                }
            }
            Ok(owns_current)
        })
    }

    /// Record a run's success unless a newer run now holds the claim.
    pub(crate) fn complete_unless_reclaimed(
        &self,
        event_id: &str,
        claim_key: &str,
        generation: u32,
        now: u64,
    ) -> Result<bool> {
        self.write_mem(|mem, ops| {
            let key = (event_id.to_string(), claim_key.to_string());
            let Some(row) = mem.event_claims.get_mut(&key) else {
                return Ok(false);
            };
            let eligible = (row.state == "processing" && row.attempts == u64::from(generation))
                || matches!(row.state.as_str(), "pending" | "failed");
            if !eligible {
                return Ok(false);
            }
            row.state = "completed".to_string();
            row.updated_at = now;
            ops.push(PersistOp::UpsertEventClaim(row.clone()));
            Ok(true)
        })
    }

    /// Generation (`attempts`) of a claim this connection just took.
    pub(crate) fn claim_generation(&self, event_id: &str, claim_key: &str) -> Result<u32> {
        self.read_mem(|mem| {
            mem.event_claims
                .get(&(event_id.to_string(), claim_key.to_string()))
                .map(|row| row.attempts as u32)
                .ok_or_else(|| anyhow::anyhow!("event claim ({event_id}, {claim_key}) not found"))
        })
    }

    /// Claim a driven target; `Some(generation)` when this call now owns it.
    pub(crate) fn claim_driven_target(
        &self,
        event_id: &str,
        claim_key: &str,
        from_pubkey: &str,
        channel_h: &str,
        body: &str,
        now: u64,
    ) -> Result<Option<u32>> {
        if !self.claim_orchestration_target(
            event_id,
            claim_key,
            from_pubkey,
            channel_h,
            body,
            now,
        )? {
            return Ok(None);
        }
        self.claim_generation(event_id, claim_key).map(Some)
    }
}

#[cfg(test)]
#[path = "ownership/tests.rs"]
mod tests;
