use crate::daemon::server::DaemonState;
use crate::session_host::transport::{
    hosted_endpoint_for, transport_for_kind, EndpointRef, TransportKind,
};
use crate::util::now_secs;
use anyhow::Result;
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

#[path = "delivery/doorbell.rs"]
mod doorbell;
#[path = "delivery/prompt.rs"]
mod prompt;

pub(crate) use doorbell::ring_doorbells;
use prompt::inject_planned_messages;
pub(crate) use prompt::render_inbox_rows;

/// Don't re-inject into the same session within this window (seconds).
/// Coalesces rapid doorbells / double parks; keep short so directed chat stays snappy.
const MESSAGE_INJECT_DEBOUNCE_SECS: u64 = 2;

fn last_message_injection(state: &DaemonState, pubkey: &str) -> Option<u64> {
    state.last_message_injection(pubkey)
}

fn record_message_injection(state: &DaemonState, pubkey: &str) {
    state.record_message_injection(pubkey, now_secs());
}

fn prune_debounce(state: &DaemonState, active_pubkeys: &HashSet<String>, scan_started_at: u64) {
    state.prune_message_injection_debounce(
        active_pubkeys,
        now_secs(),
        scan_started_at,
        MESSAGE_INJECT_DEBOUNCE_SECS,
    );
}

/// Maximum time `deliver_spawn_prompt` waits for a human-held PTY floor to
/// clear before giving up so the `spawn` RPC cannot hang indefinitely.
const SPAWN_PROMPT_DEFER_DEADLINE: Duration = Duration::from_secs(10);

/// Deliver a fresh session's opening prompt over whichever transport hosts it:
/// ACP via a JSON-RPC `deliver` (submit=true → a fresh turn), PTY via the
/// bracketed-paste spawn inject. The ACP child lives in the daemon registry, so
/// this MUST run in the daemon (the caller that spawned it). Failures are logged,
/// not propagated: the session is already live and can still receive mentions via
/// the doorbell path. RPC completion is still projected into the same durable
/// lifecycle and native-outcome ledger as an inbox delivery.
pub(crate) async fn deliver_spawn_prompt(
    state: &Arc<DaemonState>,
    pubkey: &str,
    endpoint: &EndpointRef,
    text: &str,
) {
    let transport = transport_for_kind(endpoint.kind, state.rpc_registry());
    tokio::time::sleep(transport.opening_delivery_delay()).await;
    let deadline = tokio::time::Instant::now() + SPAWN_PROMPT_DEFER_DEADLINE;
    let completion = loop {
        match transport.deliver(endpoint, text, true).await {
            Ok(crate::session_host::transport::DeliveryOutcome::Delivered(completion)) => {
                break completion;
            }
            Ok(crate::session_host::transport::DeliveryOutcome::Deferred { retry_after }) => {
                let now = tokio::time::Instant::now();
                if !transport.is_live(endpoint) || now >= deadline {
                    tracing::warn!(
                        endpoint = %endpoint.endpoint_id,
                        transport = endpoint.kind.as_str(),
                        "spawn prompt remained deferred past deadline; leaving session open"
                    );
                    return;
                }
                tokio::time::sleep(retry_after.min(deadline - now)).await;
            }
            Err(error) => {
                tracing::warn!(
                    endpoint = %endpoint.endpoint_id,
                    transport = endpoint.kind.as_str(),
                    error = %format!("{error:#}"),
                    "failed to deliver spawn prompt"
                );
                return;
            }
        }
    };
    let rec = match state.with_store(|store| store.get_session(pubkey)) {
        Ok(Some(rec)) => rec,
        Ok(None) => {
            tracing::error!(pubkey, "spawn prompt has no registered session");
            return;
        }
        Err(error) => {
            tracing::error!(pubkey, %error, "spawn prompt session lookup failed");
            return;
        }
    };
    if let Err(error) = prompt::track_spawn_prompt(state, &rec, completion).await {
        tracing::error!(pubkey, %error, "failed to track spawn prompt");
    }
}

fn delivery_scan_fact(
    state: &DaemonState,
    rec: &crate::state::Session,
    pending_event_ids: Vec<String>,
    endpoint_id: Option<String>,
    endpoint_live: bool,
) -> crate::reconcile::DeliveryScanFact {
    crate::reconcile::DeliveryScanFact {
        pubkey: rec.pubkey.clone(),
        pending_event_ids,
        endpoint_id,
        endpoint_live,
        last_injected_at: last_message_injection(state, &rec.pubkey),
        debounce_secs: MESSAGE_INJECT_DEBOUNCE_SECS,
        at: now_secs(),
    }
}
