//! Pure NIP-29 protocol codec, view, and group state machines.
//!
//! This layer owns Nostr/NIP-29 wire encoding, decoded in-memory views, and
//! readiness/orchestration codecs without touching local SQLite persistence or
//! live relay transport (`fabric_provider` owns stateful relay I/O).

pub(crate) mod group_management;
pub mod nip29;
