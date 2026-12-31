use super::*;

fn reserve_running(state: &Arc<DaemonState>, pubkey: &str) -> Session {
    state.with_store(|store| {
        store
            .reserve_session_with_facts(
                &crate::state::RegisterSession {
                    pubkey: pubkey.into(),
                    observed_harness: "codex".into(),
                    agent_slug: "codex".into(),
                    launch_channel_h: "room".into(),
                    work_root: "room".into(),
                    child_pid: None,
                    now: 1,
                },
                &crate::state::AdmittedRuntimeFacts {
                    observed_harness: "codex".into(),
                    claimed_harness: String::new(),
                    preset: String::new(),
                    transport: "pty".into(),
                    endpoint_provenance: "launch".into(),
                },
            )
            .unwrap();
        store.get_session(pubkey).unwrap().unwrap()
    })
}

#[tokio::test]
async fn admission_revalidation_makes_explicit_absence_win_within_a_lifecycle() {
    let state = DaemonState::new_for_test().await;
    let session = reserve_running(&state, "membership-fence");
    assert!(admission_is_current(
        &state,
        &session.pubkey,
        "room",
        session.runtime_generation,
        session.lifecycle_epoch,
        true,
    ));

    state.with_store(|store| {
        store
            .grant_session_route(&session.pubkey, "room", 1)
            .unwrap();
        store
            .revoke_route_and_mark_absent(&session.pubkey, "room", 2)
            .unwrap();
    });

    assert!(!admission_is_current(
        &state,
        &session.pubkey,
        "room",
        session.runtime_generation,
        session.lifecycle_epoch,
        true,
    ));
    assert!(!admission_is_current(
        &state,
        &session.pubkey,
        "room",
        session.runtime_generation,
        session.lifecycle_epoch,
        false,
    ));
}

#[tokio::test]
async fn replay_finalizes_reserved_idle_stop_once() {
    let home = tempfile::tempdir().unwrap();
    let _env = crate::test_env::EnvGuard::set("MOSAICO_HOME", home.path());
    let state = DaemonState::new_for_test().await;
    let pty_id = "replay-idle-pty";
    let stopping = state.with_store(|store| {
        store
            .reserve_session_with_facts(
                &crate::state::RegisterSession {
                    pubkey: "replay-idle".into(),
                    observed_harness: "codex".into(),
                    agent_slug: "codex".into(),
                    launch_channel_h: "room".into(),
                    work_root: "room".into(),
                    child_pid: Some(42),
                    now: 1,
                },
                &crate::state::AdmittedRuntimeFacts {
                    observed_harness: "codex".into(),
                    claimed_harness: String::new(),
                    preset: String::new(),
                    transport: "pty".into(),
                    endpoint_provenance: "launch".into(),
                },
            )
            .unwrap();
        let running = store.get_session("replay-idle").unwrap().unwrap();
        store
            .put_session_locator(
                "codex",
                crate::state::LOCATOR_PTY,
                pty_id,
                &running.pubkey,
                2,
            )
            .unwrap();
        store
            .apply_session_presentation_edge(
                &running.pubkey,
                running.runtime_generation,
                1,
                PresentationState::Headless,
                10,
            )
            .unwrap();
        store
            .reserve_due_idle_eviction(
                &running.pubkey,
                running.runtime_generation,
                running.lifecycle_epoch,
                1,
                10 + crate::state::HEADLESS_IDLE_TIMEOUT_SECS,
            )
            .unwrap()
            .unwrap()
    });
    let exited_at = stopping.stopped_at + 1;
    crate::pty::write_metadata(&crate::pty::LaunchMetadata {
        id: pty_id.into(),
        socket: crate::pty::session_socket(pty_id)
            .to_string_lossy()
            .to_string(),
        supervisor_pid: 42,
        instance_token: "replay-instance".into(),
        child_pid: None,
        agent: "codex".into(),
        root: "room".into(),
        cwd: home.path().to_string_lossy().to_string(),
        ephemeral: false,
        command: vec!["codex".into()],
    })
    .unwrap();
    crate::pty::persist_exit_report(&crate::pty::SupervisorExitReport {
        pty_id: pty_id.into(),
        instance_token: "replay-instance".into(),
        supervisor_pid: 42,
        child_success: None,
        child_exit_code: None,
        command: Vec::new(),
        diagnostic_tail: String::new(),
        presentation: crate::pty::PresentationSnapshot {
            attached_clients: 0,
            attachment_epoch: 1,
            changed_at: exited_at,
        },
        recorded_at: exited_at,
    })
    .unwrap();

    replay_supervisor_exits(&state).await;

    let stopped = state
        .with_store(|store| store.get_session(&stopping.pubkey))
        .unwrap()
        .unwrap();
    assert_eq!(stopped.runtime_state, RuntimeState::Stopped);
    assert_eq!(stopped.stop_reason, Some(StopReason::IdleEvicted));
    assert_eq!(stopped.stopped_at, exited_at);
    assert!(crate::pty::read_exit_reports().is_empty());

    assert!(!supervisor_exited_session(
        &state,
        &stopped,
        None,
        crate::pty::PresentationSnapshot::default(),
        exited_at + 1,
    )
    .await
    .unwrap());
    let replayed = state
        .with_store(|store| store.get_session(&stopping.pubkey))
        .unwrap()
        .unwrap();
    assert_eq!(replayed.stop_reason, Some(StopReason::IdleEvicted));
    assert_eq!(replayed.stopped_at, exited_at);
}

/// An explicit leave leaves a removed route with member standing, which is
/// exactly durable cleanup work. While the leave runs, its presence
/// withdrawal must reach the relay before the member is removed, so standing
/// repair leaves that pair alone; once the leave is gone (or after a crash),
/// cleanup owns it again.
#[tokio::test]
async fn standing_cleanup_waits_for_an_explicit_leave_in_flight() {
    let state = DaemonState::new_for_test().await;
    let session = reserve_running(&state, "leaving");
    let due = state.with_store(|store| {
        store
            .commit_confirmed_session_admission(
                &session.pubkey,
                "room",
                session.runtime_generation,
                session.lifecycle_epoch,
                2,
            )
            .unwrap();
        store
            .begin_route_leave(&session.pubkey, "room")
            .unwrap()
            .expect("route");
        store
            .get_session_standing(&session.pubkey, "room")
            .unwrap()
            .unwrap()
    });

    let leaving = state.begin_leaving(&session.pubkey, "room");
    assert!(!standing::cleanup_still_due(&state, &due).unwrap());
    drop(leaving);
    assert!(standing::cleanup_still_due(&state, &due).unwrap());
}
