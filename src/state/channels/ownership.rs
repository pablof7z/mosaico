use super::Store;
use crate::state::Result;
use std::collections::BTreeSet;

impl Store {
    /// Whether this daemon has local intent to manage `channel_h` through a
    /// workspace root binding or a child name-resolution intent. The relay's
    /// group records determine the roster and administrator authority.
    pub fn is_managed_channel(&self, channel_h: &str) -> Result<bool> {
        Ok(self.read_mem(|mem| {
            mem.workspace_roots.contains_key(channel_h)
                || mem
                    .channel_resolution_intents
                    .values()
                    .any(|row| row.channel_h == channel_h)
        }))
    }

    /// All channel ids tracked by a local root binding or child-resolution intent.
    pub fn managed_channel_ids(&self) -> Result<BTreeSet<String>> {
        Ok(self.read_mem(|mem| {
            let mut managed = BTreeSet::new();
            for ch in mem.workspace_roots.keys() {
                managed.insert(ch.clone());
            }
            for row in mem.channel_resolution_intents.values() {
                managed.insert(row.channel_h.clone());
            }
            managed
        }))
    }
}
