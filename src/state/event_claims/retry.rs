//! Durable retry pacing for failed event claims.

use super::memory::EventClaimRow;
use super::persist::ops::PersistOp;
use super::*;
use std::collections::{BTreeMap, BTreeSet};

pub(crate) const RETRY_BASE_DELAY_SECS: u64 = 30;
pub(crate) const RETRY_MAX_DELAY_SECS: u64 = 60 * 60;
pub(crate) const MAX_RETRY_ATTEMPTS: u32 = 10;
/// Claim-key prefixes whose events the demux retry driver re-dispatches.
pub(crate) const ORCHESTRATION_CLAIM_PREFIX: &str = "orchestration:";
pub(crate) const SESSION_DISPATCH_CLAIM_PREFIX: &str = "session-dispatch:";

fn is_event_driven(claim_key: &str) -> bool {
    claim_key.starts_with(ORCHESTRATION_CLAIM_PREFIX)
        || claim_key.starts_with(SESSION_DISPATCH_CLAIM_PREFIX)
}

fn is_timer_driven(claim_key: &str) -> bool {
    is_event_driven(claim_key) || claim_key.starts_with(OFFLINE_MENTION_CLAIM_PREFIX)
}

fn claim_due_at(row: &EventClaimRow) -> u64 {
    if row.state == "pending" {
        row.retry_at
    } else {
        row.updated_at
            .saturating_add(PROCESSING_LEASE_SECS)
            .saturating_add(1)
    }
}

/// One reclaimable claim and when it is due.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DueClaim {
    pub(crate) event_id: String,
    pub(crate) claim_key: String,
    pub(crate) due: u64,
}

/// What a recorded failure did to its claim.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ClaimRetry {
    /// `pending` again, claimable at `retry_at`.
    Scheduled { attempts: u32, retry_at: u64 },
    /// Out of attempts: terminal `failed`.
    Exhausted { attempts: u32 },
}

/// Delay before retry after the `attempts`th failure.
pub(crate) fn retry_delay_secs(attempts: u32) -> u64 {
    let doublings = attempts.saturating_sub(1).min(20);
    (RETRY_BASE_DELAY_SECS << doublings).min(RETRY_MAX_DELAY_SECS)
}

impl Store {
    /// Record a failed attempt for an in-flight claim. `None` means the claim
    /// was not `processing` (already finished or re-claimed elsewhere).
    pub(crate) fn retry_orchestration_target(
        &self,
        event_id: &str,
        claim_key: &str,
        now: u64,
    ) -> Result<Option<ClaimRetry>> {
        self.write_mem(|mem, ops| {
            #[cfg(test)]
            if mem.fault_hide_event_claims || mem.fault_fail_event_claim_writes.contains(event_id) {
                anyhow::bail!("injected event_claims store error");
            }
            let key = (event_id.to_string(), claim_key.to_string());
            let Some(row) = mem.event_claims.get_mut(&key) else {
                return Ok(None);
            };
            if row.state != "processing" {
                return Ok(None);
            }
            let retry = charge_row_attempt(row, now, "out of retry attempts");
            ops.push(PersistOp::UpsertEventClaim(row.clone()));
            Ok(Some(retry))
        })
    }

    /// Terminally fail a claim whose error cannot succeed on retry.
    pub(crate) fn fail_orchestration_target(
        &self,
        event_id: &str,
        claim_key: &str,
        now: u64,
        reason: &str,
    ) -> Result<()> {
        self.write_mem(|mem, ops| {
            let key = (event_id.to_string(), claim_key.to_string());
            if let Some(row) = mem.event_claims.get_mut(&key) {
                if matches!(row.state.as_str(), "pending" | "processing") {
                    row.state = "failed".to_string();
                    row.updated_at = now;
                    ops.push(PersistOp::UpsertEventClaim(row.clone()));
                    log_terminal(event_id, claim_key, None, reason);
                }
            }
            Ok(())
        })
    }

    /// Earliest due time among timer-driven claims.
    pub(crate) fn next_claim_due_excluding(
        &self,
        parked: &BTreeSet<String>,
    ) -> Result<Option<u64>> {
        Ok(self.earliest_due_claim(parked)?.map(|claim| claim.due))
    }

