//! Local SQLite channel resolution intents and cleanup.
//!
//! Relay-owned channel metadata lives in `Nip29View`, never in `Store`.

use super::*;

impl Store {
    /// A local reservation for a channel name whose relay-authored kind:39000 has
    /// not reached the current NIP-29 view yet. This is not channel truth; it prevents two immediate
    /// session-start hooks for the same `(parent, name)` from minting two ids while
    /// daemon-side readiness is still in flight.
    pub fn channel_resolution_intent(&self, parent: &str, name: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row(
                "SELECT channel_h FROM channel_resolution_intents
                 WHERE parent=?1 AND name=?2",
                params![parent, name],
                |r| r.get::<_, String>(0),
            )
            .optional()?)
    }

    /// Immediate parent retained while a named channel's relay metadata is
    /// still pending. This is a readiness hint, not channel truth.
    pub fn channel_resolution_parent(&self, channel_h: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row(
                "SELECT parent FROM channel_resolution_intents
                 WHERE channel_h=?1 ORDER BY created_at DESC LIMIT 1",
                [channel_h],
                |row| row.get::<_, String>(0),
            )
            .optional()?)
    }

    pub fn reserve_channel_resolution_intent(
        &self,
        parent: &str,
        name: &str,
        proposed_channel_h: &str,
        now: u64,
    ) -> Result<String> {
        self.conn.execute(
            "INSERT OR IGNORE INTO channel_resolution_intents
                 (parent, name, channel_h, created_at)
             VALUES (?1, ?2, ?3, ?4)",
            params![parent, name, proposed_channel_h, now],
        )?;
        self.channel_resolution_intent(parent, name)?
            .ok_or_else(|| anyhow::anyhow!("failed to reserve channel resolution intent"))
    }

    /// Drop host-local bindings for a channel after a confirmed kind:9008 delete.
    /// Nostr runtime owns the relay-derived group state and is not mutated here.
    pub fn purge_deleted_channel(&self, channel_h: &str) -> Result<()> {
        let transaction = rusqlite::Transaction::new_unchecked(
            &self.conn,
            rusqlite::TransactionBehavior::Immediate,
        )?;
        transaction.execute(
            "DELETE FROM session_channels WHERE channel_h=?1",
            params![channel_h],
        )?;
        transaction.execute(
            "DELETE FROM session_standing WHERE channel_h=?1",
            params![channel_h],
        )?;
        transaction.execute(
            "DELETE FROM channel_resolution_intents WHERE channel_h=?1",
            params![channel_h],
        )?;
        // Workspace filesystem bindings are local-only and must not linger after
        // a root is hard-deleted (kind:9008).
        transaction.execute(
            "DELETE FROM workspace_roots WHERE channel_h=?1",
            params![channel_h],
        )?;
        transaction.commit()?;
        Ok(())
    }
}

#[path = "channels/ownership.rs"]
mod ownership;

#[cfg(test)]
mod tests;
