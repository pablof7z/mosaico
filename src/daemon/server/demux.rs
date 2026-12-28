//! Relay-to-product dispatch from the complete decoded NIP-29 view.
//!
//! Subscription notifications are wake-only. Every wake rereads the complete
//! current level; the Nostr runtime remains the sole owner of raw relay truth. Durable
//! arrival, inbox, and event-claim rows make local effects replay-safe.

use super::*;
use std::collections::{BTreeSet, HashSet};

mod arrival;
pub(in crate::daemon::server) mod attachments;
mod chat_ops;
mod claim_outcome;
mod claim_retries;
mod offline_mention;
mod route_reaction;
mod tail_projection;

pub(in crate::daemon::server) fn dispatch_offline_mentions(
    state: &Arc<DaemonState>,
    event_id: &str,
    chat: &crate::domain::ChatMessage,
    owned_targets: &[String],
) -> bool {
    offline_mention::dispatch_all(state, event_id, chat, owned_targets)
}

pub(in crate::daemon::server) use claim_outcome::{
    finish_claim, retry_scheduled, run_owned, ClaimOutcome,
};

/// The one serial demux: view wakes replay the current level, and the durable
/// claim-retry timer re-runs only due claims. Both run on this task, never
/// concurrently. Spawning a demux (startup, config reload) aborts the previous
/// one, whose view the reload replaced, so exactly one retry driver runs.
pub(super) fn spawn_demux(state: Arc<DaemonState>) {
    let mut changes = state.nip29_view().subscribe_changes();
    let task_state = state.clone();
    let task = tokio::spawn(async move {
        let state = task_state;
        let mut retries = claim_retries::Driver::new();
        let mut observed = HashSet::new();
        apply_current_since(&state, &mut observed).await;
        loop {
            let due = retries.wait(&state);
            tokio::select! {
                changed = changes.changed() => {
                    if changed.is_err() {
                        return;
                    }
                    apply_current_since(&state, &mut observed).await;
                    retries.view_changed();
                }
                () = state.dedup.claim_retry_scheduled.notified() => {}
                () = claim_retries::sleep_until(due) => retries.redispatch_due(&state),
            }
        }
    });
    let previous = state
        .dedup
        .demux_task
        .lock()
        .unwrap()
        .replace(task.abort_handle());
    if let Some(previous) = previous {
        previous.abort();
    }
}

#[cfg(test)]
async fn apply_current(state: &Arc<DaemonState>) {
    apply_current_since(state, &mut HashSet::new()).await;
}

/// Dispatch each event once per continuous presence in the complete level. The
/// in-memory set tracks exactly the previous level, so its size is bounded by
/// the relay projection. The first populated level after startup is dispatched
/// even when the demux initially observed an empty view, preserving recovery
/// after a crash between recording an arrival and completing its local effects.
/// If an event leaves and later returns, it is dispatched once to permit a fresh
/// claim cycle; its durable arrival row still prevents first-arrival effects.
async fn apply_current_since(state: &Arc<DaemonState>, observed: &mut HashSet<String>) {
    let previous = std::mem::take(observed);
    let view = state.nip29_view().current();
    let hosted = locally_hosted_pubkeys(state);
    let mut current_statuses = BTreeSet::new();

    for event in view.content() {
        apply_current_status(state, event, &hosted, &mut current_statuses);
        let event_id = event.id.to_hex();
        if !is_new_to_level(&previous, observed, &event_id) {
            continue;
        }
        let first_arrival = arrival::record_before_dispatch(state, &event_id).await;
        dispatch_inbound(state, event, &hosted, first_arrival);
    }

    apply_status_departures(state, &current_statuses);
}

fn is_new_to_level(
    previous: &HashSet<String>,
    current: &mut HashSet<String>,
    event_id: &str,
) -> bool {
    current.insert(event_id.to_owned()) && !previous.contains(event_id)
}

fn apply_current_status(
    state: &Arc<DaemonState>,
    event: &Event,
    hosted: &[String],
    current: &mut BTreeSet<(String, String)>,
) {
    let Some(DomainEvent::Status(status)) = state.provider().decode(event) else {
        return;
    };
    for channel in &status.channels {
        current.insert((status.agent.pubkey.clone(), channel.clone()));
        tail_projection::derive_and_emit_status_tail_event(
            state,
            &status,
            channel,
            hosted,
            now_secs(),
        );
    }
}

fn locally_hosted_pubkeys(state: &Arc<DaemonState>) -> Vec<String> {
    let mut hosted = state.hosted_pubkeys();
    hosted.extend(crate::identity::list_local_pubkeys(
        &crate::config::mosaico_home(),
    ));
    hosted.extend(state.with_store(|store| store.list_local_session_pubkeys().unwrap_or_default()));
    hosted.sort_unstable();
    hosted.dedup();
    hosted
}

