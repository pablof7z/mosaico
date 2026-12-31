//! Daemon-side telemetry, `StoreLock` contention tracking, flight recorder,
//! lock-free readiness evaluation, and non-blocking incident dispatch.
//!
//! Never acquires `StoreLock` and never performs disk I/O on Tokio workers.

use crate::daemon::incidents::try_write_incident_with_cooldown;
use crate::daemon::protocol::{protocol_version, CallerKind};
use crate::daemon::telemetry_types::{
    HealthSnapshot, IncidentPayload, IncidentReport, ReadinessState, RpcOutcome, RpcRecord,
};
use crate::state::StoreLockObserver;
use std::collections::VecDeque;
use std::panic::Location;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::mpsc;

const FLIGHT_RECORDER_CAP: usize = 256;
const WINDOW_MS: u64 = 60_000;
const SLOW_LOCK_WAIT_MS: u64 = 200;
const SLOW_LOCK_HOLD_MS: u64 = 500;
const SLOW_RPC_MS: u64 = 500;
const STORE_CONVOY_WAIT_COUNT: u64 = 3;
const RPC_DEGRADATION_BREACH_COUNT: u64 = 3;
const INCIDENT_COOLDOWN: Duration = Duration::from_secs(600);
const INCIDENT_CHANNEL_CAP: usize = 16;

/// Per-RPC lock timing accumulated via [`tokio::task_local!`].
#[derive(Default)]
pub(in crate::daemon::server) struct RpcSpanAccumulator {
    store_wait_ms: AtomicU64,
    store_hold_ms: AtomicU64,
}

impl RpcSpanAccumulator {
    pub(in crate::daemon::server) fn record_lock(&self, wait_ms: u64, hold_ms: u64) {
        self.store_wait_ms.fetch_add(wait_ms, Ordering::Relaxed);
        self.store_hold_ms.fetch_add(hold_ms, Ordering::Relaxed);
    }

    pub(in crate::daemon::server) fn snapshot(&self) -> (u64, u64) {
        (
            self.store_wait_ms.load(Ordering::Relaxed),
            self.store_hold_ms.load(Ordering::Relaxed),
        )
    }
}

tokio::task_local! {
    pub(in crate::daemon::server) static ACTIVE_RPC_SPAN: Arc<RpcSpanAccumulator>;
}

struct LockSample {
    ts_ms: u64,
    site: &'static Location<'static>,
    wait_ms: u64,
    hold_ms: u64,
}

struct TelemetryInner {
    records: VecDeque<RpcRecord>,
    lock_samples: VecDeque<LockSample>,
    last_store_convoy_ms: Option<u64>,
    last_rpc_degradation_ms: Option<u64>,
}

impl TelemetryInner {
    fn new() -> Self {
        Self {
            records: VecDeque::with_capacity(FLIGHT_RECORDER_CAP),
            lock_samples: VecDeque::with_capacity(FLIGHT_RECORDER_CAP),
            last_store_convoy_ms: None,
            last_rpc_degradation_ms: None,
        }
    }

    fn prune_window(&mut self, now_ms: u64) {
        let cutoff = now_ms.saturating_sub(WINDOW_MS);
        while self
            .lock_samples
            .front()
            .is_some_and(|sample| sample.ts_ms < cutoff)
        {
            self.lock_samples.pop_front();
        }
    }

    fn store_window_stats(&self, now_ms: u64) -> StoreWindowStats {
        let cutoff = now_ms.saturating_sub(WINDOW_MS);
        let mut max_wait_ms = 0u64;
        let mut max_hold_ms = 0u64;
        let mut worst_score = 0u64;
        let mut worst_site: Option<String> = None;
        let mut slow_waits = 0u64;
        let mut slow_holds = 0u64;

        for sample in self.lock_samples.iter().filter(|s| s.ts_ms >= cutoff) {
            if sample.wait_ms > max_wait_ms {
                max_wait_ms = sample.wait_ms;
            }
            if sample.hold_ms > max_hold_ms {
                max_hold_ms = sample.hold_ms;
            }
            if sample.wait_ms >= SLOW_LOCK_WAIT_MS {
                slow_waits += 1;
            }
            if sample.hold_ms >= SLOW_LOCK_HOLD_MS {
                slow_holds += 1;
            }
            let score = sample.hold_ms.max(sample.wait_ms);
            if score > worst_score {
                worst_score = score;
                worst_site = Some(format!("{}:{}", sample.site.file(), sample.site.line()));
            }
        }

        let convoy_active = slow_waits >= STORE_CONVOY_WAIT_COUNT || slow_holds >= 1;
        StoreWindowStats {
            max_wait_ms,
            max_hold_ms,
            worst_site,
            slow_locks: slow_waits + slow_holds,
            convoy_active,
        }
    }

