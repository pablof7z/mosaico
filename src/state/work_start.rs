//! Durable handoff from inbox delivery to the exact agent turn that begins work.

use super::memory::{EventClaimRow, MemoryState};
use super::persist::ops::PersistOp;
use super::*;

const CLAIM_PREFIX: &str = "work-start:";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct WorkStartClaim {
    pub(crate) event_id: String,
    pub(crate) channel_h: String,
}

/// Stage an exact inbox event for the recipient's next work-start boundary.
pub(super) fn stage_from_inbox_mem(
    mem: &mut MemoryState,
    ops: &mut Vec<PersistOp>,
    rows: &[InboxRow],
    now: u64,
) {
    for row in rows {
        let key = (row.event_id.clone(), claim_key(&row.target_pubkey));
        if mem.event_claims.contains_key(&key) {
            continue;
        }
        let claim = EventClaimRow {
            event_id: row.event_id.clone(),
            claim_key: key.1.clone(),
            state: "pending".to_string(),
            from_pubkey: row.from_pubkey.clone(),
            channel_h: row.channel_h.clone(),
            body: String::new(),
            created_at: now,
            updated_at: 0,
            attempts: 0,
            retry_at: 0,
        };
        mem.event_claims.insert(key, claim.clone());
        ops.push(PersistOp::UpsertEventClaim(claim));
    }
}

impl Store {
    /// Atomically take every unconsumed work-start handoff for one exact session.
    pub(crate) fn take_work_start_claims(
        &self,
        target_pubkey: &str,
        now: u64,
    ) -> Result<Vec<WorkStartClaim>> {
        self.take_work_start_claims_for_events(target_pubkey, &[], now)
    }

    /// Atomically take handoffs for the exact inbox rows in one submitted prompt.
    pub(crate) fn take_work_start_claims_for_events(
        &self,
        target_pubkey: &str,
        event_ids: &[String],
        now: u64,
    ) -> Result<Vec<WorkStartClaim>> {
        let key_str = claim_key(target_pubkey);
        self.write_mem(|mem, ops| {
            let candidates: Vec<(String, String)> = if event_ids.is_empty() {
                let mut rows: Vec<(u64, String, String)> = mem
                    .event_claims
                    .values()
                    .filter(|row| row.claim_key == key_str && row.state == "pending")
                    .map(|row| (row.created_at, row.event_id.clone(), row.channel_h.clone()))
                    .collect();
                rows.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
                rows.into_iter().map(|(_, eid, ch)| (eid, ch)).collect()
            } else {
                event_ids
                    .iter()
                    .filter_map(|event_id| {
                        let row = mem.event_claims.get(&(event_id.clone(), key_str.clone()))?;
                        (row.state == "pending").then(|| (event_id.clone(), row.channel_h.clone()))
                    })
                    .collect()
            };

            let mut out = Vec::with_capacity(candidates.len());
            for (event_id, channel_h) in candidates {
                let k = (event_id.clone(), key_str.clone());
                if let Some(row) = mem.event_claims.get_mut(&k) {
                    if row.state != "pending" {
                        continue;
                    }
                    row.state = "completed".to_string();
                    row.updated_at = now;
                    ops.push(PersistOp::UpsertEventClaim(row.clone()));
                    out.push(WorkStartClaim {
                        event_id,
                        channel_h,
                    });
                }
            }
            Ok(out)
        })
    }
}

fn claim_key(target_pubkey: &str) -> String {
    format!("{CLAIM_PREFIX}{target_pubkey}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stage(store: &Store, rows: &[InboxRow], now: u64) {
        store
            .write_mem(|mem, ops| {
                stage_from_inbox_mem(mem, ops, rows, now);
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn handoff_is_one_shot_for_each_exact_recipient() {
        let store = Store::open_memory().unwrap();
        let a = InboxRow {
            event_id: "event".into(),
            target_pubkey: "agent-a".into(),
            state: "delivered".into(),
            from_pubkey: "human".into(),
            channel_h: "room".into(),
            body: String::new(),
            created_at: 1,
            delivered_at: 2,
            attachment_dir: String::new(),
        };
        let mut b = a.clone();
        b.target_pubkey = "agent-b".into();
        stage(&store, &[a.clone(), b], 3);
        stage(&store, &[a], 4);

        assert_eq!(
            store.take_work_start_claims("agent-a", 5).unwrap(),
            [WorkStartClaim {
                event_id: "event".into(),
                channel_h: "room".into(),
            }]
        );
        assert!(store
            .take_work_start_claims("agent-a", 6)
            .unwrap()
            .is_empty());
        assert_eq!(store.take_work_start_claims("agent-b", 7).unwrap().len(), 1);
    }

    #[test]
    fn submitted_prompt_cannot_consume_another_prompts_handoff() {
        let store = Store::open_memory().unwrap();
        let rows = ["first", "second"].map(|event_id| InboxRow {
            event_id: event_id.into(),
            target_pubkey: "agent".into(),
            state: "injected".into(),
            from_pubkey: "human".into(),
            channel_h: "room".into(),
            body: String::new(),
            created_at: 1,
            delivered_at: 2,
            attachment_dir: String::new(),
        });
        stage(&store, &rows, 3);

        let first = store
            .take_work_start_claims_for_events("agent", &["first".into()], 4)
            .unwrap();
        assert_eq!(first[0].event_id, "first");
        assert_eq!(
            store.take_work_start_claims("agent", 5).unwrap()[0].event_id,
            "second"
        );
    }
}
