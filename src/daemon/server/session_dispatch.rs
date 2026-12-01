use super::*;
use anyhow::Context;
use nostr::key::PublicKey;
use nostr::nips::nip19::ToBech32;
use std::collections::HashSet;
use std::time::Duration;

#[derive(serde::Deserialize)]
pub(super) struct DispatchParams {
    target: String,
    workspace: String,
    #[serde(default)]
    channels: Vec<String>,
    message: String,
}

pub(super) async fn rpc_dispatch(
    state: &Arc<DaemonState>,
    params: &serde_json::Value,
) -> Result<serde_json::Value> {
    let p: DispatchParams = serde_json::from_value(params.clone()).context("dispatch params")?;
    if p.workspace.trim().is_empty() {
        anyhow::bail!("dispatch requires --workspace");
    }
    if p.message.trim().is_empty() {
        anyhow::bail!("dispatch requires --message");
    }
    let target = crate::idref::parse_agent_backend_ref(&p.target).with_context(|| {
        format!(
            "malformed target {:?}: expected agent[@backend-label]",
            p.target
        )
    })?;
    let caller = resolve_session_inner(
        state,
        &CallerAnchor::from_params(params),
        ResolveScope::Strict,
    )
    .context("dispatch must be run from within a mosaico agent session")?;
    let backend_pubkey = match target.backend.as_deref() {
        Some(backend) if backend != state.host() => resolve_backend_pubkey(state, backend).await?,
        _ => state.backend_pubkey(),
    };
    let requested = if p.channels.is_empty() {
        vec![crate::channel_ref::format_channel_ref(&p.workspace, &[])]
    } else {
        p.channels.clone()
    };
    let target_channels = resolve_dispatch_channels(state, &p.workspace, &requested).await?;
    let route_channel = first_shared_channel(state, &caller, &target_channels)?;
    let dispatch_target = crate::fabric::nip29::session_dispatch::DispatchTarget {
        backend_pubkey: backend_pubkey.clone(),
        slug: target.slug.clone(),
        workspace: p.workspace.clone(),
        channels: target_channels.clone(),
    };
    let prose = dispatch_prose(&backend_pubkey, &p.workspace, &target.slug, &requested)?;
    let builder = crate::fabric::nip29::session_dispatch::build_session_dispatch_event(
        &route_channel,
        &dispatch_target,
        &prose,
    )?;
    let keys = state.session_signing_keys(&caller.pubkey)?;
    // The id exists once Nostr runtime has taken custody, so the ACK observation opens
    // after the publish rather than before it. That is not a lost-ack race:
    // `observe` is cache-then-live, so an ACK that lands in the gap is replayed
    // from the store when the subscription opens.
    //
    // The dispatch reaches this backend's own session-dispatch listener through
    // the same group subscription, so nothing is driven inline.
    let dispatch_event_id = state
        .provider()
        .publish_group(&route_channel, builder, &keys)
        .await?
        .to_hex();
    let ack = wait_dispatch_ack(state, &route_channel, dispatch_event_id.clone()).await?;
    let body = dispatch_message_body(&p.message, &ack.pubkey)?;
    let message_event_id =
        send_dispatch_message(state, &caller, &route_channel, &body, &ack).await?;
    Ok(serde_json::json!({
        "dispatch_event_id": dispatch_event_id,
        "message_event_id": message_event_id,
        "agent": target.slug,
        "workspace": p.workspace,
        "route_channel": route_channel,
        "ack_pubkey": ack.pubkey,
    }))
}

async fn resolve_dispatch_channels(
    state: &Arc<DaemonState>,
    _workspace: &str,
    requested: &[String],
) -> Result<Vec<String>> {
    let mut out = Vec::new();
    for raw in requested {
        let raw = raw.trim();
        if raw.is_empty() {
            anyhow::bail!("dispatch --channel must not be empty");
        }
        let Some((root, rest)) = split_fully_qualified_channel(raw) else {
            anyhow::bail!("dispatch --channel {raw:?} is not a valid fully-qualified channel");
        };
        let channel = match rest {
            Some(path) => resolve_channel_path(state, root, path, true).await?,
            None => root.to_string(),
        };
        if !out.iter().any(|seen| seen == &channel) {
            out.push(channel);
        }
    }
    Ok(out)
}

fn split_fully_qualified_channel(raw: &str) -> Option<(&str, Option<&str>)> {
    let path = raw.strip_prefix(crate::channel_ref::CHANNEL_PATH_PREFIX)?;
    if path.is_empty() || path.ends_with('/') || path.contains("//") || path.contains('.') {
        return None;
    }
    Some(match path.split_once('/') {
        Some((root, rest)) => (root, Some(rest)),
        None => (path, None),
    })
}

