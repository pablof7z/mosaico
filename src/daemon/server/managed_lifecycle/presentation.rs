use super::*;

/// Transition a headless RPC transport session (`acp`, `app-server`, `pi-rpc`)
/// from `Unavailable` to `Headless` so idle eviction is armed without waiting
/// for a polling sweep.
fn apply_rpc_headless(store: &crate::state::Store, session: &Session, at: u64) -> Result<bool> {
    if session.presentation_state == PresentationState::Headless {
        return Ok(false);
    }
    store.apply_session_presentation_edge(
        &session.pubkey,
        session.runtime_generation,
        session.attachment_epoch.saturating_add(1),
        PresentationState::Headless,
        at,
    )
}

pub(in crate::daemon::server) fn ensure_rpc_headless(
    state: &Arc<DaemonState>,
    session: &Session,
) -> Result<bool> {
    let locators = state
        .with_store(|store| store.locators_for_pubkey(&session.pubkey))
        .unwrap_or_default();
    if !has_live_rpc_locator(&locators, session.runtime_generation) {
        return Ok(false);
    }
    state.with_store(|store| apply_rpc_headless(store, session, now_secs()))
}

fn has_live_rpc_locator(locators: &[crate::state::SessionLocator], generation: u64) -> bool {
    locators.iter().any(|locator| {
        matches!(
            locator.locator_kind.as_str(),
            crate::state::LOCATOR_ACP
                | crate::state::LOCATOR_APP_SERVER
                | crate::state::LOCATOR_PI_RPC
        ) && locator.runtime_generation == generation
    })
}

pub(super) fn apply(
    state: &Arc<DaemonState>,
    session: &Session,
    snapshot: crate::pty::PresentationSnapshot,
) -> Result<bool> {
    let presentation = if snapshot.is_headless() {
        PresentationState::Headless
    } else {
        PresentationState::Headed
    };
    state.with_store(|store| match session.runtime_state {
        RuntimeState::Running => store.apply_session_presentation_edge(
            &session.pubkey,
            session.runtime_generation,
            snapshot.attachment_epoch,
            presentation,
            snapshot.changed_at,
        ),
        RuntimeState::Stopping => store.cancel_idle_eviction_on_presentation_change(
            &session.pubkey,
            session.runtime_generation,
            session.lifecycle_epoch,
            snapshot.attachment_epoch,
            presentation,
            snapshot.changed_at,
        ),
        RuntimeState::Stopped => Ok(false),
    })
}

#[cfg(test)]
#[path = "presentation/tests.rs"]
mod tests;
