//! Periodically prune local completed-work ledgers and bounded in-memory caches.

use super::super::*;

const MAX_DEDUP_PROFILES: usize = 2048;
const IN_MEMORY_PRUNE_INTERVAL: Duration = Duration::from_secs(30);
/// Run SQLite retention pruning every 10th tick (5 minutes).
const STORE_PRUNE_EVERY_N_TICKS: u64 = 10;

/// Every 30s, prune bounded in-memory caches; every 5 minutes, prune completed
/// local SQLite ledgers on a blocking thread so maintenance never stalls async
/// workers or the UDS accept loop.
pub fn spawn_pruner(state: Arc<DaemonState>) {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(IN_MEMORY_PRUNE_INTERVAL);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut tick_count: u64 = 0;
        loop {
            tick.tick().await;
            tick_count = tick_count.wrapping_add(1);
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

            if !tick_count.is_multiple_of(STORE_PRUNE_EVERY_N_TICKS) {
                continue;
            }

            let store = state.store.clone();
            let prune_result = tokio::task::spawn_blocking(move || {
                store
                    .lock()
                    .expect("store mutex poisoned")
                    .prune_retained_state(now)
            })
            .await;

            match prune_result {
                Ok(Ok(report)) if report.total() > 0 => tracing::debug!(
                    delivered_inbox = report.delivered_inbox,
                    completed_event_claims = report.completed_event_claims,
                    native_turn_attempts = report.native_turn_attempts,
                    channel_readiness_attempts = report.channel_readiness_attempts,
                    event_arrivals = report.event_arrivals,
                    "pruned retained state"
                ),
                Ok(Ok(_)) => {}
                Ok(Err(e)) => tracing::error!(
                    error = %format!("{e:#}"),
                    "state retention prune failed"
                ),
                Err(e) => tracing::error!(
                    error = %e,
                    "state retention prune task failed"
                ),
            }
        }
    });
}