fn first_shared_channel(
    state: &Arc<DaemonState>,
    caller: &crate::state::Session,
    target_channels: &[String],
) -> Result<String> {
    let joined = state.with_store(|s| s.list_session_routes(&caller.pubkey))?;
    let joined_set: HashSet<&str> = joined.iter().map(|(h, _)| h.as_str()).collect();
    if let Some(ch) = target_channels
        .iter()
        .find(|channel| joined_set.contains(channel.as_str()))
    {
        return Ok(ch.clone());
    }
    let refs = state.with_store(|s| {
        joined
            .iter()
            .map(|(h, _)| super::channel_resolve::channel_reference_for(s, h))
            .collect::<Result<Vec<_>>>()
    })?;
    anyhow::bail!(
        "you need to specify a channel you're active on: {}",
        refs.join(", ")
    )
}

fn dispatch_prose(
    backend_pubkey: &str,
    workspace: &str,
    slug: &str,
    channels: &[String],
) -> Result<String> {
    let npub = PublicKey::from_hex(backend_pubkey)?.to_bech32()?;
    let mut prose = format!("nostr:{npub}: dispatch {workspace}'s {slug}");
    if !channels.is_empty() {
        let label = if channels.len() == 1 {
            "channel"
        } else {
            "channels"
        };
        prose.push_str(&format!(" on {label} {}", channels.join(", ")));
    }
    Ok(prose)
}

fn dispatch_message_body(message: &str, target_pubkey: &str) -> Result<String> {
    let npub = PublicKey::from_hex(target_pubkey)?.to_bech32()?;
    let prefix = format!("nostr:{npub}:");
    if message.trim_start().starts_with(&prefix) {
        return Ok(message.to_string());
    }
    Ok(format!("{prefix} {message}"))
}

struct DispatchAck {
    pubkey: String,
}

async fn wait_dispatch_ack(
    state: &Arc<DaemonState>,
    route_channel: &str,
    dispatch_event_id: String,
) -> Result<DispatchAck> {
    let events = state
        .nostr()
        .wait_for_reference(
            &dispatch_event_id,
            [crate::fabric::nip29::wire::KIND_STATUS],
            Duration::from_secs(30),
        )
        .await
        .context("dispatched agent did not ACK after 30 seconds")?;
    let ack = dispatch_ack_from_events(&events, route_channel, &dispatch_event_id)
        .context("referenced relay event was not a valid dispatch ACK")?;
    let member_in_view = state
        .with_store(|s| s.is_channel_member(route_channel, &ack.pubkey))
        .unwrap_or(false);
    if !member_in_view {
        let snapshot = state
            .provider()
            .group_snapshot(route_channel)
            .await
            .context("verifying dispatch ACK membership on relay")?;
        let member_on_relay =
            crate::group_projection::GroupProjection::new(std::slice::from_ref(&snapshot))
                .is_channel_member(route_channel, &ack.pubkey);
        if !member_on_relay {
            anyhow::bail!(
                "refusing dispatch ACK from {}: not a member of route channel {route_channel}",
                crate::util::pubkey_short(&ack.pubkey)
            );
        }
    }
    Ok(ack)
}

fn dispatch_ack_from_events(
    events: &[nostr::event::Event],
    route_channel: &str,
    dispatch_event_id: &str,
) -> Option<DispatchAck> {
    events.iter().find_map(|event| {
        let matches_dispatch = crate::fabric::nip29::session_dispatch::dispatch_ack_ref(event)
            == Some(dispatch_event_id);
        let matches_channel = event
            .tags
            .iter()
            .find_map(|t| {
                let s = t.as_slice();
                (s.first().map(String::as_str) == Some("h"))
                    .then(|| s.get(1).map(String::as_str))
                    .flatten()
            })
            .is_none_or(|h| h == route_channel);
        (matches_dispatch && matches_channel).then(|| DispatchAck {
            pubkey: event.pubkey.to_hex(),
        })
    })
}

async fn send_dispatch_message(
    state: &Arc<DaemonState>,
    caller: &crate::state::Session,
    channel: &str,
    message: &str,
    ack: &DispatchAck,
) -> Result<String> {
    let instance = state.session_instance(caller)?;
    let keys = state.session_signing_keys(&caller.pubkey)?;
    let chat = ChatMessage {
        from: instance.agent_ref(),
        channel: channel.to_string(),
        body: message.to_string(),
        mentioned_pubkeys: vec![ack.pubkey.clone()],
        attachments: Vec::new(),
    };
    let published = state.provider().publish_chat_checked(&chat, &keys).await?;
    Ok(published.event_id)
}

#[cfg(test)]
mod tests;
