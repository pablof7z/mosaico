//! Single race-safe daemon startup and liveness probe shared by both the
//! synchronous (`blocking`) and async (`client`) daemon clients.

use super::protocol::{
    client_hello, daemon_too_new_message, handshake_decision, please_exit, HandshakeDecision,
    DAEMON_HANDSHAKE_IO_TIMEOUT, DAEMON_STARTUP_TIMEOUT,
};
use super::spawn::spawn_detached_daemon;
use super::{lock_path, log_path, poll_spawned_child, socket_path, store_path, SpawnedChildStatus};
use crate::config;
use anyhow::{bail, Context, Result};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

enum ProbeStatus {
    Ready,
    TooNew(String),
    Unavailable,
}

/// Ensure a daemon is listening and answering handshakes within a single
/// [`DAEMON_STARTUP_TIMEOUT`] budget.
///
/// Under `daemon.lock`: re-checks the socket, confirms any incompatible schema
/// reset, reclaims a stale socket, spawns a detached daemon, and polls until
/// the handshake succeeds. Distinguishes a daemon still starting up from a live
/// daemon that has bound its socket but is not answering handshakes.
pub(crate) fn ensure_daemon_running() -> Result<()> {
    config::ensure_dir(&config::mosaico_home())?;

    let mut noted_wait = false;
    let mut noted_ready = false;
    let mut spawned_child: Option<std::process::Child> = None;
    let mut deadline = Instant::now() + DAEMON_STARTUP_TIMEOUT;

    while Instant::now() < deadline {
        match probe_handshake() {
            ProbeStatus::Ready => return Ok(()),
            ProbeStatus::TooNew(msg) => bail!("{msg}"),
            ProbeStatus::Unavailable => {}
        }

        if let Some(child) = spawned_child.as_mut() {
            match poll_spawned_child(child) {
                SpawnedChildStatus::LostRace => spawned_child = None,
                SpawnedChildStatus::Crashed(msg) => bail!("{msg}"),
                SpawnedChildStatus::Running => {}
            }
            if !noted_ready {
                eprintln!("[mosaico] waiting for daemon to answer RPCs...");
                noted_ready = true;
            }
        } else if let Some(lock) = StartupLock::try_acquire()? {
            crate::state::confirm_reset_if_incompatible(&store_path())?;
            eprintln!("[mosaico] starting daemon...");
            let sock = socket_path();
            if sock.exists() {
                let _ = std::fs::remove_file(&sock);
            }
            spawned_child = Some(spawn_detached_daemon()?);
            // Lock is released on drop; the daemon re-acquires it at startup.
            drop(lock);
            // Interactive schema-reset confirmation can take longer than the
            // startup timeout; give the newly spawned daemon a fresh budget.
            deadline = Instant::now() + DAEMON_STARTUP_TIMEOUT;
        } else if !noted_wait {
            if socket_path().exists() {
                eprintln!("[mosaico] daemon is running but not answering handshakes; waiting...");
            } else {
                eprintln!("[mosaico] waiting for daemon to finish startup...");
            }
            noted_wait = true;
        }

        std::thread::sleep(Duration::from_millis(100));
    }

    if socket_path().exists() && StartupLock::try_acquire()?.is_none() {
        bail!(
            "daemon is running but did not answer handshakes within {DAEMON_STARTUP_TIMEOUT:?}; \
             check {} or run `mosaico daemon restart`",
            log_path().display()
        );
    }
    bail!("daemon did not answer handshakes within {DAEMON_STARTUP_TIMEOUT:?}")
}

fn probe_handshake() -> ProbeStatus {
    let Ok(stream) = UnixStream::connect(socket_path()) else {
        return ProbeStatus::Unavailable;
    };
    if stream
        .set_read_timeout(Some(DAEMON_HANDSHAKE_IO_TIMEOUT))
        .is_err()
        || stream
            .set_write_timeout(Some(DAEMON_HANDSHAKE_IO_TIMEOUT))
            .is_err()
    {
        return ProbeStatus::Unavailable;
    }
    let Ok(mut w) = stream.try_clone() else {
        return ProbeStatus::Unavailable;
    };
    let mut r = BufReader::new(stream);
    let Ok(hello) = serde_json::to_string(&client_hello()) else {
        return ProbeStatus::Unavailable;
    };
    if writeln!(w, "{hello}").is_err() {
        return ProbeStatus::Unavailable;
    }
    let mut welcome_line = String::new();
    match r.read_line(&mut welcome_line) {
        Ok(n) if n > 0 => {}
        _ => return ProbeStatus::Unavailable,
    }
    let Ok(welcome) = serde_json::from_str::<serde_json::Value>(welcome_line.trim()) else {
        return ProbeStatus::Unavailable;
    };
    let dproto = welcome["protocol"].as_u64().unwrap_or(0) as u32;
    match handshake_decision(dproto) {
        HandshakeDecision::Ready => ProbeStatus::Ready,
        HandshakeDecision::AskOlderDaemonToExit => {
            if let Ok(exit_frame) = serde_json::to_string(&please_exit()) {
                let _ = writeln!(w, "{exit_frame}");
                let _ = w.flush();
            }
            ProbeStatus::Unavailable
        }
        HandshakeDecision::DaemonTooNew {
            daemon_protocol,
            client_protocol,
        } => ProbeStatus::TooNew(daemon_too_new_message(daemon_protocol, client_protocol)),
    }
}

/// RAII wrapper over an exclusive `flock` on `daemon.lock`. The lock is released
/// when the `Flock` guard drops (i.e. when this `StartupLock` drops).
pub struct StartupLock {
    _flock: nix::fcntl::Flock<std::fs::File>,
}

fn open_lock_file() -> Result<std::fs::File> {
    std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(lock_path())
        .context("opening daemon.lock")
}

impl StartupLock {
    /// Non-blocking exclusive acquire: `Ok(Some)` if we got it, `Ok(None)` if
    /// held by a live daemon.
    pub fn try_acquire() -> Result<Option<Self>> {
        let file = open_lock_file()?;
        match nix::fcntl::Flock::lock(file, nix::fcntl::FlockArg::LockExclusiveNonblock) {
            Ok(flock) => Ok(Some(StartupLock { _flock: flock })),
            // EWOULDBLOCK (== EAGAIN on these platforms): another daemon holds it.
            Err((_, nix::errno::Errno::EWOULDBLOCK)) => Ok(None),
            Err((_, e)) => Err(anyhow::anyhow!("flock(NB) daemon.lock: {e}")),
        }
    }
}
