use super::*;

#[test]
fn endpoint_socket_comes_from_launch_metadata() {
    let home = tempfile::tempdir().unwrap();
    let _guard = crate::test_env::EnvGuard::set("MOSAICO_HOME", home.path());
    let meta = LaunchMetadata {
        id: "pty-1".into(),
        socket: "/tmp/pty-1.sock".into(),
        supervisor_pid: 42,
        instance_token: "token-1".into(),
        child_pid: None,
        agent: "agent".into(),
        root: "/tmp".into(),
        cwd: "/tmp".into(),
        ephemeral: false,
        command: vec!["codex".into()],
    };
    write_metadata(&meta).unwrap();

    assert_eq!(
        read_metadata("pty-1").map(|m| m.socket),
        Some("/tmp/pty-1.sock".into())
    );
    assert_eq!(endpoint_socket("pty-1"), Some("/tmp/pty-1.sock".into()));
    assert_eq!(
        endpoint_socket("/tmp/direct.sock"),
        Some("/tmp/direct.sock".into())
    );
    assert_eq!(endpoint_socket("acp-1"), None);
    assert!(read_metadata("").is_none());
    assert!(read_metadata("../pty-1").is_none());
    assert!(read_metadata("sub/pty-1").is_none());
}

#[test]
fn old_instance_cleanup_preserves_replacement_metadata() {
    let home = tempfile::tempdir().unwrap();
    let _guard = crate::test_env::EnvGuard::set("MOSAICO_HOME", home.path());
    let metadata = |instance_token: &str| LaunchMetadata {
        id: "reused-pty".into(),
        socket: "/tmp/reused-pty.sock".into(),
        supervisor_pid: 42,
        instance_token: instance_token.into(),
        child_pid: None,
        agent: "agent".into(),
        root: "/tmp".into(),
        cwd: "/tmp".into(),
        ephemeral: false,
        command: vec!["codex".into()],
    };
    write_metadata(&metadata("old-token")).unwrap();
    write_metadata(&metadata("new-token")).unwrap();

    assert!(!remove_metadata_if_instance("reused-pty", "old-token").unwrap());
    assert_eq!(
        read_metadata("reused-pty").map(|metadata| metadata.instance_token),
        Some("new-token".into())
    );
}

#[test]
fn tracked_termination_refuses_replacement_supervisor_pid() {
    let home = tempfile::tempdir().unwrap();
    let _guard = crate::test_env::EnvGuard::set("MOSAICO_HOME", home.path());
    let metadata = LaunchMetadata {
        id: "reused-pty".into(),
        socket: "/tmp/reused-pty.sock".into(),
        supervisor_pid: 84,
        instance_token: "replacement-token".into(),
        child_pid: None,
        agent: "agent".into(),
        root: "/tmp".into(),
        cwd: "/tmp".into(),
        ephemeral: false,
        command: vec!["codex".into()],
    };
    write_metadata(&metadata).unwrap();

    assert!(!terminate_owned_supervisor_instance("reused-pty", 42).unwrap());
    let retained = read_metadata("reused-pty").unwrap();
    assert_eq!(retained.supervisor_pid, metadata.supervisor_pid);
    assert_eq!(retained.instance_token, metadata.instance_token);
}

#[test]
fn metadata_readers_never_observe_child_pid_replacement_gap() {
    let home = tempfile::tempdir().unwrap();
    let _guard = crate::test_env::EnvGuard::set("MOSAICO_HOME", home.path());
    let metadata = LaunchMetadata {
        id: "atomic-pty".into(),
        socket: "/tmp/atomic-pty.sock".into(),
        supervisor_pid: 42,
        instance_token: "atomic-token".into(),
        child_pid: None,
        agent: "agent".into(),
        root: "/tmp".into(),
        cwd: "/tmp".into(),
        ephemeral: false,
        command: vec!["codex".into()],
    };
    write_metadata(&metadata).unwrap();

    std::thread::scope(|scope| {
        scope.spawn(|| {
            for child_pid in 1..=500 {
                record_child_pid("atomic-pty", "atomic-token", Some(child_pid)).unwrap();
            }
        });
        for _ in 0..2_000 {
            assert!(read_metadata("atomic-pty").is_some());
        }
    });
}

#[test]
fn cleanup_racing_replacement_preserves_replacement_identity_and_socket() {
    let home = tempfile::tempdir().unwrap();
    let _guard = crate::test_env::EnvGuard::set("MOSAICO_HOME", home.path());
    let socket = home.path().join("reused.sock");
    let metadata = |instance_token: &str| LaunchMetadata {
        id: "racing-pty".into(),
        socket: socket.to_string_lossy().to_string(),
        supervisor_pid: 42,
        instance_token: instance_token.into(),
        child_pid: None,
        agent: "agent".into(),
        root: "/tmp".into(),
        cwd: "/tmp".into(),
        ephemeral: false,
        command: vec!["codex".into()],
    };

    for _ in 0..100 {
        std::fs::write(&socket, b"socket").unwrap();
        write_metadata(&metadata("old-token")).unwrap();
        let barrier = std::sync::Barrier::new(2);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                barrier.wait();
                let _ = remove_metadata_if_instance("racing-pty", "old-token").unwrap();
            });
            barrier.wait();
            write_metadata(&metadata("new-token")).unwrap();
        });

        assert_eq!(
            read_metadata("racing-pty").map(|metadata| metadata.instance_token),
            Some("new-token".into())
        );
        assert!(!remove_socket_if_instance("racing-pty", "old-token", &socket).unwrap());
        assert!(socket.exists());
    }
}

