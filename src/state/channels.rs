//! Local channel resolution intents and cleanup.
//!
//! Relay-owned channel metadata lives in `Nip29View`, never in `Store`.

use super::memory::ChannelResolutionIntentRow;
use super::persist::ops::PersistOp;
use super::*;

impl Store {
    /// A local reservation for a channel name whose relay-authored kind:39000 has
    /// not reached the current NIP-29 view yet. This is not channel truth; it prevents two immediate
    /// session-start hooks for the same `(parent, name)` from minting two ids while
    /// daemon-side readiness is still in flight.
    pub fn channel_resolution_intent(&self, parent: &str, name: &str) -> Result<Option<String>> {
        Ok(self.read_mem(|mem| {
            mem.channel_resolution_intents
                .get(&(parent.to_string(), name.to_string()))
                .map(|row| row.channel_h.clone())
        }))
    }

    /// Immediate parent retained while a named channel's relay metadata is
    /// still pending. This is a readiness hint, not channel truth.
    pub fn channel_resolution_parent(&self, channel_h: &str) -> Result<Option<String>> {
        Ok(self.read_mem(|mem| {
            mem.channel_resolution_intents
                .values()
                .filter(|row| row.channel_h == channel_h)
                .max_by_key(|row| row.created_at)
                .map(|row| row.parent.clone())
        }))
    }

    pub fn reserve_channel_resolution_intent(
        &self,
        parent: &str,
        name: &str,
        proposed_channel_h: &str,
        now: u64,
    ) -> Result<String> {
        self.write_mem(|mem, ops| {
            let key = (parent.to_string(), name.to_string());
            if let Some(existing) = mem.channel_resolution_intents.get(&key) {
                return Ok(existing.channel_h.clone());
            }
            let row = ChannelResolutionIntentRow {
                parent: parent.to_string(),
                name: name.to_string(),
                channel_h: proposed_channel_h.to_string(),
                created_at: now,
            };
            mem.channel_resolution_intents.insert(key, row.clone());
            ops.push(PersistOp::UpsertChannelResolutionIntent(row));
            Ok(proposed_channel_h.to_string())
        })
    }

    /// Drop host-local bindings for a channel after a confirmed kind:9008 delete.
    /// Nostr runtime owns the relay-derived group state and is not mutated here.
    pub fn purge_deleted_channel(&self, channel_h: &str) -> Result<()> {
        self.write_mem(|mem, ops| {
            let affected_pubkeys: Vec<String> = mem
                .session_channels
                .keys()
                .filter(|(_, ch)| ch == channel_h)
                .map(|(pk, _)| pk.clone())
                .collect();
            for pk in affected_pubkeys {
                mem.remove_session_channel(&pk, channel_h);
            }
            ops.push(PersistOp::DeleteSessionChannelsForChannel(
                channel_h.to_string(),
            ));

            mem.session_standing.retain(|(_, ch), _| ch != channel_h);
            ops.push(PersistOp::DeleteSessionStandingForChannel(
                channel_h.to_string(),
            ));

            mem.channel_resolution_intents
                .retain(|_, row| row.channel_h != channel_h);
            ops.push(PersistOp::DeleteChannelResolutionIntentsForChannel(
                channel_h.to_string(),
            ));

            mem.workspace_roots.remove(channel_h);
            ops.push(PersistOp::DeleteWorkspaceRoot(channel_h.to_string()));
            Ok(())
        })
    }
}

#[path = "channels/ownership.rs"]
mod ownership;

#[cfg(test)]
mod tests;
