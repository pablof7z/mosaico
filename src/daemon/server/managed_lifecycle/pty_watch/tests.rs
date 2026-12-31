use super::*;
use crate::pty::{PresentationSnapshot, SupervisorExitReport, SupervisorWatchEvent};
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::net::UnixListener;

fn reserve_pty_session(
    state: &Arc<DaemonState>,
    pubkey: &str,
    pty_id: &str,
    child_pid: Option<i32>,
) -> Session {
    state.with_store(|store| {
        store
            .reserve_session_with_facts(
                &crate::state::RegisterSession {
                    pubkey: pubkey.into(),
                    observed_harness: "codex".into(),
                    agent_slug: "codex".into(),
                    launch_channel_h: "room".into(),
                    work_root: "room".into(),
                    child_pid,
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
        store
            .put_session_locator("codex", crate::state::LOCATOR_PTY, pty_id, pubkey, 1)
            .unwrap();
        store.get_session(pubkey).unwrap().unwrap()
    })
}

async fn wait_for_session<F>(
    state: &Arc<DaemonState>,
    pubkey: &str,
    timeout: Duration,
    mut predicate: F,
) -> Session
where
    F: FnMut(&Session) -> bool,
{
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let session = state
            .with_store(|store| store.get_session(pubkey))
            .unwrap()
            .unwrap();
        if predicate(&session) {
            return session;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for session {pubkey}; last state: {session:?}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test]
async fn watch_rejection_is_retained_without_legacy_presentation_polling() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("watch-rejected.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let pty_id = socket.to_string_lossy().to_string();

    let watch_rejects = Arc::new(AtomicUsize::new(0));
    let watch_rejects_server = watch_rejects.clone();
    let server = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let mut reader = BufReader::new(stream);
            let mut line = String::new();
            if reader.read_line(&mut line).await.unwrap_or(0) == 0 {
                continue;
            }
            assert_eq!(line.trim(), "WATCH");
            watch_rejects_server.fetch_add(1, Ordering::SeqCst);
        }
    });

    let state = DaemonState::new_for_test().await;
    let session = reserve_pty_session(&state, "watch-rejected-pk", &pty_id, None);
    watch_pty_with_instance(
        &state,
        session.pubkey.clone(),
        session.runtime_generation,
        pty_id,
        None,
    );

    let retained = wait_for_session(&state, "watch-rejected-pk", Duration::from_secs(2), |s| {
        s.presentation_state == PresentationState::Unavailable
    })
    .await;
    assert_eq!(retained.runtime_state, RuntimeState::Running);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(watch_rejects.load(Ordering::SeqCst), 1);

    state
        .runtime
        .pty_watchers
        .evict_session(&session.pubkey, session.runtime_generation);
    server.abort();
}

#[tokio::test]
async fn watch_eof_settles_without_reconnect_polling() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("watch-eof.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let pty_id = socket.to_string_lossy().to_string();

    let watch_requests = Arc::new(AtomicUsize::new(0));
    let watch_requests_server = watch_requests.clone();
    let server = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let mut reader = BufReader::new(stream);
            let mut line = String::new();
            if reader.read_line(&mut line).await.unwrap_or(0) == 0 {
                continue;
            }
            match line.trim() {
                "WATCH" => {
                    watch_requests_server.fetch_add(1, Ordering::SeqCst);
                    let event = SupervisorWatchEvent::Presentation {
                        presentation: PresentationSnapshot::default(),
                    };
                    let mut payload = serde_json::to_string(&event).unwrap();
                    payload.push('\n');
                    reader
                        .get_mut()
                        .write_all(payload.as_bytes())
                        .await
                        .unwrap();
                }
                "PRESENTATION" => {
                    let mut payload =
                        serde_json::to_string(&PresentationSnapshot::default()).unwrap();
                    payload.push('\n');
                    reader
                        .get_mut()
                        .write_all(payload.as_bytes())
                        .await
                        .unwrap();
                }
                command => panic!("unexpected command {command:?}"),
            }
        }
    });

    let state = DaemonState::new_for_test().await;
    let session = reserve_pty_session(&state, "watch-eof-pk", &pty_id, None);
    watch_pty_with_instance(
        &state,
        session.pubkey.clone(),
        session.runtime_generation,
        pty_id,
        None,
    );

    wait_for_session(&state, "watch-eof-pk", Duration::from_secs(2), |session| {
        session.presentation_state == PresentationState::Unavailable
    })
    .await;
    tokio::time::sleep(Duration::from_millis(750)).await;
    assert_eq!(watch_requests.load(Ordering::SeqCst), 1);

    state
        .runtime
        .pty_watchers
        .evict_session(&session.pubkey, session.runtime_generation);
    server.abort();
}

