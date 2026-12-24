//! Durable replay guards for backend-owned side effects.
//!
//! These claims are deliberately separate from agent inbox delivery: a claim
//! key identifies an operation target, never a session or agent identity.
//!
//! States: `processing` (claimed, lease `PROCESSING_LEASE_SECS`), `pending`
//! (failed, reclaimable at `retry_at`), `completed`, and terminal `failed`.
//! Retry pacing lives in `retry`.

use super::memory::EventClaimRow;
use super::persist::ops::PersistOp;
use super::*;

#[path = "event_claims/ownership.rs"]
mod ownership;
#[path = "event_claims/retry.rs"]
mod retry;
#[cfg(test)]
use retry::RETRY_BASE_DELAY_SECS;
pub(crate) use retry::{ClaimRetry, ORCHESTRATION_CLAIM_PREFIX, SESSION_DISPATCH_CLAIM_PREFIX};

const PROCESSING_LEASE_SECS: u64 = 10 * 60;
pub(super) const OFFLINE_MENTION_CLAIM_PREFIX: &str = "offline-mention:";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OfflineMentionClaim {
    pub(crate) event_id: String,
    pub(crate) mentioned_pubkey: String,
    pub(crate) from_pubkey: String,
    pub(crate) channel_h: String,
    pub(crate) body: String,
}

impl Store {
    /// Claim one operation target for processing. Completed, terminally
    /// failed, and live in-flight claims return `false`. A `pending` target is
    /// claimable again only at its `retry_at`, so a relay replay of the
    /// retained event cannot retry it in a hot loop.
    pub fn claim_orchestration_target(
        &self,
        event_id: &str,
        claim_key: &str,
        from_pubkey: &str,
        channel_h: &str,
        body: &str,
        now: u64,
    ) -> Result<bool> {
        let stale_before = now.saturating_sub(PROCESSING_LEASE_SECS);
        self.write_mem(|mem, ops| {
            #[cfg(test)]
            if mem.fault_hide_event_claims || mem.fault_fail_event_claim_writes.contains(event_id) {
                anyhow::bail!("injected event_claims store error");
            }
            let key = (event_id.to_string(), claim_key.to_string());
            if let Some(existing) = mem.event_claims.get_mut(&key) {
                if existing.state == "processing"
                    && existing.updated_at < stale_before
                    && existing.attempts + 1 >= u64::from(retry::MAX_RETRY_ATTEMPTS)
                {
                    existing.state = "failed".to_string();
                    existing.attempts += 1;
                    existing.updated_at = now;
                    ops.push(PersistOp::UpsertEventClaim(existing.clone()));
                    retry::log_terminal(
                        event_id,
                        claim_key,
                        Some(retry::MAX_RETRY_ATTEMPTS),
                        "processing lease expired on its last attempt",
                    );
                    return Ok(false);
                }
                let can_takeover = (existing.state == "pending" && existing.retry_at <= now)
                    || (existing.state == "processing" && existing.updated_at < stale_before);
                if !can_takeover {
                    return Ok(false);
                }
                if existing.state == "processing" {
                    existing.attempts += 1;
                }
                existing.state = "processing".to_string();
                existing.from_pubkey = from_pubkey.to_string();
                existing.channel_h = channel_h.to_string();
                existing.body = body.to_string();
                existing.updated_at = now;
                ops.push(PersistOp::UpsertEventClaim(existing.clone()));
                return Ok(true);
            }
            let row = EventClaimRow {
                event_id: event_id.to_string(),
                claim_key: claim_key.to_string(),
                state: "processing".to_string(),
                from_pubkey: from_pubkey.to_string(),
                channel_h: channel_h.to_string(),
                body: body.to_string(),
                created_at: now,
                updated_at: now,
                attempts: 0,
                retry_at: 0,
            };
            mem.event_claims.insert(key, row.clone());
            ops.push(PersistOp::UpsertEventClaim(row));
            Ok(true)
        })
    }

    pub fn complete_orchestration_target(
        &self,
        event_id: &str,
        claim_key: &str,
        now: u64,
    ) -> Result<()> {
        self.write_mem(|mem, ops| {
            #[cfg(test)]
            if mem.fault_hide_event_claims || mem.fault_fail_event_claim_writes.contains(event_id) {
                anyhow::bail!("injected event_claims store error");
            }
            let key = (event_id.to_string(), claim_key.to_string());
            if let Some(existing) = mem.event_claims.get_mut(&key) {
                existing.state = "completed".to_string();
                existing.updated_at = now;
                ops.push(PersistOp::UpsertEventClaim(existing.clone()));
            }
            Ok(())
        })
    }

    pub fn claim_management_command(
        &self,
        event_id: &str,
        from_pubkey: &str,
        channel_h: &str,
        body: &str,
        now: u64,
    ) -> Result<bool> {
        self.claim_orchestration_target(event_id, "management", from_pubkey, channel_h, body, now)
    }

    pub fn complete_management_command(&self, event_id: &str, now: u64) -> Result<()> {
        self.complete_orchestration_target(event_id, "management", now)
    }

