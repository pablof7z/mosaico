use super::*;
use crate::fabric::nip29::view::{Nip29ViewStore, TestRelayDelivery};
use crate::state::{RegisterSession, Status};
use std::ops::Deref;

struct RecipientFixture {
    store: Store,
    view: Nip29ViewStore,
}

impl Deref for RecipientFixture {
    type Target = Store;
    fn deref(&self) -> &Store {
        &self.store
    }
}

impl RecipientFixture {
    fn new() -> Self {
        Self {
            store: Store::open_memory().unwrap(),
            view: Nip29ViewStore::default(),
        }
    }

    fn install_test_relay_delivery(&self, delivery: TestRelayDelivery) {
        self.view.install_test_relay_delivery(delivery);
    }
}

fn suspension_notices(
    fixture: &RecipientFixture,
    recipients: &[TaggedRecipient],
    liveness: &crate::session_presence::DeliveryLiveness,
) -> anyhow::Result<Vec<Notice>> {
    super::suspension_notices(
        &fixture.store,
        &fixture.view.current(),
        recipients,
        liveness,
    )
}

fn reply_suspension_notices(
    fixture: &RecipientFixture,
    original: &Message,
    liveness: &crate::session_presence::DeliveryLiveness,
) -> anyhow::Result<Vec<Notice>> {
    super::reply_suspension_notices(&fixture.store, &fixture.view.current(), original, liveness)
}

fn suspension_notice(
    fixture: &RecipientFixture,
    pubkey: &str,
    channel: &str,
    label: Option<&str>,
    liveness: &crate::session_presence::DeliveryLiveness,
) -> anyhow::Result<Option<Notice>> {
    super::suspension_notice(
        &fixture.store,
        &fixture.view.current(),
        pubkey,
        channel,
        label,
        liveness,
    )
}

fn local_session(store: &Store) {
    store
        .reserve_hook_session_for_test(&RegisterSession {
            pubkey: "local-pk".into(),
            observed_harness: "codex".into(),
            agent_slug: "local-codex".into(),
            launch_channel_h: "room".into(),
            work_root: "room".into(),
            child_pid: None,
            now: 10,
        })
        .unwrap();
}

fn remote_status(state: SessionState, expiration: u64) -> Status {
    Status {
        pubkey: "remote-pk".into(),
        channel_h: "room".into(),
        slug: "remote-codex".into(),
        title: String::new(),
        activity: String::new(),
        workspace: String::new(),
        branch: String::new(),
        state,
        state_since: 10,
        last_seen: 10,
        updated_at: 10,
        expiration,
    }
}

#[test]
fn suspended_local_recipient_emits_recipient_suspension_notice() {
    let store = RecipientFixture::new();
    local_session(&store);

    let recipients = vec![TaggedRecipient {
        label: "local-codex".into(),
        pubkey: "local-pk".into(),
        channel: "room".into(),
    }];
    let notices = suspension_notices(&store, &recipients, &Default::default()).unwrap();

    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].code, "recipient_suspension");
    assert!(notices[0].summary.contains("@local-codex"));
    assert!(notices[0].summary.contains("suspended"));
    for private_mechanic in ["PTY", "ACP", "endpoint", "supervisor", "backend"] {
        assert!(!notices[0].summary.contains(private_mechanic));
    }
}

#[test]
fn suspended_reply_author_emits_recipient_suspension_notice() {
    let store = RecipientFixture::new();
    local_session(&store);
    let original = Message {
        message_id: "message".into(),
        channel_h: "room".into(),
        author_pubkey: "local-pk".into(),
        body: "hello".into(),
        created_at: 9,
        attachment_dir: String::new(),
        questions: Vec::new(),
        answer: None,
    };

    let notices = reply_suspension_notices(&store, &original, &Default::default()).unwrap();
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].code, "recipient_suspension");
    assert!(notices[0].summary.contains("@local-codex"));
}

#[test]
fn working_and_offline_local_recipients_do_not_get_notices() {
    let store = RecipientFixture::new();
    local_session(&store);
    let generation = store
        .get_session("local-pk")
        .unwrap()
        .unwrap()
        .runtime_generation;
    store
        .apply_session_turn_started("local-pk", generation, 11)
        .unwrap();
    assert!(
        suspension_notice(&store, "local-pk", "room", None, &Default::default())
            .unwrap()
            .is_none()
    );

    store
        .mark_runtime_stopped("local-pk", crate::state::StopReason::HeadlessExit, 12)
        .unwrap();
    assert!(
        suspension_notice(&store, "local-pk", "room", None, &Default::default())
            .unwrap()
            .is_none()
    );
}

#[test]
fn fresh_peer_state_controls_the_suspension_notice() {
    let store = RecipientFixture::new();
    store.install_test_relay_delivery(
        TestRelayDelivery::new().statuses([remote_status(SessionState::Suspended, 20)]),
    );
    assert!(
        suspension_notice(&store, "remote-pk", "room", None, &Default::default())
            .unwrap()
            .is_some()
    );

    store.install_test_relay_delivery(
        TestRelayDelivery::new().statuses([remote_status(SessionState::Idle, 30)]),
    );
    assert!(
        suspension_notice(&store, "remote-pk", "room", None, &Default::default())
            .unwrap()
            .is_none()
    );
}

#[test]
fn current_peer_row_is_not_reinterpreted_by_a_second_expiry_clock() {
    let store = RecipientFixture::new();
    store.install_test_relay_delivery(
        TestRelayDelivery::new().statuses([remote_status(SessionState::Suspended, 9)]),
    );

    assert!(
        suspension_notice(&store, "remote-pk", "room", None, &Default::default())
            .unwrap()
            .is_some()
    );
}
