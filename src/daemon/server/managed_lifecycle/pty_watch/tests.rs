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
async fn pre_upgrade_supervisor_rejecting_watch_with_eof_is_never_reaped() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("legacy-supervisor.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let pty_id = socket.to_string_lossy().to_string();

    let presentation_calls = Arc::new(AtomicUsize::new(0));
    let presentation_calls_server = presentation_calls.clone();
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
            match line.trim() {
                "WATCH" => {
                    // Legacy pre-upgrade supervisor does not recognize WATCH
                    // and immediately closes the connection with EOF.
                    watch_rejects_server.fetch_add(1, Ordering::SeqCst);
                }
                "PRESENTATION" => {
                    let call = presentation_calls_server.fetch_add(1, Ordering::SeqCst);
                    let snap = if call == 0 {
                        PresentationSnapshot {
                            attached_clients: 1,
                            attachment_epoch: 3,
                            changed_at: 100,
                        }
                    } else {
                        PresentationSnapshot {
                            attached_clients: 0,
                            attachment_epoch: 4,
                            changed_at: 101,
                        }
                    };
                    let mut payload = serde_json::to_string(&snap).unwrap();
                    payload.push('\n');
                    let _ = reader.get_mut().write_all(payload.as_bytes()).await;
                    let _ = reader.get_mut().flush().await;
                }
                _ => {}
            }
        }
    });

    let state = DaemonState::new_for_test().await;
    let session = reserve_pty_session(&state, "legacy-pk", &pty_id, None);

    watch_pty_with_intervals(
        &state,
        session.pubkey.clone(),
        session.runtime_generation,
        pty_id,
        Duration::from_millis(25),
        Duration::from_millis(25),
    );

    // First PRESENTATION fallback transitions the live session to Headed.
    let headed = wait_for_session(&state, "legacy-pk", Duration::from_secs(2), |s| {
        s.presentation_state == PresentationState::Headed
    })
    .await;
    assert_eq!(headed.runtime_state, RuntimeState::Running);
    assert_eq!(headed.attachment_epoch, 3);
    assert_eq!(watch_rejects.load(Ordering::SeqCst), 1);

    // Subsequent legacy PRESENTATION poll transitions it to Headless without
    // ever reaping the live session or retrying WATCH.
    let headless = wait_for_session(&state, "legacy-pk", Duration::from_secs(2), |s| {
        s.presentation_state == PresentationState::Headless
    })
    .await;
    assert_eq!(headless.runtime_state, RuntimeState::Running);
    assert_eq!(headless.attachment_epoch, 4);
    assert_eq!(watch_rejects.load(Ordering::SeqCst), 1);
    assert!(presentation_calls.load(Ordering::SeqCst) >= 2);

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
            let mut payload = serde_json::to_string(&event).unwrap();
            payload.push('\n');
            reader
                .get_mut()
                .write_all(payload.as_bytes())
                .await
                .unwrap();
            reader.get_mut().flush().await.unwrap();
            if matches!(event, SupervisorWatchEvent::Exit { .. }) {
                break;
            }
        }
    });

    let state = DaemonState::new_for_test().await;
    let session = reserve_pty_session(&state, "watch-pk", &pty_id, None);
    watch_pty(
        &state,
        session.pubkey.clone(),
        session.runtime_generation,
        pty_id.clone(),
    );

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
