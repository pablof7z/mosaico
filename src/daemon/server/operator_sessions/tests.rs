use super::*;
use crate::fabric::nip29::view::{Nip29ViewStore, TestGroupDelivery, TestRelayDelivery};
use nostr::key::Keys;
use std::ops::Deref;
#[path = "tests/presence.rs"]
mod presence;

struct OpFixture {
    store: Store,
    view: Nip29ViewStore,
}

impl Deref for OpFixture {
    type Target = Store;
    fn deref(&self) -> &Store {
        &self.store
    }
}

impl OpFixture {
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

fn project_sessions(
    fixture: &OpFixture,
    local_host: &str,
    endpoints: &HashMap<String, OperatorEndpoint>,
) -> anyhow::Result<Vec<serde_json::Value>> {
    super::project_sessions(
        &fixture.store,
        &fixture.view.current(),
        local_host,
        endpoints,
    )
}

fn project_sessions_filtered(
    fixture: &OpFixture,
    local_host: &str,
    endpoints: &HashMap<String, OperatorEndpoint>,
    liveness: &crate::session_presence::DeliveryLiveness,
    live_only: bool,
) -> anyhow::Result<Vec<serde_json::Value>> {
    super::project_sessions_filtered(
        &fixture.store,
        &fixture.view.current(),
        local_host,
        endpoints,
        liveness,
        live_only,
    )
}

#[test]
fn projection_exposes_public_identity_without_private_runtime_id() {
    let store = OpFixture::new();
    store.install_test_group_delivery(crate::fabric::nip29::view::TestGroupDelivery::new([
        crate::fabric::nip29::view::TestGroup::new("workspace").metadata("mosaico", "", "", 1),
        crate::fabric::nip29::view::TestGroup::new("room").metadata("review", "", "workspace", 2),
        crate::fabric::nip29::view::TestGroup::new("skills-root").metadata("skills", "", "", 3),
        crate::fabric::nip29::view::TestGroup::new("skill-dev").metadata(
            "skill-dev",
            "",
            "skills-root",
            4,
        ),
    ]));
    store.upsert_workspace("workspace", "/repo", 3).unwrap();
    store.upsert_workspace("skills-root", "/skills", 4).unwrap();
    let pubkey = Keys::generate().public_key().to_hex();
    store
        .reserve_hook_session_for_test(&crate::state::RegisterSession {
            pubkey: pubkey.clone(),
            observed_harness: "codex".into(),
            agent_slug: "codex".into(),
            launch_channel_h: "room".into(),
            work_root: "workspace".into(),
            child_pid: Some(42),
            now: 10,
        })
        .unwrap();
    store.grant_session_route(&pubkey, "skill-dev", 11).unwrap();

    let rows = project_sessions(&store, "laptop", &HashMap::new()).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["pubkey"], pubkey);
    assert_eq!(rows[0]["npub"], crate::idref::npub(&pubkey).unwrap());
    assert!(rows[0].get("session_id").is_none());
    assert_eq!(rows[0]["workspaces"].as_array().unwrap().len(), 2);
    assert_eq!(rows[0]["workspaces"][0]["id"], "skills-root");
    assert_eq!(rows[0]["workspaces"][0]["path"], "/skills");
    assert_eq!(rows[0]["workspaces"][0]["channels"][0]["name"], "skill-dev");
    assert_eq!(rows[0]["workspaces"][1]["id"], "workspace");
    assert_eq!(rows[0]["workspaces"][1]["path"], "/repo");
    assert_eq!(rows[0]["workspaces"][1]["channels"][0]["name"], "review");
    assert_eq!(rows[0]["transport"], "process");
    assert_eq!(rows[0]["created_at"], 10);
    assert_eq!(rows[0]["turn_count"], 0);
    assert_eq!(rows[0]["busy_seconds"], 0);
    assert_eq!(rows[0]["turn_started_at"], 0);
    assert!(rows[0]["endpoint"].is_null());
    assert!(rows[0]["takeover"].is_null());

