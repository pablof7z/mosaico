use super::*;
use crate::domain::{DomainEvent, Profile};
use crate::presence_publisher::{drive, DriveMeta};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

mod params;
mod reconcile_context;
#[cfg(test)]
mod tests;
mod unreachable_pty;

const HEARTBEAT_FLUSH_INTERVAL: Duration = Duration::from_secs(60);

pub(in crate::daemon::server) use params::engine_params_for;

pub(in crate::daemon::server) async fn spawn_session(
    state: &Arc<DaemonState>,
    params: EngineParams,
) -> Result<()> {
    let pubkey = params.identity.pubkey.clone();
    let runtime_generation = params.runtime_generation;
    tracing::info!(
        agent = %params.identity.slug,
        runtime_generation,
        pubkey,
        "registering session in SessionMonitor"
    );

    let now = now_secs();
    let now_inst = Instant::now();
    let signing_keys = params.keys.clone();
    let process_probe_pid = process_probe_pid(state, &pubkey, runtime_generation, params.watch_pid);
    let aref = params.identity.agent_ref();
    let profile = Profile::agent(
        aref.clone(),
        params.identity.slug.clone(),
        params.host.clone(),
        params.owners.clone(),
    )
    .with_workspace(params.workspace.clone());

    {
        let mut sessions = state
            .runtime
            .engines
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if let Some(previous) = sessions.get(&pubkey) {
            if previous.runtime_generation == runtime_generation {
                tracing::debug!(
                    pubkey,
                    runtime_generation,
                    "same runtime generation is already hosted; treating duplicate bootstrap as reassertion"
                );
                return Ok(());
            }
            if previous.runtime_generation > runtime_generation {
                anyhow::bail!("pubkey {pubkey} already has an active runtime");
            }
            let prev_gen = previous.runtime_generation;
            let prev_keys = previous.signing_keys.clone();
            drive_status_close(state, &pubkey, prev_gen, &prev_keys, now);
        }
        sessions.insert(
            pubkey.clone(),
            MonitoredSession {
                runtime_generation,
                signing_keys: signing_keys.clone(),
                watch_pid: process_probe_pid,
                presence_lease_interval: params.presence_lease_interval,
                process_probe_interval: params.process_probe_interval,
                next_lease_at: now_inst + params.presence_lease_interval,
                next_probe_at: now_inst + params.process_probe_interval,
            },
        );
        // Touch & open presence synchronously under the monitor lock so a
        // concurrent `cancel_session` can never outrun `StatusReconciler::open`.
        if let Err(e) = state.store.touch_session(&pubkey, now) {
            tracing::error!(session = %pubkey, error = %e, "touch_session failed — liveness not bumped at startup");
        }
        if let Ok(Some(session)) = state.store.get_session(&pubkey) {
            let ext_live = super::session_delivery::extension_delivery_live(state, &session);
            let view = state.provider().current_view();
            let projection = crate::session_presence::publication_with_extension(
                &state.store,
                &view,
                &session,
                ext_live,
                state.rpc_registry(),
            );
            drive(
                &state.reconcilers.status,
                &state.reconcilers.presence_publisher,
                &signing_keys,
                DriveMeta {
                    trigger: "session_started",
                    confirmed_scope: None,
                },
                |r| {
                    r.open(
                        &pubkey,
                        runtime_generation,
                        crate::reconcile::PresenceSnapshot {
                            host: params.host.clone(),
                            workspace: params.workspace.clone(),
                            slug: aref.slug.clone(),
                            rel_cwd: params.rel_cwd.clone(),
                            dispatch_event: params.dispatch_event.clone(),
                            projection,
                        },
                        now,
                    )
                },
            );
        }
    }

    state
        .runtime
        .hosted
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .insert(
            pubkey.clone(),
            HostedAgent {
                keys: signing_keys.clone(),
            },
        );

    ensure_session_monitor(state);
    state.runtime.monitor_notify.notify_one();

    // One-shot startup network work: sync subscriptions and publish identity card.
    let st = state.clone();
    let provider = state.provider().clone();
    tokio::spawn(async move {
        if let Err(e) = sync_subscriptions(&st).await {
            tracing::warn!(
                error = %e,
                "session subscription setup failed"
            );
        }
        if let Err(e) = provider
            .enqueue(&DomainEvent::Profile(profile), &signing_keys)
            .await
        {
            tracing::error!(
                error = %format!("{e:#}"),
                "spawn_session: profile publish failed"
            );
        }
    });
    Ok(())
}

