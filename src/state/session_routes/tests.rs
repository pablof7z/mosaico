use super::*;
pub(super) fn running(store: &Store) -> (u64, Session) {
    let registration = RegisterSession {
        pubkey: "pk".into(),
        observed_harness: "grok".into(),
        agent_slug: "grok".into(),
        launch_channel_h: "root".into(),
        work_root: "root".into(),
        child_pid: None,
        now: 1,
    };
    let generation = store
        .reserve_session_with_facts(
            &registration,
            &AdmittedRuntimeFacts {
                observed_harness: "grok".into(),
                claimed_harness: String::new(),
                preset: String::new(),
                transport: "pty".into(),
                endpoint_provenance: "launch".into(),
            },
        )
        .unwrap();
    (generation, store.get_session("pk").unwrap().unwrap())
}

#[test]
fn route_affinity_survives_standing_removal() {
    let store = Store::open_memory().unwrap();
    store.grant_session_route("pk", "room", 1).unwrap();
    store
        .write_mem(|mem, ops| {
            let row = SessionStanding {
                pubkey: "pk".into(),
                channel_h: "room".into(),
                state: StandingState::Member,
                standing_epoch: 1,
                session_lifecycle_epoch: 2,
                updated_at: 2,
            };
            mem.session_standing
                .insert(("pk".into(), "room".into()), row.clone());
            ops.push(PersistOp::UpsertSessionStanding(row));
            Ok(())
        })
        .unwrap();
    store
        .mark_member_standing_absent_if_epoch("pk", "room", 1, 2, 10)
        .unwrap();

    assert!(store.has_session_route("pk", "room").unwrap());
}

#[test]
fn confirmed_runtime_join_remains_a_member_on_stop() {
    let store = Store::open_memory().unwrap();
    let (generation, session) = running(&store);
    assert_eq!(
        store
            .commit_confirmed_session_admission(
                "pk",
                "joined",
                generation,
                session.lifecycle_epoch,
                2,
            )
            .unwrap(),
        ConfirmedAdmissionCommit::Committed
    );
    store
        .mark_runtime_stopped_if_generation("pk", generation, StopReason::Crash, 10)
        .unwrap();

    let joined = store.get_session_standing("pk", "joined").unwrap().unwrap();
    assert_eq!(joined.state, StandingState::Member);
}

#[test]
fn confirmed_admission_after_runtime_stop_preserves_membership() {
    let store = Store::open_memory().unwrap();
    let (generation, session) = running(&store);
    store
        .mark_runtime_stopped_if_generation("pk", generation, StopReason::Crash, 10)
        .unwrap();

    assert_eq!(
        store
            .commit_confirmed_session_admission(
                "pk",
                "joined",
                generation,
                session.lifecycle_epoch,
                11,
            )
            .unwrap(),
        ConfirmedAdmissionCommit::Committed
    );
    assert!(store.has_session_route("pk", "joined").unwrap());
    assert_eq!(
        store
            .get_session_standing("pk", "joined")
            .unwrap()
            .unwrap()
            .state,
        StandingState::Member
    );
    assert!(store.list_cleanup_due_member_standing().unwrap().is_empty());
}

#[test]
fn compensation_fallback_recognizes_a_committed_admission() {
    let store = Store::open_memory().unwrap();
    let (generation, session) = running(&store);
    store
        .commit_confirmed_session_admission("pk", "joined", generation, session.lifecycle_epoch, 2)
        .unwrap();

    assert_eq!(
        store
            .schedule_confirmed_admission_cleanup(
                "pk",
                "joined",
                generation,
                session.lifecycle_epoch,
                3,
            )
            .unwrap(),
        ConfirmedAdmissionCommit::Committed
    );
}

#[test]
fn compensation_fallback_persists_due_after_primary_write_error() {
    let store = Store::open_memory().unwrap();
    let (generation, session) = running(&store);
    store
        .inner
        .state
        .write()
        .unwrap()
        .fault_fail_join_route_channel = Some("joined".to_string());
    assert!(store
        .commit_confirmed_session_admission("pk", "joined", generation, session.lifecycle_epoch, 2,)
        .is_err());

    let result = store
        .schedule_confirmed_admission_cleanup(
            "pk",
            "joined",
            generation,
            session.lifecycle_epoch,
            3,
        )
        .unwrap();
    let ConfirmedAdmissionCommit::CleanupDue(due) = result else {
        panic!("expected durable cleanup")
    };
    assert_eq!(due.state, StandingState::Member);
    assert_eq!(store.list_cleanup_due_member_standing().unwrap(), [due]);
}

