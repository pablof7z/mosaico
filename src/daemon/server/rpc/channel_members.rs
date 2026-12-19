use super::super::*;

const CHANNEL_MEMBER_READY_TIMEOUT: Duration = Duration::from_secs(90);

// ── root_channels ────────────────────────────────────────────────────────────

/// List the NIP-29 root channels currently delivered by the current decoded group
/// observation. Asking the relay again on every call would create a second
/// acquisition path for state Nostr runtime already owns.
pub fn rpc_root_channels(state: &Arc<DaemonState>) -> Result<serde_json::Value> {
    let view = state.view();
    let channels: Vec<serde_json::Value> = view
        .list_root_channels()
        .into_iter()
        .filter_map(|c| {
            let channel = crate::channel_ref::full_channel_ref(&view, &c.channel_h);
            (!channel.is_empty())
                .then(|| serde_json::json!({ "channel": channel, "about": c.about }))
        })
        .collect();

    Ok(serde_json::json!({ "channels": channels }))
}

// ── channel_members ──────────────────────────────────────────────────────────

/// Return the membership roster currently delivered by Nostr runtime for a channel.
pub async fn rpc_channel_members(
    state: &Arc<DaemonState>,
    params: &serde_json::Value,
) -> Result<serde_json::Value> {
    #[derive(serde::Deserialize)]
    struct P {
        channel: String,
    }
    let p: P = serde::Deserialize::deserialize(params).context("channel_members params")?;
    absolute::require_full_path("channel", &p.channel)?;
    let view = state.view();
    let channel_h = match absolute::resolve_absolute_channel_ref(&view, &p.channel) {
        ChannelResolution::Unique(channel_h) => channel_h,
        ChannelResolution::NotFound => {
            anyhow::bail!("{}", absolute::describe_missing_channel(&view, &p.channel))
        }
    };
    let member_pubkeys = view
        .list_channel_members(&channel_h)
        .into_iter()
        .map(|m| m.pubkey)
        .collect::<Vec<_>>();
    let provider = state.fabric_provider();
    let view_store = state.nip29_view();
    let resolved_names =
        crate::profile::resolve_names(&view_store, &provider, &member_pubkeys).await;

    let view = state.view();
    let members = view
        .list_channel_members(&channel_h)
        .into_iter()
        .map(|m| {
            let slug = view
                .resolve_slug_for_pubkey(&m.pubkey)
                .or_else(|| resolved_names.get(&m.pubkey).cloned())
                .unwrap_or_default();
            serde_json::json!({ "pubkey": m.pubkey, "slug": slug, "role": m.role })
        })
        .collect::<Vec<_>>();

    Ok(serde_json::json!({
        "channel": p.channel,
        "members": members,
    }))
}

