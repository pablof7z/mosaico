//! Process-liveness helper shared across the daemon (single source of truth for
//! the `pid_alive` check — defect #17).

/// Whether a process id is still alive, via a null signal (`kill(pid, 0)`).
///
/// Guards non-positive pids (defect #3/#389): `kill(0, ...)` targets the
/// CALLER's process group and `kill(-n, ...)` a whole group, both of which
/// spuriously succeed. A synth ACP pid of `0` (no reported child pid) must read
/// as NOT live, so a dead session is never treated as an immortal ghost.
pub(crate) fn pid_alive(pid: i32) -> bool {
    pid > 0 && nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), None).is_ok()
}

/// Wait for an exact process to exit using the operating system's process-event
/// primitive. Unlike periodic `kill(pid, 0)` probes, this consumes no steady
/// state CPU while the process remains alive.
pub(crate) async fn wait_for_pid_exit(pid: i32) -> std::io::Result<()> {
    if !pid_alive(pid) {
        return Ok(());
    }
    wait_for_pid_exit_event(pid).await
}

#[cfg(target_os = "macos")]
async fn wait_for_pid_exit_event(pid: i32) -> std::io::Result<()> {
    use nix::sys::event::{EventFilter, EventFlag, FilterFlag, KEvent, Kqueue};
    use std::os::fd::{AsFd, AsRawFd, RawFd};

    struct AsyncKqueue(Kqueue);

    impl AsRawFd for AsyncKqueue {
        fn as_raw_fd(&self) -> RawFd {
            self.0.as_fd().as_raw_fd()
        }
    }

    let queue = AsyncKqueue(Kqueue::new().map_err(errno_to_io)?);
    let change = KEvent::new(
        pid as usize,
        EventFilter::EVFILT_PROC,
        EventFlag::EV_ADD | EventFlag::EV_ENABLE | EventFlag::EV_ONESHOT,
        FilterFlag::NOTE_EXIT,
        0,
        0,
    );
    let zero = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    match queue.0.kevent(&[change], &mut [], Some(zero)) {
        Ok(_) => {}
        Err(nix::errno::Errno::ESRCH) => return Ok(()),
        Err(error) => return Err(errno_to_io(error)),
    }
    let queue = tokio::io::unix::AsyncFd::with_interest(queue, tokio::io::Interest::READABLE)?;
    loop {
        let mut readiness = queue.readable().await?;
        let mut events = [KEvent::new(
            0,
            EventFilter::EVFILT_PROC,
            EventFlag::empty(),
            FilterFlag::empty(),
            0,
            0,
        )];
        match queue.get_ref().0.kevent(&[], &mut events, Some(zero)) {
            Ok(count) if count > 0 => return Ok(()),
            Ok(_) => readiness.clear_ready(),
            Err(nix::errno::Errno::EINTR) => readiness.clear_ready(),
            Err(error) => return Err(errno_to_io(error)),
        }
    }
}

#[cfg(target_os = "linux")]
async fn wait_for_pid_exit_event(pid: i32) -> std::io::Result<()> {
    use std::os::fd::{FromRawFd, OwnedFd};

    let raw_fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) as libc::c_int };
    if raw_fd < 0 {
        let error = std::io::Error::last_os_error();
        return if error.raw_os_error() == Some(libc::ESRCH) {
            Ok(())
        } else {
            Err(error)
        };
    }
    let fd = unsafe { OwnedFd::from_raw_fd(raw_fd) };
    let fd = tokio::io::unix::AsyncFd::with_interest(fd, tokio::io::Interest::READABLE)?;
    let _readiness = fd.readable().await?;
    Ok(())
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
async fn wait_for_pid_exit_event(_pid: i32) -> std::io::Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "event-driven process exit watching is unavailable on this platform",
    ))
}

#[cfg(target_os = "macos")]
fn errno_to_io(error: nix::errno::Errno) -> std::io::Error {
    std::io::Error::from_raw_os_error(error as i32)
}

#[cfg(test)]
mod tests {
    use super::{pid_alive, wait_for_pid_exit};

    #[test]
    fn current_pid_is_alive() {
        assert!(pid_alive(std::process::id() as i32));
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn process_exit_wait_is_event_driven() {
        let mut child = std::process::Command::new("/bin/sleep")
            .arg("60")
            .spawn()
            .unwrap();
        let pid = i32::try_from(child.id()).unwrap();
        let waiter = tokio::spawn(wait_for_pid_exit(pid));
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        child.kill().unwrap();
        child.wait().unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(2), waiter)
            .await
            .expect("process event must wake")
            .unwrap()
            .unwrap();
    }

    #[test]
    fn nonpositive_pid_is_never_alive() {
        // Defect #3: a synth ACP pid of 0 (`kill(0)` hits the caller's own group)
        // and negative pids (`kill(-n)` hits a whole group) must read as NOT live.
        assert!(!pid_alive(0));
        assert!(!pid_alive(-1));
    }
}
