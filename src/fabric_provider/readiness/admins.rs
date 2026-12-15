use std::collections::BTreeSet;

use super::{verify, Nip29Provider};
use crate::fabric::group_management::GroupMutationOutcome;
use crate::fabric::nip29::readiness::ChannelReadinessError;
use nostr::key::Keys;

/// The relay's administrator record defines the shared roster. The required
/// administrators are a minimum for this daemon's operation.
pub(super) async fn grant_missing(
    provider: &Nip29Provider,
    channel: &str,
    required: &[String],
    already_added: &[String],
    keys: &Keys,
) -> Result<bool, ChannelReadinessError> {
    let snapshot = provider.group_snapshot(channel).await.map_err(|error| {
        ChannelReadinessError::reason(format!("reading administrators failed: {error:#}"))
    })?;
    let present = snapshot
        .admins
        .into_iter()
        .map(|admin| admin.pubkey.to_hex())
        .chain(already_added.iter().cloned())
        .collect::<BTreeSet<_>>();
    let required = required.iter().cloned().collect::<BTreeSet<_>>();
    let missing = required.difference(&present).cloned().collect::<Vec<_>>();
    if missing.is_empty() {
        return Ok(false);
    }
    let outcome = provider
        .grant_admins_published(channel, &missing, keys)
        .await;
    confirmed_or_published(
        provider,
        channel,
        &missing,
        "admin",
        outcome,
        format!("one admin grant for {} users in {channel}", missing.len()),
    )
    .await?;
    Ok(true)
}

/// A role grant computed from a stale view can ask the relay for a change it
/// already holds, and a relay refuses such an ineffective put-user. Before
/// failing, confirm against the relay's own group records: if every target
/// already holds `role`, the desired state is in place.
pub(super) async fn confirmed_or_published(
    provider: &Nip29Provider,
    channel: &str,
    pubkeys: &[String],
    role: &str,
    outcome: GroupMutationOutcome,
    action: String,
) -> Result<(), ChannelReadinessError> {
    let GroupMutationOutcome::Failed(error) = outcome else {
        return Ok(());
    };
    match provider.relay_group_snapshot(channel).await {
        Ok(snapshot) if holds_role(&snapshot, channel, pubkeys, role) => {
            tracing::debug!(
                channel,
                role,
                "relay already holds the requested role grant"
            );
            Ok(())
        }
        _ => Err(ChannelReadinessError::from(error).context(action)),
    }
}

fn holds_role(
    snapshot: &crate::group_snapshot::GroupSnapshot,
    channel: &str,
    pubkeys: &[String],
    role: &str,
) -> bool {
    let groups = crate::group_projection::GroupProjection::new(std::slice::from_ref(snapshot));
    pubkeys.iter().all(|pubkey| match role {
        "admin" => groups.is_channel_admin(channel, pubkey),
        "member" => groups.is_channel_member(channel, pubkey),
        _ => false,
    })
}

impl Nip29Provider {
    /// Grant missing administrators for a channel tracked by this daemon.
    pub(crate) async fn reconcile_managed_admins(
        &self,
        channel: &str,
        inherited_admins: &[String],
        keys: &Keys,
    ) -> Result<bool, ChannelReadinessError> {
        let managed = self.with_store(|store| store.is_managed_channel(channel));
        if !managed.map_err(|error| {
            ChannelReadinessError::reason(format!("reading channel intent failed: {error:#}"))
        })? {
            return Ok(false);
        }
        let required = self.desired_admins(inherited_admins);
        grant_missing(self, channel, &required, &[], keys).await
    }

    pub(crate) fn desired_admins(&self, inherited_admins: &[String]) -> Vec<String> {
        verify::required_admins(self, &self.management_pubkey(), inherited_admins)
    }
}
