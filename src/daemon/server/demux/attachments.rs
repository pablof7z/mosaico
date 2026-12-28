use super::*;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{Notify, Semaphore};

const MAX_PRIORITY_ATTACHMENT_DOWNLOADS: usize = 8;
const MAX_AMBIENT_ATTACHMENT_DOWNLOADS: usize = 4;
const MAX_FAILED_ENTRIES: usize = 4_096;
const MAX_TRANSIENT_ATTEMPTS: u32 = 3;
const TRANSIENT_BACKOFF_SECS: [u64; 3] = [60, 300, 1_800];

/// Daemon-scoped coordinator for attachment downloads:
/// - single-flight deduplication per `event_id`,
/// - failure suppression (immediate for permanent errors, bounded exponential
///   backoff for transient errors), and
/// - separate concurrency pools so slow/broken ambient downloads never
///   head-of-line block directed local mentions.
pub(in crate::daemon::server) struct AttachmentMaterializer {
    ledger: Mutex<MaterializeLedger>,
    priority_downloads: Semaphore,
    ambient_downloads: Semaphore,
}

#[derive(Default)]
struct MaterializeLedger {
    in_flight: HashMap<String, Arc<Notify>>,
    failures: HashMap<String, FailedDownload>,
}

#[derive(Clone, Copy)]
struct FailedDownload {
    permanent: bool,
    attempts: u32,
    next_retry_at: Option<Instant>,
    recorded_at: Instant,
}

enum BeginOutcome {
    Skip,
    Wait(Arc<Notify>),
    Run(InFlightGuard),
}

struct InFlightGuard {
    materializer: Arc<AttachmentMaterializer>,
    event_id: String,
    notify: Arc<Notify>,
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        let mut ledger = self.materializer.lock_ledger();
        if ledger
            .in_flight
            .get(&self.event_id)
            .is_some_and(|current| Arc::ptr_eq(current, &self.notify))
        {
            ledger.in_flight.remove(&self.event_id);
        }
        drop(ledger);
        self.notify.notify_waiters();
    }
}

impl AttachmentMaterializer {
    pub(in crate::daemon::server) fn new() -> Self {
        Self {
            ledger: Mutex::new(MaterializeLedger::default()),
            priority_downloads: Semaphore::new(MAX_PRIORITY_ATTACHMENT_DOWNLOADS),
            ambient_downloads: Semaphore::new(MAX_AMBIENT_ATTACHMENT_DOWNLOADS),
        }
    }

    fn lock_ledger(&self) -> std::sync::MutexGuard<'_, MaterializeLedger> {
        self.ledger
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    fn begin(self: &Arc<Self>, event_id: &str, now: Instant) -> BeginOutcome {
        let mut ledger = self.lock_ledger();
        if let Some(notify) = ledger.in_flight.get(event_id) {
            return BeginOutcome::Wait(Arc::clone(notify));
        }
        if let Some(failure) = ledger.failures.get(event_id) {
            if failure.permanent {
                return BeginOutcome::Skip;
            }
            match failure.next_retry_at {
                None => return BeginOutcome::Skip,
                Some(retry_at) if now < retry_at => return BeginOutcome::Skip,
                Some(_) => {}
            }
        }
        let notify = Arc::new(Notify::new());
        ledger
            .in_flight
            .insert(event_id.to_owned(), Arc::clone(&notify));
        BeginOutcome::Run(InFlightGuard {
            materializer: Arc::clone(self),
            event_id: event_id.to_owned(),
            notify,
        })
    }

    fn record_success(&self, event_id: &str) {
        self.lock_ledger().failures.remove(event_id);
    }

    fn record_failure(&self, event_id: &str, permanent: bool, now: Instant) {
        let mut ledger = self.lock_ledger();
        if ledger.failures.len() >= MAX_FAILED_ENTRIES && !ledger.failures.contains_key(event_id) {
            if let Some(oldest_key) = ledger
                .failures
                .iter()
                .min_by_key(|(_, entry)| entry.recorded_at)
                .map(|(key, _)| key.clone())
            {
                ledger.failures.remove(&oldest_key);
            }
        }
        let attempts = ledger
            .failures
            .get(event_id)
            .map_or(1, |prev| prev.attempts.saturating_add(1));
        let next_retry_at = if permanent || attempts >= MAX_TRANSIENT_ATTEMPTS {
            None
        } else {
            let idx = (attempts as usize)
                .saturating_sub(1)
                .min(TRANSIENT_BACKOFF_SECS.len() - 1);
            Some(now + Duration::from_secs(TRANSIENT_BACKOFF_SECS[idx]))
        };
        ledger.failures.insert(
            event_id.to_owned(),
            FailedDownload {
                permanent,
                attempts,
                next_retry_at,
                recorded_at: now,
            },
        );
    }
}

