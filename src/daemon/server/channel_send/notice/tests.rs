use super::*;
use crate::fabric::nip29::view::{Nip29ViewStore, TestGroup, TestGroupDelivery, TestRelayDelivery};
use crate::state::{Profile, RegisterSession, Status};
use std::ops::Deref;

struct NoticeFixture {
    store: Store,
    view: Nip29ViewStore,
}

impl Deref for NoticeFixture {
    type Target = Store;
    fn deref(&self) -> &Store {
        &self.store
    }
}

impl NoticeFixture {
    fn new() -> Self {
        Self {
            store: Store::open_memory().unwrap(),
            view: Nip29ViewStore::default(),
        }
    }

    fn install_test_group_delivery(&self, delivery: TestGroupDelivery) {
        self.view.install_test_group_delivery(delivery);
    }

    fn install_test_relay_delivery(&self, delivery: TestRelayDelivery) {
        self.view.install_test_relay_delivery(delivery);
    }
}

fn untagged_agent_prefix(
    fixture: &NoticeFixture,
    message: &str,
    channel: &str,
    channel_ref: String,
    self_pubkey: &str,
    backend_pubkey: &str,
    liveness: &crate::session_presence::DeliveryLiveness,
) -> anyhow::Result<Option<Notice>> {
    super::untagged_agent_prefix(
        &fixture.store,
        &fixture.view.current(),
        message,
        channel,
        channel_ref,
        self_pubkey,
        backend_pubkey,
        liveness,
    )
}

fn status(pubkey: &str, slug: &str, state: SessionState) -> Status {
    Status {
        pubkey: pubkey.into(),
        channel_h: "room".into(),
        slug: slug.into(),
        title: String::new(),
        activity: String::new(),
        workspace: "workspace".into(),
        branch: String::new(),
        state,
        state_since: 10,
        last_seen: 10,
        updated_at: 10,
        expiration: 100,
    }
}

fn profile(pubkey: &str, handle: &str, agent_slug: &str, is_backend: bool) -> Profile {
    Profile {
        pubkey: pubkey.into(),
        name: handle.into(),
        slug: handle.into(),
        agent_slug: agent_slug.into(),
        host: "remote".into(),
        kind: if is_backend {
            crate::domain::ProfileKind::Backend
        } else {
            crate::domain::ProfileKind::Agent
        },
        agents: Vec::new(),
        workspaces: Vec::new(),
        updated_at: 10,
    }
}

fn store_with_members() -> NoticeFixture {
    let store = NoticeFixture::new();
    store.install_test_group_delivery(TestGroupDelivery::new([TestGroup::new("room")
        .metadata("Room", "", "", 1)
        .members(vec![
            "self-pk".into(),
            "drift-pk".into(),
            "drizzle-pk".into(),
            "human-pk".into(),
            "backend-pk".into(),
        ])]));
    store.install_test_relay_delivery(
        TestRelayDelivery::new()
            .profiles([
                profile("drift-pk", "drift-codex", "codex", false),
                profile("drizzle-pk", "drizzle-codex", "codex", false),
                profile("human-pk", "Pablo", "", false),
                profile("backend-pk", "backend", "", true),
            ])
            .statuses([
                status("drift-pk", "drift-codex", SessionState::Idle),
                status("drizzle-pk", "drizzle-codex", SessionState::Working),
            ]),
    );
    store
}

#[test]
fn ack_detector_is_deliberately_narrow() {
    for message in ["ACK", "Got it!", "thanks", "👍"] {
        assert!(ack_like(message).is_some(), "{message}");
    }
    for message in [
        "Got it; I will send the patch",
        "done with the patch",
        "ok to merge?",
    ] {
        assert!(ack_like(message).is_none(), "{message}");
    }
}

