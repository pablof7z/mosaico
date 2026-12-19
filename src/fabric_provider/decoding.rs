use super::Nip29Provider;
use crate::domain::DomainEvent;
use crate::fabric::nip29::view::Nip29View;
use crate::fabric::nip29::wire::Nip29WireCodec;
use crate::fabric::nip29::{nostr_tag, wire};

#[derive(Default)]
pub struct ProductDecode {
    /// The decoded domain event to forward onto the tail channel, if any.
    /// Emitted for every successfully decoded event, including is_self. For
    /// chat this is the enriched event (sender slug resolved from the store),
    /// so tail consumers never see an empty slug.
    pub tail: Option<DomainEvent>,
}

/// Decode one Nostr runtime-delivered event for product side effects.
///
/// Relay-derived state remains in Nostr runtime's delivered view. This function may read
/// that view to enrich a display value, but it never persists a second copy.
pub(crate) fn decode_product_event(event: &nostr::event::Event, view: &Nip29View) -> ProductDecode {
    // Group records are projected from the complete NIP-29 view, not decoded
    // into product events here.
    if matches!(event.kind.as_u16(), 39000..=39002) {
        return ProductDecode::default();
    }

    let codec = Nip29WireCodec;
    let Some(de) = codec.decode_event(event) else {
        return ProductDecode::default();
    };

    let mut decoded = ProductDecode {
        tail: Some(de.clone()),
    };

    match de {
        DomainEvent::Profile(_) | DomainEvent::Status(_) => {}

        DomainEvent::ChatMessage(ref chat) => {
            let sender_pk = event.pubkey.to_hex();
            if let Some(slug) = view
                .resolve_slug_for_pubkey(&sender_pk)
                .filter(|slug| !slug.is_empty())
            {
                decoded.tail = Some(DomainEvent::ChatMessage(crate::domain::ChatMessage {
                    from: crate::domain::AgentRef::new(sender_pk, slug),
                    ..chat.clone()
                }));
            }
        }

        // Reactions (kind:7) are passive awareness read from the Nostr runtime reaction
        // projection, so they never enter direct-mention routing,
        // wake an idle agent, or inject mid-turn. No tail (nothing live-delivers).
        DomainEvent::Reaction(_) => {
            decoded.tail = None;
        }
    }

    decoded
}

