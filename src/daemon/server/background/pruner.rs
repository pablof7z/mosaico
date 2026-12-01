//! Periodically prune local completed-work ledgers.

use super::super::*;

const MAX_DEDUP_PROFILES: usize = 2048;

/// Every 30s, prune completed local ledgers and bounded in-memory caches.
/// Claim retries, including offline mentions, are driven by the demux retry timer.
pub fn spawn_pruner(state: Arc<DaemonState>) {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(30));
        loop {
            tick.tick().await;
            let now = now_secs();

            state.provider().readiness.prune_expired();
            state.runtime.prune_expired(now);
            state
                .reconcilers
                .status
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .prune_closed(now);
            {
                let mut profiles = state
                    .dedup
                    .profiles
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner());
                if profiles.len() > MAX_DEDUP_PROFILES {
                    profiles.clear();
                }
            }

            match state.with_store(|s| s.prune_retained_state(now)) {
                Ok(report) if report.total() > 0 => tracing::debug!(
                    delivered_inbox = report.delivered_inbox,
                    completed_event_claims = report.completed_event_claims,
                    native_turn_attempts = report.native_turn_attempts,
                    receipts = report.receipts,
                    channel_readiness_attempts = report.channel_readiness_attempts,
                    event_arrivals = report.event_arrivals,
                    "pruned retained state"
                ),
                Ok(_) => {}
                Err(e) => tracing::error!(
                    error = %format!("{e:#}"),
                    "state retention prune failed"
                ),
            }
        }
    });
}