    fn rpc_window_stats(&self, now_ms: u64) -> RpcWindowStats {
        let cutoff = now_ms.saturating_sub(WINDOW_MS);
        let mut errors = 0u64;
        let mut deadline_breaches = 0u64;
        let mut caller_disconnects = 0u64;
        let mut slow_successes = 0u64;
        for rec in self.records.iter().rev() {
            if rec.ts_ms < cutoff {
                break;
            }
            match rec.outcome {
                RpcOutcome::Ok if rpc_is_slow(rec) => slow_successes += 1,
                RpcOutcome::Ok => {}
                RpcOutcome::Error => errors += 1,
                RpcOutcome::DeadlineExceeded => deadline_breaches += 1,
                RpcOutcome::CallerDisconnected => caller_disconnects += 1,
            }
        }
        // Application-level rejections are RPC errors, but they are not daemon
        // degradation. Transport/deadline failures and repeated slow completion
        // of immediate RPCs are degradation. Intentional wait RPCs are excluded.
        let degradation_breaches = deadline_breaches + caller_disconnects + slow_successes;
        RpcWindowStats {
            errors,
            deadline_breaches,
            slow_successes,
            degradation_breaches,
            degraded: degradation_breaches >= RPC_DEGRADATION_BREACH_COUNT,
        }
    }
}

struct StoreWindowStats {
    max_wait_ms: u64,
    max_hold_ms: u64,
    worst_site: Option<String>,
    slow_locks: u64,
    convoy_active: bool,
}

struct RpcWindowStats {
    errors: u64,
    deadline_breaches: u64,
    slow_successes: u64,
    degradation_breaches: u64,
    degraded: bool,
}

pub(in crate::daemon::server) struct TelemetryState {
    started_at: Instant,
    in_flight_rpcs: AtomicU64,
    inner: Mutex<TelemetryInner>,
    incident_tx: Option<mpsc::Sender<IncidentReport>>,
}

