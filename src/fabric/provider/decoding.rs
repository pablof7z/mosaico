use super::Nip29Provider;
use crate::fabric::nip29::{nostr_tag, wire};
use crate::fabric::ProductDecode;
use crate::state::Store;

impl Nip29Provider {
    /// Decode one already Nostr runtime-delivered event for product presentation.
    pub fn decode_product_event(
        &self,
        event: &nostr::event::Event,
        store: &Store,
    ) -> ProductDecode {
        let decoded = crate::fabric::decode_product_event(event, store);
        if let Some(channel) = roster_snapshot_channel(event) {
            self.readiness.invalidate_channel(channel);
        }
        decoded
    }
}

fn roster_snapshot_channel(event: &nostr::event::Event) -> Option<&str> {
    match event.kind.as_u16() {
        wire::KIND_GROUP_ADMINS | wire::KIND_GROUP_MEMBERS => nostr_tag(event, "d"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nostr::event::Tag;
    use nostr::event::{EventBuilder, FinalizeEvent, Kind};
    use nostr::key::Keys;

    fn event(kind: u16, tags: Vec<Tag>) -> nostr::event::Event {
        EventBuilder::new(Kind::from(kind), "")
            .tags(tags)
            .finalize(&Keys::generate())
            .unwrap()
    }

    fn tag(parts: &[&str]) -> Tag {
        Tag::parse(parts.iter().copied()).unwrap()
    }

    #[test]
    fn roster_snapshots_identify_readiness_invalidation_channel() {
        let admins = event(wire::KIND_GROUP_ADMINS, vec![tag(&["d", "chan"])]);
        let members = event(wire::KIND_GROUP_MEMBERS, vec![tag(&["d", "chan"])]);
        let metadata = event(wire::KIND_GROUP_METADATA, vec![tag(&["d", "chan"])]);
        let chat = event(wire::KIND_CHAT, vec![tag(&["h", "chan"])]);

        assert_eq!(roster_snapshot_channel(&admins), Some("chan"));
        assert_eq!(roster_snapshot_channel(&members), Some("chan"));
        assert_eq!(roster_snapshot_channel(&metadata), None);
        assert_eq!(roster_snapshot_channel(&chat), None);
    }
}