    store
        .mark_runtime_stopped(
            &pubkey,
            crate::state::StopReason::OperatorKill,
            crate::util::now_secs(),
        )
        .unwrap();
    let rows = project_sessions(&store, "laptop", &HashMap::new()).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["state"], "offline");
    assert_eq!(rows[0]["running"], false);
    assert_eq!(rows[0]["resumable"], false);
}

#[test]
fn stopped_session_projection_retains_project_and_restart_capability() {
    let store = OpFixture::new();
    store.install_test_group_delivery(crate::fabric::nip29::view::TestGroupDelivery::new([
        crate::fabric::nip29::view::TestGroup::new("root").metadata("mosaico", "", "", 1),
    ]));
    store.upsert_workspace("root", "/repo/mosaico", 1).unwrap();
    let pubkey = Keys::generate().public_key().to_hex();
    store
        .reserve_hook_session_for_test(&crate::state::RegisterSession {
            pubkey: pubkey.clone(),
            observed_harness: "codex".into(),
            agent_slug: "codex".into(),
            launch_channel_h: "root".into(),
            work_root: "root".into(),
            child_pid: Some(42),
            now: 10,
        })
        .unwrap();
    store
        .put_session_locator(
            "codex",
            crate::state::LOCATOR_NATIVE_RESUME,
            "thread-juno",
            &pubkey,
            11,
        )
        .unwrap();
    store
        .mark_runtime_stopped(&pubkey, crate::state::StopReason::HeadlessExit, 12)
        .unwrap();

    let rows = project_sessions(&store, "laptop", &HashMap::new()).unwrap();

    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["state"], "offline");
    assert_eq!(rows[0]["state_since"], 12);
    assert_eq!(rows[0]["resumable"], true);
    assert_eq!(rows[0]["workspaces"][0]["name"], "mosaico");
    assert_eq!(rows[0]["workspaces"][0]["path"], "/repo/mosaico");
}

#[test]
fn unhosted_resumable_projection_exposes_open_turn_takeover_state() {
    let store = OpFixture::new();
    store.install_test_group_delivery(crate::fabric::nip29::view::TestGroupDelivery::new([
        crate::fabric::nip29::view::TestGroup::new("root").metadata("cut-tracker", "", "", 1),
    ]));
    let pubkey = Keys::generate().public_key().to_hex();
    store
        .reserve_hook_session_for_test(&crate::state::RegisterSession {
            pubkey: pubkey.clone(),
            observed_harness: "codex".into(),
            agent_slug: "codex".into(),
            launch_channel_h: "root".into(),
            work_root: "root".into(),
            child_pid: Some(42),
            now: 10,
        })
        .unwrap();
    store
        .put_session_locator(
            "codex",
            crate::state::LOCATOR_NATIVE_RESUME,
            "thread-1",
            &pubkey,
            11,
        )
        .unwrap();
    let generation = store
        .get_session(&pubkey)
        .unwrap()
        .unwrap()
        .runtime_generation;
    store
        .apply_session_turn_started(&pubkey, generation, 12)
        .unwrap();
    let rows = project_sessions(&store, "laptop", &HashMap::new()).unwrap();

    assert_eq!(rows[0]["state"], "working");
    assert_eq!(rows[0]["state_since"], 12);
    assert_eq!(rows[0]["transport"], "process");
    assert_eq!(rows[0]["takeover"]["turn_open"], true);
    assert_eq!(rows[0]["takeover"]["turn_count"], 1);
    assert_eq!(rows[0]["turn_count"], 1);
    assert_eq!(rows[0]["busy_seconds"], 0);
    assert_eq!(rows[0]["turn_started_at"], 12);
}

