//! Voluntary turn-end passivation and durable headless wake-up timers.

use super::*;
use crate::session_host::transport::HostedEndpoint;

pub(super) async fn passivate_armed_sessions(state: &Arc<DaemonState>) {
    let candidates = state
        .with_store(|store| store.list_due_sleep_sessions())
        .unwrap_or_default();
    for candidate in candidates {
        if let Err(error) = passivate_one(state, candidate).await {
            tracing::warn!(%error, "voluntary session sleep passivation failed safely");
        }
    }
}

async fn passivate_one(state: &Arc<DaemonState>, candidate: Session) -> Result<()> {
    let Some(stopping) = state.with_store(|store| {
        store.reserve_sleep_stop(
            &candidate.pubkey,
            candidate.runtime_generation,
            candidate.lifecycle_epoch,
            now_secs(),
        )
    })?
    else {
        return Ok(());
    };
    finish_sleep_stop(state, stopping).await
}

pub(super) async fn finish_sleep_stop(state: &Arc<DaemonState>, stopping: Session) -> Result<()> {
    super::super::session_termination::terminate_explicit(state, &stopping).await?;
    let stopped_at = now_secs();
    cancel_session(state, &stopping.pubkey, stopping.runtime_generation);
    let stopped = state.with_store(|store| {
        store.finalize_runtime_stopped_if_epoch(
            &stopping.pubkey,
            stopping.runtime_generation,
            stopping.lifecycle_epoch,
            StopReason::SelfSleep,
            stopped_at,
        )
    })?;
    if let Some(stopped) = stopped {
        super::super::presence::close_generation(
            state,
            &stopped.pubkey,
            stopped.runtime_generation,
            stopped_at,
            "self_sleep_stopped",
        )
        .await;
        super::emit_stopped(state, &stopped, stopped_at);
    }
    Ok(())
}

pub(super) async fn wake_due_sleeping_sessions(state: &Arc<DaemonState>) {
    let due = state
        .with_store(|store| store.list_due_session_wakeups(now_secs()))
        .unwrap_or_default();
    for (wakeup, session) in due {
        if let Err(error) = wake_one(state, wakeup, session).await {
            tracing::warn!(%error, "scheduled session wake-up failed; will retry on next tick");
        }
    }
}

async fn wake_one(
    state: &Arc<DaemonState>,
    wakeup: crate::state::SessionWakeup,
    session: Session,
) -> Result<()> {
    let locator = state.with_store(|store| {
        store.native_resume_locator(&session.pubkey, &session.observed_harness)
    })?;
    let Some(locator) = locator else {
        tracing::warn!(
            pubkey = %session.pubkey,
            "clearing wake-up timer for session without a native resume locator"
        );
        let _ = state.with_store(|store| {
            store.clear_session_wakeup(&wakeup.pubkey, wakeup.armed_generation)
        });
        return Ok(());
    };

    crate::daemon::server::session_ops::resume_agent(
        state,
        &session,
        &locator.locator_value,
        crate::daemon::server::session_ops::ResumeRequest::without_args(
            crate::daemon::server::session_ops::LaunchIntent::Managed,
        ),
    )
    .await?;

    let refreshed = state
        .with_store(|store| store.get_session(&session.pubkey))?
        .context("resumed session disappeared before wake-up prompt delivery")?;
    let endpoint = state.with_store(|store| {
        crate::session_host::transport::hosted_endpoint_for(store, &refreshed, state.rpc_registry())
    })?;
    let HostedEndpoint::Resolved { endpoint, .. } = endpoint else {
        anyhow::bail!(
            "resumed session {} has no resolved endpoint for wake-up prompt",
            session.pubkey
        );
    };

    let prompt = format_wakeup_prompt(&wakeup.message);
    crate::daemon::server::session_ops::deliver_spawn_prompt(
        state,
        &session.pubkey,
        &endpoint,
        &prompt,
    )
    .await;
    Ok(())
}

pub(super) fn format_wakeup_prompt(message: &str) -> String {
    let trimmed = message.trim();
    if trimmed.is_empty() {
        "<mosaico-wakeup>Scheduled wake-up timer fired. Resume your work or check on your pending task.</mosaico-wakeup>".to_string()
    } else {
        format!("<mosaico-wakeup>Scheduled wake-up timer fired: {trimmed}</mosaico-wakeup>")
    }
}
