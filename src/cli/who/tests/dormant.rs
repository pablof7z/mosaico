use super::*;
use crate::state::{AdmittedRuntimeFacts, Profile, RegisterSession, StopReason};

fn seed_stopped_member(store: &Store) {
    store.install_test_group_delivery(TestGroupDelivery::new([
        TestGroup::new("proj").metadata("proj", "", "", 900)
    ]));
    store.install_test_relay_delivery(TestRelayDelivery::new().profiles([Profile {
        pubkey: "pk-codex".into(),
        name: "willow-summit-042-codex".into(),
        slug: "willow-summit-042".into(),
        agent_slug: "codex".into(),
        host: "laptop".into(),
        kind: crate::domain::ProfileKind::Agent,
        agents: Vec::new(),
        workspaces: Vec::new(),
        updated_at: 900,
    }]));
    let generation = store
        .reserve_session_with_facts(
            &RegisterSession {
                pubkey: "pk-codex".into(),
                observed_harness: "codex".into(),
                agent_slug: "codex".into(),
                launch_channel_h: "proj".into(),
                work_root: "proj".into(),
                child_pid: None,
                now: 900,
            },
            &AdmittedRuntimeFacts {
                observed_harness: "codex".into(),
                claimed_harness: String::new(),
                preset: String::new(),
                transport: "app-server".into(),
                endpoint_provenance: "launch".into(),
            },
        )
        .unwrap();
    let session = store.get_session("pk-codex").unwrap().unwrap();
    assert_eq!(
        store
            .commit_confirmed_session_admission(
                "pk-codex",
                "proj",
                generation,
                session.lifecycle_epoch,
                900,
            )
            .unwrap(),
        crate::state::ConfirmedAdmissionCommit::Committed
    );
    store
        .mark_runtime_stopped_if_generation("pk-codex", generation, StopReason::HeadlessExit, 900)
        .unwrap();
}

#[test]
fn a_stopped_session_keeps_membership_but_is_not_live_presence() {
    let store = Store::open_memory().unwrap();
    seed_stopped_member(&store);

    let snapshot =
        load_who_snapshot(&store, &Default::default(), Some("proj"), 1_000, "laptop").unwrap();
    assert!(snapshot.rows.is_empty(), "{:?}", snapshot.rows);
    assert!(store.has_session_route("pk-codex", "proj").unwrap());
    assert_eq!(
        store
            .get_session_standing("pk-codex", "proj")
            .unwrap()
            .unwrap()
            .state,
        crate::state::StandingState::Member
    );
}

#[test]
fn stopped_membership_does_not_expire() {
    let store = Store::open_memory().unwrap();
    seed_stopped_member(&store);

    let later =
        load_who_snapshot(&store, &Default::default(), Some("proj"), 4_501, "laptop").unwrap();
    assert!(later.rows.is_empty());
    assert!(store.has_session_route("pk-codex", "proj").unwrap());
}

#[test]
fn a_stopped_member_is_not_counted_in_another_workspaces_summary() {
    let store = Store::open_memory().unwrap();
    seed_stopped_member(&store);
    store.install_test_group_delivery(TestGroupDelivery::new([
        TestGroup::new("proj").metadata("proj", "", "", 900),
        TestGroup::new("elsewhere").metadata("elsewhere", "", "", 900),
    ]));

    // Viewed from elsewhere, "proj" is an other-workspace root; its only
    // member is stopped, so it contributes no agents to the summary.
    let snapshot = load_who_snapshot(
        &store,
        &Default::default(),
        Some("elsewhere"),
        1_000,
        "laptop",
    )
    .unwrap();
    assert!(
        snapshot
            .other_roots
            .iter()
            .all(|root| root.agent_count == 0 && root.agents.is_empty()),
        "{:?}",
        snapshot.other_roots
    );
}
