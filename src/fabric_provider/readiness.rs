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
            expect_member: ctx.expect_member,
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
        if visited.len() >= MAX_ANCESTRY_DEPTH {
            return attempt::degraded_error(
                provider,
                &ctx,
                ChannelReadinessError::reason(format!(
                    "channel ancestry depth exceeded {MAX_ANCESTRY_DEPTH} at {}",
                    ctx.channel
                )),
            );
        }
        if !visited.insert(ctx.channel.to_string()) {
            return attempt::degraded_error(
                provider,
                &ctx,
                ChannelReadinessError::reason(format!(
                    "cyclic channel parent ancestry detected at {}",
                    ctx.channel
                )),
            );
        }

        // Normalize: Some("") is the DB's sentinel for "known root channel" but
        // is meaningless as a provisioning parent. Treat it as None (no parent)
        // so callers that read channel_parent() without filtering cannot feed an
        // empty h into group creation, even on the recursive path.
        let parent_hint = ctx.parent_hint.filter(|h| !h.is_empty());

        let (is_ready, inflight) = provider.readiness.check(ctx.channel, ctx.expect_member);
        if is_ready {
            return ChannelGate::Ready;
        }

        let _guard = inflight.lock().await;
        let (is_ready, _) = provider.readiness.check(ctx.channel, ctx.expect_member);
        if is_ready {
            return ChannelGate::Ready;
        }
        if local::is_ready(provider, &ctx) {
            provider
                .readiness
                .mark_ready(ctx.channel, ctx.expect_member);
            return attempt::finish(
                provider,
                &ctx,
                ChannelGate::Ready,
                "channel readiness verified from Nostr runtime group state",
            );
        }

        let mgmt_pubkey = provider.management_pubkey();

        let parent_admins: Vec<String> = if let Some(parent) = parent_hint {
            match ancestry::ensure_parent(provider, parent, &mgmt_pubkey, keys, visited).await {
                Ok(admins) => admins,
                Err(error) => {
                    return attempt::degraded_error(provider, &ctx, error);
                }
            }
        } else {
            vec![]
        };
        // Relay state is the sole authority for whether a group exists and who
        // administers it. Never let local SQLite intent (`is_managed_channel`)
        // bypass a relay read when the in-memory view is missing or incomplete.
        let existing_snapshot = match provider
            .current_group_snapshot(ctx.channel)
            .filter(crate::group_snapshot::GroupSnapshot::is_complete)
        {
            Some(snapshot) => Some(snapshot),
            None => match provider.group_snapshot(ctx.channel).await {
                Ok(snapshot) => Some(snapshot),
                Err(e) => {
                    tracing::error!(
                        channel = ctx.channel,
                        error = %format!("{e:#}"),
                        "ensure_channel_ready: relay fetch failed — degrading without attempting creation (no fabrication-by-omission)"
                    );
                    return attempt::degraded(provider, &ctx, format!("relay fetch failed: {e:#}"));
                }
            },
        };
        let group_exists = existing_snapshot
            .as_ref()
            .is_some_and(|snapshot| snapshot.metadata.is_some());
        let management_is_admin = existing_snapshot.as_ref().is_some_and(|snapshot| {
            snapshot
                .admins
                .iter()
                .any(|admin| admin.pubkey.to_hex() == mgmt_pubkey && admin.is_admin())
        });
        let mut repaired = false;
        let mut admins_published_this_attempt = Vec::new();
        if !group_exists {
            match provision::missing_group(provider, &ctx, parent_hint, keys).await {
                Ok(true) => {
                    if let Err(error) = verify::initialize_created_group(
                        provider,
                        &ctx,
                        &mgmt_pubkey,
                        &parent_admins,
                        keys,
                    )
                    .await
                    {
                        return attempt::degraded_error(provider, &ctx, error);
                    }
                    provider
                        .readiness
                        .mark_ready(ctx.channel, ctx.expect_member);
                    return attempt::finish(
                        provider,
                        &ctx,
                        ChannelGate::Repaired,
                        "channel creation and required role publications settled through Nostr runtime",
                    );
                }
                Ok(false) => {}
                Err(error) => return attempt::degraded_error(provider, &ctx, error),
            }
        } else if !management_is_admin {
            let required_admins = verify::required_admins(provider, &mgmt_pubkey, &parent_admins);
            let granted = provider
                .try_grant_admins_via_user_nsec(ctx.channel, &required_admins)
                .await;
            match granted {
                GroupMutationOutcome::Published => {}
                GroupMutationOutcome::Failed(error) => {
                    return attempt::degraded_error(
                        provider,
                        &ctx,
                        ChannelReadinessError::from(error).context("management self-grant failed"),
                    );
                }
            }
            // No optimistic local patch is needed: the relay accepted the
            // mutation, and the complete group view owns roster state.
            admins_published_this_attempt = required_admins;
            repaired = true;
        }
        if group_exists
            && existing_snapshot
                .as_ref()
                .and_then(|snapshot| snapshot.metadata.as_ref())
                .is_some_and(|metadata| !metadata.is_closed())
        {
            // Recover a half-created group whose `9007 create-group` succeeded
            // on a prior attempt while `9002 lock-closed` failed. Send only
            // `closed: true` (omitting `name`/`picture`) so Croissant applies a
            // patch (`Replace = false`) and preserves existing `about`, custom
            // `picture`, and other flags.
            let edit = crate::fabric::nip29::management::MetadataEdit {
                closed: true,
                ..Default::default()
            };
            if let Err(error) = provider
                .publish_metadata_edit(ctx.channel, &edit, keys)
                .await
            {
                return attempt::degraded(
                    provider,
                    &ctx,
                    format!("locking open group closed failed: {error:#}"),
                );
            }
            repaired = true;
        }

        // A subgroup is not ready merely because its own metadata and roster are
        // healthy: the parent must reciprocally list it (NIP-29 parent consent).
        // Use the relay-declared parent rather than the caller's soft hint, then
        // require the relay-owned reverse projection before opening the gate.
        let declared_parent = match provider.try_fetch_group_parent(ctx.channel).await {
            Ok(parent) => parent,
            Err(e) => {
                tracing::error!(
                    channel = ctx.channel,
                    error = %format!("{e:#}"),
                    "ensure_channel_ready: could not verify subgroup parent metadata"
                );
                return attempt::degraded(
                    provider,
                    &ctx,
                    format!("subgroup parent metadata fetch failed: {e:#}"),
                );
            }
        };
        if let Some(parent) = declared_parent {
            if parent == ctx.channel {
                return attempt::degraded(
                    provider,
                    &ctx,
                    "relay metadata declares the channel as its own parent",
                );
            }
            match provider
                .confirm_parent_lists_child(&parent, ctx.channel)
                .await
            {
                Ok(()) => {}
                Err(e) => {
                    tracing::error!(
                        channel = ctx.channel,
                        parent,
                        error = %format!("{e:#}"),
                        "ensure_channel_ready: reciprocal parent child relationship was not confirmed"
                    );
                    return attempt::degraded(
                        provider,
                        &ctx,
                        format!("reciprocal parent child relationship failed: {e:#}"),
                    );
                }
            }
        }

        // Nostr runtime's group snapshot is the authority. Read it directly; readiness
        // never depends on a Mosaico-owned channel copy.
        match provider.fetch_channel(ctx.channel).await {
            Ok(Some(_)) => {}
            Ok(None) => {
                return attempt::degraded(
                    provider,
                    &ctx,
                    "settled Nostr runtime group snapshot contained no kind:39000 metadata",
                );
            }
            Err(error) => {
                return attempt::degraded(
                    provider,
                    &ctx,
                    format!("group metadata acquisition failed: {error:#}"),
                );
            }
        }

        match verify::ensure_invariants(
            provider,
            &ctx,
            &mgmt_pubkey,
            &parent_admins,
            &admins_published_this_attempt,
            keys,
        )
        .await
        {
            Ok(granted) => repaired |= granted,
            Err(error) => return attempt::degraded_error(provider, &ctx, error),
        }

        provider
            .readiness
            .mark_ready(ctx.channel, ctx.expect_member);
        if repaired {
            attempt::finish(
                provider,
                &ctx,
                ChannelGate::Repaired,
                "channel readiness repaired and verified",
            )
        } else {
            attempt::finish(
                provider,
                &ctx,
                ChannelGate::Ready,
                "channel readiness verified",
            )
        }
    })
}

#[cfg(test)]
mod tests;
