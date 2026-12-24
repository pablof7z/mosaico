//! `workspace_roots` — local filesystem map (channel id -> abs path on THIS
//! machine). This is the persistence input consumed by the daemon-owned
//! workspace resolver; callers do not select or combine path stores directly.

use super::persist::ops::PersistOp;
use super::*;

/// Local filesystem binding for a channel's workspace on this machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceBinding {
    pub channel_h: String,
    pub abs_path: String,
    pub updated_at: u64,
}

impl Store {
    /// Record (or update) the absolute on-disk workspace path for a channel.
    pub fn upsert_workspace(&self, channel_h: &str, abs_path: &str, updated_at: u64) -> Result<()> {
        self.write_mem(|mem, ops| {
            let row = WorkspaceBinding {
                channel_h: channel_h.to_string(),
                abs_path: abs_path.to_string(),
                updated_at,
            };
            mem.workspace_roots
                .insert(channel_h.to_string(), row.clone());
            ops.push(PersistOp::UpsertWorkspaceRoot(row));
            Ok(())
        })
    }

    /// The absolute workspace path for a channel on this machine, if known.
    pub fn workspace_path(&self, channel_h: &str) -> Result<Option<String>> {
        Ok(self.read_mem(|mem| {
            mem.workspace_roots
                .get(channel_h)
                .map(|row| row.abs_path.clone())
        }))
    }

    /// The local filesystem workspace binding row for a channel on this machine.
    pub fn workspace_binding(&self, channel_h: &str) -> Result<Option<WorkspaceBinding>> {
        Ok(self.read_mem(|mem| mem.workspace_roots.get(channel_h).cloned()))
    }

    /// All locally known channel ids with on-disk workspace bindings.
    pub fn list_workspace_bindings(&self) -> Result<Vec<WorkspaceBinding>> {
        Ok(self.read_mem(|mem| {
            let mut rows: Vec<WorkspaceBinding> = mem.workspace_roots.values().cloned().collect();
            rows.sort_by(|a, b| a.channel_h.cmp(&b.channel_h));
            rows
        }))
    }
}
