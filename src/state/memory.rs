//! Pure in-memory authoritative state for the Mosaico daemon.
//!
//! Zero SQLite / `rusqlite` dependencies live here. Every hot-path read and
//! domain state transition operates directly on these typed Rust tables under
//! a short-lived `RwLock<MemoryState>`. Durable deltas are emitted as
//! [`crate::state::persist::ops::PersistOp`] values and committed asynchronously by
//! the background SQLite writer thread.

use super::{
    ChannelReadinessAttempt, NativeTurnAttempt, Session, SessionLocator, SessionStanding,
    SessionWakeup, WorkspaceBinding,
};
use std::collections::{BTreeMap, HashMap, HashSet};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ProfileRetirementRow {
    pub(super) pubkey: String,
    pub(super) due_at: u64,
    pub(super) attempts: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct McpActorAliasRow {
    pub(super) actor_key: String,
    pub(super) actor_kind: String,
    pub(super) pubkey: String,
    pub(super) created_at: u64,
    pub(super) last_seen: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SessionChannelRow {
    pub(super) pubkey: String,
    pub(super) channel_h: String,
    pub(super) joined_at: u64,
    pub(super) joined_event_seq: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct HandleLeaseRow {
    pub(super) handle: String,
    pub(super) pubkey: String,
    pub(super) agent_slug: String,
    pub(super) leased_at: u64,
    pub(super) last_active_at: u64,
    pub(super) live: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct InboxEntry {
    pub(super) event_id: String,
    pub(super) target_pubkey: String,
    pub(super) state: String,
    pub(super) from_pubkey: String,
    pub(super) channel_h: String,
    pub(super) body: String,
    pub(super) created_at: u64,
    pub(super) delivered_at: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct EventClaimRow {
    pub(super) event_id: String,
    pub(super) claim_key: String,
    pub(super) state: String,
    pub(super) from_pubkey: String,
    pub(super) channel_h: String,
    pub(super) body: String,
    pub(super) created_at: u64,
    pub(super) updated_at: u64,
    pub(super) attempts: u64,
    pub(super) retry_at: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ChannelResolutionIntentRow {
    pub(super) parent: String,
    pub(super) name: String,
    pub(super) channel_h: String,
    pub(super) created_at: u64,
}

#[derive(Debug, Default)]
pub(super) struct MemoryState {
    // 1. sessions (PK: pubkey)
    pub(super) sessions: HashMap<String, Session>,
    /// Pubkeys whose `last_seen` (and live handle lease `last_active_at`) was
    /// updated in RAM via `touch_session` and has not yet been flushed to SQLite.
    pub(super) dirty_last_seen: HashSet<String>,

    // 1b. session_wakeups (PK: pubkey)
    pub(super) session_wakeups: HashMap<String, SessionWakeup>,

    // 2. session_notice (PK: (pubkey, runtime_generation, code)) -> shown_at
    pub(super) session_notices: HashMap<(String, u64, String), u64>,

    // 3. profile_retirements (PK: pubkey)
    pub(super) profile_retirements: HashMap<String, ProfileRetirementRow>,

    // 4. mcp_actor_aliases (PK: actor_key, UNIQUE pubkey)
    pub(super) mcp_actor_aliases: HashMap<String, McpActorAliasRow>,
    pub(super) mcp_actor_by_pubkey: HashMap<String, String>,

    // 5. session_channels (PK: (pubkey, channel_h))
    pub(super) session_channels: HashMap<(String, String), SessionChannelRow>,
    pub(super) channels_by_pubkey: HashMap<String, HashSet<String>>,

    // 6. event_arrivals (PK: sequence, UNIQUE event_id)
    pub(super) next_arrival_seq: i64,
    pub(super) arrival_by_event: HashMap<String, i64>,
    pub(super) arrival_by_seq: BTreeMap<i64, String>,

    // 7. message_attachments (PK: event_id -> directory)
    pub(super) message_attachments: HashMap<String, String>,

    // 8. session_standing (PK: (pubkey, channel_h))
    pub(super) session_standing: HashMap<(String, String), SessionStanding>,

    // 9. session_locators (PK: (harness, locator_kind, locator_value))
    pub(super) session_locators: HashMap<(String, String, String), SessionLocator>,
    pub(super) locators_by_pubkey: HashMap<String, HashSet<(String, String, String)>>,

    // 10. session_signers (PK: pubkey -> signer_salt)
    pub(super) session_signers: HashMap<String, String>,

    // 11. handle_leases (PK: handle, UNIQUE pubkey)
    pub(super) handle_leases: HashMap<String, HandleLeaseRow>,
    pub(super) handle_by_pubkey: HashMap<String, String>,

    // 12. inbox (PK: (event_id, target_pubkey))
    pub(super) inbox: HashMap<(String, String), InboxEntry>,
    pub(super) inbox_by_target: HashMap<String, HashSet<String>>,

    // 13. event_claims (PK: (event_id, claim_key))
    pub(super) event_claims: HashMap<(String, String), EventClaimRow>,

    // 14. workspace_roots (PK: channel_h)
    pub(super) workspace_roots: HashMap<String, WorkspaceBinding>,

    // 15. channel_resolution_intents (PK: (parent, name))
    pub(super) channel_resolution_intents: HashMap<(String, String), ChannelResolutionIntentRow>,

    // 16. channel_readiness_attempts (PK: id)
    pub(super) next_readiness_attempt_id: i64,
    pub(super) channel_readiness_attempts: BTreeMap<i64, ChannelReadinessAttempt>,

    // 17. native_turn_attempts (PK: id)
    pub(super) next_native_turn_attempt_id: i64,
    pub(super) native_turn_attempts: BTreeMap<i64, NativeTurnAttempt>,

    // Test-only fault injection hooks (replaces SQLite PRAGMA/TRIGGER test faults).
    #[cfg(test)]
    pub(super) fault_read_only: bool,
    #[cfg(test)]
    pub(super) fault_hide_event_claims: bool,
    #[cfg(test)]
    pub(super) fault_fail_event_claim_writes: HashSet<String>,
    #[cfg(test)]
    pub(super) fault_fail_join_route_channel: Option<String>,
}

impl MemoryState {
    pub(super) fn new() -> Self {
        Self {
            next_arrival_seq: 1,
            next_readiness_attempt_id: 1,
            next_native_turn_attempt_id: 1,
            ..Self::default()
        }
    }

    pub(super) fn insert_session_channel(&mut self, row: SessionChannelRow) {
        self.channels_by_pubkey
            .entry(row.pubkey.clone())
            .or_default()
            .insert(row.channel_h.clone());
        self.session_channels
            .insert((row.pubkey.clone(), row.channel_h.clone()), row);
    }

    pub(super) fn remove_session_channel(
        &mut self,
        pubkey: &str,
        channel_h: &str,
    ) -> Option<SessionChannelRow> {
        if let Some(channels) = self.channels_by_pubkey.get_mut(pubkey) {
            channels.remove(channel_h);
            if channels.is_empty() {
                self.channels_by_pubkey.remove(pubkey);
            }
        }
        self.session_channels
            .remove(&(pubkey.to_string(), channel_h.to_string()))
    }

    pub(super) fn remove_all_session_channels_for_pubkey(&mut self, pubkey: &str) {
        if let Some(channels) = self.channels_by_pubkey.remove(pubkey) {
            for channel_h in channels {
                self.session_channels
                    .remove(&(pubkey.to_string(), channel_h));
            }
        }
    }

    pub(super) fn insert_locator(&mut self, locator: SessionLocator) {
        let key = (
            locator.harness.clone(),
            locator.locator_kind.clone(),
            locator.locator_value.clone(),
        );
        if let Some(prev) = self.session_locators.insert(key.clone(), locator.clone()) {
            if prev.pubkey != locator.pubkey {
                if let Some(set) = self.locators_by_pubkey.get_mut(&prev.pubkey) {
                    set.remove(&key);
                    if set.is_empty() {
                        self.locators_by_pubkey.remove(&prev.pubkey);
                    }
                }
            }
        }
        self.locators_by_pubkey
            .entry(locator.pubkey)
            .or_default()
            .insert(key);
    }

    pub(super) fn remove_locator(
        &mut self,
        harness: &str,
        locator_kind: &str,
        locator_value: &str,
    ) -> Option<SessionLocator> {
        let key = (
            harness.to_string(),
            locator_kind.to_string(),
            locator_value.to_string(),
        );
        let removed = self.session_locators.remove(&key)?;
        if let Some(set) = self.locators_by_pubkey.get_mut(&removed.pubkey) {
            set.remove(&key);
            if set.is_empty() {
                self.locators_by_pubkey.remove(&removed.pubkey);
            }
        }
        Some(removed)
    }

    pub(super) fn remove_all_locators_for_pubkey(&mut self, pubkey: &str) {
        if let Some(keys) = self.locators_by_pubkey.remove(pubkey) {
            for key in keys {
                self.session_locators.remove(&key);
            }
        }
    }

    pub(super) fn insert_handle_lease(&mut self, row: HandleLeaseRow) {
        if let Some(prev) = self.handle_leases.insert(row.handle.clone(), row.clone()) {
            if prev.pubkey != row.pubkey {
                self.handle_by_pubkey.remove(&prev.pubkey);
            }
        }
        self.handle_by_pubkey.insert(row.pubkey, row.handle);
    }

    pub(super) fn remove_handle_lease(&mut self, handle: &str) -> Option<HandleLeaseRow> {
        let removed = self.handle_leases.remove(handle)?;
        self.handle_by_pubkey.remove(&removed.pubkey);
        Some(removed)
    }

    pub(super) fn insert_inbox(&mut self, entry: InboxEntry) {
        self.inbox_by_target
            .entry(entry.target_pubkey.clone())
            .or_default()
            .insert(entry.event_id.clone());
        self.inbox
            .insert((entry.event_id.clone(), entry.target_pubkey.clone()), entry);
    }

    pub(super) fn remove_inbox(&mut self, event_id: &str, target_pubkey: &str) -> bool {
        let removed = self
            .inbox
            .remove(&(event_id.to_string(), target_pubkey.to_string()))
            .is_some();
        if removed {
            if let Some(set) = self.inbox_by_target.get_mut(target_pubkey) {
                set.remove(event_id);
                if set.is_empty() {
                    self.inbox_by_target.remove(target_pubkey);
                }
            }
        }
        removed
    }

    pub(super) fn latest_arrival_sequence(&self) -> i64 {
        self.arrival_by_seq.keys().next_back().copied().unwrap_or(0)
    }

    pub(super) fn attachment_dir_for(&self, event_id: &str) -> String {
        self.message_attachments
            .get(event_id)
            .cloned()
            .unwrap_or_default()
    }

    pub(super) fn has_active_inbox_for(&self, pubkey: &str) -> bool {
        self.inbox_by_target.get(pubkey).is_some_and(|event_ids| {
            event_ids.iter().any(|event_id| {
                self.inbox
                    .get(&(event_id.clone(), pubkey.to_string()))
                    .is_some_and(|row| {
                        matches!(row.state.as_str(), "pending" | "submitted" | "injected")
                    })
            })
        })
    }
}