    /// The earliest-due timer-driven claim, skipping parked events' view-driven
    /// claims.
    pub(crate) fn earliest_due_claim(&self, parked: &BTreeSet<String>) -> Result<Option<DueClaim>> {
        self.read_mem(|mem| {
            #[cfg(test)]
            if mem.fault_hide_event_claims {
                anyhow::bail!("injected event_claims hidden error");
            }
            Ok(mem
                .event_claims
                .values()
                .filter(|row| {
                    is_timer_driven(&row.claim_key)
                        && matches!(row.state.as_str(), "pending" | "processing")
                        && !(is_event_driven(&row.claim_key) && parked.contains(&row.event_id))
                })
                .map(|row| DueClaim {
                    event_id: row.event_id.clone(),
                    claim_key: row.claim_key.clone(),
                    due: claim_due_at(row),
                })
                .min_by(|a, b| {
                    a.due
                        .cmp(&b.due)
                        .then_with(|| a.event_id.cmp(&b.event_id))
                        .then_with(|| a.claim_key.cmp(&b.claim_key))
                }))
        })
    }

    /// Orchestration and session-dispatch events with a claim reclaimable at
    /// `now`, earliest first, skipping `parked` events.
    pub(crate) fn due_driven_claim_events(
        &self,
        now: u64,
        parked: &BTreeSet<String>,
    ) -> Result<Vec<String>> {
        self.read_mem(|mem| {
            #[cfg(test)]
            if mem.fault_hide_event_claims {
                anyhow::bail!("injected event_claims hidden error");
            }
            let mut min_due_by_event: BTreeMap<&str, u64> = BTreeMap::new();
            for row in mem.event_claims.values() {
                if !is_event_driven(&row.claim_key)
                    || !matches!(row.state.as_str(), "pending" | "processing")
                    || parked.contains(&row.event_id)
                {
                    continue;
                }
                let due = claim_due_at(row);
                if due <= now {
                    min_due_by_event
                        .entry(&row.event_id)
                        .and_modify(|e| *e = (*e).min(due))
                        .or_insert(due);
                }
            }
            let mut events: Vec<(&str, u64)> = min_due_by_event.into_iter().collect();
            events.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(b.0)));
            Ok(events.into_iter().map(|(id, _)| id.to_string()).collect())
        })
    }

    /// The event's orchestration and session-dispatch claim keys, any state
    /// but terminal or completed.
    pub(crate) fn open_driven_claim_keys(&self, event_id: &str) -> Result<Vec<String>> {
        self.read_mem(|mem| {
            #[cfg(test)]
            if mem.fault_hide_event_claims {
                anyhow::bail!("injected event_claims hidden error");
            }
            Ok(mem
                .event_claims
                .values()
                .filter(|row| {
                    row.event_id == event_id
                        && is_event_driven(&row.claim_key)
                        && matches!(row.state.as_str(), "pending" | "processing")
                })
                .map(|row| row.claim_key.clone())
                .collect())
        })
    }

    /// Charge one attempt to each due claim of an event the converged view
    /// does not hold.
    pub(crate) fn charge_absent_driven_claims(&self, event_id: &str, now: u64) -> Result<()> {
        self.write_mem(|mem, ops| {
            #[cfg(test)]
            if mem.fault_hide_event_claims || mem.fault_fail_event_claim_writes.contains(event_id) {
                anyhow::bail!("injected event_claims store error");
            }
            for row in mem.event_claims.values_mut() {
                if row.event_id != event_id
                    || !is_event_driven(&row.claim_key)
                    || !matches!(row.state.as_str(), "pending" | "processing")
                    || claim_due_at(row) > now
                {
                    continue;
                }
                charge_row_attempt(
                    row,
                    now,
                    "event stayed absent from the view through every retry",
                );
                ops.push(PersistOp::UpsertEventClaim(row.clone()));
            }
            Ok(())
        })
    }
}

fn charge_row_attempt(row: &mut EventClaimRow, now: u64, exhausted_reason: &str) -> ClaimRetry {
    let attempts = (row.attempts as u32).saturating_add(1);
    let retry = if attempts >= MAX_RETRY_ATTEMPTS {
        log_terminal(
            &row.event_id,
            &row.claim_key,
            Some(attempts),
            exhausted_reason,
        );
        ClaimRetry::Exhausted { attempts }
    } else {
        ClaimRetry::Scheduled {
            attempts,
            retry_at: now + retry_delay_secs(attempts),
        }
    };
    let (state, retry_at) = match retry {
        ClaimRetry::Scheduled { retry_at, .. } => ("pending", retry_at),
        ClaimRetry::Exhausted { .. } => ("failed", 0),
    };
    row.state = state.to_string();
    row.attempts = u64::from(attempts);
    row.retry_at = retry_at;
    row.updated_at = now;
    retry
}

pub(super) fn log_terminal(event_id: &str, claim_key: &str, attempts: Option<u32>, reason: &str) {
    tracing::warn!(
        event_id = %&event_id[..event_id.len().min(8)],
        claim = %claim_key,
        attempts,
        reason,
        "event claim failed permanently; it will not be retried"
    );
}

#[cfg(test)]
#[path = "retry/tests.rs"]
mod tests;