pub(in crate::daemon::server) fn prune_hosted(state: &Arc<DaemonState>) {
    let live: std::collections::HashSet<String> = state
        .with_store(|s| s.list_running_sessions().unwrap_or_default())
        .into_iter()
        .map(|r| r.pubkey)
        .collect();
    state
        .runtime
        .hosted
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .retain(|pk, _| live.contains(pk));
}

pub(in crate::daemon::server) fn cancel_session(
    state: &Arc<DaemonState>,
    pubkey: &str,
    runtime_generation: u64,
) -> bool {
    let removed = {
        let mut sessions = state
            .runtime
            .engines
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let matches = sessions
            .get(pubkey)
            .is_some_and(|entry| entry.runtime_generation == runtime_generation);
        if !matches {
            return false;
        }
        let entry = sessions.remove(pubkey).expect("checked above");
        let end_now = now_secs();
        drive_status_close(
            state,
            pubkey,
            runtime_generation,
            &entry.signing_keys,
            end_now,
        );
        if let Err(e) = state.store.touch_session(pubkey, end_now) {
            tracing::error!(pubkey = %pubkey, error = %e, "final liveness touch failed");
        }
        true
    };
    if removed {
        prune_hosted(state);
        state.runtime.monitor_notify.notify_one();
    }
    removed
}

fn drive_status_close(
    state: &Arc<DaemonState>,
    pubkey: &str,
    runtime_generation: u64,
    signing_keys: &Keys,
    end_now: u64,
) {
    drive(
        &state.reconcilers.status,
        &state.reconcilers.presence_publisher,
        signing_keys,
        DriveMeta {
            trigger: "session_ended",
            confirmed_scope: None,
        },
        |r| r.close(pubkey, runtime_generation, end_now),
    );
}

fn process_probe_pid(
    state: &Arc<DaemonState>,
    pubkey: &str,
    runtime_generation: u64,
    candidate: Option<i32>,
) -> Option<i32> {
    let pty_owned = state
        .with_store(|store| store.locators_for_pubkey(pubkey))
        .unwrap_or_default()
        .into_iter()
        .any(|locator| {
            locator.locator_kind == crate::state::LOCATOR_PTY
                && locator.runtime_generation == runtime_generation
        });
    (!pty_owned).then_some(candidate).flatten()
}

