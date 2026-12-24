//! The selected-instance daemon (M1 daemon migration, stages 2 & 3).
//!
//! ONE daemon per selected instance is the sole owner of its `state.db` and relay
//! connection, the inbox, presence, membership cache, and peer pruning. Every CLI
//! invocation and every per-session engine becomes a thin client that talks to
//! the daemon over a Unix domain socket. One writer by construction → the
//! multi-writer corruption window goes to zero; N relay connections collapse to
//! one. See `docs/daemon-design.md`.

pub mod blocking;
pub mod client;
pub(crate) mod incidents;
pub mod protocol;
pub mod server;
pub(crate) mod storage_paths;
pub mod tail_event;
pub mod telemetry_types;

mod spawn;
mod startup;
pub use startup::StartupLock;

use crate::config;
use std::path::PathBuf;

/// `$MOSAICO_HOME/daemon.sock` — the UDS the daemon binds and clients connect.
pub fn socket_path() -> PathBuf {
    config::mosaico_home().join("daemon.sock")
}

/// `$MOSAICO_HOME/daemon.lock` — `flock`'d to serialize racing spawners and
/// to mark "a daemon is running".
pub fn lock_path() -> PathBuf {
    config::mosaico_home().join("daemon.lock")
}

/// `$MOSAICO_HOME/daemon.log` — detached daemon stdout+stderr.
pub fn log_path() -> PathBuf {
    config::mosaico_home().join("daemon.log")
}

/// `$MOSAICO_HOME/incidents` — cooldown-gated incident reports emitted by the
/// daemon and clients for external watchers.
pub fn incidents_dir() -> PathBuf {
    config::mosaico_home().join("incidents")
}

/// Last few lines of `daemon.log`, for surfacing a just-crashed daemon's own
/// error (e.g. a missing config.json) alongside a generic startup-timeout
/// failure instead of leaving the caller to go dig for it. Best-effort:
/// unreadable/absent log yields a placeholder rather than propagating a
/// second error.
pub(crate) fn tail_daemon_log() -> String {
    tail_file(&log_path())
}

fn tail_file(path: &std::path::Path) -> String {
    use std::io::{Read as _, Seek as _, SeekFrom};
    const MAX_LINES: usize = 20;
    const MAX_TAIL_BYTES: u64 = 16 * 1024;
    let mut file = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) => return format!("(could not read daemon.log: {e})"),
    };
    let len = file.metadata().map(|m| m.len()).unwrap_or(0);
    let seek_to = len.saturating_sub(MAX_TAIL_BYTES);
    if seek_to > 0 {
        let _ = file.seek(SeekFrom::Start(seek_to));
    }
    let mut buf = Vec::new();
    if let Err(e) = file.read_to_end(&mut buf) {
        return format!("(could not read daemon.log: {e})");
    }
    // When seeking mid-file, skip past the first newline so we never start
    // mid-line or mid-UTF-8 codepoint (`0x0A` never appears inside UTF-8 bytes).
    let slice = if seek_to > 0 {
        match buf.iter().position(|&b| b == b'\n') {
            Some(pos) => &buf[pos + 1..],
            None => &buf[..],
        }
    } else {
        &buf[..]
    };
    let contents = String::from_utf8_lossy(slice);
    let lines: Vec<&str> = contents.lines().collect();
    let start = lines.len().saturating_sub(MAX_LINES);
    lines[start..].join("\n")
}

/// Outcome of polling a daemon `Child` this process just spawned.
pub(crate) enum SpawnedChildStatus {
    /// Still running — keep polling for the handshake.
    Running,
    /// Exited successfully: `lifecycle::run` does this when another daemon
    /// already held the startup lock, so this is a lost spawn race, not a
    /// crash. The caller should stop watching this child and keep polling —
    /// the winning daemon should still come up.
    LostRace,
    /// Exited with a failure — the message includes the `daemon.log` tail.
    Crashed(String),
}

/// Non-blocking check of a spawned daemon child, shared by the sync and async
/// spawn-if-absent paths so a crash is reported immediately instead of making
/// the caller wait out the full startup timeout.
pub(crate) fn poll_spawned_child(child: &mut std::process::Child) -> SpawnedChildStatus {
    match child.try_wait() {
        Ok(Some(status)) if status.success() => SpawnedChildStatus::LostRace,
        Ok(Some(status)) => SpawnedChildStatus::Crashed(format!(
            "daemon exited immediately ({status}); last daemon.log lines:\n{}",
            tail_daemon_log()
        )),
        _ => SpawnedChildStatus::Running,
    }
}

pub fn store_path() -> PathBuf {
    config::mosaico_home().join("state.db")
}

/// `$MOSAICO_HOME/daemon.inhibit` — presence of this file tells hook-path
/// callers not to spawn the daemon. Written by `mosaico daemon stop`; removed
/// by `mosaico daemon restart` or the next non-hook command that needs the
/// daemon.
pub fn inhibit_path() -> PathBuf {
    config::mosaico_home().join("daemon.inhibit")
}

pub fn is_inhibited() -> bool {
    inhibit_path().exists()
}

pub fn set_inhibit() {
    let _ = std::fs::write(inhibit_path(), "");
}

pub fn clear_inhibit() {
    let _ = std::fs::remove_file(inhibit_path());
}

#[cfg(test)]
mod tests {
    use super::tail_file;

    #[test]
    fn tail_file_skips_partial_utf8_line_past_16k() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("daemon.log");
        // 3-byte UTF-8 em-dashes spanning the 16 KiB boundary.
        let mut content = "—".repeat(7000);
        content.push('\n');
        content.push_str("clean-tail-line\n");
        std::fs::write(&path, content).unwrap();

        let tail = tail_file(&path);
        assert!(!tail.contains('\u{FFFD}'), "unexpected U+FFFD in {tail:?}");
        assert_eq!(tail, "clean-tail-line");
    }
}
