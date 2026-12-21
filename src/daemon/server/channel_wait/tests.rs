use super::*;

#[path = "tests/active_registry.rs"]
mod active_registry;
#[path = "tests/ambient.rs"]
mod ambient;
#[path = "tests/withdrawn.rs"]
mod withdrawn;
use crate::fabric::nip29::view::{TestGroup, TestGroupDelivery, TestRelayDelivery};
use crate::state::{Message, Profile, RegisterSession, RelayEvent};

const SELF_PUBKEY: &str = "1111111111111111111111111111111111111111111111111111111111111111";
const X_CHANNEL: &str = "x-h";
const Y_CHANNEL: &str = "y-h";
const Z_CHANNEL: &str = "z-h";

fn seed_session(state: &Arc<DaemonState>) -> Session {
    state.install_test_group_delivery(TestGroupDelivery::new([
        TestGroup::new("root").metadata("root", "", "", 1),
        TestGroup::new(X_CHANNEL).metadata("x", "", "root", 2),
        TestGroup::new(Y_CHANNEL).metadata("y", "", "root", 3),
        TestGroup::new(Z_CHANNEL).metadata("z", "", "root", 4),
    ]));
    state
        .with_store(|store| {
            store.reserve_hook_session_for_test(&RegisterSession {
                pubkey: SELF_PUBKEY.into(),
                observed_harness: "codex".into(),
                agent_slug: "self".into(),
                launch_channel_h: X_CHANNEL.into(),
                work_root: "root".into(),
                child_pid: None,
                now: 1,
            })?;
            store.grant_session_route(SELF_PUBKEY, X_CHANNEL, 1)?;
            store.grant_session_route(SELF_PUBKEY, Y_CHANNEL, 2)?;
            store.get_session(SELF_PUBKEY)?.context("missing session")
        })
        .unwrap()
}

fn deliver_chat(
    state: &Arc<DaemonState>,
    id: &str,
    channel: &str,
    author: &str,
    body: &str,
    reply_to: Option<&str>,
) {
    let tags = reply_to
        .map(|target| serde_json::json!([["e", target]]).to_string())
        .unwrap_or_else(|| "[]".to_string());
    let mut events: Vec<RelayEvent> = state
        .view()
        .events()
        .iter()
        .filter(|event| event.kind == 9)
        .cloned()
        .collect();
    events.push(RelayEvent {
        id: id.into(),
        kind: 9,
        pubkey: author.into(),
        created_at: 10,
        channel_h: channel.into(),
        d_tag: String::new(),
        content: body.into(),
        tags_json: tags,
    });
    state.install_test_relay_delivery(TestRelayDelivery::new().events(events));
}

#[tokio::test]
async fn no_channel_uses_all_joined_channels_and_explicit_channels_narrow() {
    let state = DaemonState::new_for_test().await;
    let rec = seed_session(&state);

    assert_eq!(
        resolve_joined_scopes(&state, &rec, &[]).unwrap(),
        [X_CHANNEL, Y_CHANNEL]
    );
    assert_eq!(
        resolve_joined_scopes(&state, &rec, &["#root/y".into()]).unwrap(),
        [Y_CHANNEL]
    );
    let error = resolve_joined_scopes(&state, &rec, &["#root/z".into()]).unwrap_err();
    assert!(error.to_string().contains("has not joined channel"));
    // A bare opaque id is not an accepted reference form.
    let bare = resolve_joined_scopes(&state, &rec, &[Y_CHANNEL.into()]).unwrap_err();
    assert!(bare.to_string().contains("has not joined channel"));
}

#[tokio::test]
async fn explicit_channel_filters_resolve_across_every_joined_workspace() {
    let state = DaemonState::new_for_test().await;
    let rec = seed_session(&state);
    state.install_test_group_delivery(TestGroupDelivery::new([
        TestGroup::new("root").metadata("root", "", "", 1),
        TestGroup::new(X_CHANNEL).metadata("x", "", "root", 2),
        TestGroup::new(Y_CHANNEL).metadata("y", "", "root", 3),
        TestGroup::new(Z_CHANNEL).metadata("z", "", "root", 4),
        TestGroup::new("other").metadata("other", "", "", 5),
        TestGroup::new("other-y").metadata("y", "", "other", 6),
    ]));
    state
        .with_store(|store| {
            store.grant_session_route(SELF_PUBKEY, "other-y", 7)?;
            Ok::<(), anyhow::Error>(())
        })
        .unwrap();

    assert_eq!(
        resolve_joined_scopes(&state, &rec, &["#other/y".into()]).unwrap(),
        ["other-y"]
    );
    assert_eq!(
        resolve_joined_scopes(&state, &rec, &["#root/y".into()]).unwrap(),
        [Y_CHANNEL]
    );
    // A bare opaque id is rejected even when two joined channels share a
    // human-facing leaf name.
    let bare = resolve_joined_scopes(&state, &rec, &[Y_CHANNEL.into()]).unwrap_err();
    assert!(bare.to_string().contains("has not joined channel"));
}

