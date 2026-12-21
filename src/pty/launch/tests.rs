use super::*;
use std::process::Command;

#[test]
fn launch_owned_environment_wins_over_inherited_removals() {
    let mut command = Command::new("/usr/bin/true");
    let env = vec![("MOSAICO_ENDPOINT_ID".into(), "launch-endpoint".into())];
    let env_remove = vec!["MOSAICO_ENDPOINT_ID".into(), "CODEX_THREAD_ID".into()];

    apply_child_env(&mut command, &env, &env_remove);

    let effective = command
        .get_envs()
        .map(|(key, value)| (key.to_owned(), value.map(ToOwned::to_owned)))
        .collect::<std::collections::HashMap<_, _>>();
    assert_eq!(
        effective.get(std::ffi::OsStr::new("MOSAICO_ENDPOINT_ID")),
        Some(&Some(std::ffi::OsString::from("launch-endpoint")))
    );
    assert_eq!(
        effective.get(std::ffi::OsStr::new("CODEX_THREAD_ID")),
        Some(&None)
    );
}

#[test]
fn endpoint_ids_are_unique_within_the_same_process_and_second() {
    let first = new_endpoint_id("grok");
    let second = new_endpoint_id("grok");
    assert_ne!(first, second);
}

#[test]
fn supervisor_uses_the_stable_current_executable_when_it_exists() {
    let executable = std::env::current_exe().unwrap();
    assert_eq!(supervisor_executable(executable.clone()), executable);
}

#[cfg(target_os = "linux")]
#[test]
fn deleted_daemon_binary_falls_back_to_proc_self_exe() {
    let missing = std::path::PathBuf::from("/definitely/missing/mosaico (deleted)");
    assert_eq!(
        supervisor_executable(missing),
        std::path::PathBuf::from("/proc/self/exe")
    );
}

#[cfg(unix)]
#[test]
fn generated_endpoint_stays_within_unix_socket_limits() {
    use std::os::unix::ffi::OsStrExt;

    let id = new_endpoint_id(&"very-long-agent-name-".repeat(8));
    assert!(session_socket(&id).as_os_str().as_bytes().len() < 100);
}

#[test]
fn supervisor_exit_before_readiness_is_a_launch_error() {
    let temp = tempfile::tempdir().unwrap();
    let log_path = temp.path().join("supervisor.log");
    std::fs::write(&log_path, "provider executable was not found\n").unwrap();
    let mut child = Command::new("/bin/sh")
        .args(["-c", "exit 127"])
        .spawn()
        .unwrap();
    let id = new_endpoint_id("missing-provider");
    let meta = LaunchMetadata {
        id,
        socket: temp.path().join("missing.sock").to_string_lossy().into(),
        supervisor_pid: child.id(),
        instance_token: "test-token".into(),
        child_pid: None,
        agent: "missing-provider".into(),
        root: "test".into(),
        cwd: temp.path().to_string_lossy().into(),
        ephemeral: false,
        command: vec!["missing-provider".into()],
    };

    let error = wait_until_ready(&mut child, &meta, &log_path)
        .unwrap_err()
        .to_string();

    assert!(error.contains("exited during startup"), "{error}");
    assert!(
        error.contains("provider executable was not found"),
        "{error}"
    );
}

#[cfg(unix)]
#[test]
fn metadata_write_failure_rolls_back_the_spawned_supervisor() {
    use crate::test_env::EnvGuard;

    let home = tempfile::tempdir().unwrap();
    let _env = EnvGuard::set("MOSAICO_HOME", home.path());
    let id = new_endpoint_id("metadata-failure");
    std::fs::create_dir_all(
        crate::config::mosaico_home()
            .join("pty")
            .join(format!("{id}.json")),
    )
    .unwrap();
    let args = SpawnSessionArgs {
        id: Some(id.clone()),
        agent: "codex".into(),
        root: "test".into(),
        cwd: home.path().to_path_buf(),
        channel: None,
        session_name: None,
        ephemeral: false,
        command: vec!["sleep".into(), "60".into()],
        env: vec![],
        env_remove: vec![],
    };

    let reaper = SupervisorReaper::new();
    let error = spawn_session_with_executable(args, "/bin/sleep", &reaper).unwrap_err();

    assert!(format!("{error:#}").contains("writing pty metadata"));
    assert_eq!(reaper.tracked_count(), 0);
    assert_eq!(reaper.driver_starts(), 0);
    let processes = Command::new("ps")
        .args(["-ax", "-o", "command="])
        .output()
        .unwrap();
    assert!(!String::from_utf8_lossy(&processes.stdout).contains(&id));
}

