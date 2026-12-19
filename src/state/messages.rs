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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fabric::nip29::view::{Nip29ViewStore, TestRelayDelivery};

    #[test]
    fn attachment_can_arrive_before_relay_observes_the_message() {
        let store = Store::open_memory().unwrap();
        let view_store = Nip29ViewStore::default();
        assert!(store
            .set_message_attachment_dir(
                "event-files",
                std::path::Path::new("/tmp/mosaico-files/abcdef"),
            )
            .unwrap());
        assert!(view_store.current().get_message("event-files").is_none());
        assert!(!store
            .set_message_attachment_dir(
                "event-files",
                std::path::Path::new("/tmp/mosaico-files/replacement"),
            )
            .unwrap());

        view_store.install_test_relay_delivery(TestRelayDelivery::new().events([RelayEvent {
            id: "event-files".to_string(),
            kind: crate::fabric::nip29::wire::KIND_CHAT as u32,
            pubkey: "author".to_string(),
            created_at: 10,
            channel_h: "chan".to_string(),
            d_tag: String::new(),
            content: "hello".to_string(),
            tags_json: "[]".to_string(),
        }]));
        let observed = view_store.current().get_message("event-files").unwrap();
        let hydrated = store.with_local_attachment(observed).unwrap();
        assert_eq!(hydrated.attachment_dir, "/tmp/mosaico-files/abcdef");
    }
}
