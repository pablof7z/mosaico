//! Persistent async `WATCH` stream consumer for live PTY supervisors, with
//! zero-polling socket-unlink detection.

use super::*;
use crate::pty::{OwnedSupervisorState, SupervisorExitReport, SupervisorWatchEvent};
use notify::{RecommendedWatcher, RecursiveMode, Watcher as _};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::sync::Notify;

const WATCH_INITIAL_FRAME_TIMEOUT: Duration = Duration::from_secs(2);
const SOCKET_UNLINK_EXIT_GRACE: Duration = Duration::from_millis(50);

type WatchedSockets = Arc<Mutex<HashMap<u64, (PathBuf, PathBuf, Arc<Notify>)>>>;

struct ActiveWatcher {
    id: u64,
    abort: tokio::task::AbortHandle,
}

struct SocketDirWatcher {
    watcher: Option<RecommendedWatcher>,
    watched_dirs: HashMap<PathBuf, usize>,
    entries: WatchedSockets,
}

fn canonical_socket_path(socket_path: &std::path::Path) -> PathBuf {
    match (socket_path.parent(), socket_path.file_name()) {
        (Some(parent), Some(name)) => {
            let canonical_parent =
                std::fs::canonicalize(parent).unwrap_or_else(|_| parent.to_path_buf());
            canonical_parent.join(name)
        }
        _ => socket_path.to_path_buf(),
    }
}

