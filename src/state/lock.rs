//! `#[track_caller]` wait/hold instrumentation for [`super::Store`]'s in-memory `RwLock`.
//!
//! Implementations of [`StoreLockObserver`] are wired at daemon startup so
//! lock contention and long holders are measured uniformly without coupling
//! `src/state` to `src/daemon`.

use std::panic::Location;

/// Sink notified whenever a `Store` read or write guard is released.
///
/// Implementations MUST be non-blocking and lock-minimal (never perform disk I/O
/// or acquire the `Store` lock).
pub trait StoreLockObserver: Send + Sync {
    fn on_lock_release(&self, site: &'static Location<'static>, wait_ms: u64, hold_ms: u64);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::Store;
    use std::sync::{Arc, Mutex as StdMutex};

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
    fn track_caller_attributes_lock_to_observer() {
        let observer = Arc::new(RecordingObserver {
            events: StdMutex::new(Vec::new()),
        });
        let store = Store::open_memory().unwrap();
        store.set_lock_observer(observer.clone());

        let _ = store.list_running_sessions().unwrap();

        let events = observer.events.lock().unwrap();
        assert_eq!(events.len(), 1);
    }
}