#[test]
fn read_metadata_rejects_mismatched_embedded_id() {
    let home = tempfile::tempdir().unwrap();
    let _guard = crate::test_env::EnvGuard::set("MOSAICO_HOME", home.path());
    std::fs::create_dir_all(session_dir()).unwrap();
    let mismatched = LaunchMetadata {
        id: "other-id".into(),
        socket: "/tmp/other.sock".into(),
        supervisor_pid: 42,
        instance_token: "token-other".into(),
        child_pid: None,
        agent: "agent".into(),
        root: "/tmp".into(),
        cwd: "/tmp".into(),
        ephemeral: false,
        command: vec!["codex".into()],
    };
    std::fs::write(
        metadata_path("expected-id"),
        serde_json::to_vec_pretty(&mismatched).unwrap(),
    )
    .unwrap();

    assert!(read_metadata("expected-id").is_none());
}

#[cfg(unix)]
#[test]
fn socket_path_stays_short_for_long_mosaico_home() {
    use std::os::unix::ffi::OsStrExt;

    let mosaico_home = std::path::Path::new(
        "/var/folders/kx/13lj0yd976x0tn90z1ntqbn80000gn/T/mosaico-e2e/mosaico-b/mosaico",
    );
    let path = socket_dir_for(mosaico_home, 501).join("testing-lead-1783399436-28334.sock");

    assert!(path.as_os_str().as_bytes().len() < 100);
}

#[test]
fn ownership_requires_exact_endpoint_and_instance_token_arguments() {
    let command =
        "/opt/mosaico __pty-supervisor --id grok-123-456 --instance-token token-2 -- echo";
    assert!(command_owns_endpoint(command, "grok-123-456", "token-2"));
    assert!(!command_owns_endpoint(command, "grok-123-45", "token-2"));
    assert!(!command_owns_endpoint(command, "grok-123-456", "token"));
    assert!(!command_owns_endpoint(
        "/opt/mosaico unrelated -- __pty-supervisor --id grok-123-456 --instance-token token-2",
        "grok-123-456",
        "token-2"
    ));
    assert!(!command_owns_endpoint(
        "/opt/mosaico __pty-supervisor --id other --instance-token other -- --id grok-123-456 --instance-token token-2",
        "grok-123-456",
        "token-2"
    ));
    assert!(command_owns_endpoint(
        "/opt/mosaico __pty-supervisor --id grok-123-456 --instance-token token-2 --cwd /Users/bob/Bob's Repo -- echo",
        "grok-123-456",
        "token-2"
    ));
}

#[test]
fn signaling_an_already_exited_owned_process_is_success() {
    signal(i32::MAX, nix::sys::signal::Signal::SIGTERM).unwrap();
}

#[cfg(unix)]
#[test]
fn owned_child_fallback_escalates_past_ignored_hup() {
    use portable_pty::{native_pty_system, CommandBuilder, PtySize};

    let pair = native_pty_system()
        .openpty(PtySize {
            rows: 24,
            cols: 80,
            pixel_width: 0,
            pixel_height: 0,
        })
        .unwrap();
    let mut command = CommandBuilder::new("/bin/sh");
    command.args(["-c", "trap '' HUP; exec /bin/sleep 60"]);
    let mut child = pair.slave.spawn_command(command).unwrap();
    let pid = i32::try_from(child.process_id().unwrap()).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(100));

    terminate_owned_child(pid).unwrap();

    assert!(child.try_wait().unwrap().is_some());
}

#[cfg(unix)]
#[test]
fn recycled_pid_owned_by_unrelated_process_is_reported_gone() {
    let home = tempfile::tempdir().unwrap();
    let _guard = crate::test_env::EnvGuard::set("MOSAICO_HOME", home.path());
    let meta = LaunchMetadata {
        id: "recycled-pty".into(),
        socket: "/tmp/recycled-pty.sock".into(),
        supervisor_pid: std::process::id(),
        instance_token: "token-recycled".into(),
        child_pid: None,
        agent: "agent".into(),
        root: "/tmp".into(),
        cwd: "/tmp".into(),
        ephemeral: false,
        command: vec!["codex".into()],
    };
    write_metadata(&meta).unwrap();
    let state = owned_supervisor_state("recycled-pty").unwrap();
    assert_eq!(state, OwnedSupervisorState::Gone);
}
