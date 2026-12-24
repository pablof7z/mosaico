use super::entry_to_inbox;
use crate::state::persist::ops::PersistOp;
use crate::state::*;

impl Store {
    /// Lease every pending row to an extension-owned delivery channel. Unlike
    /// transport claims, a lease does not stage work or mark the row injected:
    /// the extension must later acknowledge Pi's matching custom message.
    pub fn lease_pending_for_extension(
        &self,
        target_pubkey: &str,
        now: u64,
    ) -> Result<Vec<InboxRow>> {
        self.write_mem(|mem, ops| {
            let event_ids: Vec<String> = mem
                .inbox_by_target
                .get(target_pubkey)
                .into_iter()
                .flat_map(|ids| ids.iter())
                .filter(|event_id| {
                    mem.inbox
                        .get(&((*event_id).clone(), target_pubkey.to_string()))
                        .is_some_and(|e| e.state == "pending")
                })
                .cloned()
                .collect();
            let mut rows = Vec::with_capacity(event_ids.len());
            for event_id in event_ids {
                let key = (event_id, target_pubkey.to_string());
                if let Some(entry) = mem.inbox.get_mut(&key) {
                    if entry.state != "pending" {
                        continue;
                    }
                    entry.state = "leased".to_string();
                    entry.delivered_at = now;
                    let cloned = entry.clone();
                    ops.push(PersistOp::UpsertInbox(cloned.clone()));
                    rows.push(entry_to_inbox(mem, &cloned));
                }
            }
            rows.sort_by_key(|row| row.created_at);
            Ok(rows)
        })
    }

    /// Finalize (or decline) exactly the rows previously leased to an extension.
    pub fn acknowledge_extension_lease(
        &self,
        event_ids: &[String],
        target_pubkey: &str,
        accepted: bool,
        now: u64,
    ) -> Result<Vec<String>> {
        self.write_mem(|mem, ops| {
            let mut confirmed = Vec::new();
            let mut injected = Vec::new();
            for event_id in event_ids {
                let key = (event_id.clone(), target_pubkey.to_string());
                let Some(entry) = mem.inbox.get_mut(&key) else {
                    continue;
                };
                if entry.state != "leased" {
                    continue;
                }
                entry.state = if accepted {
                    "injected".to_string()
                } else {
                    "pending".to_string()
                };
                entry.delivered_at = if accepted { now } else { 0 };
                let cloned = entry.clone();
                ops.push(PersistOp::UpsertInbox(cloned.clone()));
                confirmed.push(event_id.clone());
                if accepted {
                    injected.push(entry_to_inbox(mem, &cloned));
                }
            }
            if accepted && !injected.is_empty() {
                crate::state::work_start::stage_from_inbox_mem(mem, ops, &injected, now);
            }
            Ok(confirmed)
        })
    }

    /// Recover extension claims that could not survive a daemon restart or a
    /// dropped Pi delivery channel. These rows were never confirmed injected.
    pub fn reenqueue_extension_leases(&self, target_pubkey: Option<&str>) -> Result<Vec<String>> {
        self.write_mem(|mem, ops| {
            let mut ids = Vec::new();
            for entry in mem.inbox.values_mut() {
                if entry.state != "leased" {
                    continue;
                }
                if target_pubkey.is_some_and(|pk| entry.target_pubkey != pk) {
                    continue;
                }
                entry.state = "pending".to_string();
                entry.delivered_at = 0;
                ids.push(entry.event_id.clone());
                ops.push(PersistOp::UpsertInbox(entry.clone()));
            }
            Ok(ids)
        })
    }

    /// Requeue only the named lease rows.
    pub fn reenqueue_extension_lease_ids(
        &self,
        event_ids: &[String],
        target_pubkey: &str,
    ) -> Result<Vec<String>> {
        self.write_mem(|mem, ops| {
            let mut requeued = Vec::new();
            for event_id in event_ids {
                let key = (event_id.clone(), target_pubkey.to_string());
                if let Some(entry) = mem.inbox.get_mut(&key) {
                    if entry.state == "leased" {
                        entry.state = "pending".to_string();
                        entry.delivered_at = 0;
                        ops.push(PersistOp::UpsertInbox(entry.clone()));
                        requeued.push(event_id.clone());
                    }
                }
            }
            Ok(requeued)
        })
    }
}