#[test]
fn projection_includes_live_unbound_supervisor() {
    let store = OpFixture::new();
    store.install_test_group_delivery(crate::fabric::nip29::view::TestGroupDelivery::new([
        crate::fabric::nip29::view::TestGroup::new("workspace").metadata("mosaico", "", "", 1),
    ]));
    store.upsert_workspace("workspace", "/repo", 1).unwrap();
    let metadata = crate::pty::LaunchMetadata {
        id: "pty-1".into(),
        socket: "/tmp/pty-1.sock".into(),
        supervisor_pid: 42,
        instance_token: String::new(),
        child_pid: None,
        agent: "codex".into(),
        root: "workspace".into(),
        cwd: "/repo/subdir".into(),
        ephemeral: false,
        command: vec!["codex".into(), "--yolo".into()],
    };
    let endpoints = HashMap::from([(
        metadata.id.clone(),
        OperatorEndpoint {
            metadata,
            live: true,
        },
    )]);

    let rows = project_sessions(&store, "laptop", &endpoints).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["bound"], false);
    assert_eq!(rows[0]["handle"], "codex");
    assert_eq!(rows[0]["endpoint"]["id"], "pty-1");
    assert_eq!(rows[0]["endpoint"]["kind"], "pty");
    assert_eq!(rows[0]["workspaces"][0]["name"], "mosaico");
    assert_eq!(rows[0]["title"], "codex --yolo");
    assert_eq!(rows[0]["created_at"], 0);
    assert_eq!(rows[0]["turn_count"], 0);
    assert_eq!(rows[0]["busy_seconds"], 0);
    assert_eq!(rows[0]["turn_started_at"], 0);
}

#[test]
fn bound_endpoint_projection_is_transport_owned_and_generic() {
    let store = OpFixture::new();
    store.install_test_group_delivery(crate::fabric::nip29::view::TestGroupDelivery::new([
        crate::fabric::nip29::view::TestGroup::new("root").metadata("root", "", "", 1),
    ]));
    let pubkey = Keys::generate().public_key().to_hex();
    store
        .reserve_session_with_facts(
            &crate::state::RegisterSession {
                pubkey: pubkey.clone(),
                observed_harness: "codex".into(),
                agent_slug: "codex".into(),
                launch_channel_h: "root".into(),
                work_root: "root".into(),
                child_pid: Some(42),
                now: 1,
            },
            &crate::state::AdmittedRuntimeFacts {
                observed_harness: "codex".into(),
                claimed_harness: String::new(),
                preset: String::new(),
                transport: "app-server".into(),
                endpoint_provenance: "launch".into(),
            },
        )
        .unwrap();
    store
        .put_session_locator(
            "codex",
            crate::state::LOCATOR_APP_SERVER,
            "app-server-operator-test",
            &pubkey,
            2,
        )
        .unwrap();

    let rows = project_sessions(&store, "laptop", &HashMap::new()).unwrap();
    assert_eq!(rows[0]["transport"], "app-server");
    assert_eq!(rows[0]["endpoint"]["id"], "app-server-operator-test");
    assert_eq!(rows[0]["endpoint"]["kind"], "app-server");
    assert_eq!(rows[0]["endpoint"]["live"], false);
    assert_eq!(rows[0]["endpoint"]["attachable"], false);
    assert!(rows[0]["takeover"].is_null());
    assert!(rows[0].get("acp_endpoint_id").is_none());
    assert!(rows[0].get("acp_live").is_none());
}

#[test]
fn missing_hosted_locator_preserves_the_admitted_transport() {
    for transport in ["pty", "acp", "app-server", "pi-rpc"] {
        let store = OpFixture::new();
        store.install_test_group_delivery(crate::fabric::nip29::view::TestGroupDelivery::new([
            crate::fabric::nip29::view::TestGroup::new("root").metadata("root", "", "", 1),
        ]));
        let pubkey = Keys::generate().public_key().to_hex();
        store
            .reserve_session_with_facts(
                &crate::state::RegisterSession {
                    pubkey: pubkey.clone(),
                    observed_harness: "codex".into(),
                    agent_slug: "codex".into(),
                    launch_channel_h: "root".into(),
                    work_root: "root".into(),
                    child_pid: Some(42),
                    now: 1,
                },
                &crate::state::AdmittedRuntimeFacts {
                    observed_harness: "codex".into(),
                    claimed_harness: String::new(),
                    preset: String::new(),
                    transport: transport.into(),
                    endpoint_provenance: "launch".into(),
                },
            )
            .unwrap();

        let rows = project_sessions(&store, "laptop", &HashMap::new()).unwrap();
        assert_eq!(rows[0]["transport"], transport);
        assert!(rows[0]["endpoint"].is_null());
    }
}
