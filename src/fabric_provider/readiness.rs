use super::Nip29Provider;
use crate::fabric::group_management::GroupMutationOutcome;
use crate::fabric::nip29::readiness::{ChannelCtx, ChannelGate, ChannelReadinessError};
use nostr::key::Keys;
use std::future::Future;
use std::pin::Pin;

mod admins;
mod ancestry;
mod attempt;
mod local;
mod provision;
mod verify;

impl Nip29Provider {
    /// Ensure `ctx.channel` exists on the relay and has `ctx.expect_member`.
    pub(crate) async fn ensure_channel_ready<'a>(
        &'a self,
        ctx: ChannelCtx<'a>,
        keys: &'a Keys,
    ) -> ChannelGate {
        // Never provision an empty channel id: a 9007 create-group with an empty
        // `h`/`d` mints a junk relay group (kind:39000 with d=""). An empty
        // scope means "no channel resolved",
        // which is a caller bug, not a group to create — fail closed.
        if ctx.channel.trim().is_empty() {
            eprintln!("[daemon] ensure_channel_ready: refusing to provision an empty channel id");
            attempt::record(self, &ctx, "degraded", "empty channel id");
            return attempt::degraded(self, &ctx, "empty channel id");
        }
        let parent_hint =
            match ancestry::resolved_parent_hint(self, ctx.channel, ctx.parent_hint).await {
                Ok(parent) => parent,
                Err(error) => {
                    return attempt::degraded(
                        self,
                        &ctx,
                        format!("resolving channel ancestry failed: {error:#}"),
                    );
                }
            };
        let normalized = ChannelCtx {
            channel: ctx.channel,
            expect_member: ctx.expect_member.filter(|m| !m.is_empty()),
            parent_hint: parent_hint.as_deref(),
            name: ctx.name,
        };
        let mut visited = std::collections::BTreeSet::new();
        ensure_channel_ready_inner(self, normalized, keys, &mut visited).await
    }
}

const MAX_ANCESTRY_DEPTH: usize = 32;

fn ensure_channel_ready_inner<'a>(
    provider: &'a Nip29Provider,
    ctx: ChannelCtx<'a>,
    keys: &'a Keys,
    visited: &'a mut std::collections::BTreeSet<String>,
) -> Pin<Box<dyn Future<Output = ChannelGate> + Send + 'a>> {
    Box::pin(async move {
        let outcome: Result<ChannelGate, ChannelReadinessError> = async {
            record_ancestry_visit(visited, ctx.channel)?;

            let parent_hint = ctx.parent_hint.filter(|h| !h.is_empty());
            let expect_member_key = ctx.expect_member.unwrap_or_default();

            let (is_ready, inflight) = provider.readiness.check(ctx.channel, expect_member_key);
            if is_ready {
                return Ok(ChannelGate::Ready);
            }

            let _guard = inflight.lock().await;
            if let Some(gate) = check_cached_or_local_ready(provider, &ctx, expect_member_key) {
                return Ok(gate);
            }

            let mgmt_pubkey = provider.management_pubkey();
            let parent_admins = match parent_hint {
                Some(parent) => {
                    ancestry::ensure_parent(provider, parent, &mgmt_pubkey, keys, visited).await?
                }
                None => Vec::new(),
            };

            let snapshot = fetch_authoritative_snapshot(provider, ctx.channel).await?;
            let (mut repaired, admins_published) = match reconcile_group_state(
                provider,
                &ctx,
                &snapshot,
                parent_hint,
                &mgmt_pubkey,
                &parent_admins,
                keys,
            )
            .await?
            {
                GroupReconcile::Created => {
                    provider
                        .readiness
                        .mark_ready(ctx.channel, expect_member_key);
                    return Ok(attempt::finish(
                        provider,
                        &ctx,
                        ChannelGate::Repaired,
                        "channel creation and required role publications settled through Nostr runtime",
                    ));
                }
                GroupReconcile::Existing {
                    repaired,
                    admins_published,
                } => (repaired, admins_published),
            };

            confirm_subgroup_parent(provider, ctx.channel).await?;
            confirm_channel_metadata(provider, ctx.channel).await?;
            repaired |= verify::ensure_invariants(
                provider,
                &ctx,
                &mgmt_pubkey,
                &parent_admins,
                &admins_published,
                keys,
            )
            .await?;

            provider
                .readiness
                .mark_ready(ctx.channel, expect_member_key);
            let (gate, reason) = if repaired {
                (
                    ChannelGate::Repaired,
                    "channel readiness repaired and verified",
                )
            } else {
                (ChannelGate::Ready, "channel readiness verified")
            };
            Ok(attempt::finish(provider, &ctx, gate, reason))
        }
        .await;

        match outcome {
            Ok(gate) => gate,
            Err(error) => attempt::degraded_error(provider, &ctx, error),
        }
    })
}

enum GroupReconcile {
    Created,
    Existing {
        repaired: bool,
        admins_published: Vec<String>,
    },
}

fn record_ancestry_visit(
    visited: &mut std::collections::BTreeSet<String>,
    channel: &str,
) -> Result<(), ChannelReadinessError> {
    if visited.len() >= MAX_ANCESTRY_DEPTH {
        return Err(ChannelReadinessError::reason(format!(
            "channel ancestry depth exceeded {MAX_ANCESTRY_DEPTH} at {channel}"
        )));
    }
    if !visited.insert(channel.to_string()) {
        return Err(ChannelReadinessError::reason(format!(
            "cyclic channel parent ancestry detected at {channel}"
        )));
    }
    Ok(())
}

