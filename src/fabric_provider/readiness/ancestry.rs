use super::{ensure_channel_ready_inner, ChannelCtx, ChannelGate, Nip29Provider};
use crate::fabric::nip29::readiness::ChannelReadinessError;
use nostr::key::Keys;

pub(in crate::fabric_provider) async fn stored_parent_hint(
    provider: &Nip29Provider,
    channel: &str,
) -> anyhow::Result<Option<String>> {
    resolved_parent_hint(provider, channel, None).await
}

pub(super) async fn resolved_parent_hint(
    provider: &Nip29Provider,
    channel: &str,
    caller_hint: Option<&str>,
) -> anyhow::Result<Option<String>> {
    let relay_parent = match provider.fetch_channel(channel).await? {
        None => crate::domain::ObservedParent::Unknown,
        Some(observed) => crate::domain::ObservedParent::from_parent_field(observed.parent),
    };
    provider.with_store(|store| {
        resolved_parent_hint_with_observed_parent(store, channel, caller_hint, relay_parent)
    })
}

pub(super) fn resolved_parent_hint_with_observed_parent(
    store: &crate::state::Store,
    channel: &str,
    caller_hint: Option<&str>,
    observed_parent: crate::domain::ObservedParent,
) -> anyhow::Result<Option<String>> {
    let pending_parent = store
        .channel_resolution_parent(channel)?
        .or(store.session_readiness_parent(channel)?)
        .or_else(|| caller_hint.map(str::to_string));
    Ok(crate::fabric::nip29::readiness::effective_parent_hint(
        observed_parent,
        pending_parent.as_deref(),
        channel,
    ))
}

pub(super) async fn ensure_parent(
    provider: &Nip29Provider,
    parent: &str,
    management_pubkey: &str,
    keys: &Keys,
    visited: &mut std::collections::BTreeSet<String>,
) -> Result<Vec<String>, ChannelReadinessError> {
    let grandparent = stored_parent_hint(provider, parent)
        .await
        .map_err(|error| {
            ChannelReadinessError::reason(format!("{error:#}"))
                .context(format!("reading pending ancestry for {parent} failed"))
        })?;
    let parent_ctx = ChannelCtx {
        channel: parent,
        expect_member: Some(management_pubkey),
        parent_hint: grandparent.as_deref(),
        name: None,
    };
    if let ChannelGate::Degraded(error) =
        ensure_channel_ready_inner(provider, parent_ctx, keys, visited).await
    {
        return Err(error.context(format!("parent channel {parent} readiness failed")));
    }
    let snapshot = provider.group_snapshot(parent).await.map_err(|error| {
        ChannelReadinessError::reason(format!("reading parent roster failed: {error:#}"))
    })?;
    Ok(
        crate::group_projection::GroupProjection::new(std::slice::from_ref(&snapshot))
            .list_channel_members(parent)
            .into_iter()
            .filter(|member| member.role == "admin")
            .map(|member| member.pubkey)
            .collect(),
    )
}