    #[cfg(test)]
    pub fn claim_offline_mention(
        &self,
        event_id: &str,
        mentioned_pubkey: &str,
        from_pubkey: &str,
        channel_h: &str,
        body: &str,
        now: u64,
    ) -> Result<bool> {
        Ok(self
            .claim_offline_mention_run(
                event_id,
                mentioned_pubkey,
                from_pubkey,
                channel_h,
                body,
                now,
            )?
            .is_some())
    }

    /// Claim an offline mention for one recovery run; `Some(generation)` when
    /// this call now owns it (see `owns_offline_mention`).
    pub(crate) fn claim_offline_mention_run(
        &self,
        event_id: &str,
        mentioned_pubkey: &str,
        from_pubkey: &str,
        channel_h: &str,
        body: &str,
        now: u64,
    ) -> Result<Option<u32>> {
        self.claim_driven_target(
            event_id,
            &offline_mention_claim(mentioned_pubkey),
            from_pubkey,
            channel_h,
            body,
            now,
        )
    }

    /// Whether the recovery run that claimed at `generation` still owns it.
    pub(crate) fn owns_offline_mention(
        &self,
        event_id: &str,
        mentioned_pubkey: &str,
        generation: u32,
    ) -> Result<bool> {
        self.owns_claim(
            event_id,
            &offline_mention_claim(mentioned_pubkey),
            generation,
        )
    }

    /// Record a recovery run's success unless a newer run holds the claim.
    pub(crate) fn complete_offline_mention_run(
        &self,
        event_id: &str,
        mentioned_pubkey: &str,
        generation: u32,
        now: u64,
    ) -> Result<bool> {
        let key = (
            event_id.to_string(),
            offline_mention_claim(mentioned_pubkey),
        );
        self.write_mem(|mem, ops| {
            let Some(existing) = mem.event_claims.get_mut(&key) else {
                return Ok(false);
            };
            let eligible = (existing.state == "processing"
                && existing.attempts == u64::from(generation))
                || matches!(existing.state.as_str(), "pending" | "failed");
            if !eligible {
                return Ok(false);
            }
            existing.state = "completed".to_string();
            existing.from_pubkey.clear();
            existing.channel_h.clear();
            existing.body.clear();
            existing.updated_at = now;
            ops.push(PersistOp::UpsertEventClaim(existing.clone()));
            Ok(true)
        })
    }

    /// Return a claimed offline mention to the retryable state.
    pub(crate) fn retry_offline_mention(
        &self,
        event_id: &str,
        mentioned_pubkey: &str,
        now: u64,
    ) -> Result<Option<ClaimRetry>> {
        self.retry_orchestration_target(event_id, &offline_mention_claim(mentioned_pubkey), now)
    }

    /// Bounded durable recovery work. Failures become eligible at `retry_at`;
    /// abandoned processing leases become eligible after the crash lease.
    pub(crate) fn list_retryable_offline_mentions(
        &self,
        now: u64,
        limit: u32,
    ) -> Result<Vec<OfflineMentionClaim>> {
        let stale_before = now.saturating_sub(PROCESSING_LEASE_SECS);
        self.read_mem(|mem| {
            #[cfg(test)]
            if mem.fault_hide_event_claims {
                anyhow::bail!("injected event_claims hidden error");
            }
            let mut items: Vec<(u64, &EventClaimRow)> = mem
                .event_claims
                .values()
                .filter(|row| {
                    row.claim_key.starts_with(OFFLINE_MENTION_CLAIM_PREFIX)
                        && ((row.state == "pending" && row.retry_at <= now)
                            || (row.state == "processing" && row.updated_at < stale_before))
                })
                .map(|row| {
                    let due = if row.state == "pending" {
                        row.retry_at
                    } else {
                        row.updated_at
                            .saturating_add(PROCESSING_LEASE_SECS)
                            .saturating_add(1)
                    };
                    (due, row)
                })
                .collect();
            items.sort_by(|a, b| {
                a.0.cmp(&b.0)
                    .then_with(|| a.1.event_id.cmp(&b.1.event_id))
                    .then_with(|| a.1.claim_key.cmp(&b.1.claim_key))
            });
            items.truncate(limit as usize);
            Ok(items
                .into_iter()
                .map(|(_, row)| OfflineMentionClaim {
                    event_id: row.event_id.clone(),
                    mentioned_pubkey: row
                        .claim_key
                        .strip_prefix(OFFLINE_MENTION_CLAIM_PREFIX)
                        .unwrap_or_default()
                        .to_string(),
                    from_pubkey: row.from_pubkey.clone(),
                    channel_h: row.channel_h.clone(),
                    body: row.body.clone(),
                })
                .collect())
        })
    }
}

fn offline_mention_claim(mentioned_pubkey: &str) -> String {
    format!("{OFFLINE_MENTION_CLAIM_PREFIX}{mentioned_pubkey}")
}

#[cfg(test)]
mod tests;