/// `channel add <pubkey|npub|nip05> <channel> [--admin]` — add a human member to
/// a channel. Resolves its full path globally to the internal group id, ensures
/// the channel is ready (management is admin), then publishes an explicit
/// NIP-29 kind:9000 put-user granting `member` (or `admin` when `admin`), then
/// waits for Nostr runtime's terminal per-relay publication result.
pub async fn rpc_channel_add_member(
    state: &Arc<DaemonState>,
    params: &serde_json::Value,
) -> Result<serde_json::Value> {
    #[derive(serde::Deserialize)]
    struct P {
        channel: String,
        pubkey: String,
        #[serde(default)]
        admin: bool,
    }
    let p: P = serde::Deserialize::deserialize(params).context("channel_add_member params")?;

    let view = state.view();
    let channel_h = match resolve_add_channel(state, params, &p.channel)? {
        ChannelResolution::Unique(h) => h,
        ChannelResolution::NotFound => {
            anyhow::bail!("{}", absolute::describe_missing_channel(&view, &p.channel))
        }
    };
    let channel = crate::channel_ref::full_channel_ref(&view, &channel_h);

    let pubkey_hex = resolve_channel_member_pubkey_hex(&p.pubkey).await?;
    let role = if p.admin { "admin" } else { "member" };
    log_nip29_role_decision(
        &channel_h,
        &pubkey_hex,
        role,
        "rpc_channel_add_member manual add via published provider mutation",
    );

    let parent_hint = view.channel_parent(&channel_h).into_child();
    let provider = state.provider();
    let management = state.backend_keys();
    let ready = provider.ensure_channel_ready(
        crate::fabric::nip29::readiness::ChannelCtx {
            channel: &channel_h,
            // This readiness pass establishes only group manageability. The one
            // explicit role mutation below owns the requested user addition.
            expect_member: None,
            parent_hint: parent_hint.as_deref(),
            name: None,
        },
        &management,
    );
    let gate = tokio::time::timeout(CHANNEL_MEMBER_READY_TIMEOUT, ready)
        .await
        .with_context(|| {
            format!(
                "channel_add_member timed out verifying channel {} after {}s",
                channel,
                CHANNEL_MEMBER_READY_TIMEOUT.as_secs()
            )
        })?;
    gate.require_ready(format!(
        "channel_add_member could not verify channel {}",
        channel
    ))?;

    // Explicit grant of the requested role. `ensure_channel_ready` above only
    // guarantees the management key is admin. Relay acknowledgement answers
    // publication; only the complete inbound group view updates the roster.
    let outcome = if p.admin {
        state
            .provider()
            .grant_admin_published(&channel_h, &pubkey_hex, &management)
            .await
    } else {
        state
            .provider()
            .grant_member_published(&channel_h, &pubkey_hex, &management)
            .await
    };
    outcome.require_published(format!(
        "updating channel {} participant {}",
        channel,
        crate::util::pubkey_short(&pubkey_hex)
    ))?;

    Ok(serde_json::json!({
        "channel": channel,
        "pubkey": pubkey_hex,
        "role": role,
        "published": true,
    }))
}

/// Resolve a full-path reference for `channel add`, globally —
/// not scoped to the caller's workspace. Still requires a resolvable caller
/// context (session anchor, else the invoking directory) as a precondition.
fn resolve_add_channel(
    state: &Arc<DaemonState>,
    params: &serde_json::Value,
    reference: &str,
) -> Result<ChannelResolution> {
    let anchor = CallerAnchor::from_params(params);
    // Resolution below is global (not scoped to a caller workspace), but
    // channel add still requires a resolvable caller context.
    if resolve_session(state, &anchor).is_err() {
        let cwd = params
            .get("cwd")
            .and_then(serde_json::Value::as_str)
            .filter(|cwd| !cwd.is_empty())
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_default());
        crate::workspace::channel_for_path(&cwd)
            .context("channel add must run inside an agent session or workspace directory")?;
    }
    absolute::require_full_path("channel", reference)?;
    Ok(absolute::resolve_absolute_channel_ref(
        &state.view(),
        reference,
    ))
}

// ── channel_remove_member ─────────────────────────────────────────────────────

/// Publish a NIP-29 kind:9001 (remove-user) event to remove a pubkey from the
/// group. Accepts hex, npub (bech32), or a NIP-05 address (user@domain.com).
pub async fn rpc_channel_remove_member(
    state: &Arc<DaemonState>,
    params: &serde_json::Value,
) -> Result<serde_json::Value> {
    #[derive(serde::Deserialize)]
    struct P {
        channel: String,
        pubkey: String,
    }
    let p: P = serde::Deserialize::deserialize(params).context("channel_remove_member params")?;

    let pubkey_hex = resolve_pubkey_hex(&p.pubkey).await?;
    absolute::require_full_path("channel", &p.channel)?;
    let view = state.view();
    let channel_h = match absolute::resolve_absolute_channel_ref(&view, &p.channel) {
        ChannelResolution::Unique(channel_h) => channel_h,
        ChannelResolution::NotFound => {
            anyhow::bail!("{}", absolute::describe_missing_channel(&view, &p.channel))
        }
    };

    let outcome = state
        .provider()
        .remove_member_published(&channel_h, &pubkey_hex, &state.backend_keys())
        .await;
    let published = outcome.is_published();
    outcome.require_published(format!(
        "removing channel {} participant {}",
        p.channel,
        crate::util::pubkey_short(&pubkey_hex)
    ))?;

    Ok(serde_json::json!({
        "channel": p.channel,
        "pubkey": pubkey_hex,
        "published": published,
    }))
}