#[tokio::test]
async fn watch_consumer_applies_presentation_transitions_and_exit_report() {
    let home = tempfile::tempdir().unwrap();
    let _env = crate::test_env::EnvGuard::set("MOSAICO_HOME", home.path());
    let socket = home.path().join("watch-consumer.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let pty_id = socket.to_string_lossy().to_string();

    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<SupervisorWatchEvent>();
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        reader.read_line(&mut line).await.unwrap();
        assert_eq!(line.trim(), "WATCH");
        while let Some(event) = rx.recv().await {
            let terminal = matches!(
                &event,
                SupervisorWatchEvent::Exit { report }
                    if report.instance_token == "watch-instance"
            );
            let mut payload = serde_json::to_string(&event).unwrap();
            payload.push('\n');
            reader
                .get_mut()
                .write_all(payload.as_bytes())
                .await
                .unwrap();
            reader.get_mut().flush().await.unwrap();
            if terminal {
                break;
            }
        }
    });

    let state = DaemonState::new_for_test().await;
    let session = reserve_pty_session(&state, "watch-pk", &pty_id, Some(123));
    watch_pty_with_instance(
        &state,
        session.pubkey.clone(),
        session.runtime_generation,
        pty_id.clone(),
        Some(ExpectedSupervisorInstance {
            pty_id: pty_id.clone(),
            instance_token: "watch-instance".into(),
            supervisor_pid: 123,
        }),
    );

    tx.send(SupervisorWatchEvent::Exit {
        report: SupervisorExitReport {
            pty_id: pty_id.clone(),
            instance_token: "foreign-instance".into(),
            supervisor_pid: 123,
            child_success: Some(true),
            child_exit_code: Some(0),
            command: vec!["codex".into()],
            diagnostic_tail: String::new(),
            presentation: PresentationSnapshot::default(),
            recorded_at: 9,
        },
    })
    .unwrap();
    tokio::time::sleep(Duration::from_millis(25)).await;
    let retained = state
        .with_store(|store| store.get_session("watch-pk"))
        .unwrap()
        .unwrap();
    assert_eq!(retained.runtime_state, RuntimeState::Running);

    tx.send(SupervisorWatchEvent::Presentation {
        presentation: PresentationSnapshot {
            attached_clients: 0,
            attachment_epoch: 0,
            changed_at: 10,
        },
    })
    .unwrap();
    let headless = wait_for_session(&state, "watch-pk", Duration::from_secs(2), |s| {
        s.presentation_state == PresentationState::Headless
    })
    .await;
    assert!(headless.idle_deadline > 0);

    tx.send(SupervisorWatchEvent::Presentation {
        presentation: PresentationSnapshot {
            attached_clients: 1,
            attachment_epoch: 1,
            changed_at: 11,
        },
    })
    .unwrap();
    let headed = wait_for_session(&state, "watch-pk", Duration::from_secs(2), |s| {
        s.presentation_state == PresentationState::Headed
    })
    .await;
    assert_eq!(headed.idle_deadline, 0);

    tx.send(SupervisorWatchEvent::Exit {
        report: SupervisorExitReport {
            pty_id,
            instance_token: "watch-instance".into(),
            supervisor_pid: 123,
            child_success: Some(true),
            child_exit_code: Some(0),
            command: vec!["codex".into()],
            diagnostic_tail: String::new(),
            presentation: PresentationSnapshot {
                attached_clients: 1,
                attachment_epoch: 1,
                changed_at: 12,
            },
            recorded_at: 12,
        },
    })
    .unwrap();
    let stopped = wait_for_session(&state, "watch-pk", Duration::from_secs(2), |s| {
        s.runtime_state == RuntimeState::Stopped
    })
    .await;
    assert_eq!(stopped.stop_reason, Some(StopReason::AttachedCleanExit));
    server.await.unwrap();
}

