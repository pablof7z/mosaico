//! Publishing a kind:9 chat message into a NIP-29 group.
//!
//! **Nothing here writes to the local store.** Mosaico used to seed the chat
//! it had just signed before relay delivery. The product consumes the event only
//! when the active read demand receives it, on the same path as a peer message.

use super::Nip29Provider;
use crate::domain::{ChatMessage, DomainEvent};
use crate::fabric::NostrEventCodec;
use anyhow::Result;
use nostr::event::EventId;
use nostr::key::Keys;

#[cfg(test)]
mod tests;

#[derive(Debug)]
pub(crate) struct PublishedChat {
    pub event_id: String,
}

impl Nip29Provider {
    /// Compose a kind:9 chat draft. `ChatPayload` owns any `e`, question, or
    /// answer tags — reusing the wire encoder rather than hand-building a
    /// parallel event.
    ///
    /// The draft carries no `h` row: the group context belongs to Nostr runtime's group
    /// door, which appends it before the bytes are signed and refuses a draft
    /// that supplies its own.
    pub(crate) fn chat_draft(&self, chat: &ChatMessage) -> Result<nostr::event::EventBuilder> {
        self.wire.encode(&DomainEvent::ChatMessage(chat.clone()))
    }

    pub(crate) async fn publish_chat_checked(
        &self,
        chat: &ChatMessage,
        keys: &Keys,
    ) -> Result<PublishedChat> {
        let channel = chat.channel.as_str();
        if channel.is_empty() {
            anyhow::bail!("a chat message must name the group it is published into");
        }
        let signer = keys.public_key().to_hex();
        self.verify_publish_scope(channel, &signer, true).await?;
        let created_at = crate::util::now_secs();
        let builder = self
            .chat_draft(chat)?
            .custom_created_at(nostr::types::Timestamp::from(created_at));
        let event_id: EventId = self.publish_group(channel, builder, keys).await?;
        Ok(PublishedChat {
            event_id: event_id.to_hex(),
        })
    }
}