#[test]
fn unique_prefix_matches_an_idle_agent_and_excludes_non_agents() {
    let store = store_with_members();
    let notice = untagged_agent_prefix(
        &store,
        "Drift: hello",
        "room",
        "#room".to_string(),
        "self-pk",
        "backend-pk",
        &Default::default(),
    )
    .unwrap()
    .unwrap();

    assert_eq!(notice.code, "untagged_agent_prefix");
    assert_eq!(notice.matched_agent.as_deref(), Some("drift-codex"));
    assert_eq!(notice.matched_agent_state, Some("idle"));
    assert!(notice.summary.contains("won't tag anyone"));

    assert!(untagged_agent_prefix(
        &store,
        "Pablo: hello",
        "room",
        "#room".to_string(),
        "self-pk",
        "backend-pk",
        &Default::default(),
    )
    .unwrap()
    .is_none());
}

#[test]
fn ambiguous_prefix_lists_candidates_without_guessing() {
    let store = store_with_members();
    let notice = untagged_agent_prefix(
        &store,
        "Dr: hello",
        "room",
        "#room".to_string(),
        "self-pk",
        "backend-pk",
        &Default::default(),
    )
    .unwrap()
    .unwrap();

    assert_eq!(notice.code, "untagged_agent_prefix_ambiguous");
    assert_eq!(
        notice.candidates,
        vec!["drift-codex".to_string(), "drizzle-codex".to_string()]
    );
    assert_eq!(notice.matched_agent, None);
}

#[test]
fn exact_handle_wins_over_longer_prefix_matches() {
    let store = store_with_members();
    store.install_test_relay_delivery(
        TestRelayDelivery::new()
            .profiles([
                profile("drift-pk", "drift-codex", "codex", false),
                profile("drizzle-pk", "drizzle-codex", "codex", false),
                profile("human-pk", "Pablo", "", false),
                profile("backend-pk", "backend", "", true),
                profile("short-pk", "dr", "codex", false),
            ])
            .statuses([
                status("drift-pk", "drift-codex", SessionState::Idle),
                status("drizzle-pk", "drizzle-codex", SessionState::Working),
                status("short-pk", "dr", SessionState::Working),
            ]),
    );
    store.install_test_group_delivery(TestGroupDelivery::new([TestGroup::new("room")
        .metadata("Room", "", "", 1)
        .members(vec![
            "self-pk".into(),
            "drift-pk".into(),
            "drizzle-pk".into(),
            "human-pk".into(),
            "backend-pk".into(),
            "short-pk".into(),
        ])]));
    let notice = untagged_agent_prefix(
        &store,
        "DR: hello",
        "room",
        "#room".to_string(),
        "self-pk",
        "",
        &Default::default(),
    )
    .unwrap()
    .unwrap();

    assert_eq!(notice.matched_agent.as_deref(), Some("dr"));
    assert_eq!(notice.matched_agent_state, None);
}

#[test]
fn only_a_single_leading_token_and_colon_is_considered() {
    let store = store_with_members();
    for message in [
        "drift-codex:hello",
        "drift codex: hello",
        "context then Drift: hello",
        "@drift: hello",
    ] {
        assert!(
            untagged_agent_prefix(
                &store,
                message,
                "room",
                "#room".to_string(),
                "self-pk",
                "",
                &Default::default(),
            )
            .unwrap()
            .is_none(),
            "{message}"
        );
    }
}

#[test]
fn local_self_is_not_a_candidate() {
    let store = NoticeFixture::new();
    store.install_test_group_delivery(TestGroupDelivery::new([TestGroup::new("room")
        .metadata("Room", "", "", 1)
        .members(vec!["self-pk".into()])]));
    store
        .reserve_hook_session_for_test(&RegisterSession {
            pubkey: "self-pk".into(),
            observed_harness: "codex".into(),
            agent_slug: "drift".into(),
            launch_channel_h: "room".into(),
            work_root: "room".into(),
            child_pid: None,
            now: 1,
        })
        .unwrap();
    store.allocate_handle("self-pk", "drift", 1).unwrap();
    assert!(untagged_agent_prefix(
        &store,
        "Drift: hi",
        "room",
        "#room".to_string(),
        "self-pk",
        "",
        &Default::default(),
    )
    .unwrap()
    .is_none());
}
