use super::*;
use crate::state::RegisterSession;
use nostr::nips::nip19::ToBech32;

const WRITER_PUBKEY: &str = "31d4c4950a12b978cee21f84f4f5703e700b2d77a18648773239096675a7ab2d";

#[test]
fn fully_qualified_channels_use_leading_hash_paths() {
    assert_eq!(
        split_fully_qualified_channel("#workspace/research"),
        Some(("workspace", Some("research")))
    );
    assert_eq!(
        split_fully_qualified_channel("#workspace"),
        Some(("workspace", None))
    );
    assert_eq!(split_fully_qualified_channel("workspace.research"), None);
    assert_eq!(split_fully_qualified_channel("workspace/research"), None);
    assert_eq!(split_fully_qualified_channel("/workspace"), None);
}

fn caller_session(state: &Arc<DaemonState>, channels: &[&str]) -> crate::state::Session {
    state.install_test_group_delivery(crate::fabric::nip29::view::TestGroupDelivery::new(
        channels.iter().map(|channel| {
            crate::fabric::nip29::view::TestGroup::new(channel).metadata(channel, "", "", 1)
        }),
    ));
    state.with_store(|s| {
        s.reserve_hook_session_for_test(&RegisterSession {
            pubkey: "caller-pubkey".to_string(),
            observed_harness: "codex".to_string(),
            agent_slug: "codex".to_string(),
            launch_channel_h: channels.first().copied().unwrap_or("project1").to_string(),
            work_root: channels.first().copied().unwrap_or("project1").to_string(),
            child_pid: None,
            now: 1,
        })
        .unwrap();
        for (idx, channel) in channels.iter().enumerate().skip(1) {
            s.grant_session_route("caller-pubkey", channel, 2 + idx as u64)
                .unwrap();
        }
        s.get_session("caller-pubkey").unwrap().unwrap()
    })
}

#[tokio::test]
async fn route_channel_is_first_requested_channel_shared_with_caller() {
    let state = DaemonState::new_for_test().await;
    let caller = caller_session(&state, &["project1", "project1.bug-123"]);

    let route = first_shared_channel(
        &state,
        &caller,
        &["project2.qa".to_string(), "project1.bug-123".to_string()],
    )
    .unwrap();

    assert_eq!(route, "project1.bug-123");
}

#[tokio::test]
async fn route_channel_failure_lists_channels_the_caller_is_active_on() {
    let state = DaemonState::new_for_test().await;
    let caller = caller_session(&state, &["project1", "project1.dev"]);

    let err = first_shared_channel(&state, &caller, &["project2".to_string()])
        .unwrap_err()
        .to_string();

    assert!(err.contains("you need to specify a channel you're active on:"));
    assert!(err.contains("project1"));
    assert!(err.contains("project1.dev") || err.contains("@project1"));
}

#[test]
fn dispatch_message_body_prefixes_ack_pubkey_as_nostr_entity() {
    let body =
        dispatch_message_body("Hello! This is a quick connectivity test.", WRITER_PUBKEY).unwrap();
    let npub = PublicKey::from_hex(WRITER_PUBKEY)
        .unwrap()
        .to_bech32()
        .unwrap();

    assert_eq!(
        body,
        format!("nostr:{npub}: Hello! This is a quick connectivity test.")
    );
}

#[test]
fn dispatch_message_body_does_not_duplicate_existing_target_prefix() {
    let npub = PublicKey::from_hex(WRITER_PUBKEY)
        .unwrap()
        .to_bech32()
        .unwrap();
    let existing = format!("nostr:{npub}: already addressed");

    assert_eq!(
        dispatch_message_body(&existing, WRITER_PUBKEY).unwrap(),
        existing
    );
}

#[tokio::test]
async fn standalone_caller_uses_nsec_and_never_borrows_ambient_session() {
    let state = DaemonState::new_for_test().await;
    let _session = caller_session(&state, &["project1"]);
    let standalone_keys = Keys::generate();
    let expected_pubkey = standalone_keys.public_key().to_hex();
    let nsec = standalone_keys.secret_key().to_secret_hex();
    let params = serde_json::json!({
        "session": "caller-pubkey",
        "target": "codex",
        "workspace": "project1",
        "message": "hello",
        "nsec": nsec,
    });

    let caller = resolve_dispatch_caller(&state, &params, Some(&nsec)).unwrap();
    match caller {
        DispatchCaller::Standalone { pubkey, .. } => assert_eq!(pubkey, expected_pubkey),
        DispatchCaller::Session { .. } => {
            panic!("explicit nsec must never resolve to an ambient session")
        }
    }
}

#[tokio::test]
async fn standalone_caller_rejects_invalid_and_empty_nsec_without_leaking_secret() {
    let state = DaemonState::new_for_test().await;
    let _session = caller_session(&state, &["project1"]);
    let params = serde_json::json!({ "session": "caller-pubkey" });

    for bad in ["", "   ", "not-a-valid-secret-key"] {
        let err = match resolve_dispatch_caller(&state, &params, Some(bad)) {
            Ok(_) => panic!("expected invalid nsec {bad:?} to fail"),
            Err(err) => err.to_string(),
        };
        assert!(err.contains("invalid --nsec"), "unexpected error: {err}");
        if !bad.trim().is_empty() {
            assert!(!err.contains(bad), "error leaked raw secret: {err}");
        }
    }
}