#[test]
fn confirmed_admission_preserves_the_original_membership_cutoff() {
    let store = Store::open_memory().unwrap();
    let (generation, session) = running(&store);
    store.grant_session_route("pk", "joined", 2).unwrap();
    let original = route_fence(&store, "pk", "joined");
    insert_chat(&store, "arrived-after-join", "joined", 3);

    store
        .commit_confirmed_session_admission("pk", "joined", generation, session.lifecycle_epoch, 4)
        .unwrap();

    assert_eq!(route_fence(&store, "pk", "joined"), original);
}

#[test]
fn explicit_leave_and_rejoin_resets_both_membership_fences() {
    let store = Store::open_memory().unwrap();
    let (generation, session) = running(&store);
    store.grant_session_route("pk", "joined", 2).unwrap();
    let before_rejoin = insert_chat(&store, "before-rejoin", "joined", 10);
    let before = route_fence(&store, "pk", "joined");

    assert!(store
        .revoke_route_and_mark_absent("pk", "joined", 11)
        .unwrap());
    store
        .commit_confirmed_session_admission("pk", "joined", generation, session.lifecycle_epoch, 12)
        .unwrap();
    let after = route_fence(&store, "pk", "joined");

    assert_eq!(after.0, 12);
    assert!(after.1 > before.1);
    assert!(!store
        .session_membership_admits_event("pk", "joined", &before_rejoin)
        .unwrap());
}

#[test]
fn automatic_body_eligibility_requires_arrival_and_signed_time_fences() {
    let store = Store::open_memory().unwrap();
    running(&store);
    let future_seen_before = insert_chat(&store, "future-seen-before", "joined", 500);
    store.grant_session_route("pk", "joined", 100).unwrap();
    let same_second = insert_chat(&store, "same-second", "joined", 100);
    let backdated = insert_chat(&store, "backdated", "joined", 99);
    let wrong_channel = insert_chat(&store, "wrong-channel", "other", 101);

    assert!(store
        .session_membership_admits_event("pk", "joined", &same_second)
        .unwrap());
    for event in [&future_seen_before, &backdated, &wrong_channel] {
        assert!(
            !store
                .session_membership_admits_event("pk", "joined", event)
                .unwrap(),
            "{} must fail closed",
            event.id
        );
    }
    assert!(!store
        .session_membership_admits_event(
            "pk",
            "joined",
            &RelayEvent {
                id: "missing".into(),
                kind: 9,
                pubkey: "human".into(),
                created_at: 100,
                channel_h: "joined".into(),
                d_tag: String::new(),
                content: String::new(),
                tags_json: "[]".into(),
            }
        )
        .unwrap());

    // Re-observing a future-dated event first seen before the join still fails
    // the arrival-order fence: its arrival sequence is unchanged.
    insert_chat(&store, "future-seen-before", "joined", 500);
    assert!(!store
        .session_membership_admits_event("pk", "joined", &future_seen_before)
        .unwrap());
}

#[test]
fn persisted_join_fence_survives_restart_and_nip29_view_rebuild() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("state.db");
    {
        let store = Store::open(&path).unwrap();
        running(&store);
        let before = insert_chat(&store, "before", "joined", 500);
        store.grant_session_route("pk", "joined", 100).unwrap();
        let after = insert_chat(&store, "after", "joined", 100);
        assert!(!store
            .session_membership_admits_event("pk", "joined", &before)
            .unwrap());
        assert!(store
            .session_membership_admits_event("pk", "joined", &after)
            .unwrap());
    }

    let reopened = Store::open(&path).unwrap();
    let before = insert_chat(&reopened, "before", "joined", 500);
    let after = insert_chat(&reopened, "after", "joined", 100);
    assert!(!reopened
        .session_membership_admits_event("pk", "joined", &before)
        .unwrap());
    assert!(reopened
        .session_membership_admits_event("pk", "joined", &after)
        .unwrap());
}

fn route_fence(store: &Store, pubkey: &str, channel_h: &str) -> (u64, u64) {
    store.read_mem(|mem| {
        let row = mem
            .session_channels
            .get(&(pubkey.to_string(), channel_h.to_string()))
            .unwrap();
        (row.joined_at, row.joined_event_seq as u64)
    })
}

fn insert_chat(store: &Store, id: &str, channel_h: &str, created_at: u64) -> RelayEvent {
    store.record_event_arrival(id).unwrap();
    RelayEvent {
        id: id.into(),
        kind: 9,
        pubkey: "human".into(),
        created_at,
        channel_h: channel_h.into(),
        d_tag: String::new(),
        content: id.into(),
        tags_json: "[]".into(),
    }
}