fn ensure_session_monitor(state: &Arc<DaemonState>) {
    if state
        .runtime
        .monitor_started
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }
    let weak = Arc::downgrade(state);
    let notify = Arc::clone(&state.runtime.monitor_notify);
    tokio::spawn(async move {
        let mut next_heartbeat_flush_at = Instant::now() + HEARTBEAT_FLUSH_INTERVAL;
        loop {
            let Some(st) = weak.upgrade() else {
                break;
            };

            let now_inst = Instant::now();
            if now_inst >= next_heartbeat_flush_at {
                if let Err(e) = st.store.flush_dirty_last_seen() {
                    tracing::error!(error = %e, "periodic dirty last_seen flush failed");
                }
                next_heartbeat_flush_at = now_inst + HEARTBEAT_FLUSH_INTERVAL;
            }
            let mut due_leases: Vec<(String, u64, Keys)> = Vec::new();
            let mut due_probes: Vec<(String, u64, Option<i32>)> = Vec::new();
            let mut next_wakeup = next_heartbeat_flush_at;

            {
                let mut sessions = st
                    .runtime
                    .engines
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner());
                for (pubkey, entry) in sessions.iter_mut() {
                    if now_inst >= entry.next_lease_at {
                        due_leases.push((
                            pubkey.clone(),
                            entry.runtime_generation,
                            entry.signing_keys.clone(),
                        ));
                        entry.next_lease_at = now_inst + entry.presence_lease_interval;
                    }
                    if now_inst >= entry.next_probe_at {
                        due_probes.push((
                            pubkey.clone(),
                            entry.runtime_generation,
                            entry.watch_pid,
                        ));
                        entry.next_probe_at = now_inst + entry.process_probe_interval;
                    }
                    next_wakeup = next_wakeup
                        .min(entry.next_lease_at)
                        .min(entry.next_probe_at);
                }
            }

            if !due_leases.is_empty() {
                let now = now_secs();
                for (pubkey, gen, keys) in due_leases {
                    drive(
                        &st.reconcilers.status,
                        &st.reconcilers.presence_publisher,
                        &keys,
                        DriveMeta {
                            trigger: "presence_lease_renewal",
                            confirmed_scope: None,
                        },
                        |r| r.renew(&pubkey, gen, now),
                    );
                }
            }

            if !due_probes.is_empty() {
                let now = now_secs();
                let mut dead_sessions: Vec<(String, u64)> = Vec::new();
                for (pubkey, gen, watch_pid) in due_probes {
                    if watch_pid.is_some_and(|pid| !crate::liveness::pid_alive(pid)) {
                        dead_sessions.push((pubkey, gen));
                    } else if let Err(e) = st.store.touch_session(&pubkey, now) {
                        tracing::error!(
                            session = %pubkey,
                            error = %e,
                            "process observation could not be recorded"
                        );
                    }
                }
                for (pubkey, gen) in dead_sessions {
                    let removed = {
                        let mut sessions = st
                            .runtime
                            .engines
                            .lock()
                            .unwrap_or_else(|poison| poison.into_inner());
                        if sessions
                            .get(&pubkey)
                            .is_some_and(|entry| entry.runtime_generation == gen)
                        {
                            let entry = sessions.remove(&pubkey).expect("checked above");
                            drive_status_close(&st, &pubkey, gen, &entry.signing_keys, now);
                            let _ = st.store.touch_session(&pubkey, now);
                            true
                        } else {
                            false
                        }
                    };
                    if !removed {
                        continue;
                    }
                    let teardown = match st.store.get_session(&pubkey) {
                        Ok(Some(session))
                            if session.runtime_generation == gen
                                && session.runtime_state == crate::state::RuntimeState::Running =>
                        {
                            super::managed_lifecycle::stop_generation(
                                &st,
                                &session,
                                crate::state::StopReason::Crash,
                                now_secs(),
                            )
                            .await
                        }
                        Ok(_) => Ok(false),
                        Err(error) => Err(error),
                    };
                    if let Err(e) = teardown {
                        tracing::error!(
                            pubkey = %pubkey,
                            runtime_generation = gen,
                            error = %e,
                            "SessionMonitor: dead-pid teardown failed"
                        );
                    }
                    prune_hosted(&st);
                    tracing::info!(
                        pubkey = %pubkey,
                        runtime_generation = gen,
                        "session monitor reaped dead watched pid"
                    );
                }
            }

            drop(st);
            let sleep_until = tokio::time::Instant::from_std(next_wakeup);
            tokio::select! {
                _ = tokio::time::sleep_until(sleep_until) => {}
                _ = notify.notified() => {}
            }
        }
    });
}

