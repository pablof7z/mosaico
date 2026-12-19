//! Local SQLite message attachment directories and arrival-sequence cursors.
//!
//! Message identity, content, ordering, and `p`-tag recipients belong to `Nip29View`.

use super::*;

mod attachments;

impl Store {
    pub fn with_local_attachment(&self, mut message: Message) -> Result<Message> {
        message.attachment_dir = self.message_attachment_dir(&message.message_id)?;
        Ok(message)
    }

    pub fn with_local_attachments(&self, messages: Vec<Message>) -> Result<Vec<Message>> {
        messages
            .into_iter()
            .map(|message| self.with_local_attachment(message))
            .collect()
    }

    pub(crate) fn latest_message_arrival_sequence(&self) -> Result<u64> {
        self.latest_event_arrival_sequence()
    }

    pub(crate) fn message_arrival_sequence(&self, message_id: &str) -> Result<Option<u64>> {
        self.event_arrival_sequence(message_id)
    }
}