impl Nip29Provider {
    /// Decode one already Nostr runtime-delivered event for product presentation.
    pub fn decode_product_event(&self, event: &nostr::event::Event) -> ProductDecode {
        let decoded = decode_product_event(event, &self.view.current());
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
    use crate::fabric::nip29::view::{TestGroup, TestGroupDelivery};
    use crate::state::{RegisterSession, Store};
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

    fn build_event(keys: &Keys, kind_n: u16, content: &str, tags: Vec<Tag>) -> nostr::event::Event {
        EventBuilder::new(Kind::from(kind_n), content)
            .tags(tags)
            .finalize(keys)
            .unwrap()
    }

    fn relay_event(event: &nostr::event::Event) -> crate::state::RelayEvent {
        crate::state::RelayEvent {
            id: event.id.to_hex(),
            kind: event.kind.as_u16() as u32,
            pubkey: event.pubkey.to_hex(),
            created_at: event.created_at.as_secs(),
            channel_h: crate::fabric::nip29::nostr_tag(event, "h")
                .unwrap_or_default()
                .into(),
            d_tag: crate::fabric::nip29::nostr_tag(event, "d")
                .unwrap_or_default()
                .into(),
            content: event.content.clone(),
            tags_json: serde_json::to_string(
                &event
                    .tags
                    .iter()
                    .map(|tag| tag.as_slice().to_vec())
                    .collect::<Vec<_>>(),
            )
            .unwrap(),
        }
    }

    fn register(store: &Store, pubkey: &str, channel_h: &str, agent_slug: &str) {
        store
            .reserve_hook_session_for_test(&RegisterSession {
                pubkey: pubkey.into(),
                observed_harness: "claude-code".into(),
                agent_slug: agent_slug.into(),
                launch_channel_h: channel_h.into(),
                work_root: channel_h.into(),
                child_pid: None,
                now: 1,
            })
            .unwrap();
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

    #[test]
    fn chat_decode_reads_observed_recipients_without_executing_delivery() {
        let store = Store::open_memory().unwrap();
        let view_store = crate::fabric::nip29::view::Nip29ViewStore::default();
        let sender_keys = Keys::generate();
        let receiver_keys = Keys::generate();
        let sender_pk = sender_keys.public_key().to_hex();
        let receiver_pk = receiver_keys.public_key().to_hex();

        register(&store, &sender_pk, "mychannel", "sender-ext");
        register(&store, &receiver_pk, "mychannel", "receiver-ext");
        view_store.install_test_group_delivery(TestGroupDelivery::new([TestGroup::new(
            "mychannel",
        )
        .admins(Vec::new())
        .members(vec![sender_pk.clone(), receiver_pk.clone()])]));

        // Ambient message (no p-tag): observed by Nostr runtime, inbox stays empty.
        let ambient = build_event(
            &sender_keys,
            9,
            "heads up: I pushed the parser fix",
            vec![tag(&["h", "mychannel"])],
        );
        view_store.install_test_relay_delivery(
            crate::fabric::nip29::view::TestRelayDelivery::new().events([relay_event(&ambient)]),
        );
        decode_product_event(&ambient, &view_store.current());
        assert!(store
            .peek_pending_for_pubkey(&receiver_pk)
            .unwrap()
            .is_empty());
        assert!(view_store
            .current()
            .events()
            .iter()
            .any(|e| e.id == ambient.id.to_hex()));

        // Mention execution belongs to the daemon ownership router. The
        // transport projection preserves the explicit recipient for reads and
        // search without parking an executable inbox row.
        let mention = build_event(
            &sender_keys,
            9,
            "hey receiver, LGTM",
            vec![tag(&["h", "mychannel"]), tag(&["p", &receiver_pk])],
        );
        view_store.install_test_relay_delivery(
            crate::fabric::nip29::view::TestRelayDelivery::new()
                .events([relay_event(&ambient), relay_event(&mention)]),
        );
        decode_product_event(&mention, &view_store.current());
        let receiver_rows = store.peek_pending_for_pubkey(&receiver_pk).unwrap();
        assert!(receiver_rows.is_empty());
        assert_eq!(
            view_store
                .current()
                .message_recipients(&mention.id.to_hex())[0]
                .recipient_pubkey,
            receiver_pk
        );
        assert!(
            store
                .peek_pending_for_pubkey(&sender_pk)
                .unwrap()
                .is_empty(),
            "sender session should not receive its own chat line"
        );
    }

    #[test]
    fn reaction_decodes_to_passive_projection_only_and_never_wakes() {
        let view_store = crate::fabric::nip29::view::Nip29ViewStore::default();
        let author_keys = Keys::generate();
        let reactor_keys = Keys::generate();
        let author_pk = author_keys.public_key().to_hex();

        // Seed a message authored by `author` so the reaction join resolves.
        let chat = build_event(&author_keys, 9, "pushed the fix", vec![tag(&["h", "c"])]);
        let target_id = chat.id.to_hex();
        let reaction = build_event(
            &reactor_keys,
            7,
            "👍",
            vec![tag(&["e", &target_id]), tag(&["h", "c"])],
        );
        view_store.install_test_relay_delivery(
            crate::fabric::nip29::view::TestRelayDelivery::new()
                .events([relay_event(&chat), relay_event(&reaction)]),
        );
        let outcome = decode_product_event(&reaction, &view_store.current());

        // Passive: no tail, no wake, no inbox row, no recipient edge.
        assert!(outcome.tail.is_none(), "reaction emits no tail");
        assert!(
            view_store
                .current()
                .message_recipients(&target_id)
                .is_empty(),
            "reaction writes no recipient edge (no inject path)"
        );

        // Exactly one reaction row, joined to the target body.
        let rows = view_store
            .current()
            .reactions_on_authored_after(&author_pk, 0, 10);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].emoji, "👍");
        assert_eq!(rows[0].target_body, "pushed the fix");

        // Decoding the same observed row again does not create product state.
        decode_product_event(&reaction, &view_store.current());
        let rows = view_store
            .current()
            .reactions_on_authored_after(&author_pk, 0, 10);
        assert_eq!(rows.len(), 1, "replayed reaction stays a single row");
    }
}