pub(super) fn attachments_for(
    decoded: &crate::fabric_provider::ProductDecode,
) -> Option<&[crate::domain::ChatAttachment]> {
    match decoded.tail.as_ref() {
        Some(DomainEvent::ChatMessage(chat)) if !chat.attachments.is_empty() => {
            Some(&chat.attachments)
        }
        _ => None,
    }
}

pub(super) async fn materialize(
    state: &Arc<DaemonState>,
    event_id: &str,
    attachments: &[crate::domain::ChatAttachment],
    priority: bool,
) {
    if attachments.is_empty() {
        return;
    }
    let already_materialized = state.with_store(|store| {
        !store
            .message_attachment_dir(event_id)
            .unwrap_or_default()
            .is_empty()
    });
    if already_materialized {
        return;
    }
    // This daemon's own message reaches here too when the relay returns it
    // through the demand that feeds demux. The send path's local copy and this
    // path's download are two routes to one directory. If the files are already
    // on disk under this event's id, adopt them rather than fetching bytes back
    // out of Blossom.
    if let Some(directory) = crate::attachment_receive::existing_complete(
        &state.config().attachment_receive_directory,
        event_id,
        attachments,
    ) {
        if let Err(error) =
            state.with_store(|store| store.set_message_attachment_dir(event_id, &directory))
        {
            tracing::warn!(
                event_id,
                error = %format!("{error:#}"),
                "locally copied attachments could not be recorded on the message row"
            );
        }
        return;
    }

    let materializer = Arc::clone(&state.dedup.attachments);
    let _in_flight = match materializer.begin(event_id, Instant::now()) {
        BeginOutcome::Skip => return,
        BeginOutcome::Wait(notify) => {
            notify.notified().await;
            return;
        }
        BeginOutcome::Run(guard) => guard,
    };

    let semaphore = if priority {
        &materializer.priority_downloads
    } else {
        &materializer.ambient_downloads
    };
    let _permit = semaphore
        .acquire()
        .await
        .expect("attachment download semaphore is never closed");

    // Re-check after acquiring a permit in case another path materialized it.
    if let Some(directory) = crate::attachment_receive::existing_complete(
        &state.config().attachment_receive_directory,
        event_id,
        attachments,
    ) {
        let _ = state.with_store(|store| store.set_message_attachment_dir(event_id, &directory));
        materializer.record_success(event_id);
        return;
    }

    let allowed_origin =
        crate::attachment::blossom_server(std::slice::from_ref(&state.config().relay)).ok();
    match crate::attachment_receive::download(
        &state.config().attachment_receive_directory,
        event_id,
        attachments,
        allowed_origin.as_ref(),
    )
    .await
    {
        Ok(Some(directory)) => {
            materializer.record_success(event_id);
            if let Err(error) =
                state.with_store(|store| store.set_message_attachment_dir(event_id, &directory))
            {
                tracing::warn!(
                    event_id,
                    error = %format!("{error:#}"),
                    "received attachments but could not persist their directory"
                );
            }
        }
        Ok(None) => {
            materializer.record_success(event_id);
        }
        Err(error) => {
            let permanent = crate::attachment_receive::is_permanent_failure(&error);
            materializer.record_failure(event_id, permanent, Instant::now());
            tracing::warn!(
                event_id,
                permanent,
                error = %format!("{error:#}"),
                "attachment download failed; delivering ordinary message without files"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_flight_and_failure_suppression_behave_deterministically() {
        let materializer = Arc::new(AttachmentMaterializer::new());
        let t0 = Instant::now();

        let guard = match materializer.begin("evt-1", t0) {
            BeginOutcome::Run(guard) => guard,
            _ => panic!("first caller must run"),
        };
        assert!(matches!(
            materializer.begin("evt-1", t0),
            BeginOutcome::Wait(_)
        ));
        drop(guard);

        // Permanent failure suppresses immediately.
        materializer.record_failure("evt-perm", true, t0);
        assert!(matches!(
            materializer.begin("evt-perm", t0 + Duration::from_secs(3600)),
            BeginOutcome::Skip
        ));

        // Transient failure backs off and stops after MAX_TRANSIENT_ATTEMPTS.
        materializer.record_failure("evt-temp", false, t0);
        assert!(matches!(
            materializer.begin("evt-temp", t0 + Duration::from_secs(30)),
            BeginOutcome::Skip
        ));
        assert!(matches!(
            materializer.begin("evt-temp", t0 + Duration::from_secs(61)),
            BeginOutcome::Run(_)
        ));
        materializer.record_failure("evt-temp", false, t0 + Duration::from_secs(61));
        materializer.record_failure("evt-temp", false, t0 + Duration::from_secs(400));
        assert!(matches!(
            materializer.begin("evt-temp", t0 + Duration::from_secs(100_000)),
            BeginOutcome::Skip
        ));
    }
}