impl SocketDirWatcher {
    fn new() -> Self {
        Self {
            watcher: None,
            watched_dirs: HashMap::new(),
            entries: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    fn register(&mut self, id: u64, socket_path: PathBuf, notify_if_missing: bool) -> Arc<Notify> {
        let notify = Arc::new(Notify::new());
        let match_path = canonical_socket_path(&socket_path);
        self.entries
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .insert(id, (socket_path.clone(), match_path, notify.clone()));
        if let Some(parent) = socket_path.parent().map(PathBuf::from) {
            self.ensure_dir_watched(parent);
        }
        // Close the watch-registration race: an unlink between insertion and
        // watcher installation is represented by a retained notification.
        if notify_if_missing && !socket_path.exists() {
            notify.notify_one();
        }
        notify
    }

    fn ensure_dir_watched(&mut self, parent: PathBuf) {
        if let Some(count) = self.watched_dirs.get_mut(&parent) {
            *count += 1;
            return;
        }
        if !parent.is_dir() {
            return;
        }
        if self.watcher.is_none() {
            let entries = self.entries.clone();
            match notify::recommended_watcher(move |result: notify::Result<notify::Event>| {
                if let Ok(event) = result {
                    let targets: Vec<Arc<Notify>> = {
                        let map = entries.lock().unwrap_or_else(|poison| poison.into_inner());
                        map.values()
                            .filter(|(_, match_path, _)| {
                                event.paths.iter().any(|changed| changed == match_path)
                            })
                            .map(|(_, _, notify)| notify.clone())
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
                self.watched_dirs.insert(parent, 1);
            }
        }
    }

    fn unregister(&mut self, id: u64) {
        let path = self
            .entries
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .remove(&id)
            .map(|(path, _, _)| path);
        let Some(parent) = path.and_then(|path| path.parent().map(PathBuf::from)) else {
            return;
        };
        let Some(count) = self.watched_dirs.get_mut(&parent) else {
            return;
        };
        if *count > 1 {
            *count -= 1;
            return;
        }
        if let Some(watcher) = self.watcher.as_mut() {
            let _ = watcher.unwatch(&parent);
        }
        self.watched_dirs.remove(&parent);
    }
}

struct SocketWatchGuard {
    id: u64,
    notify: Arc<Notify>,
    registry: Arc<Mutex<SocketDirWatcher>>,
}

impl SocketWatchGuard {
    async fn notified(&self) {
        self.notify.notified().await;
    }
}

impl Drop for SocketWatchGuard {
    fn drop(&mut self) {
        self.registry
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .unregister(self.id);
    }
}

pub(in crate::daemon::server) struct PtyWatchRegistry {
    next_id: AtomicU64,
    watchers: Mutex<HashMap<(String, u64), ActiveWatcher>>,
    socket_dir: Arc<Mutex<SocketDirWatcher>>,
}

impl PtyWatchRegistry {
    pub(in crate::daemon::server) fn new() -> Self {
        Self {
            next_id: AtomicU64::new(1),
            watchers: Mutex::new(HashMap::new()),
            socket_dir: Arc::new(Mutex::new(SocketDirWatcher::new())),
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

    fn register_socket(
        &self,
        id: u64,
        socket_path: PathBuf,
        notify_if_missing: bool,
    ) -> SocketWatchGuard {
        let notify = self
            .socket_dir
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .register(id, socket_path, notify_if_missing);
        SocketWatchGuard {
            id,
            notify,
            registry: self.socket_dir.clone(),
        }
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
    let expected_instance = ExpectedSupervisorInstance::from_metadata(&pty_id);
    watch_pty_with_instance(state, pubkey, runtime_generation, pty_id, expected_instance);
}

fn watch_pty_with_instance(
    state: &Arc<DaemonState>,
    pubkey: String,
    runtime_generation: u64,
    pty_id: String,
    expected_instance: Option<ExpectedSupervisorInstance>,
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
            expected_instance,
            watch_id,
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

#[derive(Clone, Debug, PartialEq, Eq)]
struct ExpectedSupervisorInstance {
    pty_id: String,
    instance_token: String,
    supervisor_pid: u32,
}

impl ExpectedSupervisorInstance {
    fn from_metadata(pty_id: &str) -> Option<Self> {
        let metadata = crate::pty::read_metadata(pty_id)?;
        Some(Self {
            pty_id: pty_id.to_string(),
            instance_token: metadata.instance_token,
            supervisor_pid: metadata.supervisor_pid,
        })
    }

    fn matches(&self, report: &SupervisorExitReport) -> bool {
        self.pty_id == report.pty_id
            && self.instance_token == report.instance_token
            && self.supervisor_pid == report.supervisor_pid
    }
}

enum WatchStep {
    WatchStream,
    UnavailableBackoff,
    Done,
}

async fn run_watch_machine(
    state: Arc<DaemonState>,
    pubkey: String,
    runtime_generation: u64,
    pty_id: String,
    expected_instance: Option<ExpectedSupervisorInstance>,
    watch_id: u64,
) {
    let mut step = WatchStep::WatchStream;
    loop {
        if load_active_session(&state, &pubkey, runtime_generation).is_none() {
            return;
        }
        step = match step {
            WatchStep::WatchStream => {
                step_watch_stream(
                    &state,
                    &pubkey,
                    runtime_generation,
                    &pty_id,
                    expected_instance.as_ref(),
                    watch_id,
                )
                .await
            }
            WatchStep::UnavailableBackoff => {
                step_unavailable_backoff(
                    &state,
                    &pubkey,
                    runtime_generation,
                    &pty_id,
                    expected_instance.as_ref(),
                    watch_id,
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
    expected_instance: Option<&ExpectedSupervisorInstance>,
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
                expected_instance,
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
            expected_instance,
            Some(error.to_string()),
        )
        .await;
    }

    let socket_guard =
        state
            .runtime
            .pty_watchers
            .register_socket(watch_id, socket_path.clone(), true);
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    let mut received_any_frame = false;
    let mut control_marked_unavailable = false;
    let initial_frame_timeout = tokio::time::sleep(WATCH_INITIAL_FRAME_TIMEOUT);
    tokio::pin!(initial_frame_timeout);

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
                                received_any_frame = true;
                                if apply_exit_report(
                                    state,
                                    pubkey,
                                    runtime_generation,
                                    expected_instance,
                                    report,
                                )
                                .await
                                {
                                    return WatchStep::Done;
                                }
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
            _ = &mut initial_frame_timeout, if !received_any_frame => {
                record_unavailable(
                    state,
                    pubkey,
                    runtime_generation,
                    pty_id,
                    "PTY supervisor did not send an initial WATCH frame before the deadline",
                );
                drop(socket_guard);
                return classify_unreachable(
                    state,
                    pubkey,
                    runtime_generation,
                    pty_id,
                    expected_instance,
                    "PTY WATCH initial-frame deadline exceeded".to_string(),
                )
                .await;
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
                                    received_any_frame = true;
                                    if apply_exit_report(
                                        state,
                                        pubkey,
                                        runtime_generation,
                                        expected_instance,
                                        report,
                                    )
                                    .await
                                    {
                                        return WatchStep::Done;
                                    }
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

    if !received_any_frame {
        record_unavailable(
            state,
            pubkey,
            runtime_generation,
            pty_id,
            "PTY supervisor closed WATCH before its initial frame",
        );
        drop(socket_guard);
        return classify_unreachable(
            state,
            pubkey,
            runtime_generation,
            pty_id,
            expected_instance,
            "PTY control socket disappeared after WATCH was rejected".to_string(),
        )
        .await;
    }

    drop(socket_guard);
    handle_watch_eof(
        state,
        pubkey,
        runtime_generation,
        pty_id,
        expected_instance,
        None,
    )
    .await
}

async fn handle_watch_eof(
    state: &Arc<DaemonState>,
    pubkey: &str,
    runtime_generation: u64,
    pty_id: &str,
    expected_instance: Option<&ExpectedSupervisorInstance>,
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
            record_unavailable(
                state,
                pubkey,
                runtime_generation,
                pty_id,
                "PTY supervisor closed WATCH while remaining reachable",
            );
            WatchStep::UnavailableBackoff
        }
        Err(probe_error) => {
            let detail = io_detail.unwrap_or_else(|| probe_error.to_string());
            classify_unreachable(
                state,
                pubkey,
                runtime_generation,
                pty_id,
                expected_instance,
                detail,
            )
            .await
        }
    }
}

async fn step_unavailable_backoff(
    state: &Arc<DaemonState>,
    pubkey: &str,
    runtime_generation: u64,
    pty_id: &str,
    expected_instance: Option<&ExpectedSupervisorInstance>,
    watch_id: u64,
) -> WatchStep {
    if let Some(report) = read_bound_exit_report(pty_id, expected_instance) {
        apply_exit_report(state, pubkey, runtime_generation, expected_instance, report).await;
        return WatchStep::Done;
    }
    let Some(session) = load_active_session(state, pubkey, runtime_generation) else {
        return WatchStep::Done;
    };

    let socket_guard = state.runtime.pty_watchers.register_socket(
        watch_id,
        crate::pty::resolve_socket(pty_id),
        false,
    );
    let process_pid = expected_instance
        .and_then(|instance| i32::try_from(instance.supervisor_pid).ok())
        .or(session.child_pid)
        .filter(|pid| *pid > 0);
    if let Some(pid) = process_pid {
        tokio::select! {
            _ = socket_guard.notified() => {}
            _ = wait_for_process_exit_or_pending(pid) => {}
        }
    } else {
        socket_guard.notified().await;
    }
    drop(socket_guard);

    let Some(session) = load_active_session(state, pubkey, runtime_generation) else {
        return WatchStep::Done;
    };
    if let Some(report) = read_bound_exit_report(pty_id, expected_instance) {
        apply_exit_report(state, pubkey, runtime_generation, expected_instance, report).await;
        return WatchStep::Done;
    }
    match probe_presentation(pty_id).await {
        Ok(snapshot) => {
            let _ = presentation::apply(state, &session, snapshot);
            WatchStep::WatchStream
        }
        Err(error) => {
            classify_unreachable(
                state,
                pubkey,
                runtime_generation,
                pty_id,
                expected_instance,
                error.to_string(),
            )
            .await
        }
    }
}

async fn wait_for_process_exit_or_pending(pid: i32) {
    if let Err(error) = crate::liveness::wait_for_pid_exit(pid).await {
        tracing::warn!(pid, %error, "PTY process exit watch failed; retaining socket-only watch");
        std::future::pending::<()>().await;
    }
}

async fn classify_unreachable(
    state: &Arc<DaemonState>,
    pubkey: &str,
    runtime_generation: u64,
    pty_id: &str,
    expected_instance: Option<&ExpectedSupervisorInstance>,
    detail: String,
) -> WatchStep {
    if let Some(report) = read_bound_exit_report(pty_id, expected_instance) {
        apply_exit_report(state, pubkey, runtime_generation, expected_instance, report).await;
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
            if let Some(report) = read_bound_exit_report(pty_id, expected_instance) {
                apply_exit_report(state, pubkey, runtime_generation, expected_instance, report)
                    .await;
            } else {
                tracing::warn!(pubkey, pty_id, detail = %detail, "PTY supervisor is gone");
                let _ =
                    super::stop_generation(state, &session, StopReason::Crash, now_secs()).await;
            }
            WatchStep::Done
        }
        Ok(OwnedSupervisorState::Missing) => {
            if crate::pty::resolve_socket(pty_id).exists()
                || session
                    .child_pid
                    .is_some_and(super::super::engine_lifecycle::pid_alive)
            {
                record_unavailable(state, pubkey, runtime_generation, pty_id, &detail);
                WatchStep::UnavailableBackoff
            } else {
                if let Some(report) = read_bound_exit_report(pty_id, expected_instance) {
                    apply_exit_report(state, pubkey, runtime_generation, expected_instance, report)
                        .await;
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

async fn apply_exit_report(
    state: &Arc<DaemonState>,
    pubkey: &str,
    runtime_generation: u64,
    expected_instance: Option<&ExpectedSupervisorInstance>,
    report: SupervisorExitReport,
) -> bool {
    let Some(expected_instance) = expected_instance else {
        tracing::warn!(
            pty_id = %report.pty_id,
            "ignored PTY exit report because the watcher has no bound supervisor identity"
        );
        return false;
    };
    if !expected_instance.matches(&report) {
        tracing::warn!(
            pty_id = %report.pty_id,
            "ignored PTY exit report from a different bound supervisor instance"
        );
        return false;
    }
    let Some(session) = load_active_session(state, pubkey, runtime_generation) else {
        return true;
    };
    if session.child_pid != i32::try_from(expected_instance.supervisor_pid).ok() {
        tracing::warn!(
            pty_id = %report.pty_id,
            "ignored PTY exit report after the session supervisor identity changed"
        );
        return true;
    }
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
    match super::supervisor_exited_session(
        state,
        &session,
        report.child_success,
        report.presentation,
        report.recorded_at,
    )
    .await
    {
        Ok(_) => {
            crate::pty::remove_exit_report(&report);
            let _ = crate::pty::remove_metadata_if_instance(&report.pty_id, &report.instance_token);
        }
        Err(error) => tracing::warn!(
            pty_id = %report.pty_id,
            %error,
            "failed to apply PTY exit report; leaving exit record for replay"
        ),
    }
    true
}

fn read_bound_exit_report(
    pty_id: &str,
    expected_instance: Option<&ExpectedSupervisorInstance>,
) -> Option<SupervisorExitReport> {
    let expected_instance = expected_instance?;
    crate::pty::read_exit_report(pty_id, &expected_instance.instance_token)
        .filter(|report| expected_instance.matches(report))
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