impl TelemetryState {
    /// Create a daemon telemetry state with a dedicated `spawn_blocking`
    /// incident writer draining into `incidents_dir`.
    pub(in crate::daemon::server) fn spawn(incidents_dir: PathBuf) -> Arc<Self> {
        let (tx, mut rx) = mpsc::channel::<IncidentReport>(INCIDENT_CHANNEL_CAP);
        tokio::spawn(async move {
            while let Some(report) = rx.recv().await {
                let dir = incidents_dir.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    if let Err(err) =
                        try_write_incident_with_cooldown(&dir, &report, INCIDENT_COOLDOWN)
                    {
                        tracing::debug!(error = %format!("{err:#}"), "incident artifact write skipped");
                    }
                })
                .await;
            }
        });
        Arc::new(Self {
            started_at: Instant::now(),
            in_flight_rpcs: AtomicU64::new(0),
            inner: Mutex::new(TelemetryInner::new()),
            incident_tx: Some(tx),
        })
    }

    #[cfg(test)]
    pub(in crate::daemon::server) fn for_tests() -> Arc<Self> {
        Arc::new(Self {
            started_at: Instant::now(),
            in_flight_rpcs: AtomicU64::new(0),
            inner: Mutex::new(TelemetryInner::new()),
            incident_tx: None,
        })
    }

    pub(in crate::daemon::server) fn rpc_started(&self) {
        self.in_flight_rpcs.fetch_add(1, Ordering::Relaxed);
    }

    pub(in crate::daemon::server) fn rpc_finished(&self) {
        self.in_flight_rpcs.fetch_sub(1, Ordering::Relaxed);
    }

    pub(in crate::daemon::server) fn record_rpc(&self, rec: RpcRecord) {
        let slow = rpc_is_slow(&rec) || rec.store_wait_ms >= SLOW_LOCK_WAIT_MS;
        let is_healthy_ok = rec.outcome == RpcOutcome::Ok && !slow;
        if is_healthy_ok {
            tracing::debug!(
                method = %rec.method,
                caller = ?rec.caller,
                trace_id = rec.trace_id.as_deref().unwrap_or(""),
                elapsed_ms = rec.elapsed_ms,
                deadline_ms = rec.deadline_ms.unwrap_or(0),
                store_wait_ms = rec.store_wait_ms,
                store_hold_ms = rec.store_hold_ms,
                outcome = ?rec.outcome,
                "rpc"
            );
        } else if rec.outcome == RpcOutcome::Error {
            tracing::error!(
                method = %rec.method,
                caller = ?rec.caller,
                trace_id = rec.trace_id.as_deref().unwrap_or(""),
                elapsed_ms = rec.elapsed_ms,
                deadline_ms = rec.deadline_ms.unwrap_or(0),
                store_wait_ms = rec.store_wait_ms,
                store_hold_ms = rec.store_hold_ms,
                outcome = ?rec.outcome,
                error = rec.error.as_deref().unwrap_or(""),
                "rpc"
            );
        } else {
            tracing::warn!(
                method = %rec.method,
                caller = ?rec.caller,
                trace_id = rec.trace_id.as_deref().unwrap_or(""),
                elapsed_ms = rec.elapsed_ms,
                deadline_ms = rec.deadline_ms.unwrap_or(0),
                store_wait_ms = rec.store_wait_ms,
                store_hold_ms = rec.store_hold_ms,
                outcome = ?rec.outcome,
                error = rec.error.as_deref().unwrap_or(""),
                "rpc"
            );
        }

        let now_ms = rec.ts_ms;
        let caller = rec.caller;
        let incident = {
            let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            if inner.records.len() == FLIGHT_RECORDER_CAP {
                inner.records.pop_front();
            }
            inner.records.push_back(rec);
            inner.prune_window(now_ms);
            self.evaluate_rpc_incident(&mut inner, now_ms, caller)
        };
        if let Some(report) = incident {
            self.enqueue_incident(report);
        }
    }

    pub(in crate::daemon::server) fn health_snapshot(&self) -> HealthSnapshot {
        let now_ms = now_millis();
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        inner.prune_window(now_ms);
        self.build_health_snapshot(&inner, now_ms)
    }

    fn build_health_snapshot(&self, inner: &TelemetryInner, now_ms: u64) -> HealthSnapshot {
        let store_stats = inner.store_window_stats(now_ms);
        let rpc_stats = inner.rpc_window_stats(now_ms);
        let readiness = if store_stats.convoy_active || rpc_stats.degraded {
            ReadinessState::Degraded
        } else {
            ReadinessState::Ready
        };
        let (tokio_workers, tokio_alive_tasks, tokio_global_queue_depth) =
            tokio::runtime::Handle::try_current()
                .map(|h| {
                    let m = h.metrics();
                    (m.num_workers(), m.num_alive_tasks(), m.global_queue_depth())
                })
                .unwrap_or((0, 0, 0));

        HealthSnapshot {
            pid: std::process::id(),
            uptime_secs: self.started_at.elapsed().as_secs(),
            protocol: protocol_version(),
            readiness,
            in_flight_rpcs: self.in_flight_rpcs.load(Ordering::Relaxed),
            tokio_workers,
            tokio_alive_tasks,
            tokio_global_queue_depth,
            store_max_wait_ms_60s: store_stats.max_wait_ms,
            store_max_hold_ms_60s: store_stats.max_hold_ms,
            store_worst_site_60s: store_stats.worst_site,
            rpc_errors_60s: rpc_stats.errors,
            rpc_deadline_breaches_60s: rpc_stats.deadline_breaches,
            rpc_slow_successes_60s: rpc_stats.slow_successes,
        }
    }

    fn evaluate_store_incident(
        &self,
        inner: &mut TelemetryInner,
        now_ms: u64,
    ) -> Option<IncidentReport> {
        let stats = inner.store_window_stats(now_ms);
        if !stats.convoy_active {
            return None;
        }
        let cooldown_ms = INCIDENT_COOLDOWN.as_millis() as u64;
        if inner
            .last_store_convoy_ms
            .is_some_and(|last| now_ms.saturating_sub(last) < cooldown_ms)
        {
            return None;
        }
        inner.last_store_convoy_ms = Some(now_ms);
        let worst_site = stats
            .worst_site
            .clone()
            .unwrap_or_else(|| "unknown".to_string());
        let health = self.build_health_snapshot(inner, now_ms);
        let recent_records = recent_slice(&inner.records, 32);
        Some(IncidentReport {
            ts_ms: now_ms,
            fingerprint: "daemon:store-convoy".to_string(),
            summary: format!(
                "Store lock convoy: max_wait={}ms max_hold={}ms worst_site={} ({} slow locks in 60s)",
                stats.max_wait_ms, stats.max_hold_ms, worst_site, stats.slow_locks
            ),
            payload: IncidentPayload::StoreConvoy {
                max_wait_ms: stats.max_wait_ms,
                max_hold_ms: stats.max_hold_ms,
                worst_site,
                slow_locks_60s: stats.slow_locks,
                recent_records,
                health,
            },
        })
    }

    fn evaluate_rpc_incident(
        &self,
        inner: &mut TelemetryInner,
        now_ms: u64,
        caller: CallerKind,
    ) -> Option<IncidentReport> {
        // Inhibit downstream RpcDegradation while a StoreConvoy is active.
        if inner.store_window_stats(now_ms).convoy_active {
            return None;
        }
        let rpc_stats = inner.rpc_window_stats(now_ms);
        if !rpc_stats.degraded {
            return None;
        }
        let cooldown_ms = INCIDENT_COOLDOWN.as_millis() as u64;
        if inner
            .last_rpc_degradation_ms
            .is_some_and(|last| now_ms.saturating_sub(last) < cooldown_ms)
        {
            return None;
        }
        inner.last_rpc_degradation_ms = Some(now_ms);
        let health = self.build_health_snapshot(inner, now_ms);
        let recent_records = recent_slice(&inner.records, 32);
        Some(IncidentReport {
            ts_ms: now_ms,
            fingerprint: "daemon:rpc-degradation".to_string(),
            summary: format!(
                "Daemon RPC degradation: {} latency/transport breaches in 60s (application_errors={} deadline_breaches={} slow_successes={})",
                rpc_stats.degradation_breaches,
                rpc_stats.errors,
                rpc_stats.deadline_breaches,
                rpc_stats.slow_successes
            ),
            payload: IncidentPayload::RpcDegradation {
                caller,
                breach_count_60s: rpc_stats.degradation_breaches,
                recent_records,
                health,
            },
        })
    }

    fn enqueue_incident(&self, report: IncidentReport) {
        if let Some(tx) = &self.incident_tx {
            let _ = tx.try_send(report);
        }
    }
}

