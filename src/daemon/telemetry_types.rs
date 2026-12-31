//! Shared wire and artifact DTOs for daemon/hook telemetry, health, and incidents.
//!
//! Lives at the `daemon` boundary (zero dependency on `daemon::server`) so both
//! the daemon server and CLI/hook clients share one authoritative schema.

use super::protocol::CallerKind;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReadinessState {
    Ready,
    Degraded,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RpcOutcome {
    Ok,
    Error,
    DeadlineExceeded,
    CallerDisconnected,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RpcRecord {
    pub ts_ms: u64,
    pub method: String,
    pub caller: CallerKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trace_id: Option<String>,
    pub elapsed_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deadline_ms: Option<u64>,
    pub store_wait_ms: u64,
    pub store_hold_ms: u64,
    pub outcome: RpcOutcome,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HealthSnapshot {
    pub pid: u32,
    pub uptime_secs: u64,
    pub protocol: u32,
    pub readiness: ReadinessState,
    pub in_flight_rpcs: u64,
    pub tokio_workers: usize,
    pub tokio_alive_tasks: usize,
    pub tokio_global_queue_depth: usize,
    pub store_max_wait_ms_60s: u64,
    pub store_max_hold_ms_60s: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub store_worst_site_60s: Option<String>,
    pub rpc_errors_60s: u64,
    pub rpc_deadline_breaches_60s: u64,
    pub rpc_slow_successes_60s: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum IncidentPayload {
    StoreConvoy {
        max_wait_ms: u64,
        max_hold_ms: u64,
        worst_site: String,
        slow_locks_60s: u64,
        recent_records: Vec<RpcRecord>,
        health: HealthSnapshot,
    },
    RpcDegradation {
        caller: CallerKind,
        breach_count_60s: u64,
        recent_records: Vec<RpcRecord>,
        health: HealthSnapshot,
    },
    ClientDeadlineBreach {
        caller: CallerKind,
        operation: String,
        method: String,
        trace_id: String,
        budget_ms: u64,
        elapsed_ms: u64,
        error: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IncidentReport {
    pub ts_ms: u64,
    pub fingerprint: String,
    pub summary: String,
    pub payload: IncidentPayload,
}
