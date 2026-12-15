use super::{Channel, Store};
use crate::state::Result;
use std::collections::BTreeSet;

impl Store {
    /// Whether this daemon has local intent to manage `channel_h` through a
    /// workspace root binding or a child name-resolution intent. The relay's
    /// group records determine the roster and administrator authority.
    pub fn is_managed_channel(&self, channel_h: &str) -> Result<bool> {
        let managed: i64 = self.conn.query_row(
            "SELECT EXISTS(
                 SELECT 1 FROM workspace_roots WHERE channel_h=?1
                 UNION ALL
                 SELECT 1 FROM channel_resolution_intents WHERE channel_h=?1
             )",
            [channel_h],
            |row| row.get(0),
        )?;
        Ok(managed != 0)
    }

    /// Nostr runtime-observed groups tracked by a local root binding or
    /// child-resolution intent. Pending intents without Nostr runtime metadata are
    /// excluded: configuration reconciliation must never fabricate a group
    /// merely because creation was once attempted.
    pub fn list_managed_channels(&self) -> Result<Vec<Channel>> {
        let mut statement = self.conn.prepare(
            "SELECT channel_h FROM workspace_roots
             UNION
             SELECT channel_h FROM channel_resolution_intents",
        )?;
        let managed = statement
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<BTreeSet<_>>>()?;
        Ok(self
            .view()
            .groups()
            .list_channels()
            .into_iter()
            .filter(|channel| managed.contains(&channel.channel_h))
            .collect())
    }
}