impl StoreLockObserver for TelemetryState {
    fn on_lock_release(&self, site: &'static Location<'static>, wait_ms: u64, hold_ms: u64) {
        let _ = ACTIVE_RPC_SPAN.try_with(|acc| acc.record_lock(wait_ms, hold_ms));
        if wait_ms < 5 && hold_ms < 5 {
            return;
        }
        let now_ms = now_millis();
        let incident = {
            let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            if inner.lock_samples.len() == FLIGHT_RECORDER_CAP {
                inner.lock_samples.pop_front();
            }
            inner.lock_samples.push_back(LockSample {
                ts_ms: now_ms,
                site,
                wait_ms,
                hold_ms,
            });
            inner.prune_window(now_ms);
            self.evaluate_store_incident(&mut inner, now_ms)
        };
        if let Some(report) = incident {
            self.enqueue_incident(report);
        }
    }
}

fn rpc_is_slow(record: &RpcRecord) -> bool {
    record.elapsed_ms >= SLOW_RPC_MS
        && !matches!(
            record.method.as_str(),
            "session_delivery_wait" | "channel_wait"
        )
}

fn recent_slice(records: &VecDeque<RpcRecord>, limit: usize) -> Vec<RpcRecord> {
    let start = records.len().saturating_sub(limit);
    records.iter().skip(start).cloned().collect()
}

