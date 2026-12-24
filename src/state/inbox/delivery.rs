use super::entry_to_inbox;
use crate::state::persist::ops::PersistOp;
use crate::state::*;

impl Store {
    /// Atomically claim every pending row for an agent: flip each to
    /// `delivered` AND return it.
    pub fn claim_pending_for_pubkey(&self, target_pubkey: &str, now: u64) -> Result<Vec<InboxRow>> {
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
            let mut out = Vec::with_capacity(event_ids.len());
            for event_id in event_ids {
                let key = (event_id, target_pubkey.to_string());
                if let Some(entry) = mem.inbox.get_mut(&key) {
                    if entry.state != "pending" {
                        continue;
                    }
                    entry.state = "delivered".to_string();
                    entry.delivered_at = now;
                    let cloned = entry.clone();
                    ops.push(PersistOp::UpsertInbox(cloned.clone()));
                    out.push(entry_to_inbox(mem, &cloned));
                }
            }
            out.sort_by_key(|r| r.created_at);
            crate::state::work_start::stage_from_inbox_mem(mem, ops, &out, now);
            Ok(out)
        })
    }

    /// Atomically claim only the specified pending event ids for an agent.
    pub fn claim_pending_event_ids_for_pubkey(
        &self,
        event_ids: &[String],
        target_pubkey: &str,
        now: u64,
    ) -> Result<Vec<InboxRow>> {
        self.write_mem(|mem, ops| {
            let mut out = Vec::new();
            for id in event_ids {
                let key = (id.clone(), target_pubkey.to_string());
                if let Some(entry) = mem.inbox.get_mut(&key) {
                    if entry.state != "pending" {
                        continue;
                    }
                    entry.state = "delivered".to_string();
                    entry.delivered_at = now;
                    let cloned = entry.clone();
                    ops.push(PersistOp::UpsertInbox(cloned.clone()));
                    out.push(entry_to_inbox(mem, &cloned));
                }
            }
            out.sort_by_key(|r| r.created_at);
            Ok(out)
        })
    }

    /// Roll claimed rows back to `pending` so they are retried rather than lost.
    pub fn reenqueue_pending(&self, event_ids: &[String], target_pubkey: &str) -> Result<()> {
        self.write_mem(|mem, ops| {
            for id in event_ids {
                let key = (id.clone(), target_pubkey.to_string());
                if let Some(entry) = mem.inbox.get_mut(&key) {
                    entry.state = "pending".to_string();
                    entry.delivered_at = 0;
                    ops.push(PersistOp::UpsertInbox(entry.clone()));
                }
            }
            Ok(())
        })
    }

    /// Completed inbound rows for an agent whose delivery is newer than
    /// `since`, oldest-first. Powers integration peeks.
    pub fn recently_delivered_for_pubkey(
        &self,
        target_pubkey: &str,
        since: u64,
    ) -> Result<Vec<InboxRow>> {
        Ok(self.read_mem(|mem| {
            let mut rows: Vec<InboxRow> = mem
                .inbox_by_target
                .get(target_pubkey)
                .into_iter()
                .flat_map(|ids| ids.iter())
                .filter_map(|event_id| {
                    let entry = mem
                        .inbox
                        .get(&(event_id.clone(), target_pubkey.to_string()))?;
                    (matches!(
                        entry.state.as_str(),
                        "delivered" | "submitted" | "injected" | "echo_consumed"
                    ) && entry.delivered_at >= since)
                        .then(|| entry_to_inbox(mem, entry))
                })
                .collect();
            rows.sort_by_key(|r| r.created_at);
            rows
        }))
    }

    /// PTY wrote the mention as a user prompt; wait for the harness
    /// user-prompt-submit hook before treating delivery as confirmed.
    pub fn mark_submitted_for_prompt_confirm(
        &self,
        event_ids: &[String],
        target_pubkey: &str,
        now: u64,
    ) -> Result<()> {
        self.write_mem(|mem, ops| {
            for id in event_ids {
                let key = (id.clone(), target_pubkey.to_string());
                if let Some(entry) = mem.inbox.get_mut(&key) {
                    if matches!(entry.state.as_str(), "delivered" | "pending") {
                        entry.state = "submitted".to_string();
                        entry.delivered_at = now;
                        ops.push(PersistOp::UpsertInbox(entry.clone()));
                    }
                }
            }
            Ok(())
        })
    }

    /// Mark rows as confirmed PTY user-prompt input (echo-suppress in fabric
    /// context). Stages work-start handoffs for the confirmed boundary.
    pub fn mark_injected_for_echo(
        &self,
        event_ids: &[String],
        target_pubkey: &str,
        now: u64,
    ) -> Result<()> {
        self.write_mem(|mem, ops| {
            let mut rows = Vec::new();
            for id in event_ids {
                let key = (id.clone(), target_pubkey.to_string());
                if let Some(entry) = mem.inbox.get_mut(&key) {
                    if matches!(entry.state.as_str(), "delivered" | "submitted") {
                        entry.state = "injected".to_string();
                        ops.push(PersistOp::UpsertInbox(entry.clone()));
                    }
                }
            }
            for id in event_ids {
                let key = (id.clone(), target_pubkey.to_string());
                if let Some(entry) = mem.inbox.get(&key) {
                    if entry.state == "injected" {
                        rows.push(entry_to_inbox(mem, entry));
                    }
                }
            }
            crate::state::work_start::stage_from_inbox_mem(mem, ops, &rows, now);
            Ok(())
        })
    }

    pub fn submitted_for_pubkey(&self, target_pubkey: &str) -> Result<Vec<InboxRow>> {
        Ok(self.read_mem(|mem| {
            let mut rows: Vec<InboxRow> = mem
                .inbox_by_target
                .get(target_pubkey)
                .into_iter()
                .flat_map(|ids| ids.iter())
                .filter_map(|event_id| {
                    let entry = mem
                        .inbox
                        .get(&(event_id.clone(), target_pubkey.to_string()))?;
                    (entry.state == "submitted").then(|| entry_to_inbox(mem, entry))
                })
                .collect();
            rows.sort_by(|a, b| {
                a.delivered_at
                    .cmp(&b.delivered_at)
                    .then_with(|| a.created_at.cmp(&b.created_at))
            });
            rows
        }))
    }

    pub fn injected_for_pubkey(&self, target_pubkey: &str) -> Result<Vec<InboxRow>> {
        Ok(self.read_mem(|mem| {
            let mut rows: Vec<InboxRow> = mem
                .inbox_by_target
                .get(target_pubkey)
                .into_iter()
                .flat_map(|ids| ids.iter())
                .filter_map(|event_id| {
                    let entry = mem
                        .inbox
                        .get(&(event_id.clone(), target_pubkey.to_string()))?;
                    (entry.state == "injected").then(|| entry_to_inbox(mem, entry))
                })
                .collect();
            rows.sort_by(|a, b| {
                a.delivered_at
                    .cmp(&b.delivered_at)
                    .then_with(|| a.created_at.cmp(&b.created_at))
            });
            rows
        }))
    }

    /// Promote `submitted` rows whose terminal envelope appears in the harness
    /// user prompt. Returns confirmed event ids.
    pub fn confirm_submitted_from_prompt(
        &self,
        target_pubkey: &str,
        prompt: &str,
        now: u64,
    ) -> Result<Vec<String>> {
        let submitted = self.submitted_for_pubkey(target_pubkey)?;
        let confirmed: Vec<String> = submitted
            .into_iter()
            .filter(|row| prompt_corroborates_submission(prompt, row))
            .map(|row| row.event_id)
            .collect();
        if !confirmed.is_empty() {
            self.mark_injected_for_echo(&confirmed, target_pubkey, now)?;
        }
        Ok(confirmed)
    }

    /// Roll unconfirmed PTY submissions back to `pending` so hook delivery or a
    /// later inject can retry. Returns the re-enqueued event ids.
    pub fn reenqueue_submitted(&self, target_pubkey: &str) -> Result<Vec<String>> {
        let submitted = self.submitted_for_pubkey(target_pubkey)?;
        let ids: Vec<String> = submitted.into_iter().map(|row| row.event_id).collect();
        if !ids.is_empty() {
            self.reenqueue_pending(&ids, target_pubkey)?;
        }
        Ok(ids)
    }

    /// Re-enqueue `submitted` rows whose write is older than `before` (unix secs).
    pub fn reenqueue_stale_submitted(
        &self,
        target_pubkey: &str,
        before: u64,
    ) -> Result<Vec<String>> {
        let submitted = self.submitted_for_pubkey(target_pubkey)?;
        let ids: Vec<String> = submitted
            .into_iter()
            .filter(|row| row.delivered_at > 0 && row.delivered_at < before)
            .map(|row| row.event_id)
            .collect();
        if !ids.is_empty() {
            self.reenqueue_pending(&ids, target_pubkey)?;
        }
        Ok(ids)
    }

    pub fn consume_injected_echo(&self, event_ids: &[String], target_pubkey: &str) -> Result<()> {
        self.write_mem(|mem, ops| {
            for id in event_ids {
                let key = (id.clone(), target_pubkey.to_string());
                if let Some(entry) = mem.inbox.get_mut(&key) {
                    if entry.state == "injected" {
                        entry.state = "echo_consumed".to_string();
                        ops.push(PersistOp::UpsertInbox(entry.clone()));
                    }
                }
            }
            Ok(())
        })
    }
}

fn prompt_corroborates_submission(prompt: &str, row: &InboxRow) -> bool {
    if prompt.is_empty() {
        return false;
    }
    let short = crate::util::short_id(&row.event_id);
    if !short.is_empty() && prompt.contains(&format!("id=\"{short}\"")) {
        return true;
    }
    if prompt.contains(&row.event_id) {
        return true;
    }
    let body = row.body.trim();
    !body.is_empty() && body.len() >= 12 && prompt.contains(body)
}