#[tokio::test]
async fn exit_report_must_match_bound_token_and_runtime_generation() {
    let state = DaemonState::new_for_test().await;
    let pty_id = "reused-endpoint";
    let first = reserve_pty_session(&state, "reused-pk", pty_id, Some(123));
    let expected = ExpectedSupervisorInstance {
        pty_id: pty_id.into(),
        instance_token: "current-token".into(),
        supervisor_pid: 123,
    };
    let report = |instance_token: &str| SupervisorExitReport {
        pty_id: pty_id.into(),
        instance_token: instance_token.into(),
        supervisor_pid: 123,
        child_success: Some(true),
        child_exit_code: Some(0),
        command: vec!["codex".into()],
        diagnostic_tail: String::new(),
        presentation: PresentationSnapshot {
            attached_clients: 0,
            attachment_epoch: 1,
            changed_at: 12,
        },
        recorded_at: 12,
    };

    apply_exit_report(
        &state,
        &first.pubkey,
        first.runtime_generation,
        Some(&expected),
        report("stale-token"),
    )
    .await;
    let retained = state
        .with_store(|store| store.get_session(&first.pubkey))
        .unwrap()
        .unwrap();
    assert_eq!(retained.runtime_state, RuntimeState::Running);

    assert!(state
        .with_store(|store| store.mark_runtime_stopped_if_generation(
            &first.pubkey,
            first.runtime_generation,
            StopReason::Unknown,
            13,
        ))
        .unwrap());
    let replacement = reserve_pty_session(&state, "reused-pk", pty_id, Some(456));
    assert!(replacement.runtime_generation > first.runtime_generation);
    apply_exit_report(
        &state,
        &first.pubkey,
        first.runtime_generation,
        Some(&expected),
        report("current-token"),
    )
    .await;
    let retained = state
        .with_store(|store| store.get_session(&first.pubkey))
        .unwrap()
        .unwrap();
    assert_eq!(retained.runtime_generation, replacement.runtime_generation);
    assert_eq!(retained.runtime_state, RuntimeState::Running);
}

#[test]
fn foreign_exit_report_does_not_end_current_pty_watch() {
    let home = tempfile::tempdir().unwrap();
    let _env = crate::test_env::EnvGuard::set("MOSAICO_HOME", home.path());
    let expected = ExpectedSupervisorInstance {
        pty_id: "reused-endpoint".into(),
        instance_token: "current-token".into(),
        supervisor_pid: 123,
    };
    let report = |instance_token: &str| SupervisorExitReport {
        pty_id: expected.pty_id.clone(),
        instance_token: instance_token.into(),
        supervisor_pid: 123,
        child_success: Some(true),
        child_exit_code: Some(0),
        command: Vec::new(),
        diagnostic_tail: String::new(),
        presentation: PresentationSnapshot::default(),
        recorded_at: 12,
    };
    crate::pty::persist_exit_report(&report("foreign-token")).unwrap();

    assert!(read_bound_exit_report(&expected.pty_id, Some(&expected)).is_none());

    let current = report("current-token");
    crate::pty::persist_exit_report(&current).unwrap();
    assert_eq!(
        read_bound_exit_report(&expected.pty_id, Some(&expected)),
        Some(current)
    );
}

