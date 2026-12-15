use super::{verify, ChannelCtx, Nip29Provider};

pub(super) fn is_ready(provider: &Nip29Provider, ctx: &ChannelCtx<'_>) -> bool {
    let Some(snapshot) = provider.current_group_snapshot(ctx.channel) else {
        return false;
    };
    let required_admins = verify::required_admins(provider, &provider.management_pubkey(), &[]);
    snapshot_ready(&snapshot, ctx, &required_admins)
}

pub(super) fn snapshot_ready(
    snapshot: &crate::group_snapshot::GroupSnapshot,
    ctx: &ChannelCtx<'_>,
    required_admins: &[String],
) -> bool {
    let groups = crate::group_projection::GroupProjection::new(std::slice::from_ref(snapshot));
    if groups.get_channel(ctx.channel).is_none()
        || snapshot
            .metadata
            .as_ref()
            .is_none_or(|metadata| !metadata.is_closed())
    {
        return false;
    }
    let observed_parent = groups
        .channel_parent(ctx.channel)
        .filter(|parent| !parent.is_empty());
    if ctx
        .parent_hint
        .filter(|parent| !parent.is_empty())
        .is_some()
        || observed_parent.is_some()
    {
        return false;
    }
    if !groups.group_state_available(ctx.channel) {
        return false;
    }
    let member_ready =
        ctx.expect_member.is_empty() || groups.is_channel_member(ctx.channel, ctx.expect_member);
    member_ready
        && required_admins
            .iter()
            .all(|pubkey| groups.is_channel_admin(ctx.channel, pubkey))
}
