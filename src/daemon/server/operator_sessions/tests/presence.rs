use super::*;

#[test]
fn projection_uses_lifecycle_transition_time_instead_of_lease_times() {
    let store = OpFixture::new();
    store.install_test_group_delivery(crate::fabric::nip29::view::TestGroupDelivery::new([
        crate::fabric::nip29::view::TestGroup::new("root").metadata("root", "", "", 1),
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
    let mut status = crate::state::Status {
        pubkey: pubkey.clone(),
        channel_h: "root".into(),
        slug: "codex".into(),
        title: "Picker status".into(),
        activity: String::new(),
        workspace: String::new(),
        branch: String::new(),
        state: crate::session_state::SessionState::Suspended,
        state_since: 10,
        last_seen: 20,
        updated_at: 20,
        expiration: 200,
    };
    status.last_seen = 100;
    status.updated_at = 100;
    store.install_test_relay_delivery(
        crate::fabric::nip29::view::TestRelayDelivery::new().statuses([status]),
    );
    let rows = project_sessions(&store, "laptop", &HashMap::new()).unwrap();
    assert_eq!(rows[0]["state"], "suspended");
    assert_eq!(rows[0]["state_since"], 10);
}

#[test]
fn native_failure_is_separate_from_canonical_presence() {
    let store = OpFixture::new();
    store.install_test_group_delivery(crate::fabric::nip29::view::TestGroupDelivery::new([
        crate::fabric::nip29::view::TestGroup::new("root").metadata("root", "", "", 1),
    ]));
    let pubkey = Keys::generate().public_key().to_hex();
    let generation = store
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
    let attempt = store
        .start_native_turn_attempt(&crate::state::NewNativeTurnAttempt {
            pubkey: &pubkey,
            runtime_generation: generation,
            delivery_kind: crate::state::NativeTurnDeliveryKind::InboxEvent,
            delivery_event_id: "event",
            native_thread_id: "thread",
            started_at: 20,
        })
        .unwrap();
    store
        .finish_native_turn_attempt(&crate::state::FinishNativeTurnAttempt {
            id: attempt,
            pubkey: &pubkey,
            runtime_generation: generation,
            native_turn_id: "turn",
            outcome: crate::state::NativeTurnOutcome::Failed,
            error_message: "unsupported model",
            error_details: "",
            finished_at: 21,
        })
        .unwrap();

    let rows = project_sessions(&store, "laptop", &HashMap::new()).unwrap();
    assert_eq!(rows[0]["state"], "suspended");
    assert_eq!(rows[0]["native_outcome"]["outcome"], "failed");
    assert_eq!(rows[0]["native_outcome"]["delivery_kind"], "inbox_event");
    assert_eq!(
        rows[0]["native_outcome"]["error_message"],
        "unsupported model"
    );
}

#[test]
fn running_only_filter_excludes_stopped_sessions_and_keeps_live_ones() {
    let store = OpFixture::new();
    store.install_test_group_delivery(crate::fabric::nip29::view::TestGroupDelivery::new([
        crate::fabric::nip29::view::TestGroup::new("root").metadata("mosaico", "", "", 1),
    ]));
    let live_pk = nostr::key::Keys::generate().public_key().to_hex();
    let stopped_pk = nostr::key::Keys::generate().public_key().to_hex();
    for (pk, slug) in [(&live_pk, "codex"), (&stopped_pk, "claude-code")] {
        store
            .reserve_hook_session_for_test(&crate::state::RegisterSession {
                pubkey: pk.clone(),
                observed_harness: slug.into(),
                agent_slug: slug.into(),
                launch_channel_h: "root".into(),
                work_root: "root".into(),
                child_pid: Some(42),
                now: 10,
            })
            .unwrap();
    }
    store
        .mark_runtime_stopped(&stopped_pk, crate::state::StopReason::HeadlessExit, 20)
        .unwrap();

    let live_only =
        project_sessions_filtered(&store, "laptop", &HashMap::new(), &Default::default(), true)
            .unwrap();
    assert_eq!(live_only.len(), 1);
    assert_eq!(live_only[0]["pubkey"], live_pk);
    assert_eq!(live_only[0]["running"], true);

    let all = project_sessions_filtered(
        &store,
        "laptop",
        &HashMap::new(),
        &Default::default(),
        false,
    )
    .unwrap();
    assert_eq!(all.len(), 2);
}

#[test]
fn bulk_aux_projection_matches_large_history_fields() {
    let store = OpFixture::new();
    store.install_test_group_delivery(crate::fabric::nip29::view::TestGroupDelivery::new([
        crate::fabric::nip29::view::TestGroup::new("root").metadata("mosaico", "", "", 1),
    ]));
    store.upsert_workspace("root", "/repo/mosaico", 1).unwrap();
    let mut resumable_pk = String::new();
    for index in 0..70 {
        let pk = nostr::key::Keys::generate().public_key().to_hex();
        store
            .reserve_hook_session_for_test(&crate::state::RegisterSession {
                pubkey: pk.clone(),
                observed_harness: "codex".into(),
                agent_slug: "codex".into(),
                launch_channel_h: "root".into(),
                work_root: "root".into(),
                child_pid: Some(100 + index),
                now: 10 + index as u64,
            })
            .unwrap();
        if index == 0 {
            store
                .put_session_locator(
                    "codex",
                    crate::state::LOCATOR_NATIVE_RESUME,
                    "thread-bulk",
                    &pk,
                    50,
                )
                .unwrap();
            resumable_pk = pk.clone();
        }
        if index < 68 {
            store
                .mark_runtime_stopped(&pk, crate::state::StopReason::HeadlessExit, 60)
                .unwrap();
        }
    }

    let all = project_sessions_filtered(
        &store,
        "laptop",
        &HashMap::new(),
        &Default::default(),
        false,
    )
    .unwrap();
    assert_eq!(all.len(), 70);
    let resumable_row = all
        .iter()
        .find(|row| row["pubkey"] == resumable_pk)
        .expect("resumable row present");
    assert_eq!(resumable_row["resumable"], true);
    assert_eq!(resumable_row["state"], "offline");
    assert_eq!(resumable_row["workspaces"][0]["path"], "/repo/mosaico");

    let live_only =
        project_sessions_filtered(&store, "laptop", &HashMap::new(), &Default::default(), true)
            .unwrap();
    assert_eq!(live_only.len(), 2);
}