#[cfg(unix)]
fn spawn_piped_cat() -> (std::process::Child, std::process::ChildStdin, u32) {
    let mut child = Command::new("/bin/cat")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn /bin/cat");
    let stdin = child.stdin.take().expect("piped stdin");
    let pid = child.id();
    (child, stdin, pid)
}

#[cfg(unix)]
fn assert_pid_reaped(pid: u32) {
    let raw_pid = pid as libc::pid_t;
    // A zombie process still answers `kill(pid, 0) == 0`; only a fully reaped
    // process returns `ESRCH`.
    let rc = unsafe { libc::kill(raw_pid, 0) };
    let err = std::io::Error::last_os_error();
    assert_eq!(
        rc, -1,
        "pid {pid} still exists in process table (possible zombie)"
    );
    assert_eq!(
        err.raw_os_error(),
        Some(libc::ESRCH),
        "expected ESRCH for reaped pid {pid}, got {err}"
    );
    let ps = Command::new("/bin/ps")
        .args(["-o", "stat=", "-p", &pid.to_string()])
        .output()
        .expect("run ps");
    let stat = String::from_utf8_lossy(&ps.stdout);
    assert!(
        stat.trim().is_empty(),
        "pid {pid} still visible in ps with stat {:?}",
        stat.trim()
    );
}