pub(in crate::daemon::server) fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rpc_record(ts_ms: u64, outcome: RpcOutcome) -> RpcRecord {
        RpcRecord {
            ts_ms,
            method: "turn_start".to_string(),
            caller: CallerKind::Hook,
            trace_id: Some("t1".to_string()),
            elapsed_ms: 100,
            deadline_ms: Some(4500),
            store_wait_ms: 0,
            store_hold_ms: 0,
            outcome,
            error: None,
        }
    }

    #[test]
    fn store_convoy_inhibits_downstream_rpc_degradation() {
        let telemetry = TelemetryState::for_tests();
        let now_ms = now_millis();
        let mut inner = telemetry.inner.lock().unwrap();
        inner.lock_samples.push_back(LockSample {
            ts_ms: now_ms,
            site: Location::caller(),
            wait_ms: 0,
            hold_ms: 750,
        });
        for _ in 0..4 {
            inner
                .records
                .push_back(rpc_record(now_ms, RpcOutcome::DeadlineExceeded));
        }

        let store_inc = telemetry.evaluate_store_incident(&mut inner, now_ms);
        assert!(matches!(
            store_inc.as_ref().map(|r| &r.payload),
            Some(IncidentPayload::StoreConvoy { .. })
        ));
        let rpc_inc = telemetry.evaluate_rpc_incident(&mut inner, now_ms, CallerKind::Hook);
        assert!(rpc_inc.is_none(), "StoreConvoy must inhibit RpcDegradation");
        assert_eq!(
            telemetry.build_health_snapshot(&inner, now_ms).readiness,
            ReadinessState::Degraded
        );
    }

    #[test]
    fn application_errors_do_not_degrade_daemon_readiness() {
        let telemetry = TelemetryState::for_tests();
        let now_ms = now_millis();
        let mut inner = telemetry.inner.lock().unwrap();
        for _ in 0..4 {
            inner
                .records
                .push_back(rpc_record(now_ms, RpcOutcome::Error));
        }

        let rpc_inc = telemetry.evaluate_rpc_incident(&mut inner, now_ms, CallerKind::Hook);
        assert!(rpc_inc.is_none());
        let health = telemetry.build_health_snapshot(&inner, now_ms);
        assert_eq!(health.rpc_errors_60s, 4);
        assert_eq!(health.readiness, ReadinessState::Ready);
    }

    #[test]
    fn repeated_slow_successful_rpcs_degrade_readiness() {
        let telemetry = TelemetryState::for_tests();
        let now_ms = now_millis();
        let mut inner = telemetry.inner.lock().unwrap();
        for _ in 0..3 {
            let mut record = rpc_record(now_ms, RpcOutcome::Ok);
            record.elapsed_ms = SLOW_RPC_MS;
            inner.records.push_back(record);
        }

        let rpc_inc = telemetry.evaluate_rpc_incident(&mut inner, now_ms, CallerKind::Hook);
        assert!(matches!(
            rpc_inc.as_ref().map(|r| &r.payload),
            Some(IncidentPayload::RpcDegradation {
                breach_count_60s: 3,
                ..
            })
        ));
        assert_eq!(
            telemetry.build_health_snapshot(&inner, now_ms).readiness,
            ReadinessState::Degraded
        );
    }

    #[test]
    fn successful_wait_rpcs_do_not_count_as_latency_degradation() {
        let telemetry = TelemetryState::for_tests();
        let now_ms = now_millis();
        let mut inner = telemetry.inner.lock().unwrap();
        for _ in 0..3 {
            let mut record = rpc_record(now_ms, RpcOutcome::Ok);
            record.method = "session_delivery_wait".into();
            record.elapsed_ms = 60_000;
            inner.records.push_back(record);
        }

        assert!(telemetry
            .evaluate_rpc_incident(&mut inner, now_ms, CallerKind::Pi)
            .is_none());
        assert_eq!(
            telemetry.build_health_snapshot(&inner, now_ms).readiness,
            ReadinessState::Ready
        );
    }

    #[test]
    fn rpc_degradation_fires_without_store_convoy() {
        let telemetry = TelemetryState::for_tests();
        let now_ms = now_millis();
        let mut inner = telemetry.inner.lock().unwrap();
        for _ in 0..3 {
            inner
                .records
                .push_back(rpc_record(now_ms, RpcOutcome::CallerDisconnected));
        }
        let rpc_inc = telemetry.evaluate_rpc_incident(&mut inner, now_ms, CallerKind::Hook);
        assert!(matches!(
            rpc_inc.as_ref().map(|r| &r.payload),
            Some(IncidentPayload::RpcDegradation {
                breach_count_60s: 3,
                ..
            })
        ));
    }
}
