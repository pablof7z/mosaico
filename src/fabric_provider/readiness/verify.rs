use super::{admins, ChannelCtx, Nip29Provider};
use crate::fabric::nip29::readiness::ChannelReadinessError;
use nostr::key::Keys;

/// Complete the known initial roster after Nostr runtime reports terminal success for a
/// create+lock operation. The relay makes the creator an administrator, so the
/// remaining desired administrators and optional member can be expressed as
/// at most two typed, batched mutations without reading a projected echo back.
pub(super) async fn initialize_created_group(
    provider: &Nip29Provider,
    ctx: &ChannelCtx<'_>,
    mgmt_pubkey: &str,
    parent_admins: &[String],
    keys: &Keys,
) -> Result<(), ChannelReadinessError> {
    let required = required_admins(provider, mgmt_pubkey, parent_admins);
    let additional_admins = required
        .iter()
        .filter(|pubkey| pubkey.as_str() != mgmt_pubkey)
        .cloned()
        .collect::<Vec<_>>();
    if !additional_admins.is_empty() {
        let outcome = provider
            .grant_admins_published(ctx.channel, &additional_admins, keys)
            .await;
        admins::confirmed_or_published(
            provider,
            ctx.channel,
            &additional_admins,
            "admin",
            outcome,
            format!(
                "initial admin grant for {} users in {}",
                additional_admins.len(),
                ctx.channel
            ),
        )
        .await?;
    }
    if let Some(expect_member) = ctx.expect_member {
        if !required.iter().any(|key| key == expect_member) {
            let outcome = provider
                .grant_member_published(ctx.channel, expect_member, keys)
                .await;
            admins::confirmed_or_published(
                provider,
                ctx.channel,
                &[expect_member.to_string()],
                "member",
                outcome,
                format!("initial member grant in {}", ctx.channel),
            )
            .await?;
        }
    }
    Ok(())
}

/// Bring the relay's roster up to the invariants a ready channel must satisfy.
///
/// Every membership question is asked of Nostr runtime's complete group snapshot. "Is an
/// admin" means named by kind:39001, not that a record used a free-form role
/// string.
pub(super) async fn ensure_invariants(
    provider: &Nip29Provider,
    ctx: &ChannelCtx<'_>,
    mgmt_pubkey: &str,
    parent_admins: &[String],
    admins_published_this_attempt: &[String],
    keys: &Keys,
) -> Result<bool, ChannelReadinessError> {
    let required_admins = required_admins(provider, mgmt_pubkey, parent_admins);
    let granted_admins = admins::grant_missing(
        provider,
        ctx.channel,
        &required_admins,
        admins_published_this_attempt,
        keys,
    )
    .await?;
    let Some(expect_member) = ctx.expect_member else {
        return Ok(granted_admins);
    };
    if required_admins.iter().any(|key| key == expect_member) {
        return Ok(granted_admins);
    }

    if provider
        .view
        .current()
        .groups()
        .is_channel_member(ctx.channel, expect_member)
    {
        return Ok(granted_admins);
    }
    // A put-user replaces the target's roles. Check the relay before writing
    // a plain membership grant when the runtime view has no entry.
    let snapshot = provider
        .relay_group_snapshot(ctx.channel)
        .await
        .map_err(|error| {
            ChannelReadinessError::reason(format!("reading membership failed: {error:#}"))
        })?;
    let groups = crate::group_projection::GroupProjection::new(std::slice::from_ref(&snapshot));
    if groups.is_channel_member(ctx.channel, expect_member) {
        return Ok(granted_admins);
    }

    let outcome = provider
        .grant_member_published(ctx.channel, expect_member, keys)
        .await;
    admins::confirmed_or_published(
        provider,
        ctx.channel,
        &[expect_member.to_string()],
        "member",
        outcome,
        format!("member grant for {} in {}", expect_member, ctx.channel),
    )
    .await?;
    Ok(true)
}

pub(super) fn required_admins(
    provider: &Nip29Provider,
    mgmt_pubkey: &str,
    parent_admins: &[String],
) -> Vec<String> {
    let mut required = vec![mgmt_pubkey.to_string()];
    for pubkey in &provider.whitelisted_pubkeys {
        if !required.contains(pubkey) {
            required.push(pubkey.clone());
        }
    }
    for pubkey in parent_admins {
        if !required.contains(pubkey) {
            required.push(pubkey.clone());
        }
    }
    required
}
