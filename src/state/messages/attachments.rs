use super::persist::ops::PersistOp;
use super::*;
use std::path::Path;

impl Store {
    /// Keep the first successfully materialized local directory for an event.
    /// This is intentionally independent of whether Nostr runtime currently observes it.
    pub fn set_message_attachment_dir(&self, event_id: &str, directory: &Path) -> Result<bool> {
        let directory = directory
            .to_str()
            .context("attachment directory path is not valid UTF-8")?;
        anyhow::ensure!(
            !directory.is_empty(),
            "attachment directory cannot be empty"
        );
        self.write_mem(|mem, ops| {
            if mem.message_attachments.contains_key(event_id) {
                return Ok(false);
            }
            mem.message_attachments
                .insert(event_id.to_string(), directory.to_string());
            ops.push(PersistOp::InsertMessageAttachment {
                event_id: event_id.to_string(),
                directory: directory.to_string(),
            });
            Ok(true)
        })
    }

    pub(crate) fn message_attachment_dir(&self, event_id: &str) -> Result<String> {
        Ok(self.read_mem(|mem| mem.attachment_dir_for(event_id)))
    }
}
