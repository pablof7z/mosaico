//! Durable managed-runtime lifecycle coordinator.

use super::*;
use crate::state::{PresentationState, RuntimeState, Session, StopReason};

mod eviction;
mod presentation;
mod pty_watch;
mod sleep;
mod standing;
#[cfg(test)]
#[path = "managed_lifecycle/tests.rs"]
mod tests;
pub(super) use presentation::ensure_rpc_headless;
pub(super) use pty_watch::{watch_pty, PtyWatchRegistry};
pub(super) use standing::{admission_is_current, commit_confirmed_admission};

pub(super) async fn reconcile_stopping(state: &Arc<DaemonState>) {
    eviction::reconcile_stopping(state).await;
}

pub(in crate::daemon::server) fn kick_sleep_passivation(state: Arc<DaemonState>) {
    tokio::spawn(async move {
        sleep::passivate_armed_sessions(&state).await;
    });
}

const RECONCILE_INTERVAL: Duration = Duration::from_secs(5);

pub(super) fn spawn(state: Arc<DaemonState>) {
    // Relay publication can block for its whole send timeout, so durable
    // retirements retry on their own cadence, never stalling lifecycle work.
    let retirements = state.clone();
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(RECONCILE_INTERVAL);
        // A slow attempt must delay the next tick, never trigger a burst.
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tick.tick().await;
            super::profile_retirement::retry_due(&retirements).await;
        }
    });
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(RECONCILE_INTERVAL);
        // Slow standing repairs must delay the next tick, never trigger a burst.
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut repair_backoff = standing::RepairBackoff::default();
        replay_supervisor_exits(&state).await;
        loop {
            tick.tick().await;
            standing::reconcile_running(&state, &mut repair_backoff).await;
            eviction::reconcile_stopping(&state).await;
            sleep::passivate_armed_sessions(&state).await;
            eviction::evict_due_idle_sessions(&state).await;
            sleep::wake_due_sleeping_sessions(&state).await;
        }
    });
}

pub(super) async fn replay_supervisor_exits(state: &Arc<DaemonState>) {
    for report in crate::pty::read_exit_reports() {
        let session = match session_for_exit_report(state, &report) {
            Ok(None) if now_secs().saturating_sub(report.recorded_at) < 300 => continue,
            Ok(None) => {
                crate::pty::remove_exit_report(&report);
                let _ =
                    crate::pty::remove_metadata_if_instance(&report.pty_id, &report.instance_token);
                continue;
            }
            Err(error) => {
                tracing::warn!(pty_id = %report.pty_id, %error, "exit report lookup failed");
                continue;
            }
            Ok(Some(session)) => session,
        };
        match supervisor_exited_session(
            state,
            &session,
            report.child_success,
            report.presentation,
            report.recorded_at,
        )
        .await
        {
            Ok(_) => {
                crate::pty::remove_exit_report(&report);
                let _ =
                    crate::pty::remove_metadata_if_instance(&report.pty_id, &report.instance_token);
            }
            Err(error) => tracing::warn!(
                pty_id = %report.pty_id,
                %error,
                "persisted supervisor exit remains pending"
            ),
        }
    }
}

