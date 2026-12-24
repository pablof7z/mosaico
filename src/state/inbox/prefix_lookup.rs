use super::entry_to_inbox;
use crate::state::{InboxRow, Store};
use anyhow::Result;

fn starts_with_ascii_ci(haystack: &str, prefix_lower: &str) -> bool {
    haystack.len() >= prefix_lower.len()
        && haystack
            .as_bytes()
            .iter()
            .zip(prefix_lower.as_bytes())
            .all(|(h, p)| h.to_ascii_lowercase() == *p)
}

impl Store {
    /// Inbound ledger rows whose event id starts with `prefix`, newest first.
    pub fn inbox_by_event_prefix(&self, prefix: &str) -> Result<Vec<InboxRow>> {
        let cleaned = prefix.replace(['%', '_'], "").to_ascii_lowercase();
        Ok(self.read_mem(|mem| {
            let mut rows: Vec<InboxRow> = mem
                .inbox
                .values()
                .filter(|entry| starts_with_ascii_ci(&entry.event_id, &cleaned))
                .map(|entry| entry_to_inbox(mem, entry))
                .collect();
            rows.sort_by(|a, b| {
                b.created_at
                    .cmp(&a.created_at)
                    .then_with(|| a.target_pubkey.cmp(&b.target_pubkey))
            });
            rows
        }))
    }

    /// One inbound ledger row for an event prefix and exact target pubkey.
    pub fn inbox_by_event_prefix_and_target(
        &self,
        prefix: &str,
        target_pubkey: &str,
    ) -> Result<Vec<InboxRow>> {
        let cleaned = prefix.replace(['%', '_'], "").to_ascii_lowercase();
        Ok(self.read_mem(|mem| {
            let mut rows: Vec<InboxRow> = mem
                .inbox_by_target
                .get(target_pubkey)
                .into_iter()
                .flat_map(|ids| ids.iter())
                .filter(|event_id| starts_with_ascii_ci(event_id, &cleaned))
                .filter_map(|event_id| {
                    let entry = mem
                        .inbox
                        .get(&(event_id.clone(), target_pubkey.to_string()))?;
                    Some(entry_to_inbox(mem, entry))
                })
                .collect();
            rows.sort_by_key(|a| std::cmp::Reverse(a.created_at));
            rows
        }))
    }
}
