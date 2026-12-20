//! Event-driven lifecycle-to-presence publication.

use super::*;

struct LiveGenerationContext {
    projection: crate::reconcile::PresenceProjection,
    keys: nostr::key::Keys,
}

fn load_live_generation_context(
    state: &Arc<DaemonState>,
    pubkey: &str,
    generation: u64,
    trigger: &'static str,
) -> Option<LiveGenerationContext> {
    let session = match state.with_store(|store| store.get_session(pubkey)) {
        Ok(Some(session)) if session.runtime_generation == generation && session.is_running() => {
            session
        }
        Ok(_) => return None,
        Err(error) => {
            tracing::warn!(pubkey, generation, trigger, %error, "presence projection read failed");
            return None;
        }
    };
    let extension_delivery_live = super::session_delivery::extension_delivery_live(state, &session);
    let view = state.view();
    let projection = state.with_store(|store| {
        crate::session_presence::publication_with_extension(
            store,
            &view,
            &session,
            extension_delivery_live,
            state.rpc_registry(),
        )
    });
    let keys = match state.session_signing_keys(pubkey) {
        Ok(keys) => keys,
        Err(error) => {
            tracing::warn!(pubkey, generation, trigger, %error, "presence signer unavailable");
            return None;
        }
    };
    Some(LiveGenerationContext { projection, keys })
}

pub(crate) async fn reconcile_generation(
    state: &Arc<DaemonState>,
    pubkey: &str,
    generation: u64,
    trigger: &'static str,
    confirmed_scope: Option<crate::fabric_provider::ConfirmedGroupScope>,
) {
    let Some(ctx) = load_live_generation_context(state, pubkey, generation, trigger) else {
        return;
    };
    crate::presence_publisher::drive(
        &state.reconcilers.status,
        &state.reconcilers.presence_publisher,
        &ctx.keys,
        crate::presence_publisher::DriveMeta {
            trigger,
            confirmed_scope,
        },
        |status| status.reconcile(pubkey, generation, ctx.projection, now_secs()),
    );
}

pub(crate) async fn reassert_generation(
    state: &Arc<DaemonState>,
    pubkey: &str,
    generation: u64,
    trigger: &'static str,
    confirmed_scope: Option<crate::fabric_provider::ConfirmedGroupScope>,
) {
    let Some(ctx) = load_live_generation_context(state, pubkey, generation, trigger) else {
        return;
    };
    crate::presence_publisher::drive(
        &state.reconcilers.status,
        &state.reconcilers.presence_publisher,
        &ctx.keys,
        crate::presence_publisher::DriveMeta {
            trigger,
            confirmed_scope,
        },
        |status| status.reassert(pubkey, generation, ctx.projection, now_secs()),
    );
}

pub(super) async fn close_generation(
    state: &Arc<DaemonState>,
    pubkey: &str,
    generation: u64,
    at: u64,
    trigger: &'static str,
) {
    let keys = match state.session_signing_keys(pubkey) {
        Ok(keys) => keys,
        Err(error) => {
            tracing::warn!(pubkey, generation, trigger, %error, "presence signer unavailable");
            return;
        }
    };
    crate::presence_publisher::drive(
        &state.reconcilers.status,
        &state.reconcilers.presence_publisher,
        &keys,
        crate::presence_publisher::DriveMeta {
            trigger,
            confirmed_scope: None,
        },
        |status| status.close(pubkey, generation, at),
    );
}

pub(super) fn revoke_generation(
    state: &Arc<DaemonState>,
    pubkey: &str,
    generation: u64,
    at: u64,
    keys: &nostr::key::Keys,
    trigger: &'static str,
) {
    crate::presence_publisher::drive(
        &state.reconcilers.status,
        &state.reconcilers.presence_publisher,
        keys,
        crate::presence_publisher::DriveMeta {
            trigger,
            confirmed_scope: None,
        },
        |status| status.revoke(pubkey, generation, at),
    );
}

/// Reconcile one generation's presence from the store and wait for the
/// relay's answer.
///
/// Explicit leave calls this after removing the route but before removing
/// relay membership: a NIP-29 relay refuses a non-member's write to a closed
/// group, so the expiring (or narrowed) status must land while the session is
/// still a member. Because the route is already gone from the store, every
/// concurrent reconcile derives the same channel-less projection.
pub(super) async fn publish_generation_now(
    state: &Arc<DaemonState>,
    pubkey: &str,
    generation: u64,
    trigger: &'static str,
) {
    let Some(ctx) = load_live_generation_context(state, pubkey, generation, trigger) else {
        return;
    };
    let outcome = state
        .reconcilers
        .status
        .lock()
        .expect("status policy poisoned")
        .reconcile(pubkey, generation, ctx.projection, now_secs());
    state
        .reconcilers
        .presence_publisher
        .publish_now(outcome, &ctx.keys, trigger, None)
        .await;
}
