//! Durable retirement work for reclaimed session handles.
//!
//! When a new session reclaims a handle, the previous owner's kind:0 still
//! advertises it until a retirement profile reaches the relay. The work is
//! recorded before any publication is attempted and cleared only once the
//! relay acknowledges it, so relay failures and daemon restarts retry it.

use super::memory::ProfileRetirementRow;
use super::persist::ops::PersistOp;
use super::*;

/// First retry after a failure, doubling per failure up to the cap.
const RETRY_BASE_SECS: u64 = 5;
const RETRY_CAP_SECS: u64 = 600;

pub(crate) fn retry_delay_secs(failures: u32) -> u64 {
    RETRY_BASE_SECS
        .saturating_mul(1_u64 << failures.saturating_sub(1).min(16))
        .min(RETRY_CAP_SECS)
}

impl Store {
    pub(crate) fn schedule_profile_retirement(&self, pubkey: &str, now: u64) -> Result<()> {
        anyhow::ensure!(
            !pubkey.is_empty(),
            "profile retirement pubkey cannot be empty"
        );
        self.write_mem(|mem, ops| {
            if mem.profile_retirements.contains_key(pubkey) {
                return Ok(());
            }
            let row = ProfileRetirementRow {
                pubkey: pubkey.to_string(),
                due_at: now,
                attempts: 0,
            };
            mem.profile_retirements
                .insert(pubkey.to_string(), row.clone());
            ops.push(PersistOp::UpsertProfileRetirement(row));
            Ok(())
        })
    }

    /// Retirements whose next attempt is due at `now`.
    pub(crate) fn list_due_profile_retirements(&self, now: u64) -> Result<Vec<String>> {
        Ok(self.read_mem(|mem| {
            let mut due: Vec<(u64, String)> = mem
                .profile_retirements
                .values()
                .filter(|row| row.due_at <= now)
                .map(|row| (row.due_at, row.pubkey.clone()))
                .collect();
            due.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
            due.into_iter().map(|(_, pk)| pk).collect()
        }))
    }

    /// Record a failed attempt and back the next one off. Returns how many
    /// attempts have now failed.
    pub(crate) fn record_profile_retirement_failure(&self, pubkey: &str, now: u64) -> Result<u32> {
        self.write_mem(|mem, ops| {
            let row = mem
                .profile_retirements
                .get_mut(pubkey)
                .ok_or_else(|| anyhow::anyhow!("no pending profile retirement for {pubkey}"))?;
            row.attempts = row.attempts.saturating_add(1);
            let failures = row.attempts as u32;
            row.due_at = now.saturating_add(retry_delay_secs(failures));
            ops.push(PersistOp::UpsertProfileRetirement(row.clone()));
            Ok(failures)
        })
    }

    /// Make every retirement due now with a fresh backoff: the relay changed,
    /// so earlier failures say nothing about the next attempt.
    pub(crate) fn reset_profile_retirement_backoff(&self) -> Result<()> {
        self.write_mem(|mem, ops| {
            for row in mem.profile_retirements.values_mut() {
                row.due_at = 0;
                row.attempts = 0;
            }
            ops.push(PersistOp::ResetProfileRetirementBackoff);
            Ok(())
        })
    }

    #[cfg(test)]
    pub(crate) fn profile_retirement_attempts(&self, pubkey: &str) -> Result<Option<u32>> {
        Ok(self.read_mem(|mem| {
            mem.profile_retirements
                .get(pubkey)
                .map(|row| row.attempts as u32)
        }))
    }

    pub(crate) fn complete_profile_retirement(&self, pubkey: &str) -> Result<()> {
        self.write_mem(|mem, ops| {
            if mem.profile_retirements.remove(pubkey).is_some() {
                ops.push(PersistOp::DeleteProfileRetirement(pubkey.to_string()));
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failing_retirement_backs_off_exponentially_up_to_the_cap() {
        let store = Store::open_memory().unwrap();
        store.schedule_profile_retirement("pk", 100).unwrap();
        assert_eq!(store.list_due_profile_retirements(100).unwrap(), ["pk"]);

        assert_eq!(
            store.record_profile_retirement_failure("pk", 100).unwrap(),
            1
        );
        assert!(store.list_due_profile_retirements(104).unwrap().is_empty());
        assert_eq!(store.list_due_profile_retirements(105).unwrap(), ["pk"]);

        assert_eq!(
            store.record_profile_retirement_failure("pk", 105).unwrap(),
            2
        );
        assert!(store.list_due_profile_retirements(114).unwrap().is_empty());
        assert_eq!(store.list_due_profile_retirements(115).unwrap(), ["pk"]);

        let delays = (1..=10).map(retry_delay_secs).collect::<Vec<_>>();
        assert_eq!(delays, [5, 10, 20, 40, 80, 160, 320, 600, 600, 600]);

        store.reset_profile_retirement_backoff().unwrap();
        assert_eq!(store.list_due_profile_retirements(0).unwrap(), ["pk"]);
        assert_eq!(store.profile_retirement_attempts("pk").unwrap(), Some(0));

        store.complete_profile_retirement("pk").unwrap();
        assert!(store
            .list_due_profile_retirements(i64::MAX as u64)
            .unwrap()
            .is_empty());
    }
}
