//! Shared `SIGCHLD`-driven reaper for detached PTY supervisor children.
//!
//! Each launched PTY supervisor is registered here only after startup
//! readiness succeeds. Reaping runs through one shared driver calling
//! `Child::try_wait()` (`waitpid(specific_pid, WNOHANG)`) strictly on
//! registered supervisor handles, so unrelated `Command::output()` and
//! `Child::wait()` calls in the same process never suffer `ECHILD` races.

use std::process::Child;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;
use tokio::sync::Notify;

const FALLBACK_POLL_INTERVAL: Duration = Duration::from_millis(50);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DriverKind {
    Idle,
    Tokio,
    FallbackThread,
}

enum DriverStart {
    Tokio(tokio::runtime::Handle),
    FallbackThread,
}

struct ReaperState {
    children: Vec<Child>,
    driver: DriverKind,
}

impl ReaperState {
    fn reap_exited(&mut self) -> bool {
        self.children.retain_mut(|child| !child_is_reaped(child));
        !self.children.is_empty()
    }
}

struct ReaperInner {
    state: Mutex<ReaperState>,
    closed: AtomicBool,
    tokio_wake: Notify,
    fallback_wake: Condvar,
    #[cfg(test)]
    driver_starts: std::sync::atomic::AtomicUsize,
}

impl ReaperInner {
    fn lock_state(&self) -> std::sync::MutexGuard<'_, ReaperState> {
        self.state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    fn reap_exited(&self) -> bool {
        self.lock_state().reap_exited()
    }

    fn has_children(&self) -> bool {
        !self.lock_state().children.is_empty()
    }

    fn clear_driver_if(&self, kind: DriverKind) {
        let mut state = self.lock_state();
        if state.driver == kind {
            state.driver = DriverKind::Idle;
        }
    }
}

struct ReaperOwner {
    inner: Arc<ReaperInner>,
}

impl Drop for ReaperOwner {
    fn drop(&mut self) {
        self.inner.closed.store(true, Ordering::Release);
        self.inner.tokio_wake.notify_one();
        self.inner.fallback_wake.notify_one();
    }
}

struct DriverGuard {
    inner: Arc<ReaperInner>,
    kind: DriverKind,
}

impl Drop for DriverGuard {
    fn drop(&mut self) {
        self.inner.clear_driver_if(self.kind);
    }
}

/// Owned, cloneable reaper handle scoped to one daemon instance (or test).
///
/// Cloning shares the same underlying child table and single background
/// driver without process-global state. Dropping the last handle stops the
/// background driver without killing still-running detached supervisors.
#[derive(Clone)]
pub struct SupervisorReaper {
    owner: Arc<ReaperOwner>,
}

impl Default for SupervisorReaper {
    fn default() -> Self {
        Self::new()
    }
}

impl SupervisorReaper {
    pub fn new() -> Self {
        Self {
            owner: Arc::new(ReaperOwner {
                inner: Arc::new(ReaperInner {
                    state: Mutex::new(ReaperState {
                        children: Vec::new(),
                        driver: DriverKind::Idle,
                    }),
                    closed: AtomicBool::new(false),
                    tokio_wake: Notify::new(),
                    fallback_wake: Condvar::new(),
                    #[cfg(test)]
                    driver_starts: std::sync::atomic::AtomicUsize::new(0),
                }),
            }),
        }
    }

