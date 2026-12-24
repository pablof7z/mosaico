//! `inbox` — durable inbound delivery state keyed by recipient pubkey.
//!
//! One row per (inbound event, target local agent). An event is "handled"
//! because a row exists. States:
//! - `pending` — parked for the next hook or PTY inject
//! - `delivered` — claimed by hook turn context (or mid-flight PTY claim)
//! - `leased` — handed to a native extension; awaiting its exact acceptance ack
//! - `submitted` — written to a PTY; awaiting user-prompt-submit corroboration
//! - `injected` — confirmed as the harness user prompt (echo-suppress in context)
//! - `echo_consumed` — turn ended after injection
//!
//! PTY write success is not confirmation: only the user-prompt hook promotes
//! `submitted` → `injected`. Unconfirmed submissions are re-enqueued so the
//! hook path can surface them. Direct delivery belongs to the exact recipient
//! identity and is independent of that identity's ambient channel membership.
//! Runtime ids are locators and never enter this ledger; orchestration and
//! Work-start replay guards live in `event_claims`.
use super::memory::{InboxEntry, MemoryState};
use super::persist::ops::PersistOp;
use super::*;

mod delivery;
mod extension_delivery;
mod prefix_lookup;

pub(super) fn entry_to_inbox(mem: &MemoryState, entry: &InboxEntry) -> InboxRow {
    InboxRow {
        event_id: entry.event_id.clone(),
        target_pubkey: entry.target_pubkey.clone(),
        state: entry.state.clone(),
        from_pubkey: entry.from_pubkey.clone(),
        channel_h: entry.channel_h.clone(),
        body: entry.body.clone(),
        created_at: entry.created_at,
        delivered_at: entry.delivered_at,
        attachment_dir: mem.attachment_dir_for(&entry.event_id),
    }
}

impl Store {
    /// Atomically park one observed direct mention. The target pubkey has
    /// already been classified as daemon-owned by the caller; recipient tags
    /// remain owned by the active Nostr runtime message projection.
    pub fn park_direct_mention(
        &self,
        event_id: &str,
        target_pubkey: &str,
        from_pubkey: &str,
        channel_h: &str,
        body: &str,
        created_at: u64,
    ) -> Result<bool> {
        self.enqueue_inbox(
            event_id,
            target_pubkey,
            from_pubkey,
            channel_h,
            body,
            created_at,
        )
    }

    /// Record an inbound event addressed to a local agent pubkey. Idempotent: a
    /// duplicate `(event_id, target_pubkey)` is ignored. Returns `true` if newly
    /// enqueued.
    pub fn enqueue_inbox(
        &self,
        event_id: &str,
        target_pubkey: &str,
        from_pubkey: &str,
        channel_h: &str,
        body: &str,
        created_at: u64,
    ) -> Result<bool> {
        self.write_mem(|mem, ops| {
            let key = (event_id.to_string(), target_pubkey.to_string());
            if mem.inbox.contains_key(&key) {
                return Ok(false);
            }
            let entry = InboxEntry {
                event_id: event_id.to_string(),
                target_pubkey: target_pubkey.to_string(),
                state: "pending".to_string(),
                from_pubkey: from_pubkey.to_string(),
                channel_h: channel_h.to_string(),
                body: body.to_string(),
                created_at,
                delivered_at: 0,
            };
            mem.insert_inbox(entry.clone());
            ops.push(PersistOp::UpsertInbox(entry));

            if let Some(session) = mem.sessions.get_mut(target_pubkey) {
                if session.runtime_state == RuntimeState::Running {
                    session.idle_since = 0;
                    session.idle_deadline = 0;
                    ops.push(PersistOp::UpsertSession(session.clone()));
                }
            }
            Ok(true)
        })
    }

    /// Mark a parked inbound event as delivered to its agent identity.
    pub fn mark_delivered(
        &self,
        event_id: &str,
        target_pubkey: &str,
        delivered_at: u64,
    ) -> Result<()> {
        self.write_mem(|mem, ops| {
            let key = (event_id.to_string(), target_pubkey.to_string());
            if let Some(entry) = mem.inbox.get_mut(&key) {
                entry.state = "delivered".to_string();
                entry.delivered_at = delivered_at;
                ops.push(PersistOp::UpsertInbox(entry.clone()));
            }
            Ok(())
        })
    }

    /// All pending inbound rows for an agent, oldest-first, WITHOUT consuming
    /// them.
    pub fn peek_pending_for_pubkey(&self, target_pubkey: &str) -> Result<Vec<InboxRow>> {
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
                    (entry.state == "pending").then(|| entry_to_inbox(mem, entry))
                })
                .collect();
            rows.sort_by_key(|r| r.created_at);
            rows
        }))
    }

    /// True if this (event, target) pair has already been recorded — the
    /// idempotency check.
    pub fn is_event_handled(&self, event_id: &str, target_pubkey: &str) -> Result<bool> {
        Ok(self.read_mem(|mem| {
            mem.inbox
                .contains_key(&(event_id.to_string(), target_pubkey.to_string()))
        }))
    }
}

#[cfg(test)]
#[path = "inbox/tests.rs"]
mod tests;