async fn supervisor_exited_session(
    state: &Arc<DaemonState>,
    session: &Session,
    child_success: Option<bool>,
    presentation: crate::pty::PresentationSnapshot,
    exited_at: u64,
) -> Result<bool> {
    if session.runtime_state == RuntimeState::Stopping
        && matches!(
            session.stop_reason,
            Some(StopReason::IdleEvicted | StopReason::SelfSleep)
        )
    {
        let stop_reason = session.stop_reason.unwrap_or(StopReason::IdleEvicted);
        cancel_session(state, &session.pubkey, session.runtime_generation);
        let stopped = state.with_store(|store| {
            store.finalize_runtime_stopped_if_epoch(
                &session.pubkey,
                session.runtime_generation,
                session.lifecycle_epoch,
                stop_reason,
                exited_at,
            )
        })?;
        state.with_store(|store| {
            store.clear_runtime_locator_if_generation(
                &session.pubkey,
                crate::state::LOCATOR_PTY,
                session.runtime_generation,
            )
        })?;
        if let Some(stopped) = stopped {
            super::presence::close_generation(
                state,
                &stopped.pubkey,
                stopped.runtime_generation,
                exited_at,
                "supervisor_stopped",
            )
            .await;
            emit_stopped(state, &stopped, exited_at);
            return Ok(true);
        }
        return Ok(false);
    }
    if session.runtime_state == RuntimeState::Stopped {
        state.with_store(|store| {
            store.clear_runtime_locator_if_generation(
                &session.pubkey,
                crate::state::LOCATOR_PTY,
                session.runtime_generation,
            )
        })?;
        return Ok(false);
    }
    let reason = match (child_success, presentation.attached_clients > 0) {
        (Some(true), true) => StopReason::AttachedCleanExit,
        (Some(false), _) | (None, _) => StopReason::Crash,
        (Some(true), false) => StopReason::HeadlessExit,
    };
    let stopped = stop_generation(state, session, reason, exited_at).await?;
    state.with_store(|store| {
        store.clear_runtime_locator_if_generation(
            &session.pubkey,
            crate::state::LOCATOR_PTY,
            session.runtime_generation,
        )
    })?;
    Ok(stopped)
}

pub(super) async fn stop_generation(
    state: &Arc<DaemonState>,
    session: &Session,
    reason: StopReason,
    stopped_at: u64,
) -> Result<bool> {
    stop_generation_locked(state, session, reason, stopped_at).await
}

async fn stop_generation_locked(
    state: &Arc<DaemonState>,
    session: &Session,
    reason: StopReason,
    stopped_at: u64,
) -> Result<bool> {
    cancel_session(state, &session.pubkey, session.runtime_generation);
    let changed = state.with_store(|store| {
        store.mark_runtime_stopped_if_generation(
            &session.pubkey,
            session.runtime_generation,
            reason,
            stopped_at,
        )
    })?;
    if !changed {
        return Ok(false);
    }
    let stopped = state
        .with_store(|store| store.get_session(&session.pubkey))?
        .context("stopped session disappeared")?;
    super::presence::close_generation(
        state,
        &stopped.pubkey,
        stopped.runtime_generation,
        stopped_at,
        "lifecycle_stopped",
    )
    .await;
    state
        .runtime
        .evict_session(&stopped.pubkey, stopped.runtime_generation);
    emit_stopped(state, &stopped, stopped_at);
    Ok(true)
}

fn session_for_pty(state: &Arc<DaemonState>, pty_id: &str) -> Result<Option<Session>> {
    state.with_store(|store| store.session_for_runtime_locator(crate::state::LOCATOR_PTY, pty_id))
}

fn session_for_exit_report(
    state: &Arc<DaemonState>,
    report: &crate::pty::SupervisorExitReport,
) -> Result<Option<Session>> {
    let Some(metadata) = crate::pty::read_metadata(&report.pty_id) else {
        tracing::warn!(
            pty_id = %report.pty_id,
            "ignoring PTY exit report without durable supervisor identity"
        );
        return Ok(None);
    };
    if metadata.instance_token != report.instance_token
        || metadata.supervisor_pid != report.supervisor_pid
    {
        tracing::warn!(
            pty_id = %report.pty_id,
            "ignoring PTY exit report from a different supervisor instance"
        );
        return Ok(None);
    }
    let Some(session) = session_for_pty(state, &report.pty_id)? else {
        return Ok(None);
    };
    if session.child_pid != i32::try_from(report.supervisor_pid).ok() {
        tracing::warn!(
            pty_id = %report.pty_id,
            report_supervisor_pid = report.supervisor_pid,
            session_supervisor_pid = ?session.child_pid,
            "ignoring PTY exit report from a different supervisor process"
        );
        return Ok(None);
    }
    Ok(Some(session))
}

fn emit_stopped(state: &Arc<DaemonState>, session: &Session, at: u64) {
    let routes = state
        .with_store(|store| store.list_session_routes(&session.pubkey))
        .unwrap_or_default();
    for (channel, _) in routes {
        state.emit_tail(TailEvent::Sess {
            ts: at,
            channel,
            agent: session.agent_slug.clone(),
            session: session.pubkey.clone(),
            state: "end".into(),
            rel_cwd: String::new(),
        });
    }
}