/// Revive sessions a previous daemon left behind (skew re-exec / crash),
/// rebuilding from the `sessions` table. Invariant: **a running session is never
/// reaped and left with an orphaned supervisor.** For each ALIVE row we respawn
/// the engine task iff the session is still live ([`session_still_live`]: PID
/// running AND, for PTY sessions, the supervisor socket accepts a connect+write).
/// An exact owned PTY whose control socket is temporarily unavailable is
/// retained with unavailable presentation; a genuinely-gone session is stopped
/// so `who`/presence do not lie after restart. Transient conditions — a cold relay
/// (`ChannelGate::Degraded`) or a spawn hiccup — no longer reap a running session;
/// correctness on a not-yet-ready channel is upheld by the send-time gate.
pub(in crate::daemon::server) async fn reconcile_sessions(
    state: &Arc<DaemonState>,
    snaps: Vec<crate::state::Session>,
) {
    super::managed_lifecycle::replay_supervisor_exits(state).await;
    super::managed_lifecycle::reconcile_stopping(state).await;
    tracing::info!(
        session_count = snaps.len(),
        "reconciling sessions from previous daemon instance"
    );
    for snap in snaps {
        let pubkey = snap.pubkey.clone();
        let runtime_generation = snap.runtime_generation;
        if state
            .with_store(|store| store.is_mcp_actor_pubkey(&pubkey))
            .unwrap_or(false)
        {
            tracing::debug!(pubkey, "retaining daemon-owned MCP actor session");
            continue;
        }
        // Only a genuinely-gone session is reaped. `child_pid` liveness alone is
        // unsafe (PIDs recycle, reviving a ghost), so for PTY sessions a
        // reachable supervisor socket (connect+write) is the authoritative
        // signal (risk #1).
        if !session_still_live(state, &snap) {
            let route_count = state
                .with_store(|store| store.list_session_routes(&pubkey))
                .map(|routes| routes.len())
                .unwrap_or_default();
            tracing::warn!(
                pubkey,
                runtime_generation,
                agent = %snap.agent_slug,
                route_count,
                pid = ?snap.child_pid,
                "session endpoint is gone or unreachable; reconciling exact ownership"
            );
            match unreachable_pty::reconcile(state, &snap) {
                unreachable_pty::Decision::ReviveUnavailable => {}
                unreachable_pty::Decision::RetainUnavailable => {
                    watch_reconciled_session(state, &snap);
                    continue;
                }
                unreachable_pty::Decision::NotPty | unreachable_pty::Decision::Gone => {
                    match super::managed_lifecycle::stop_generation(
                        state,
                        &snap,
                        crate::state::StopReason::Crash,
                        now_secs(),
                    )
                    .await
                    {
                        Ok(true) => {}
                        Ok(false) => tracing::debug!(
                            pubkey,
                            runtime_generation,
                            "reconcile GC ignored stale runtime generation"
                        ),
                        Err(e) => {
                            tracing::error!(pubkey, runtime_generation, error = %e, "reconcile GC: conditional teardown failed; ghost-running row may remain")
                        }
                    }
                    continue;
                }
            }
        }
        let routes = state
            .with_store(|store| store.list_session_routes(&pubkey))
            .unwrap_or_default()
            .into_iter()
            .map(|(channel, _)| channel)
            .collect::<Vec<_>>();
        tracing::info!(
            pubkey,
            runtime_generation,
            agent = %snap.agent_slug,
            route_count = routes.len(),
            pid = ?snap.child_pid,
            "reviving session from previous daemon instance"
        );
        let identity = match state.with_store(|s| s.session_identity(&pubkey)) {
            Ok(Some(identity)) => identity,
            Ok(None) => {
                tracing::warn!(pubkey, "live session disappeared during reconcile");
                continue;
            }
            Err(e) => {
                tracing::warn!(pubkey, error = %e, "session identity reconstruction failed during reconcile; skipping session");
                continue;
            }
        };
        let keys = match state.session_signing_keys(&pubkey) {
            Ok(keys) => keys,
            Err(e) => {
                tracing::warn!(pubkey, error = %e, "session signer reconstruction failed during reconcile; skipping session");
                continue;
            }
        };

        reconcile_context::restore_routes(state, &snap, &routes).await;
        if let Err(e) = sync_subscriptions(state).await {
            tracing::warn!(pubkey, error = %e, "subscription sync failed during reconcile");
        }
        let workspace = match reconcile_context::workspace(state, &snap) {
            Ok(workspace) => workspace,
            Err(error) => {
                tracing::error!(
                    pubkey,
                    %error,
                    "cannot reconcile session with unresolved launch workspace"
                );
                continue;
            }
        };
        let ep = engine_params_for(
            &state.config(),
            identity,
            keys,
            runtime_generation,
            &workspace,
            "",
            None,
            snap.child_pid,
        );
        if let Err(e) = spawn_session(state, ep).await {
            // The supervisor process is still running (we checked above), so do NOT
            // stop the session — that would blink a running agent offline.
            // Leave the row ALIVE with its signer reserved; the next daemon
            // restart's reconcile retries the engine spawn.
            tracing::error!(
                pubkey,
                runtime_generation,
                error = %e,
                "reconcile: failed to respawn session engine for a running session; leaving row running for retry on next restart"
            );
        }
        watch_reconciled_session(state, &snap);
    }
}

