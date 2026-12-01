//! Pure NIP-29 protocol codec, view, and group state machines.
//!
//! This layer owns Nostr/NIP-29 wire encoding, decoded in-memory views, and
//! readiness/orchestration codecs without touching local SQLite persistence or
//! live relay transport (`fabric_provider` owns stateful relay I/O).

pub(crate) mod group_management;
pub mod nip29;

/// Encode/decode between `DomainEvent` and Nostr events.
///
/// The return type is `nostr::event::EventBuilder`, so this boundary is explicitly
/// Nostr-specific even when a concrete codec maps NIP-29 group semantics.
pub trait NostrEventCodec {
    fn encode(&self, ev: &crate::domain::DomainEvent)
        -> anyhow::Result<nostr::event::EventBuilder>;
    fn decode(&self, event: &nostr::event::Event) -> Option<crate::domain::DomainEvent>;
}
