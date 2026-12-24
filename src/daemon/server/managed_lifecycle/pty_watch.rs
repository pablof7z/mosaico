//! Persistent async `WATCH` stream consumer for live PTY supervisors, with
//! pre-upgrade legacy fallback and zero-polling socket-unlink detection.

use super::*;
use crate::pty::{OwnedSupervisorState, SupervisorExitReport, SupervisorWatchEvent};
use notify::{RecommendedWatcher, RecursiveMode, Watcher as _};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::sync::Notify;

const LEGACY_POLL_INTERVAL: Duration = Duration::from_secs(5);
const UNAVAILABLE_RETRY_INTERVAL: Duration = Duration::from_secs(5);
const WATCH_RECONNECT_DELAY: Duration = Duration::from_millis(250);
const SOCKET_UNLINK_EXIT_GRACE: Duration = Duration::from_millis(50);

type WatchedSockets = Arc<Mutex<HashMap<u64, (PathBuf, Arc<Notify>)>>>;

struct ActiveWatcher {
    id: u64,
    abort: tokio::task::AbortHandle,
}

struct SocketDirWatcher {
    watcher: Option<RecommendedWatcher>,
    watched_dirs: HashSet<PathBuf>,
    entries: WatchedSockets,
}

impl SocketDirWatcher {
    fn new() -> Self {
        Self {
            watcher: None,
            watched_dirs: HashSet::new(),
            entries: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    fn register(&mut self, id: u64, socket_path: PathBuf) -> SocketWatchGuard {
        let notify = Arc::new(Notify::new());
        self.entries
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .insert(id, (socket_path.clone(), notify.clone()));
        if let Some(parent) = socket_path.parent().map(PathBuf::from) {
            self.ensure_dir_watched(parent);
        }
        SocketWatchGuard {
            id,
            notify,
            entries: self.entries.clone(),
        }
    }

    fn ensure_dir_watched(&mut self, parent: PathBuf) {
        if self.watched_dirs.contains(&parent) || !parent.is_dir() {
            return;
        }
        if self.watcher.is_none() {
            let entries = self.entries.clone();
            match notify::recommended_watcher(move |result: notify::Result<notify::Event>| {
                if result.is_ok() {
                    let targets: Vec<Arc<Notify>> = {
                        let map = entries.lock().unwrap_or_else(|poison| poison.into_inner());
                        map.values()
                            .filter(|(path, _)| !path.exists())
                            .map(|(_, notify)| notify.clone())
                            .collect()
                    };
                    for target in targets {
                        target.notify_one();
                    }
                }
            }) {
                Ok(watcher) => self.watcher = Some(watcher),
                Err(error) => {
                    tracing::warn!(%error, "could not create PTY socket directory watcher");
                    return;
                }
            }
        }
        if let Some(watcher) = self.watcher.as_mut() {
            if watcher.watch(&parent, RecursiveMode::NonRecursive).is_ok() {
                self.watched_dirs.insert(parent);
            }
        }
    }
}

struct SocketWatchGuard {
    id: u64,
    notify: Arc<Notify>,
    entries: WatchedSockets,
}

impl SocketWatchGuard {
    async fn notified(&self) {
        self.notify.notified().await;
    }
}

impl Drop for SocketWatchGuard {
    fn drop(&mut self) {
        self.entries
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .remove(&self.id);
    }
}

pub(in crate::daemon::server) struct PtyWatchRegistry {
    next_id: AtomicU64,
    watchers: Mutex<HashMap<(String, u64), ActiveWatcher>>,
    socket_dir: Mutex<SocketDirWatcher>,
}

impl PtyWatchRegistry {
    pub(in crate::daemon::server) fn new() -> Self {
        Self {
            next_id: AtomicU64::new(1),
            watchers: Mutex::new(HashMap::new()),
            socket_dir: Mutex::new(SocketDirWatcher::new()),
        }
    }

    pub(in crate::daemon::server) fn evict_session(&self, pubkey: &str, generation: u64) {
        let mut watchers = self
            .watchers
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if let Some(active) = watchers.remove(&(pubkey.to_string(), generation)) {
            active.abort.abort();
        }
    }

    fn register_socket(&self, id: u64, socket_path: PathBuf) -> SocketWatchGuard {
        self.socket_dir
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .register(id, socket_path)
    }

    fn finish(&self, pubkey: &str, generation: u64, id: u64) {
        let mut watchers = self
            .watchers
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if watchers
            .get(&(pubkey.to_string(), generation))
            .is_some_and(|active| active.id == id)
        {
            watchers.remove(&(pubkey.to_string(), generation));
        }
    }
}

struct WatchRegistrationGuard {
    state: Arc<DaemonState>,
    pubkey: String,
    runtime_generation: u64,
    watch_id: u64,
}

impl Drop for WatchRegistrationGuard {
    fn drop(&mut self) {
        self.state.runtime.pty_watchers.finish(
            &self.pubkey,
            self.runtime_generation,
            self.watch_id,
        );
    }
}

/// Ensure exactly one async `WATCH` consumer task is monitoring `(pubkey,
/// runtime_generation)` for `pty_id`. Idempotent across repeated calls.
pub(in crate::daemon::server) fn watch_pty(
    state: &Arc<DaemonState>,
    pubkey: String,
    runtime_generation: u64,
    pty_id: String,
) {
    watch_pty_with_intervals(
        state,
        pubkey,
        runtime_generation,
        pty_id,
        LEGACY_POLL_INTERVAL,
        UNAVAILABLE_RETRY_INTERVAL,
    );
}

fn watch_pty_with_intervals(
    state: &Arc<DaemonState>,
    pubkey: String,
    runtime_generation: u64,
    pty_id: String,
    legacy_poll_interval: Duration,
    unavailable_retry_interval: Duration,
) {
    let key = (pubkey.clone(), runtime_generation);
    let mut watchers = state
        .runtime
        .pty_watchers
        .watchers
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    if watchers
        .get(&key)
        .is_some_and(|active| !active.abort.is_finished())
    {
        return;
    }
    let watch_id = state
        .runtime
        .pty_watchers
        .next_id
        .fetch_add(1, Ordering::Relaxed);
    let task_state = state.clone();
    let handle = tokio::spawn(async move {
        let _guard = WatchRegistrationGuard {
            state: task_state.clone(),
            pubkey: pubkey.clone(),
            runtime_generation,
            watch_id,
        };
        run_watch_machine(
            task_state,
            pubkey,
            runtime_generation,
            pty_id,
            watch_id,
            legacy_poll_interval,
            unavailable_retry_interval,
        )
        .await;
    });
    watchers.insert(
        key,
        ActiveWatcher {
            id: watch_id,
            abort: handle.abort_handle(),
        },
    );
}

enum WatchStep {
    WatchStream,
    LegacyPoll,
    UnavailableBackoff,
    Done,
}

async fn run_watch_machine(
    state: Arc<DaemonState>,
    pubkey: String,
    runtime_generation: u64,
    pty_id: String,
    watch_id: u64,
    legacy_poll_interval: Duration,
    unavailable_retry_interval: Duration,
) {
    let mut step = WatchStep::WatchStream;
    loop {
        if load_active_session(&state, &pubkey, runtime_generation).is_none() {
            return;
        }
        step = match step {
            WatchStep::WatchStream => {
                step_watch_stream(&state, &pubkey, runtime_generation, &pty_id, watch_id).await
            }
            WatchStep::LegacyPoll => {
                step_legacy_poll(
                    &state,
                    &pubkey,
                    runtime_generation,
                    &pty_id,
                    legacy_poll_interval,
                )
                .await
            }
            WatchStep::UnavailableBackoff => {
                step_unavailable_backoff(
                    &state,
                    &pubkey,
                    runtime_generation,
                    &pty_id,
                    unavailable_retry_interval,
                )
                .await
            }
            WatchStep::Done => return,
        };
    }
}

async fn step_watch_stream(
    state: &Arc<DaemonState>,
    pubkey: &str,
    runtime_generation: u64,
    pty_id: &str,
    watch_id: u64,
) -> WatchStep {
    let socket_path = crate::pty::resolve_socket(pty_id);
    let mut stream = match UnixStream::connect(&socket_path).await {
        Ok(stream) => stream,
        Err(error) => {
            return classify_unreachable(
                state,
                pubkey,
                runtime_generation,
                pty_id,
                error.to_string(),
            )
            .await;
        }
    };
    if let Err(error) = stream.write_all(b"WATCH\n").await {
        return handle_watch_eof(
            state,
            pubkey,
            runtime_generation,
            pty_id,
            false,
            Some(error.to_string()),
        )
        .await;
    }

    let socket_guard = state
        .runtime
        .pty_watchers
        .register_socket(watch_id, socket_path.clone());
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    let mut received_any_frame = false;
    let mut control_marked_unavailable = false;

    loop {
        tokio::select! {
            read = reader.read_line(&mut line) => {
                match read {
                    Ok(0) => break,
                    Ok(_) => {
                        let parsed = serde_json::from_str::<SupervisorWatchEvent>(line.trim());
                        line.clear();
                        match parsed {
                            Ok(SupervisorWatchEvent::Presentation { presentation }) => {
                                received_any_frame = true;
                                let Some(session) = load_active_session(state, pubkey, runtime_generation) else {
                                    return WatchStep::Done;
                                };
                                if let Err(error) = presentation::apply(state, &session, presentation) {
                                    tracing::warn!(pubkey, pty_id, %error, "PTY watch presentation update failed");
                                }
                            }
                            Ok(SupervisorWatchEvent::Exit { report }) => {
                                apply_exit_report(state, report).await;
                                return WatchStep::Done;
                            }
                            Err(error) => {
                                tracing::warn!(pubkey, pty_id, %error, "invalid PTY WATCH frame");
                                break;
                            }
                        }
                    }
                    Err(error) => {
                        tracing::debug!(pubkey, pty_id, %error, "PTY WATCH stream read error");
                        break;
                    }
                }
            }
            _ = socket_guard.notified(), if !control_marked_unavailable => {
                // Allow a brief window for an ordinary Exit frame on the open
                // WATCH stream before treating a removed socket as external loss.
                match tokio::time::timeout(SOCKET_UNLINK_EXIT_GRACE, reader.read_line(&mut line)).await {
                    Ok(Ok(0)) => break,
                    Ok(Ok(_)) => {
                        let parsed = serde_json::from_str::<SupervisorWatchEvent>(line.trim());
                        line.clear();
                        if let Ok(event) = parsed {
                            match event {
                                SupervisorWatchEvent::Presentation { presentation } => {
                                    received_any_frame = true;
                                    if let Some(session) = load_active_session(state, pubkey, runtime_generation) {
                                        let _ = presentation::apply(state, &session, presentation);
                                    }
                                }
                                SupervisorWatchEvent::Exit { report } => {
                                    apply_exit_report(state, report).await;
                                    return WatchStep::Done;
                                }
                            }
                        }
                    }
                    Ok(Err(_)) => break,
                    Err(_) => {}
                }
                if !socket_path.exists() {
                    let owned = query_owned_supervisor_state(pty_id).await;
                    if matches!(owned, Ok(OwnedSupervisorState::Running) | Err(_)) {
                        control_marked_unavailable = true;
                        record_unavailable(
                            state,
                            pubkey,
                            runtime_generation,
                            pty_id,
                            "PTY control socket was removed while supervisor is still running",
                        );
                    }
                }
            }
        }
    }

    drop(socket_guard);
    handle_watch_eof(
        state,
        pubkey,
        runtime_generation,
        pty_id,
        received_any_frame,
        None,
    )
    .await
}

async fn handle_watch_eof(
    state: &Arc<DaemonState>,
    pubkey: &str,
    runtime_generation: u64,
    pty_id: &str,
    received_any_frame: bool,
    io_detail: Option<String>,
) -> WatchStep {
    let Some(session) = load_active_session(state, pubkey, runtime_generation) else {
        return WatchStep::Done;
    };
    match probe_presentation(pty_id).await {
        Ok(snapshot) => {
            if let Err(error) = presentation::apply(state, &session, snapshot) {
                tracing::warn!(pubkey, pty_id, %error, "PTY presentation update after WATCH EOF failed");
            }
            if !received_any_frame {
                // Pre-upgrade supervisor rejected unknown `WATCH` with EOF but
                // still answers `PRESENTATION`. Monitor it via `PRESENTATION`
                // until it exits; never reap a live pre-restart session.
                tracing::info!(
                    pubkey,
                    pty_id,
                    "PTY supervisor does not support WATCH; falling back to PRESENTATION monitoring"
                );
                WatchStep::LegacyPoll
            } else {
                tokio::time::sleep(WATCH_RECONNECT_DELAY).await;
                WatchStep::WatchStream
            }
        }
        Err(probe_error) => {
            let detail = io_detail.unwrap_or_else(|| probe_error.to_string());
            classify_unreachable(state, pubkey, runtime_generation, pty_id, detail).await
        }
    }
}

async fn step_legacy_poll(
    state: &Arc<DaemonState>,
    pubkey: &str,
    runtime_generation: u64,
    pty_id: &str,
    interval: Duration,
) -> WatchStep {
    tokio::time::sleep(interval).await;
    let Some(session) = load_active_session(state, pubkey, runtime_generation) else {
        return WatchStep::Done;
    };
    match probe_presentation(pty_id).await {
        Ok(snapshot) => {
            if let Err(error) = presentation::apply(state, &session, snapshot) {
                tracing::warn!(pubkey, pty_id, %error, "legacy PTY presentation poll update failed");
            }
            WatchStep::LegacyPoll
        }
        Err(error) => {
            classify_unreachable(state, pubkey, runtime_generation, pty_id, error.to_string()).await
        }
    }
}

async fn step_unavailable_backoff(
    state: &Arc<DaemonState>,
    pubkey: &str,
    runtime_generation: u64,
    pty_id: &str,
    interval: Duration,
) -> WatchStep {
    tokio::time::sleep(interval).await;
    let Some(session) = load_active_session(state, pubkey, runtime_generation) else {
        return WatchStep::Done;
    };
    if let Some(report) = crate::pty::read_exit_report(pty_id) {
        apply_exit_report(state, report).await;
        return WatchStep::Done;
    }
    match probe_presentation(pty_id).await {
        Ok(snapshot) => {
            let _ = presentation::apply(state, &session, snapshot);
            WatchStep::WatchStream
        }
        Err(error) => {
            classify_unreachable(state, pubkey, runtime_generation, pty_id, error.to_string()).await
        }
    }
}

async fn classify_unreachable(
    state: &Arc<DaemonState>,
    pubkey: &str,
    runtime_generation: u64,
    pty_id: &str,
    detail: String,
) -> WatchStep {
    if let Some(report) = crate::pty::read_exit_report(pty_id) {
        apply_exit_report(state, report).await;
        return WatchStep::Done;
    }
    let Some(session) = load_active_session(state, pubkey, runtime_generation) else {
        return WatchStep::Done;
    };
    match query_owned_supervisor_state(pty_id).await {
        Ok(OwnedSupervisorState::Running) | Err(_) => {
            record_unavailable(state, pubkey, runtime_generation, pty_id, &detail);
            WatchStep::UnavailableBackoff
        }
        Ok(OwnedSupervisorState::Gone) => {
            if let Some(report) = crate::pty::read_exit_report(pty_id) {
                apply_exit_report(state, report).await;
            } else {
                tracing::warn!(pubkey, pty_id, detail = %detail, "PTY supervisor is gone");
                let _ =
                    super::stop_generation(state, &session, StopReason::Crash, now_secs()).await;
            }
            WatchStep::Done
        }
        Ok(OwnedSupervisorState::Missing) => {
            if session
                .child_pid
                .is_some_and(super::super::engine_lifecycle::pid_alive)
            {
                record_unavailable(state, pubkey, runtime_generation, pty_id, &detail);
                WatchStep::UnavailableBackoff
            } else {
                if let Some(report) = crate::pty::read_exit_report(pty_id) {
                    apply_exit_report(state, report).await;
                } else {
                    tracing::warn!(pubkey, pty_id, detail = %detail, "PTY supervisor is gone");
                    let _ = super::stop_generation(state, &session, StopReason::Crash, now_secs())
                        .await;
                }
                WatchStep::Done
            }
        }
    }
}

fn record_unavailable(
    state: &Arc<DaemonState>,
    pubkey: &str,
    runtime_generation: u64,
    pty_id: &str,
    detail: &str,
) {
    let Some(session) = load_active_session(state, pubkey, runtime_generation) else {
        return;
    };
    if let Err(persist_error) =
        super::super::session_termination::record_control_unavailable(state, &session, now_secs())
    {
        tracing::error!(
            pubkey,
            pty_id,
            %persist_error,
            "PTY presentation loss could not be persisted"
        );
    }
    tracing::error!(
        pubkey,
        pty_id,
        detail = %detail,
        "PTY presentation remains unavailable; automatic termination denied"
    );
}

async fn apply_exit_report(state: &Arc<DaemonState>, report: SupervisorExitReport) {
    if report.child_success == Some(true) {
        tracing::info!(
            pty_id = %report.pty_id,
            child_success = ?report.child_success,
            child_exit_code = ?report.child_exit_code,
            attached_clients = report.presentation.attached_clients,
            attachment_epoch = report.presentation.attachment_epoch,
            "PTY supervisor exited"
        );
    } else {
        tracing::error!(
            pty_id = %report.pty_id,
            child_success = ?report.child_success,
            child_exit_code = ?report.child_exit_code,
            command = ?report.command,
            diagnostic_tail = %report.diagnostic_tail,
            attached_clients = report.presentation.attached_clients,
            attachment_epoch = report.presentation.attachment_epoch,
            "PTY child exited unsuccessfully"
        );
    }
    match super::supervisor_exited(
        state,
        &report.pty_id,
        report.child_success,
        report.presentation,
        report.recorded_at,
    )
    .await
    {
        Ok(_) => crate::pty::remove_exit_report(&report.pty_id),
        Err(error) => tracing::warn!(
            pty_id = %report.pty_id,
            %error,
            "failed to apply PTY exit report; leaving exit record for replay"
        ),
    }
}

fn load_active_session(
    state: &Arc<DaemonState>,
    pubkey: &str,
    runtime_generation: u64,
) -> Option<Session> {
    state
        .with_store(|store| store.get_session(pubkey))
        .ok()
        .flatten()
        .filter(|session| {
            session.runtime_generation == runtime_generation
                && session.runtime_state != RuntimeState::Stopped
        })
}

async fn probe_presentation(
    pty_id: &str,
) -> Result<crate::pty::PresentationSnapshot, crate::pty::PresentationUnavailable> {
    let pty_id = pty_id.to_string();
    tokio::task::spawn_blocking(move || crate::pty::presentation_observation(&pty_id))
        .await
        .expect("presentation probe task panicked")
}

async fn query_owned_supervisor_state(pty_id: &str) -> Result<OwnedSupervisorState> {
    let pty_id = pty_id.to_string();
    tokio::task::spawn_blocking(move || crate::pty::owned_supervisor_state(&pty_id))
        .await
        .context("owned_supervisor_state task panicked")?
}

#[cfg(test)]
#[path = "pty_watch/tests.rs"]
mod tests;