#[tokio::test]
async fn correlated_wait_skips_unrelated_chat_and_returns_exact_reply() {
    let state = DaemonState::new_for_test().await;
    let rec = seed_session(&state);
    deliver_chat(
        &state,
        "original",
        X_CHANNEL,
        SELF_PUBKEY,
        "please reply",
        None,
    );
    let mut cursor = state
        .with_store(|store| store.message_arrival_sequence("original"))
        .unwrap()
        .unwrap();
    deliver_chat(&state, "noise", X_CHANNEL, "noise-pk", "noise", None);
    deliver_chat(
        &state,
        "reply",
        X_CHANNEL,
        "peer-pk",
        "done",
        Some("original"),
    );
    let filter = AuthorFilter::from_params(&WaitParams::default()).unwrap();

    let target = ReplyTarget {
        message_id: "original".into(),
        questions: Vec::new(),
    };
    let found = drain_matching(
        &state,
        &mut cursor,
        &[X_CHANNEL.into()],
        Some(&target),
        &filter,
        &own_pubkeys(&rec),
        &state.backend_pubkey(),
    )
    .unwrap()
    .unwrap();
    assert_eq!(found.message_id, "reply");
}

#[tokio::test]
async fn ambient_wait_excludes_management_and_callers_own_chat() {
    let state = DaemonState::new_for_test().await;
    let rec = seed_session(&state);
    let mut cursor = state
        .with_store(|store| store.latest_message_arrival_sequence())
        .unwrap();
    deliver_chat(&state, "self-chat", X_CHANNEL, SELF_PUBKEY, "mine", None);
    deliver_chat(
        &state,
        "management-chat",
        X_CHANNEL,
        &state.backend_pubkey(),
        "mgmt ok",
        None,
    );
    deliver_chat(&state, "human-chat", X_CHANNEL, "human-pk", "hello", None);
    let filter = AuthorFilter::from_params(&WaitParams::default()).unwrap();

    let found = drain_matching(
        &state,
        &mut cursor,
        &[X_CHANNEL.into()],
        None,
        &filter,
        &own_pubkeys(&rec),
        &state.backend_pubkey(),
    )
    .unwrap()
    .unwrap();
    assert_eq!(found.message_id, "human-chat");
}

#[tokio::test]
async fn from_filter_resolves_a_human_member_across_the_channel_union() {
    let state = DaemonState::new_for_test().await;
    seed_session(&state);
    state.install_test_relay_delivery(TestRelayDelivery::new().profiles([Profile {
        pubkey: "human-pk".into(),
        name: "pablo".into(),
        slug: "pablo".into(),
        agent_slug: String::new(),
        host: String::new(),
        kind: crate::domain::ProfileKind::Agent,
        agents: Vec::new(),
        workspaces: Vec::new(),
        updated_at: 1,
    }]));
    state.install_test_group_delivery(TestGroupDelivery::new([
        TestGroup::new("root").metadata("root", "", "", 1),
        TestGroup::new(X_CHANNEL).metadata("x", "", "root", 2),
        TestGroup::new(Y_CHANNEL)
            .metadata("y", "", "root", 3)
            .members(vec!["human-pk".into()]),
        TestGroup::new(Z_CHANNEL).metadata("z", "", "root", 4),
    ]));
    let params = WaitParams {
        from_labels: vec!["pablo".into()],
        ..WaitParams::default()
    };
    let filter = AuthorFilter::from_params(&params).unwrap();
    let message = Message {
        message_id: "human-message".into(),
        channel_h: Y_CHANNEL.into(),
        author_pubkey: "human-pk".into(),
        body: "hello".into(),
        created_at: 1,
        attachment_dir: String::new(),
        questions: Vec::new(),
        answer: None,
    };

    assert!(filter.matches(&state, &message));
}

