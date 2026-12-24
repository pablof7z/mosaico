//! Shared `Store` mutex with `#[track_caller]` wait/hold instrumentation.
//!
//! Every daemon and turn-context access to SQLite goes through [`StoreLock`] so
//! lock contention and long holders are measured uniformly across all call sites
//! without coupling `src/state` to `src/daemon`.

use super::Store;
use std::ops::{Deref, DerefMut};
use std::panic::Location;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;

/// Sink notified whenever a [`StoreLockGuard`] is released.
///
/// Implementations MUST be non-blocking and lock-minimal (never perform disk I/O
/// or acquire the `StoreLock`).
pub trait StoreLockObserver: Send + Sync {
    fn on_lock_release(&self, site: &'static Location<'static>, wait_ms: u64, hold_ms: u64);
}

/// Instrumented wrapper around `Mutex<Store>`.
pub struct StoreLock {
    inner: Mutex<Store>,
    observer: Option<Arc<dyn StoreLockObserver>>,
}

impl StoreLock {
    pub fn new(store: Store) -> Self {
        Self {
            inner: Mutex::new(store),
            observer: None,
        }
    }

    pub fn with_observer(store: Store, observer: Arc<dyn StoreLockObserver>) -> Self {
        Self {
            inner: Mutex::new(store),
            observer: Some(observer),
        }
    }

    /// Acquire the underlying `Store` mutex, recording wait and hold durations
    /// attributed to the caller's `file:line`.
    #[track_caller]
    pub fn lock(&self) -> StoreLockGuard<'_> {
        let site = Location::caller();
        let wait_start = Instant::now();
        let guard = self.inner.lock().expect("store mutex poisoned");
        let acquired_at = Instant::now();
        let wait_ms = acquired_at.duration_since(wait_start).as_millis() as u64;
        StoreLockGuard {
            guard,
            observer: self.observer.as_deref(),
            site,
            wait_ms,
            acquired_at,
        }
    }

    /// Execute `f` while holding the `Store` mutex, attributing wait/hold time
    /// to the caller's `file:line`.
    #[track_caller]
    pub fn with<R>(&self, f: impl FnOnce(&Store) -> R) -> R {
        let guard = self.lock();
        f(&guard)
    }
}

pub struct StoreLockGuard<'a> {
    guard: MutexGuard<'a, Store>,
    observer: Option<&'a dyn StoreLockObserver>,
    site: &'static Location<'static>,
    wait_ms: u64,
    acquired_at: Instant,
}

impl Deref for StoreLockGuard<'_> {
    type Target = Store;

    fn deref(&self) -> &Self::Target {
        &self.guard
    }
}

impl DerefMut for StoreLockGuard<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.guard
    }
}

impl Drop for StoreLockGuard<'_> {
    fn drop(&mut self) {
        if let Some(observer) = self.observer {
            let hold_ms = self.acquired_at.elapsed().as_millis() as u64;
            observer.on_lock_release(self.site, self.wait_ms, hold_ms);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex as StdMutex;

    struct RecordingObserver {
        events: StdMutex<Vec<(String, u64, u64)>>,
    }

    impl StoreLockObserver for RecordingObserver {
        fn on_lock_release(&self, site: &'static Location<'static>, wait_ms: u64, hold_ms: u64) {
            self.events.lock().unwrap().push((
                format!("{}:{}", site.file(), site.line()),
                wait_ms,
                hold_ms,
            ));
        }
    }

    #[test]
    fn track_caller_attributes_lock_to_caller_site() {
        let observer = Arc::new(RecordingObserver {
            events: StdMutex::new(Vec::new()),
        });
        let lock = StoreLock::with_observer(Store::open_memory().unwrap(), observer.clone());

        let expected_line = line!() + 1;
        lock.with(|_store| {});

        let events = observer.events.lock().unwrap();
        assert_eq!(events.len(), 1);
        assert!(
            events[0].0.ends_with(&format!("lock.rs:{expected_line}")),
            "expected site ending with lock.rs:{expected_line}, got {}",
            events[0].0
        );
    }
}
