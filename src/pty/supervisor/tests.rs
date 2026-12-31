use super::*;
use crate::pty::{PresentationSnapshot, SupervisorWatchEvent};
use std::io::{BufRead, BufReader};

fn spawn_test_supervisor(
    id: &str,
    socket: PathBuf,
    cwd: PathBuf,
    command: Vec<String>,
) -> std::thread::JoinHandle<Result<()>> {
    crate::pty::write_metadata(&crate::pty::LaunchMetadata {
        id: id.to_string(),
        socket: socket.to_string_lossy().to_string(),
        supervisor_pid: std::process::id(),
        instance_token: "test-token".to_string(),
        child_pid: None,
        agent: "test-agent".to_string(),
        root: cwd.to_string_lossy().to_string(),
        cwd: cwd.to_string_lossy().to_string(),
        ephemeral: false,
        command: command.clone(),
    })
    .unwrap();
    let args = SupervisorArgs {
        id: id.to_string(),
        instance_token: "test-token".to_string(),
        socket: socket.clone(),
        cwd,
        agent: "test-agent".to_string(),
        channel: None,
        session_name: None,
        ephemeral: false,
        command,
    };
    let handle = std::thread::spawn(move || run_supervisor(args));
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if crate::pty::client::startup_ready(socket.to_str().unwrap()) {
            return handle;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("supervisor did not become ready at {}", socket.display());
}

fn open_watch(socket: &std::path::Path) -> BufReader<UnixStream> {
    let mut stream = UnixStream::connect(socket).expect("connect watch");
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    stream.write_all(b"WATCH\n").unwrap();
    stream.flush().unwrap();
    BufReader::new(stream)
}

fn read_event(reader: &mut BufReader<UnixStream>) -> Option<SupervisorWatchEvent> {
    let mut line = String::new();
    let n = reader.read_line(&mut line).unwrap();
    if n == 0 {
        return None;
    }
    Some(serde_json::from_str(line.trim()).expect("valid watch event"))
}

#[test]
fn watch_streams_presentation_transitions_and_exit_report_with_low_latency() {
    let home = tempfile::tempdir().unwrap();
    let _env = crate::test_env::EnvGuard::set("MOSAICO_HOME", home.path());
    let socket = home.path().join("watch-test.sock");
    let handle = spawn_test_supervisor(
        "watch-test",
        socket.clone(),
        home.path().to_path_buf(),
        vec!["/bin/sh".into(), "-c".into(), "exec /bin/cat".into()],
    );

    let mut watch = open_watch(&socket);
    let initial = read_event(&mut watch).expect("initial presentation snapshot");
    assert!(matches!(
        initial,
        SupervisorWatchEvent::Presentation {
            presentation: PresentationSnapshot {
                attached_clients: 0,
                attachment_epoch: 0,
                ..
            }
        }
    ));

    // Verify control RPC latency is sub-5ms while supervisor is idle in poll(2).
    let mut best_rpc = Duration::MAX;
    for _ in 0..5 {
        let rpc_start = Instant::now();
        let snap = crate::pty::presentation_observation(socket.to_str().unwrap()).unwrap();
        let rpc_elapsed = rpc_start.elapsed();
        assert_eq!(snap.attached_clients, 0);
        best_rpc = best_rpc.min(rpc_elapsed);
    }
    assert!(
        best_rpc < Duration::from_millis(5),
        "idle supervisor PRESENTATION RPC best latency was {best_rpc:?}, expected <5ms"
    );

    // Attach/detach and verify WATCH delivers Presentation transitions in <5ms
    // (best of 3 cycles to avoid a single OS scheduling hiccup under test load).
    let mut best_watch = Duration::MAX;
    let mut expected_epoch = 0_u64;
    for _ in 0..3 {
        let attach_start = Instant::now();
        let mut attached = crate::pty::attach_stream(socket.to_str().unwrap(), 24, 80).unwrap();
        let headed = read_event(&mut watch).expect("headed event");
        let attach_elapsed = attach_start.elapsed();
        expected_epoch += 1;
        assert!(matches!(
            headed,
            SupervisorWatchEvent::Presentation {
                presentation: PresentationSnapshot {
                    attached_clients: 1,
                    attachment_epoch,
                    ..
                }
            } if attachment_epoch == expected_epoch
        ));

        let detach_start = Instant::now();
        attached.shutdown();
        drop(attached);
        let headless = read_event(&mut watch).expect("headless event");
        let detach_elapsed = detach_start.elapsed();
        expected_epoch += 1;
        assert!(matches!(
            headless,
            SupervisorWatchEvent::Presentation {
                presentation: PresentationSnapshot {
                    attached_clients: 0,
                    attachment_epoch,
                    ..
                }
            } if attachment_epoch == expected_epoch
        ));
        best_watch = best_watch.min(attach_elapsed).min(detach_elapsed);
    }
    assert!(
        best_watch < Duration::from_millis(5),
        "WATCH presentation transition best latency was {best_watch:?}, expected <5ms"
    );

    // Terminate the child and verify ExitReport arrives.
    let exit_start = Instant::now();
    crate::pty::kill(socket.to_str().unwrap()).unwrap();
    let exit_event = read_event(&mut watch).expect("exit watch event");
    let exit_elapsed = exit_start.elapsed();
    match exit_event {
        SupervisorWatchEvent::Exit { report } => {
            assert_eq!(report.pty_id, "watch-test");
            assert_eq!(report.presentation.attached_clients, 0);
            assert_eq!(report.presentation.attachment_epoch, expected_epoch);
        }
        other => panic!("expected exit watch event, got {other:?}"),
    }
    assert!(
        exit_elapsed < Duration::from_secs(2),
        "WATCH exit delivery took {exit_elapsed:?}"
    );
    assert!(
        read_event(&mut watch).is_none(),
        "watch stream must reach EOF after Exit frame"
    );

    handle.join().unwrap().unwrap();
}

#[test]
fn sigchld_wakes_idle_supervisor_on_child_exit_without_polling() {
    let home = tempfile::tempdir().unwrap();
    let _env = crate::test_env::EnvGuard::set("MOSAICO_HOME", home.path());
    let socket = home.path().join("sigchld-test.sock");
    let gate = home.path().join("release");
    let cmd = format!(
        "while [ ! -f '{}' ]; do sleep 0.01; done; exit 0",
        gate.display()
    );
    let handle = spawn_test_supervisor(
        "sigchld-test",
        socket.clone(),
        home.path().to_path_buf(),
        vec!["/bin/sh".into(), "-c".into(), cmd],
    );

    let mut watch = open_watch(&socket);
    assert!(matches!(
        read_event(&mut watch),
        Some(SupervisorWatchEvent::Presentation { .. })
    ));

    let exit_start = Instant::now();
    std::fs::write(&gate, b"go").unwrap();
    let event = read_event(&mut watch).expect("child exit event");
    let elapsed = exit_start.elapsed();
    match event {
        SupervisorWatchEvent::Exit { report } => {
            assert_eq!(report.pty_id, "sigchld-test");
            assert_eq!(report.child_success, Some(true));
            assert_eq!(report.child_exit_code, Some(0));
        }
        other => panic!("expected exit event, got {other:?}"),
    }
    assert!(
        elapsed < Duration::from_millis(500),
        "SIGCHLD child exit wakeup took {elapsed:?}"
    );

    handle.join().unwrap().unwrap();
    assert!(
        crate::pty::read_exit_report("sigchld-test", "test-token").is_some(),
        ".exit.json must still be persisted for daemon-downtime replay"
    );
    let report = crate::pty::read_exit_report("sigchld-test", "test-token").unwrap();
    crate::pty::remove_exit_report(&report);
}

#[test]
fn watchers_prune_disconnected_peer_via_poll_events() {
    let wake = WakePipe::new().unwrap();
    let watchers = Watchers::new(wake);
    let (supervisor_end, daemon_end) = UnixStream::pair().unwrap();
    watchers.add(supervisor_end, PresentationSnapshot::default());
    assert_eq!(watchers.count(), 1);

    drop(daemon_end);
    let entries = watchers.poll_entries();
    assert_eq!(entries.len(), 1);
    let (fd, events) = entries[0];
    let mut pfd = [libc::pollfd {
        fd,
        events,
        revents: 0,
    }];
    let rc = unsafe { libc::poll(pfd.as_mut_ptr(), 1, 500) };
    assert!(rc > 0);
    watchers.handle_poll_events(&[(fd, pfd[0].revents)]);
    assert_eq!(watchers.count(), 0);
}