fn deliver_chat_with_tags(
    state: &Arc<DaemonState>,
    id: &str,
    channel: &str,
    author: &str,
    body: &str,
    tags: serde_json::Value,
) {
    let mut events: Vec<RelayEvent> = state
        .view()
        .events()
        .iter()
        .filter(|event| event.kind == 9)
        .cloned()
        .collect();
    events.push(RelayEvent {
        id: id.into(),
        kind: 9,
        pubkey: author.into(),
        created_at: 10,
        channel_h: channel.into(),
        d_tag: String::new(),
        content: body.into(),
        tags_json: tags.to_string(),
    });
    state.install_test_relay_delivery(TestRelayDelivery::new().events(events));
}

#[tokio::test]
async fn question_wait_skips_invalid_structured_answer_and_matches_valid_answer() {
    let state = DaemonState::new_for_test().await;
    let rec = seed_session(&state);
    let q_id = "a".repeat(64);
    let peer = "2".repeat(64);
    deliver_chat_with_tags(
        &state,
        &q_id,
        X_CHANNEL,
        SELF_PUBKEY,
        "Which rollout?",
        serde_json::json!([
            ["question", "rollout", "single", "Which rollout?"],
            ["label", "rollout", "Rollout"],
            ["option", "rollout", "progressive", "Progressive"],
            ["option", "rollout", "all", "All at once"],
        ]),
    );
    let params = WaitParams {
        timeout_secs: 5,
        reply_to: Some(q_id.clone()),
        ..WaitParams::default()
    };
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let (scopes, mut cursor, reply_to) = wait_scope_and_cursor(&state, &rec, &params, deadline)
        .await
        .unwrap();
    let author_filter = AuthorFilter::from_params(&params).unwrap();
    let own = own_pubkeys(&rec);
    let backend = state.backend_pubkey();

    // Malformed structured answer (unknown question id) must be skipped.
    deliver_chat_with_tags(
        &state,
        &"b".repeat(64),
        X_CHANNEL,
        &peer,
        "Unknown: bogus",
        serde_json::json!([["e", &q_id, "", "root"], ["answer", "unknown_q", "bogus"],]),
    );
    assert!(
        drain_matching(
            &state,
            &mut cursor,
            &scopes,
            reply_to.as_ref(),
            &author_filter,
            &own,
            &backend,
        )
        .unwrap()
        .is_none(),
        "invalid structured answer must not unblock wait"
    );

    // Valid structured answer must match and expose structured answers in result JSON.
    let valid_id = "c".repeat(64);
    deliver_chat_with_tags(
        &state,
        &valid_id,
        X_CHANNEL,
        &peer,
        "Rollout: Progressive",
        serde_json::json!([
            ["e", &q_id, "", "root"],
            ["answer", "rollout", "progressive"],
        ]),
    );
    let matched = drain_matching(
        &state,
        &mut cursor,
        &scopes,
        reply_to.as_ref(),
        &author_filter,
        &own,
        &backend,
    )
    .unwrap()
    .expect("valid structured answer should match");
    assert_eq!(matched.message_id, valid_id);
    let result = message_result(
        &state,
        &matched,
        &["#root/x".into()],
        Duration::from_secs(1),
    );
    assert_eq!(
        result["answers"],
        serde_json::json!([{"question_id": "rollout", "values": ["progressive"]}])
    );
    assert_eq!(result["message"]["answers"], result["answers"]);
}

