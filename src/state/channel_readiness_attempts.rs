//! `channel_readiness_attempts` records host/provider readiness decisions.
//!
//! Nostr runtime's delivered group state remains the source of channel truth. These rows
//! only explain local attempts to make that truth exist or become usable.

use super::persist::ops::PersistOp;
use super::*;

const MAX_RETAINED_ATTEMPTS: usize = 500;
const RETAIN_FOR_SECS: u64 = 60 * 60;

/// Durable record of a host/provider channel readiness attempt. These are not
/// authoritative channel state; they explain local provisioning decisions that
/// otherwise only existed in daemon logs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelReadinessAttempt {
    pub id: i64,
    pub channel_h: String,
    pub expect_member: String,
    pub parent_hint: Option<String>,
    pub name: Option<String>,
    pub source: String,
    pub outcome: String,
    pub reason: String,
    pub created_at: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewChannelReadinessAttempt {
    pub channel_h: String,
    pub expect_member: String,
    pub parent_hint: Option<String>,
    pub name: Option<String>,
    pub source: String,
    pub outcome: String,
    pub reason: String,
    pub created_at: u64,
}

impl Store {
    pub fn record_channel_readiness_attempt(
        &self,
        row: &NewChannelReadinessAttempt,
    ) -> Result<i64> {
        self.write_mem(|mem, ops| {
            let id = mem.next_readiness_attempt_id;
            mem.next_readiness_attempt_id += 1;
            let entry = ChannelReadinessAttempt {
                id,
                channel_h: row.channel_h.clone(),
                expect_member: row.expect_member.clone(),
                parent_hint: row.parent_hint.clone(),
                name: row.name.clone(),
                source: row.source.clone(),
                outcome: row.outcome.clone(),
                reason: row.reason.clone(),
                created_at: row.created_at,
            };
            mem.channel_readiness_attempts.insert(id, entry.clone());
            ops.push(PersistOp::InsertChannelReadinessAttempt(entry));

            let oldest = row.created_at.saturating_sub(RETAIN_FOR_SECS);
            let mut ordered: Vec<(u64, i64)> = mem
                .channel_readiness_attempts
                .values()
                .map(|item| (item.created_at, item.id))
                .collect();
            ordered.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
            let keep: std::collections::HashSet<i64> = ordered
                .into_iter()
                .take(MAX_RETAINED_ATTEMPTS)
                .map(|(_, keep_id)| keep_id)
                .collect();
            let to_delete: Vec<i64> = mem
                .channel_readiness_attempts
                .values()
                .filter(|item| item.created_at < oldest || !keep.contains(&item.id))
                .map(|item| item.id)
                .collect();
            if !to_delete.is_empty() {
                for del_id in &to_delete {
                    mem.channel_readiness_attempts.remove(del_id);
                }
                ops.push(PersistOp::DeleteChannelReadinessAttempts(to_delete));
            }
            Ok(id)
        })
    }

    pub fn channel_readiness_attempts(
        &self,
        channel_h: &str,
        limit: u32,
    ) -> Result<Vec<ChannelReadinessAttempt>> {
        Ok(self.read_mem(|mem| {
            let mut rows: Vec<ChannelReadinessAttempt> = mem
                .channel_readiness_attempts
                .values()
                .filter(|item| item.channel_h == channel_h)
                .cloned()
                .collect();
            rows.sort_by(|a, b| {
                b.created_at
                    .cmp(&a.created_at)
                    .then_with(|| b.id.cmp(&a.id))
            });
            rows.truncate(limit as usize);
            rows
        }))
    }

    pub fn channel_readiness_attempt(&self, id: i64) -> Result<Option<ChannelReadinessAttempt>> {
        Ok(self.read_mem(|mem| mem.channel_readiness_attempts.get(&id).cloned()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn attempt(created_at: u64) -> NewChannelReadinessAttempt {
        NewChannelReadinessAttempt {
            channel_h: "room".into(),
            expect_member: String::new(),
            parent_hint: None,
            name: None,
            source: "test".into(),
            outcome: "ready".into(),
            reason: "test".into(),
            created_at,
        }
    }

    #[test]
    fn readiness_history_keeps_only_one_hour_and_the_newest_five_hundred_rows() {
        let store = Store::open_memory().unwrap();
        store.record_channel_readiness_attempt(&attempt(1)).unwrap();
        for created_at in 10_000..10_510 {
            store
                .record_channel_readiness_attempt(&attempt(created_at))
                .unwrap();
        }

        let retained = store.channel_readiness_attempts("room", 1_000).unwrap();
        assert_eq!(retained.len(), MAX_RETAINED_ATTEMPTS);
        assert_eq!(retained.first().unwrap().created_at, 10_509);
        assert_eq!(retained.last().unwrap().created_at, 10_010);
        assert!(store.channel_readiness_attempt(1).unwrap().is_none());
    }
}