#[tokio::test]
async fn socket_watch_closes_registration_race_and_observes_creation() {
    let dir = tempfile::tempdir().unwrap();
    let registry = PtyWatchRegistry::new();
    let missing = dir.path().join("missing.sock");
    let missing_guard = registry.register_socket(1, missing, true);
    tokio::time::timeout(Duration::from_secs(1), missing_guard.notified())
        .await
        .expect("missing socket notification must be retained");
    drop(missing_guard);

    let created = dir.path().join("created.sock");
    let created_guard = registry.register_socket(2, created.clone(), false);
    let _listener = UnixListener::bind(&created).unwrap();
    tokio::time::timeout(Duration::from_secs(1), created_guard.notified())
        .await
        .expect("socket creation event must wake the watcher");
}

#[test]
fn socket_directory_watch_is_released_after_last_socket_guard() {
    let dir = tempfile::tempdir().unwrap();
    let registry = PtyWatchRegistry::new();
    let first = registry.register_socket(1, dir.path().join("one.sock"), false);
    let second = registry.register_socket(2, dir.path().join("two.sock"), false);

    {
        let watcher = registry
            .socket_dir
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        assert_eq!(watcher.watched_dirs.get(dir.path()), Some(&2));
    }
    drop(first);
    {
        let watcher = registry
            .socket_dir
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        assert_eq!(watcher.watched_dirs.get(dir.path()), Some(&1));
    }
    drop(second);
    let watcher = registry
        .socket_dir
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    assert!(watcher.watched_dirs.is_empty());
}

#[tokio::test]
async fn failed_pty_watch_immediately_persists_unavailable_and_clears_idle() {
    let state = DaemonState::new_for_test().await;
    let pubkey = "unreachable-pty";
    let session = reserve_pty_session(
        &state,
        pubkey,
        "missing-presentation-socket",
        Some(std::process::id() as i32),
    );
    state.with_store(|store| {
        store
            .apply_session_presentation_edge(
                pubkey,
                session.runtime_generation,
                1,
                PresentationState::Headless,
                2,
            )
            .unwrap();
    });

    watch_pty(
        &state,
        session.pubkey.clone(),
        session.runtime_generation,
        "missing-presentation-socket".into(),
    );

    let retained = wait_for_session(&state, pubkey, Duration::from_secs(2), |s| {
        s.presentation_state == PresentationState::Unavailable
    })
    .await;
    assert_eq!(retained.runtime_state, RuntimeState::Running);
    assert_eq!(retained.idle_deadline, 0);

    state
        .runtime
        .pty_watchers
        .evict_session(&session.pubkey, session.runtime_generation);
}

#[tokio::test]
async fn watch_consumer_stops_session_as_crash_when_supervisor_is_gone() {
    let home = tempfile::tempdir().unwrap();
    let _env = crate::test_env::EnvGuard::set("MOSAICO_HOME", home.path());
    let pty_id = "recycled-gone-pty";
    crate::pty::write_metadata(&crate::pty::LaunchMetadata {
        id: pty_id.into(),
        socket: home.path().join("gone.sock").to_string_lossy().into(),
        // Current test process is not `__pty-supervisor`, so owned_supervisor_state
        // proves the original supervisor exited and its PID was recycled (`Gone`).
        supervisor_pid: std::process::id(),
        instance_token: "token-gone".into(),
        child_pid: None,
        agent: "codex".into(),
        root: "room".into(),
        cwd: home.path().to_string_lossy().into(),
        ephemeral: false,
        command: vec!["codex".into()],
    })
    .unwrap();

    let state = DaemonState::new_for_test().await;
    let session = reserve_pty_session(&state, "gone-pk", pty_id, None);
    watch_pty(
        &state,
        session.pubkey.clone(),
        session.runtime_generation,
        pty_id.into(),
    );

    let stopped = wait_for_session(&state, "gone-pk", Duration::from_secs(2), |s| {
        s.runtime_state == RuntimeState::Stopped
    })
    .await;
    assert_eq!(stopped.stop_reason, Some(StopReason::Crash));
}