    pub(super) fn register(&self, mut child: Child) {
        if child_is_reaped(&mut child) {
            return;
        }

        let inner = Arc::clone(&self.owner.inner);
        let mut state = inner.lock_state();
        state.children.push(child);
        let start_driver = match state.driver {
            DriverKind::Idle => {
                if let Ok(handle) = tokio::runtime::Handle::try_current() {
                    state.driver = DriverKind::Tokio;
                    Some(DriverStart::Tokio(handle))
                } else {
                    state.driver = DriverKind::FallbackThread;
                    Some(DriverStart::FallbackThread)
                }
            }
            DriverKind::Tokio | DriverKind::FallbackThread => None,
        };
        let active_driver = state.driver;
        drop(state);

        match start_driver {
            Some(DriverStart::Tokio(handle)) => {
                #[cfg(test)]
                inner.driver_starts.fetch_add(1, Ordering::Relaxed);
                handle.spawn(run_tokio_reaper(Arc::clone(&inner)));
            }
            Some(DriverStart::FallbackThread) => {
                #[cfg(test)]
                inner.driver_starts.fetch_add(1, Ordering::Relaxed);
                spawn_fallback_reaper_thread(Arc::clone(&inner));
            }
            None => match active_driver {
                DriverKind::Tokio => inner.tokio_wake.notify_one(),
                DriverKind::FallbackThread => inner.fallback_wake.notify_one(),
                DriverKind::Idle => {}
            },
        }
    }

    #[cfg(test)]
    pub(super) fn tracked_count(&self) -> usize {
        self.owner.inner.lock_state().children.len()
    }

    #[cfg(test)]
    pub(super) fn driver_starts(&self) -> usize {
        self.owner.inner.driver_starts.load(Ordering::Relaxed)
    }

    #[cfg(test)]
    pub(super) fn active_driver_is_tokio(&self) -> bool {
        self.owner.inner.lock_state().driver == DriverKind::Tokio
    }
}

fn child_is_reaped(child: &mut Child) -> bool {
    match child.try_wait() {
        Ok(Some(_)) => true,
        Ok(None) => false,
        Err(error) if error.kind() == std::io::ErrorKind::Interrupted => false,
        Err(error) => {
            tracing::debug!(
                pid = child.id(),
                %error,
                "PTY supervisor try_wait failed; dropping from reaper"
            );
            true
        }
    }
}

async fn run_tokio_reaper(inner: Arc<ReaperInner>) {
    let _guard = DriverGuard {
        inner: Arc::clone(&inner),
        kind: DriverKind::Tokio,
    };
    let mut sigchld = match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::child()) {
        Ok(signal) => Some(signal),
        Err(error) => {
            tracing::warn!(
                %error,
                "failed to subscribe to SIGCHLD; falling back to periodic supervisor reaping"
            );
            None
        }
    };

    loop {
        let has_children = inner.reap_exited();
        if inner.closed.load(Ordering::Acquire) {
            break;
        }
        if !has_children {
            let notified = inner.tokio_wake.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if inner.has_children() || inner.closed.load(Ordering::Acquire) {
                continue;
            }
            notified.await;
            continue;
        }
        match &mut sigchld {
            Some(signal) => {
                let notified = inner.tokio_wake.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                tokio::select! {
                    maybe_sig = signal.recv() => {
                        if maybe_sig.is_none() {
                            sigchld = None;
                        }
                    }
                    _ = &mut notified => {}
                }
            }
            None => {
                tokio::select! {
                    _ = tokio::time::sleep(FALLBACK_POLL_INTERVAL) => {}
                    _ = inner.tokio_wake.notified() => {}
                }
            }
        }
    }
}

fn spawn_fallback_reaper_thread(inner: Arc<ReaperInner>) {
    let builder = std::thread::Builder::new().name("pty-supervisor-reaper".into());
    let thread_inner = Arc::clone(&inner);
    let spawn = builder.spawn(move || {
        let _guard = DriverGuard {
            inner: Arc::clone(&thread_inner),
            kind: DriverKind::FallbackThread,
        };
        let mut state = thread_inner.lock_state();
        loop {
            state.reap_exited();
            if thread_inner.closed.load(Ordering::Acquire) || state.children.is_empty() {
                if state.driver == DriverKind::FallbackThread {
                    state.driver = DriverKind::Idle;
                }
                break;
            }
            let (next_state, _) = thread_inner
                .fallback_wake
                .wait_timeout(state, FALLBACK_POLL_INTERVAL)
                .unwrap_or_else(|poison| poison.into_inner());
            state = next_state;
        }
    });
    if let Err(error) = spawn {
        tracing::warn!(%error, "failed to spawn fallback PTY supervisor reaper thread");
        inner.clear_driver_if(DriverKind::FallbackThread);
    }
}