fn check_cached_or_local_ready(
    provider: &Nip29Provider,
    ctx: &ChannelCtx<'_>,
    expect_member_key: &str,
) -> Option<ChannelGate> {
    let (is_ready, _) = provider.readiness.check(ctx.channel, expect_member_key);
    if is_ready {
        return Some(ChannelGate::Ready);
    }
    if local::is_ready(provider, ctx) {
        provider
            .readiness
            .mark_ready(ctx.channel, expect_member_key);
        return Some(attempt::finish(
            provider,
            ctx,
            ChannelGate::Ready,
            "channel readiness verified from Nostr runtime group state",
        ));
    }
    None
}

/// Relay state is the sole authority for whether a group exists and who
/// administers it. Never let local SQLite intent bypass a relay read when the
/// in-memory view is missing or incomplete.
async fn fetch_authoritative_snapshot(
    provider: &Nip29Provider,
    channel: &str,
) -> Result<crate::group_snapshot::GroupSnapshot, ChannelReadinessError> {
    if let Some(snapshot) = provider
        .current_group_snapshot(channel)
        .filter(crate::group_snapshot::GroupSnapshot::is_complete)
    {
        return Ok(snapshot);
    }
    provider.group_snapshot(channel).await.map_err(|e| {
        tracing::error!(
            channel,
            error = %format!("{e:#}"),
            "ensure_channel_ready: relay fetch failed — degrading without attempting creation (no fabrication-by-omission)"
        );
        ChannelReadinessError::reason(format!("relay fetch failed: {e:#}"))
    })
}

async fn reconcile_group_state(
    provider: &Nip29Provider,
    ctx: &ChannelCtx<'_>,
    snapshot: &crate::group_snapshot::GroupSnapshot,
    parent_hint: Option<&str>,
    mgmt_pubkey: &str,
    parent_admins: &[String],
    keys: &Keys,
) -> Result<GroupReconcile, ChannelReadinessError> {
    let Some(metadata) = snapshot.metadata.as_ref() else {
        if provision::missing_group(provider, ctx, parent_hint, keys).await? {
            verify::initialize_created_group(provider, ctx, mgmt_pubkey, parent_admins, keys)
                .await?;
            return Ok(GroupReconcile::Created);
        }
        return Ok(GroupReconcile::Existing {
            repaired: false,
            admins_published: Vec::new(),
        });
    };

    let mut repaired = false;
    let mut admins_published = Vec::new();
    let management_is_admin = snapshot
        .admins
        .iter()
        .any(|admin| admin.pubkey.to_hex() == mgmt_pubkey && admin.is_admin());
    if !management_is_admin {
        let required_admins = verify::required_admins(provider, mgmt_pubkey, parent_admins);
        if let GroupMutationOutcome::Failed(error) = provider
            .try_grant_admins_via_user_nsec(ctx.channel, &required_admins)
            .await
        {
            return Err(ChannelReadinessError::from(error).context("management self-grant failed"));
        }
        // No optimistic local patch is needed: the relay accepted the
        // mutation, and the complete group view owns roster state.
        admins_published = required_admins;
        repaired = true;
    }

    if !metadata.is_closed() {
        // Recover a half-created group whose `9007 create-group` succeeded
        // on a prior attempt while `9002 lock-closed` failed. Send only
        // `closed: true` (omitting `name`/`picture`) so Croissant applies a
        // patch (`Replace = false`) and preserves existing `about`, custom
        // `picture`, and other flags.
        let edit = crate::fabric::nip29::management::MetadataEdit {
            closed: true,
            ..Default::default()
        };
        provider
            .publish_metadata_edit(ctx.channel, &edit, keys)
            .await
            .map_err(|error| {
                ChannelReadinessError::reason(format!(
                    "locking open group closed failed: {error:#}"
                ))
            })?;
        repaired = true;
    }

    Ok(GroupReconcile::Existing {
        repaired,
        admins_published,
    })
}

/// A subgroup is not ready merely because its own metadata and roster are
/// healthy: the parent must reciprocally list it (NIP-29 parent consent).
/// Use the relay-declared parent rather than the caller's soft hint, then
/// require the relay-owned reverse projection before opening the gate.
async fn confirm_subgroup_parent(
    provider: &Nip29Provider,
    channel: &str,
) -> Result<(), ChannelReadinessError> {
    let declared_parent = provider
        .try_fetch_group_parent(channel)
        .await
        .map_err(|e| {
            tracing::error!(
                channel,
                error = %format!("{e:#}"),
                "ensure_channel_ready: could not verify subgroup parent metadata"
            );
            ChannelReadinessError::reason(format!("subgroup parent metadata fetch failed: {e:#}"))
        })?;
    let Some(parent) = declared_parent else {
        return Ok(());
    };
    if parent == channel {
        return Err(ChannelReadinessError::reason(
            "relay metadata declares the channel as its own parent",
        ));
    }
    provider
        .confirm_parent_lists_child(&parent, channel)
        .await
        .map_err(|e| {
            tracing::error!(
                channel,
                parent,
                error = %format!("{e:#}"),
                "ensure_channel_ready: reciprocal parent child relationship was not confirmed"
            );
            ChannelReadinessError::reason(format!(
                "reciprocal parent child relationship failed: {e:#}"
            ))
        })
}

/// Nostr runtime's group snapshot is the authority. Read it directly;
/// readiness never depends on a Mosaico-owned channel copy.
async fn confirm_channel_metadata(
    provider: &Nip29Provider,
    channel: &str,
) -> Result<(), ChannelReadinessError> {
    match provider.fetch_channel(channel).await {
        Ok(Some(_)) => Ok(()),
        Ok(None) => Err(ChannelReadinessError::reason(
            "settled Nostr runtime group snapshot contained no kind:39000 metadata",
        )),
        Err(error) => Err(ChannelReadinessError::reason(format!(
            "group metadata acquisition failed: {error:#}"
        ))),
    }
}

#[cfg(test)]
mod tests;
