//! Background inbox scan and reconciler-effect application.

use super::*;

/// Scan live sessions for unread inbox rows and schedule transport-aware
/// delivery without blocking the caller that observed the message.
pub fn ring_doorbells(state: Arc<DaemonState>) {
    tokio::spawn(async move {
        if let Err(e) = ring_doorbells_inner(&state).await {
            tracing::error!(error = %format!("{e:#}"), "ring_doorbells: doorbell scan failed");
        }
    });
}

async fn ring_doorbells_inner(state: &Arc<DaemonState>) -> Result<()> {
    let scan_started_at = now_secs();
    let Some(sessions) = state.with_store(|s| match s.list_running_sessions() {
        Ok(v) => Some(v),
        Err(e) => {
            tracing::error!(error = %e, "ring_doorbells: list_running_sessions failed — skipping doorbell scan this tick");
            None
        }
    }) else {
        return Ok(());
    };
    let active_pubkeys: HashSet<String> = sessions.iter().map(|rec| rec.pubkey.clone()).collect();
    prune_debounce(state, &active_pubkeys, scan_started_at);

    for rec in sessions {
        // A native extension is the ingress authority while its renewable
        // delivery lease is live. A crashed extension expires shortly, then a
        // managed PTY fallback may claim newly pending rows.
        if crate::daemon::server::session_delivery::extension_delivery_live(state, &rec) {
            continue;
        }
        // A working PTY session picks up mentions through its turn hooks.
        // The doorbell can wake it once turn_end projects it back to idle.
        if rec.is_working() && rec.admitted_transport == TransportKind::Pty.as_str() {
            continue;
        }
        let pubkey = rec.pubkey.clone();
        let pending = match state.with_store(|s| s.peek_pending_for_pubkey(&pubkey)) {
            Ok(pending) => pending,
            Err(e) => {
                tracing::error!(%pubkey, error = %e, "ring_doorbells: peek_pending_for_pubkey failed");
                state.emit_delivery_failure(
                    "",
                    &rec.agent_slug,
                    &pubkey,
                    format!("failed to read pending inbox for doorbell scan: {e:#}"),
                );
                continue;
            }
        };
        if pending.is_empty() {
            continue;
        }
        let mut pending_channels = pending
            .iter()
            .map(|row| row.channel_h.clone())
            .collect::<Vec<_>>();
        pending_channels.sort();
        pending_channels.dedup();

        let hosted = match state.with_store(|s| hosted_endpoint_for(s, &rec, state.rpc_registry()))
        {
            Ok(hosted) => hosted,
            Err(e) => {
                tracing::error!(%pubkey, error = %e, "ring_doorbells: locator lookup failed — cannot resolve endpoint this tick");
                for channel in &pending_channels {
                    state.emit_delivery_failure(
                        channel,
                        &rec.agent_slug,
                        &pubkey,
                        format!("failed to resolve delivery endpoint: {e:#}"),
                    );
                }
                continue;
            }
        };
        let (endpoint_id, endpoint_live) = match &hosted {
            crate::session_host::transport::HostedEndpoint::Resolved {
                transport,
                endpoint,
            } => (
                Some(endpoint.endpoint_id.clone()),
                transport.is_live(endpoint),
            ),
            crate::session_host::transport::HostedEndpoint::Unhosted
            | crate::session_host::transport::HostedEndpoint::Unavailable { .. } => (None, false),
        };
        let fact = delivery_scan_fact(
            state,
            &rec,
            pending.into_iter().map(|row| row.event_id).collect(),
            endpoint_id,
            endpoint_live,
        );
        let decision = crate::reconcile::delivery::decide(&fact);
        let effects = crate::reconcile::delivery::effects(decision.as_ref());
        if let crate::session_host::transport::HostedEndpoint::Resolved { transport, .. } = hosted {
            apply_delivery_effects(state, &rec, &transport, effects).await;
        }
    }
    Ok(())
}

async fn apply_delivery_effects(
    state: &Arc<DaemonState>,
    rec: &crate::state::Session,
    transport: &crate::session_host::transport::TransportImpl,
    effects: Vec<crate::reconcile::DeliveryEffect>,
) {
    for effect in effects {
        match effect {
            crate::reconcile::DeliveryEffect::Inject {
                pubkey,
                endpoint_id,
                event_ids,
            } => {
                let result =
                    inject_planned_messages(state, rec, transport, &endpoint_id, &event_ids).await;
                match result {
                    Ok(prompt::InjectPlanOutcome::Injected) => {
                        record_message_injection(state, &pubkey);
                        if std::env::var("MOSAICO_DEBUG").is_ok() {
                            eprintln!(
                                "[{}] pending messages delivered to endpoint {endpoint_id} for {pubkey}",
                                transport.kind().as_str()
                            );
                        }
                    }
                    Ok(prompt::InjectPlanOutcome::NoPending) => {}
                    Ok(prompt::InjectPlanOutcome::Deferred(retry_after)) => {
                        schedule_delivery_retry(
                            state.clone(),
                            pubkey,
                            retry_after.as_secs().max(1),
                        );
                    }
                    Err(e) => {
                        let channels = state
                            .with_store(|store| store.peek_pending_for_pubkey(&pubkey))
                            .unwrap_or_default()
                            .into_iter()
                            .map(|row| row.channel_h)
                            .collect::<std::collections::BTreeSet<_>>();
                        for channel in channels {
                            state.emit_delivery_failure(
                                &channel,
                                &rec.agent_slug,
                                &pubkey,
                                format!(
                                    "pending message delivery failed for {} endpoint {endpoint_id}: {e:#}",
                                    transport.kind().as_str()
                                ),
                            );
                        }
                    }
                }
            }
            crate::reconcile::DeliveryEffect::RetryAfter { pubkey, delay_secs } => {
                schedule_delivery_retry(state.clone(), pubkey, delay_secs)
            }
            crate::reconcile::DeliveryEffect::ClearDeadEndpoint { pubkey } => {
                let _ = state.with_store(|s| {
                    s.clear_runtime_locator_if_generation(
                        &pubkey,
                        transport.kind().locator_kind(),
                        rec.runtime_generation,
                    )
                });
            }
        }
    }
}

fn schedule_delivery_retry(state: Arc<DaemonState>, pubkey: String, delay_secs: u64) {
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(delay_secs.max(1))).await;
        if std::env::var("MOSAICO_DEBUG").is_ok() {
            eprintln!("[transport] retrying deferred delivery for {pubkey}");
        }
        ring_doorbells(state);
    });
}