#[cfg(unix)]
async fn wait_for_tracked_count(reaper: &SupervisorReaper, expected: usize) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while reaper.tracked_count() != expected {
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for reaper tracked_count == {expected} (actual: {})",
            reaper.tracked_count()
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[cfg(unix)]
#[tokio::test]
async fn reaps_multiple_registered_supervisors_on_single_tokio_driver() {
    let reaper = SupervisorReaper::new();
    let mut first_wave = Vec::new();
    let mut second_wave = Vec::new();
    let mut first_pids = Vec::new();
    let mut second_pids = Vec::new();

    for idx in 0..12 {
        let (child, stdin, pid) = spawn_piped_cat();
        reaper.register(child);
        if idx < 6 {
            first_wave.push(stdin);
            first_pids.push(pid);
        } else {
            second_wave.push(stdin);
            second_pids.push(pid);
        }
    }

    assert_eq!(reaper.tracked_count(), 12);
    assert_eq!(reaper.driver_starts(), 1);
    assert!(reaper.active_driver_is_tokio());

    drop(first_wave);
    wait_for_tracked_count(&reaper, 6).await;
    for pid in first_pids {
        assert_pid_reaped(pid);
    }

    drop(second_wave);
    wait_for_tracked_count(&reaper, 0).await;
    for pid in second_pids {
        assert_pid_reaped(pid);
    }

    // Registering another supervisor after the reaper went idle reuses the
    // exact same single Tokio driver.
    let (child, stdin, pid) = spawn_piped_cat();
    reaper.register(child);
    assert_eq!(reaper.tracked_count(), 1);
    assert_eq!(reaper.driver_starts(), 1);
    drop(stdin);
    wait_for_tracked_count(&reaper, 0).await;
    assert_pid_reaped(pid);
    assert_eq!(reaper.driver_starts(), 1);
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn reaper_does_not_disrupt_concurrent_unrelated_command_waits() {
    let reaper = SupervisorReaper::new();
    let mut stdins = Vec::new();
    let mut pids = Vec::new();

    for _ in 0..12 {
        let (child, stdin, pid) = spawn_piped_cat();
        reaper.register(child);
        stdins.push(stdin);
        pids.push(pid);
    }

    let releaser = tokio::spawn(async move {
        for stdin in stdins {
            tokio::time::sleep(Duration::from_millis(5)).await;
            drop(stdin);
        }
    });

    let mut workers = tokio::task::JoinSet::new();
    for _ in 0..4 {
        workers.spawn_blocking(|| {
            for _ in 0..15 {
                let output = Command::new("/bin/sh")
                    .args(["-c", "exit 42"])
                    .output()
                    .expect("unrelated Command::output must not fail with ECHILD");
                assert_eq!(output.status.code(), Some(42));

                let mut unrelated = Command::new("/bin/sh")
                    .args(["-c", "exit 0"])
                    .spawn()
                    .expect("spawn unrelated /bin/sh");
                let status = unrelated
                    .wait()
                    .expect("unrelated Child::wait must not fail with ECHILD");
                assert!(status.success());
            }
        });
    }

    releaser.await.expect("supervisor releaser task");
    while let Some(result) = workers.join_next().await {
        result.expect("unrelated command worker task");
    }

    wait_for_tracked_count(&reaper, 0).await;
    for pid in pids {
        assert_pid_reaped(pid);
    }
    assert_eq!(reaper.driver_starts(), 1);
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn spawn_session_registers_and_reaps_multiple_supervisors_without_per_session_threads() {
    use crate::test_env::EnvGuard;
    use std::os::unix::fs::PermissionsExt as _;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    let home = tempfile::tempdir().unwrap();
    let fake_bin = home.path().join("fake-supervisor.sh");
    std::fs::write(&fake_bin, "#!/bin/sh\nexec /bin/sleep 30\n").unwrap();
    std::fs::set_permissions(&fake_bin, std::fs::Permissions::from_mode(0o755)).unwrap();

    let reaper = SupervisorReaper::new();
    let mut responders = tokio::task::JoinSet::new();

    let (pids, socket_paths) = {
        let _env = EnvGuard::set("MOSAICO_HOME", home.path());
        let mut launched_pids = Vec::new();
        let mut created_sockets = Vec::new();
        for idx in 0..4 {
            let id = format!("reap-e2e-{idx}-{}", std::process::id());
            let socket_path = session_socket(&id);
            std::fs::create_dir_all(socket_path.parent().unwrap()).unwrap();
            let _ = std::fs::remove_file(&socket_path);
            let listener = tokio::net::UnixListener::bind(&socket_path).unwrap();
            responders.spawn(async move {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut req = [0_u8; 8];
                stream.read_exact(&mut req).await.unwrap();
                assert_eq!(&req, b"STARTED\n");
                stream.write_all(b"READY\n").await.unwrap();
            });
            created_sockets.push(socket_path);

            let args = SpawnSessionArgs {
                id: Some(id),
                agent: "codex".into(),
                root: "test".into(),
                cwd: home.path().to_path_buf(),
                channel: None,
                session_name: None,
                ephemeral: false,
                command: vec!["sleep".into(), "30".into()],
                env: vec![],
                env_remove: vec![],
            };
            let meta = spawn_session_with_executable(args, &fake_bin, &reaper).unwrap();
            launched_pids.push(meta.supervisor_pid);
        }
        (launched_pids, created_sockets)
    };

    while let Some(result) = responders.join_next().await {
        result.unwrap();
    }

    assert_eq!(reaper.tracked_count(), 4);
    assert_eq!(reaper.driver_starts(), 1);
    assert!(reaper.active_driver_is_tokio());

    for &pid in &pids {
        let rc = unsafe { libc::kill(pid as libc::pid_t, libc::SIGTERM) };
        assert_eq!(rc, 0, "failed to signal fake supervisor pid {pid}");
    }

    wait_for_tracked_count(&reaper, 0).await;
    for pid in pids {
        assert_pid_reaped(pid);
    }
    assert_eq!(reaper.driver_starts(), 1);
    for socket_path in socket_paths {
        let _ = std::fs::remove_file(&socket_path);
        if let Some(parent) = socket_path.parent() {
            let _ = std::fs::remove_dir(parent);
        }
    }
}

#[cfg(unix)]
#[test]
fn fallback_reaper_reaps_supervisors_outside_tokio_runtime() {
    let reaper = SupervisorReaper::new();
    let mut stdins = Vec::new();
    let mut pids = Vec::new();

    for _ in 0..4 {
        let (child, stdin, pid) = spawn_piped_cat();
        reaper.register(child);
        stdins.push(stdin);
        pids.push(pid);
    }

    assert_eq!(reaper.tracked_count(), 4);
    assert_eq!(reaper.driver_starts(), 1);
    assert!(!reaper.active_driver_is_tokio());

    drop(stdins);
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while reaper.tracked_count() > 0 {
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for fallback reaper (remaining: {})",
            reaper.tracked_count()
        );
        std::thread::sleep(Duration::from_millis(10));
    }

    for pid in pids {
        assert_pid_reaped(pid);
    }
    assert_eq!(reaper.driver_starts(), 1);
}