fn watch_reconciled_session(state: &Arc<DaemonState>, snap: &crate::state::Session) {
    let locators = state
        .with_store(|store| store.locators_for_pubkey(&snap.pubkey))
        .unwrap_or_default();
    if let Some(pty) = locators.iter().find(|locator| {
        locator.locator_kind == crate::state::LOCATOR_PTY
            && locator.runtime_generation == snap.runtime_generation
    }) {
        super::managed_lifecycle::watch_pty(
            state,
            snap.pubkey.clone(),
            snap.runtime_generation,
            pty.locator_value.clone(),
        );
    } else if let Err(error) = super::managed_lifecycle::ensure_rpc_headless(state, snap) {
        tracing::warn!(
            pubkey = %snap.pubkey,
            %error,
            "reconcile: failed to mark RPC transport session headless"
        );
    }
}

// Single source of truth for pid liveness (defect #17). The `pid > 0` guard
// (defect #3/#389) lives with the definition in `crate::liveness`.
pub(in crate::daemon::server) use crate::liveness::pid_alive;

/// Whether reconcile should treat a session left behind by a previous daemon as
/// still running (and therefore revive it rather than reap it).
///
/// `child_pid` liveness alone is unsafe: PIDs recycle, so a dead hosted endpoint's
/// reused PID could revive a ghost session against an unrelated process. A hosted
/// locator delegates the authoritative check to its transport; native harness
/// sessions with no hosted endpoint fall back to the PID check alone (risk #1).
pub(in crate::daemon::server) fn session_still_live(
    state: &Arc<DaemonState>,
    snap: &crate::state::Session,
) -> bool {
    let pid_ok = snap.child_pid.map(pid_alive).unwrap_or(false);
    match state.with_store(|store| {
        crate::session_host::transport::hosted_endpoint_for(store, snap, state.rpc_registry())
    }) {
        Ok(crate::session_host::transport::HostedEndpoint::Unhosted) => {
            revive_decision(pid_ok, false, None)
        }
        Ok(crate::session_host::transport::HostedEndpoint::Unavailable { kind }) => {
            tracing::warn!(
                pubkey = %snap.pubkey,
                transport = kind.as_str(),
                "admitted hosted endpoint locator is unavailable; refusing PID fallback"
            );
            revive_decision(pid_ok, true, None)
        }
        Ok(crate::session_host::transport::HostedEndpoint::Resolved {
            transport,
            endpoint,
        }) => revive_decision(pid_ok, true, Some(transport.is_live(&endpoint))),
        Err(error) => {
            tracing::error!(
                pubkey = %snap.pubkey,
                admitted_transport = %snap.admitted_transport,
                %error,
                "hosted endpoint lookup failed; refusing PID fallback"
            );
            false
        }
    }
}

/// PID liveness is authoritative only when no hosted transport was admitted.
fn revive_decision(pid_ok: bool, hosted_admitted: bool, endpoint_live: Option<bool>) -> bool {
    match endpoint_live {
        Some(live) => live,
        None if hosted_admitted => false,
        None => pid_ok,
    }
}