fn install_nip29_groups(state: &Arc<DaemonState>, groups: &[(&str, &[&str])]) {
    use nostr::prelude::{EventBuilder, FinalizeEvent, Kind, Tag};
    use std::collections::BTreeSet;

    let relay_keys = Keys::generate();
    let ids = groups
        .iter()
        .map(|(channel, _)| (*channel).to_string())
        .collect::<BTreeSet<_>>();
    let mut events = Vec::new();
    for (channel, members) in groups {
        events.push(
            EventBuilder::new(Kind::Custom(39_000), "")
                .tags([
                    Tag::custom("d", [*channel]),
                    Tag::custom("name", [*channel]),
                ])
                .finalize(&relay_keys)
                .unwrap(),
        );
        let mut member_tags = vec![Tag::custom("d", [*channel])];
        for member in *members {
            member_tags.push(Tag::custom("p", [*member]));
        }
        events.push(
            EventBuilder::new(Kind::Custom(39_002), "")
                .tags(member_tags)
                .finalize(&relay_keys)
                .unwrap(),
        );
    }
    let view = state.nip29_view();
    view.replace_group_scope(ids, BTreeSet::new());
    view.replace(events);
}

#[tokio::test]
async fn first_authorized_channel_selects_first_member_channel_and_fails_closed() {
    let state = DaemonState::new_for_test().await;
    let signer = Keys::generate().public_key().to_hex();
    let outsider = Keys::generate().public_key().to_hex();
    install_nip29_groups(
        &state,
        &[
            ("project2.qa", &[]),
            ("project1.bug-123", &[signer.as_str()]),
        ],
    );

    let route = first_authorized_channel(
        &state,
        &signer,
        &["project2.qa".to_string(), "project1.bug-123".to_string()],
    )
    .await
    .unwrap();
    assert_eq!(route, "project1.bug-123");

    let outsider_err = first_authorized_channel(&state, &outsider, &["project1.bug-123".into()])
        .await
        .unwrap_err()
        .to_string();
    assert!(
        outsider_err.contains("signer is not a member"),
        "{outsider_err}"
    );

    let missing_err = first_authorized_channel(&state, &signer, &["missing".into()])
        .await
        .unwrap_err()
        .to_string();
    assert!(missing_err.contains("does not exist"), "{missing_err}");
}

#[tokio::test]
async fn rpc_dispatch_standalone_rejects_outsider_and_unknown_child_channel() {
    let state = DaemonState::new_for_test().await;
    let member_keys = Keys::generate();
    let member_pk = member_keys.public_key().to_hex();
    let outsider_keys = Keys::generate();
    install_nip29_groups(&state, &[("household", &[member_pk.as_str()])]);

    let outsider_secret = outsider_keys.secret_key().to_secret_hex();
    let outsider_err = rpc_dispatch(
        &state,
        &serde_json::json!({
            "target": "agy",
            "workspace": "household",
            "channels": ["#household"],
            "message": "claim note",
            "nsec": outsider_secret,
        }),
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(
        outsider_err.contains("signer is not a member"),
        "{outsider_err}"
    );
    assert!(!outsider_err.contains(&outsider_secret));

    let missing_child_err = rpc_dispatch(
        &state,
        &serde_json::json!({
            "target": "agy",
            "workspace": "household",
            "channels": ["#household/does-not-exist"],
            "message": "claim note",
            "nsec": member_keys.secret_key().to_secret_hex(),
        }),
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(
        missing_child_err.contains("not found"),
        "{missing_child_err}"
    );
}

#[test]
fn dispatch_ack_from_events_extracts_handle_and_matches_any_h_tag() {
    use nostr::event::{EventBuilder, FinalizeEvent, Kind, Tag};

    let keys = Keys::generate();
    let event = EventBuilder::new(Kind::from(crate::fabric::nip29::wire::KIND_STATUS), "")
        .tags([
            Tag::parse(["d", "status"]).unwrap(),
            Tag::parse(["e", "dispatch123"]).unwrap(),
            Tag::parse(["h", "other-channel"]).unwrap(),
            Tag::parse(["h", "route-channel"]).unwrap(),
            Tag::parse(["slug", "amber-agy"]).unwrap(),
        ])
        .finalize(&keys)
        .unwrap();

    let ack = dispatch_ack_from_events(&[event], "route-channel", "dispatch123")
        .expect("should match second h tag");
    assert_eq!(ack.pubkey, keys.public_key().to_hex());
    assert_eq!(ack.handle.as_deref(), Some("amber-agy"));
}

#[test]
fn format_dispatch_result_renders_handle_and_channel() {
    let rendered = crate::channel_render::format_dispatch_result(&serde_json::json!({
        "dispatch_event_id": "148422ed00000000000000000000000000000000000000000000000000000000",
        "message_event_id": "9a2b3c4d00000000000000000000000000000000000000000000000000000000",
        "workspace": "household",
        "channel": "#household",
        "route_channel": "household",
        "handle": "amber-agy",
    }));
    assert!(rendered.contains("@amber-agy"), "{rendered}");
    assert!(
        rendered.contains("in household via #household"),
        "{rendered}"
    );
}
