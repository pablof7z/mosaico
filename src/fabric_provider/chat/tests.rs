use super::*;
use crate::domain::AgentRef;
use crate::state::Store;
use std::sync::{Arc, Mutex};

async fn offline_provider() -> Nip29Provider {
    let runtime =
        Arc::new(crate::nostr_runtime::NostrRuntime::new("wss://relay.example.com").unwrap());
    let view = Arc::new(crate::fabric::nip29::view::Nip29ViewStore::default());
    let store = Arc::new(Mutex::new(Store::open_memory().unwrap()));
    Nip29Provider::new(
        runtime,
        view,
        store,
        Keys::generate().public_key(),
        None,
        Vec::new(),
    )
}

fn chat() -> ChatMessage {
    ChatMessage::plain(
        AgentRef::new("pk", "agent"),
        "chan",
        "root cause was a retry storm",
        Vec::new(),
        Vec::new(),
    )
}

fn reply_chat(reply_to: &str) -> ChatMessage {
    ChatMessage {
        payload: crate::domain::ChatPayload::Plain {
            body: "root cause was a retry storm".into(),
            reply_to: Some(reply_to.to_string()),
        },
        ..chat()
    }
}

fn addressed_reply_chat(recipient: &str, reply_to: &str) -> ChatMessage {
    ChatMessage {
        mentioned_pubkeys: vec![recipient.to_string()],
        ..reply_chat(reply_to)
    }
}

/// The draft is inspected unsigned because that is all Mosaico ever holds: Nostr runtime
/// signs inside its own publish door and hands back an id, never an event.
fn draft_tags(builder: nostr::event::EventBuilder) -> Vec<Vec<String>> {
    use nostr::event::FinalizeUnsignedEvent;
    builder
        .finalize_unsigned(Keys::generate().public_key())
        .tags
        .iter()
        .map(|tag| tag.as_slice().to_vec())
        .collect()
}

fn has_tag(tags: &[Vec<String>], name: &str, value: &str) -> bool {
    tags.iter().any(|t| {
        t.first().map(String::as_str) == Some(name) && t.get(1).map(String::as_str) == Some(value)
    })
}

#[tokio::test]
async fn reply_threading_appends_e_tag() {
    let provider = offline_provider().await;
    let reply_to = "a".repeat(64);
    let tags = draft_tags(provider.chat_draft(&reply_chat(&reply_to)).unwrap());

    assert!(
        has_tag(&tags, "e", &reply_to),
        "reply must thread via an e tag: {tags:?}"
    );
}

#[tokio::test]
async fn reply_threading_keeps_addressing_p_tag() {
    let provider = offline_provider().await;
    let reply_to = "c".repeat(64);
    let requester = "a".repeat(64);
    let tags = draft_tags(
        provider
            .chat_draft(&addressed_reply_chat(&requester, &reply_to))
            .unwrap(),
    );

    assert!(has_tag(&tags, "e", &reply_to), "{tags:?}");
    assert!(has_tag(&tags, "p", &requester), "{tags:?}");
}

#[tokio::test]
async fn no_reply_leaves_no_e_tag() {
    let provider = offline_provider().await;
    let tags = draft_tags(provider.chat_draft(&chat()).unwrap());

    assert!(
        !tags
            .iter()
            .any(|t| t.first().map(String::as_str) == Some("e")),
        "a non-reply chat must carry no e tag: {tags:?}"
    );
}

/// The context row belongs to the provider finalization boundary, which appends
/// it before signing. A chat draft
/// that wrote an `h` would therefore never publish at all.
#[tokio::test]
async fn a_chat_draft_never_writes_its_own_group_context_row() {
    let provider = offline_provider().await;
    for msg in [chat(), reply_chat(&"d".repeat(64))] {
        let tags = draft_tags(provider.chat_draft(&msg).unwrap());
        assert!(
            !tags
                .iter()
                .any(|t| t.first().map(String::as_str) == Some("h")),
            "{tags:?}"
        );
    }
}

/// Publishing writes nothing to the local store. A message becomes visible
/// only after Nostr runtime delivers the observed row through the group subscription.
#[tokio::test]
async fn publishing_a_chat_seeds_no_local_row() {
    use nostr::prelude::{EventBuilder, FinalizeEvent, Kind, Tag};
    use std::collections::BTreeSet;

    let provider = offline_provider().await;
    let relay_keys = Keys::generate();
    let keys = Keys::generate();
    let author = keys.public_key().to_hex();
    provider
        .view
        .replace_group_scope(BTreeSet::from(["chan".into()]), BTreeSet::new());
    provider.view.replace(vec![
        EventBuilder::new(Kind::Custom(39_000), "")
            .tags([Tag::custom("d", ["chan"]), Tag::custom("name", ["chan"])])
            .finalize(&relay_keys)
            .unwrap(),
        EventBuilder::new(Kind::Custom(39_001), "")
            .tags([
                Tag::custom("d", ["chan"]),
                Tag::custom("p", [author.as_str(), "admin"]),
            ])
            .finalize(&relay_keys)
            .unwrap(),
        EventBuilder::new(Kind::Custom(39_002), "")
            .tags([
                Tag::custom("d", ["chan"]),
                Tag::custom("p", [author.as_str()]),
            ])
            .finalize(&relay_keys)
            .unwrap(),
    ]);
    let error = provider
        .publish_chat_checked(&chat(), &keys)
        .await
        .expect_err("offline relay cannot confirm acceptance");

    provider.with_store(|store| {
        assert!(store.recent_chat_messages(0, 10).unwrap().is_empty());
    });
    assert!(error.to_string().contains("configured relay is absent"));
}

/// An incomplete acquisition cannot prove that an unlisted signer is absent,
/// but a current roster row is still positive evidence that this signer is a
/// member. Publishing must not start a second readiness/readback loop merely
/// because another acquisition branch is still settling.
#[tokio::test]
async fn a_current_member_can_publish_from_the_retained_group_level() {
    use nostr::prelude::{EventBuilder, FinalizeEvent, Kind, Tag};
    use std::collections::BTreeSet;

    let provider = offline_provider().await;
    let relay_keys = Keys::generate();
    let keys = Keys::generate();
    let author = keys.public_key().to_hex();
    provider
        .view
        .replace_group_scope(BTreeSet::from(["chan".into()]), BTreeSet::new());
    provider.view.replace(vec![
        EventBuilder::new(Kind::Custom(39_000), "")
            .tags([Tag::custom("d", ["chan"]), Tag::custom("name", ["chan"])])
            .finalize(&relay_keys)
            .unwrap(),
        EventBuilder::new(Kind::Custom(39_002), "")
            .tags([
                Tag::custom("d", ["chan"]),
                Tag::custom("p", [author.as_str()]),
            ])
            .finalize(&relay_keys)
            .unwrap(),
    ]);

    let error = provider
        .publish_chat_checked(&chat(), &keys)
        .await
        .expect_err("offline relay cannot confirm acceptance");
    assert!(error.to_string().contains("configured relay is absent"));
}