fn apply_status_departures(state: &Arc<DaemonState>, current: &BTreeSet<(String, String)>) {
    let departed = state
        .dedup
        .peer_sessions
        .lock()
        .unwrap()
        .keys()
        .filter(|key| !current.contains(*key))
        .cloned()
        .collect::<Vec<_>>();
    let now = now_secs();
    for key in departed {
        let tracked = state.dedup.peer_sessions.lock().unwrap().remove(&key);
        state.dedup.last_status.lock().unwrap().remove(&key);
        let Some(tracked) = tracked else {
            continue;
        };
        state.emit_tail(TailEvent::Leave {
            ts: now,
            channel: tracked.channel,
            agent: tracked.slug,
            host: tracked.host,
            session: key.0,
            online_s: now.saturating_sub(tracked.first_seen),
        });
    }
}

/// Decode synchronously, then move attachment network I/O off the relay's
/// global demux loop. Only directed mentions targeting a locally hosted pubkey
/// on first arrival wait for their attachment directory before routing; ambient
/// and historical messages route immediately while materializing in the
/// background so broken ambient URLs can never head-of-line block live traffic.
fn dispatch_inbound(
    state: &Arc<DaemonState>,
    event: &Event,
    hosted: &[String],
    first_arrival: bool,
) {
    tracing::debug!(
        kind = event.kind.as_u16(),
        id = %&event.id.to_hex()[..8],
        from = %crate::util::pubkey_short(&event.pubkey.to_hex()),
        "incoming event"
    );
    let decoded = state.provider().decode_product_event(event);
    let now = now_secs();
    if let Some(attachments) = attachments::attachments_for(&decoded) {
        let attachments = attachments.to_vec();
        let event_id = event.id.to_hex();
        let is_directed_local = first_arrival
            && matches!(
                decoded.tail.as_ref(),
                Some(DomainEvent::ChatMessage(chat))
                    if chat.mentioned_pubkeys.iter().any(|pk| {
                        hosted.binary_search(pk).is_ok() || pk == &state.backend_pubkey()
                    })
            );
        if is_directed_local {
            let state = state.clone();
            let event = event.clone();
            tokio::spawn(async move {
                attachments::materialize(&state, &event_id, &attachments, true).await;
                finish_incoming(&state, &event, decoded, now, first_arrival);
            });
        } else {
            let bg_state = state.clone();
            finish_incoming(state, event, decoded, now, first_arrival);
            tokio::spawn(async move {
                attachments::materialize(&bg_state, &event_id, &attachments, false).await;
            });
        }
    } else {
        finish_incoming(state, event, decoded, now, first_arrival);
    }
}

fn finish_incoming(
    state: &Arc<DaemonState>,
    event: &Event,
    decoded: crate::fabric_provider::ProductDecode,
    now: u64,
    first_arrival: bool,
) {
    if let Some(de) = decoded.tail {
        if first_arrival {
            let kind = event.kind.as_u16();
            if kind == 30315 {
                tracing::debug!(kind, id = %&event.id.to_hex()[..8], "incoming");
            } else {
                tracing::info!(kind, id = %&event.id.to_hex()[..8], "incoming");
            }
            tail_projection::derive_and_emit_tail_events(state, &de, now);
        }
        if event.kind.as_u16() == crate::fabric::nip29::wire::KIND_CHAT {
            if let DomainEvent::ChatMessage(ref chat) = de {
                match super::direct_mentions::route(
                    state,
                    super::direct_mentions::DirectMention {
                        event_id: &event.id.to_hex(),
                        from_pubkey: &event.pubkey.to_hex(),
                        channel_h: &chat.channel,
                        body: chat.body(),
                        created_at: event.created_at.as_secs(),
                        target_pubkeys: &chat.mentioned_pubkeys,
                        attachments: &chat.attachments,
                    },
                ) {
                    Ok(report) if report.newly_parked && !report.owned_targets.is_empty() => {
                        let st = state.clone();
                        let ev = event.clone();
                        tokio::spawn(async move {
                            route_reaction::publish_eye_reaction(&st, &ev).await;
                        });
                    }
                    Ok(_) => {}
                    Err(error) => tracing::error!(
                        event_id = %event.id,
                        %error,
                        "direct mention routing failed; Nostr runtime event remains current"
                    ),
                }
            }
        }
    }
    chat_ops::dispatch(state, event);
}

#[cfg(test)]
mod replay_tests {
    use super::*;

    #[test]
    fn unchanged_views_skip_dispatch_and_reintroduced_events_start_a_new_cycle() {
        let store = Store::open_memory().unwrap();
        let mut previous = HashSet::new();
        previous.insert("event".to_string());

        let mut current = HashSet::new();
        assert!(
            !is_new_to_level(&previous, &mut current, "event"),
            "an unchanged view skips SQLite"
        );

        let (_, first_arrival) = store.claim_event_arrival("event").unwrap();
        assert!(first_arrival);
        previous.clear();
        current.clear();
        assert!(
            is_new_to_level(&previous, &mut current, "event"),
            "the event returned to the view"
        );
        let (_, first_arrival) = store.claim_event_arrival("event").unwrap();
        assert!(
            !first_arrival,
            "the durable tombstone suppresses only first-arrival effects"
        );
    }
}