#[tokio::test]
async fn question_wait_accepts_plain_text_reply_fallback() {
    let state = DaemonState::new_for_test().await;
    let rec = seed_session(&state);
    let q_id = "d".repeat(64);
    let peer = "3".repeat(64);
    deliver_chat_with_tags(
        &state,
        &q_id,
        X_CHANNEL,
        SELF_PUBKEY,
        "Which rollout?",
        serde_json::json!([
            ["question", "rollout", "single", "Which rollout?"],
            ["option", "rollout", "progressive", "Progressive"],
        ]),
    );
    let params = WaitParams {
        timeout_secs: 5,
        reply_to: Some(q_id.clone()),
        ..WaitParams::default()
    };
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let (scopes, mut cursor, reply_to) = wait_scope_and_cursor(&state, &rec, &params, deadline)
        .await
        .unwrap();
    let author_filter = AuthorFilter::from_params(&params).unwrap();
    let own = own_pubkeys(&rec);
    let backend = state.backend_pubkey();

    // Plain human text reply with no `answer` tags still unblocks the wait.
    let reply_id = "e".repeat(64);
    deliver_chat(
        &state,
        &reply_id,
        X_CHANNEL,
        &peer,
        "let's hold off until tomorrow",
        Some(&q_id),
    );
    let matched = drain_matching(
        &state,
        &mut cursor,
        &scopes,
        reply_to.as_ref(),
        &author_filter,
        &own,
        &backend,
    )
    .unwrap()
    .expect("plain text reply should unblock question wait");
    assert_eq!(matched.message_id, reply_id);
    assert!(matched.answer.is_none());
}

fn arrival_event(id: &str, tags_json: &str) -> RelayEvent {
    RelayEvent {
        id: id.to_string(),
        kind: crate::fabric::nip29::wire::KIND_CHAT as u32,
        pubkey: "author".to_string(),
        created_at: 1,
        channel_h: "channel".to_string(),
        d_tag: String::new(),
        content: id.to_string(),
        tags_json: tags_json.to_string(),
    }
}

fn install_arrival_delivery(
    store: &Store,
    view_store: &crate::fabric::nip29::view::Nip29ViewStore,
    events: impl IntoIterator<Item = RelayEvent>,
) {
    let events: Vec<RelayEvent> = events.into_iter().collect();
    for event in &events {
        store.record_event_arrival(&event.id).unwrap();
    }
    view_store.install_test_relay_delivery(TestRelayDelivery::new().events(events));
}

#[test]
fn wait_cursor_follows_relay_arrival_order() {
    let store = Store::open_memory().unwrap();
    let view_store = crate::fabric::nip29::view::Nip29ViewStore::default();
    install_arrival_delivery(&store, &view_store, [arrival_event("first", "[]")]);
    let cursor = store.latest_message_arrival_sequence().unwrap();
    install_arrival_delivery(
        &store,
        &view_store,
        [arrival_event("first", "[]"), arrival_event("second", "[]")],
    );

    let rows = messages_after_arrival_sequence(&store, &view_store.current(), cursor, 10).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].message.message_id, "second");
}

#[test]
fn reply_target_comes_from_the_observed_message_tags() {
    let store = Store::open_memory().unwrap();
    let view_store = crate::fabric::nip29::view::Nip29ViewStore::default();
    install_arrival_delivery(
        &store,
        &view_store,
        [arrival_event(
            "reply",
            r#"[["e","root","","root"],["e","parent","","reply"]]"#,
        )],
    );
    let rows = messages_after_arrival_sequence(&store, &view_store.current(), 0, 10).unwrap();
    assert_eq!(rows[0].reply_target.as_deref(), Some("parent"));
}

#[test]
fn wait_cursor_returns_chat_in_arrival_order_and_stops_at_the_limit() {
    let store = Store::open_memory().unwrap();
    let view_store = crate::fabric::nip29::view::Nip29ViewStore::default();
    install_arrival_delivery(&store, &view_store, [arrival_event("c", "[]")]);
    store.record_event_arrival("ghost").unwrap();
    let mut reaction = arrival_event("r", r#"[["e","c"]]"#);
    reaction.kind = crate::fabric::nip29::wire::KIND_REACTION as u32;
    reaction.content = "+".to_string();
    install_arrival_delivery(
        &store,
        &view_store,
        [
            arrival_event("a", "[]"),
            arrival_event("b", "[]"),
            arrival_event("c", "[]"),
            reaction,
        ],
    );

    let view = view_store.current();
    let ids = |limit| {
        messages_after_arrival_sequence(&store, &view, 0, limit)
            .unwrap()
            .into_iter()
            .map(|row| row.message.message_id)
            .collect::<Vec<_>>()
    };
    assert_eq!(ids(10), ["c", "a", "b"]);
    assert_eq!(
        ids(2),
        ["c", "a"],
        "skipped arrivals do not count toward the limit"
    );
    assert_eq!(ids(1), ["c"]);
    assert!(ids(0).is_empty());
}
