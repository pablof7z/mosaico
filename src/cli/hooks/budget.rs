//! Unified async hook-path RPC transport with shared deadline budget,
//! correlation ID, and cooldown-gated client incident emission.

use crate::daemon::client::Client;
use crate::daemon::incidents::try_write_incident_with_cooldown;
use crate::daemon::protocol::{CallContext, CallerKind};
use crate::daemon::telemetry_types::{IncidentPayload, IncidentReport};
use anyhow::Result;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Default harness hook timeout (5s) minus 500ms safety margin so the hook
/// can emit a degraded notice and client incident before the harness kills it.
const DEFAULT_HOOK_BUDGET: Duration = Duration::from_millis(4_500);
const CLIENT_INCIDENT_COOLDOWN: Duration = Duration::from_secs(600);

/// Single deadline and correlation budget shared across all daemon RPCs inside
/// one hook invocation (`session_start`, `turn_start`, `turn_check`, `turn_end`,
/// `session_end`, `cross_project_path_classify`).
pub(crate) struct HookBudget {
    operation: String,
    trace_id: String,
    started_at: Instant,
    budget: Duration,
}

impl HookBudget {
    pub(crate) fn new(host: &str, hook_type: &str) -> Self {
        let now_ms = now_millis();
        let pid = std::process::id();
        Self {
            operation: format!("{host}/{hook_type}"),
            trace_id: format!("hook-{now_ms}-{pid}"),
            started_at: Instant::now(),
            budget: DEFAULT_HOOK_BUDGET,
        }
    }

    pub(crate) fn remaining(&self) -> Duration {
        self.budget.saturating_sub(self.started_at.elapsed())
    }

    fn call_context(&self) -> CallContext {
        CallContext {
            caller: CallerKind::Hook,
            trace_id: Some(self.trace_id.clone()),
            deadline_ms: Some(self.remaining().as_millis() as u64),
        }
    }

    /// Execute a hook RPC against an already-running daemon under this budget.
    /// Returns `Ok(Null)` when the daemon is inhibited (`mosaico daemon stop`).
    pub(crate) async fn call(
        &self,
        method: &str,
        params: serde_json::Value,
    ) -> Result<serde_json::Value> {
        self.call_with_items(method, params, |_| {}).await
    }

    /// Execute a streaming-progress hook RPC (`session_start`) under this budget.
    pub(crate) async fn call_with_items<F>(
        &self,
        method: &str,
        params: serde_json::Value,
        on_item: F,
    ) -> Result<serde_json::Value>
    where
        F: FnMut(serde_json::Value),
    {
        if crate::daemon::is_inhibited() {
            return Ok(serde_json::Value::Null);
        }
        let remaining = self.remaining();
        if remaining.is_zero() {
            let err = anyhow::anyhow!("hook budget exhausted before {method}");
            self.record_breach(method, &err);
            return Err(err);
        }

        let ctx = self.call_context();
        let outcome = tokio::time::timeout(remaining, async {
            let mut client = Client::connect_running_as(CallerKind::Hook).await?;
            client
                .call_with_items_and_context(method, params, ctx, on_item)
                .await
        })
        .await;

        match outcome {
            Ok(Ok(value)) => Ok(value),
            // An application-level rejection is not a deadline breach. The
            // daemon records the RPC error; this client incident is reserved
            // for an exhausted hook budget or an actual timeout below.
            Ok(Err(err)) => Err(err),
            Err(_) => {
                let err = anyhow::anyhow!(
                    "hook timed out after {}ms waiting for daemon `{method}`",
                    self.started_at.elapsed().as_millis()
                );
                self.record_breach(method, &err);
                Err(err)
            }
        }
    }

    fn record_breach(&self, method: &str, err: &anyhow::Error) {
        let elapsed_ms = self.started_at.elapsed().as_millis() as u64;
        let budget_ms = self.budget.as_millis() as u64;
        let report = IncidentReport {
            ts_ms: now_millis(),
            fingerprint: format!("client:{}:{method}", self.operation),
            summary: format!(
                "Hook {} failed on `{method}` after {elapsed_ms}ms (budget {budget_ms}ms): {err:#}",
                self.operation
            ),
            payload: IncidentPayload::ClientDeadlineBreach {
                caller: CallerKind::Hook,
                operation: self.operation.clone(),
                method: method.to_string(),
                trace_id: self.trace_id.clone(),
                budget_ms,
                elapsed_ms,
                error: format!("{err:#}"),
            },
        };
        let _ = try_write_incident_with_cooldown(
            &crate::daemon::incidents_dir(),
            &report,
            CLIENT_INCIDENT_COOLDOWN,
        );
    }
}

fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}
