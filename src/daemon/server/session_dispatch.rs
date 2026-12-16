use super::*;
use anyhow::Context;
use nostr::key::{Keys, PublicKey};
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
    #[serde(default)]
    nsec: Option<String>,
}

enum DispatchCaller {
    Session {
        session: Box<crate::state::Session>,
        from: crate::domain::AgentRef,
        keys: Keys,
    },
    Standalone {
        pubkey: String,
        keys: Keys,
    },
}

impl DispatchCaller {
    fn keys(&self) -> &Keys {
        match self {
            Self::Session { keys, .. } | Self::Standalone { keys, .. } => keys,
        }
    }

    fn sender_ref(&self) -> crate::domain::AgentRef {
        match self {
            Self::Session { from, .. } => from.clone(),
            Self::Standalone { pubkey, .. } => crate::domain::AgentRef::new(pubkey.clone(), ""),
        }
    }

    fn create_missing_channels(&self) -> bool {
        matches!(self, Self::Session { .. })
    }
}

fn resolve_dispatch_caller(
    state: &Arc<DaemonState>,
    params: &serde_json::Value,
    nsec: Option<&str>,
) -> Result<DispatchCaller> {
    if let Some(raw_nsec) = nsec {
        let keys = Keys::parse(raw_nsec.trim()).map_err(|_| {
            anyhow::anyhow!("invalid --nsec; expected a bech32 nsec or hex secret key")
        })?;
        let pubkey = keys.public_key().to_hex();
        return Ok(DispatchCaller::Standalone { pubkey, keys });
    }
    let session = resolve_session(state, &CallerAnchor::from_params(params)).context(
        "dispatch must be run from within a mosaico agent session (or pass --nsec / --nsec-file)",
    )?;
    let from = state.session_instance(&session)?.agent_ref();
    let keys = state.session_signing_keys(&session.pubkey)?;
    Ok(DispatchCaller::Session {
        session: Box::new(session),
        from,
        keys,
    })
}

pub(super) async fn rpc_dispatch(
    state: &Arc<DaemonState>,
    params: &serde_json::Value,
) -> Result<serde_json::Value> {
    let p: DispatchParams = serde_json::from_value(params.clone())
        .map_err(|_| anyhow::anyhow!("invalid dispatch parameters"))?;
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
    let caller = resolve_dispatch_caller(state, params, p.nsec.as_deref())?;
    let backend_pubkey = match target.backend.as_deref() {
        Some(backend) if backend != state.host() => resolve_backend_pubkey(state, backend).await?,
        _ => state.backend_pubkey(),
    };
    let requested = if p.channels.is_empty() {
        vec![crate::channel_ref::format_channel_ref(&p.workspace, &[])]
    } else {
        p.channels.clone()
    };
    let target_channels = resolve_dispatch_channels(
        state,
        &p.workspace,
        &requested,
        caller.create_missing_channels(),
    )
    .await?;
    let route_channel = match &caller {
        DispatchCaller::Session { session, .. } => {
            first_shared_channel(state, session, &target_channels)?
        }
        DispatchCaller::Standalone { pubkey, .. } => {
            first_authorized_channel(state, pubkey, &target_channels).await?
        }
    };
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
    // The id exists once Nostr runtime has taken custody, so the ACK observation opens
    // after the publish rather than before it. That is not a lost-ack race:
    // `observe` is cache-then-live, so an ACK that lands in the gap is replayed
    // from the store when the subscription opens.
    //
    // The dispatch reaches this backend's own session-dispatch listener through
    // the same group subscription, so nothing is driven inline.
    let dispatch_event_id = state
        .provider()
        .publish_group(&route_channel, builder, caller.keys())
        .await?
        .to_hex();
    let ack = wait_dispatch_ack(state, &route_channel, dispatch_event_id.clone()).await?;
    let body = dispatch_message_body(&p.message, &ack.pubkey)?;
    let message_event_id = send_dispatch_message(
        state,
        caller.sender_ref(),
        caller.keys(),
        &route_channel,
        &body,
        &ack,
    )
    .await?;
    let channel_ref = state
        .with_store(|s| super::channel_resolve::channel_reference_for(s, &route_channel))
        .unwrap_or_else(|_| crate::channel_ref::format_channel_ref(&route_channel, &[]));
    Ok(serde_json::json!({
        "dispatch_event_id": dispatch_event_id,
        "message_event_id": message_event_id,
        "agent": target.slug,
        "workspace": p.workspace,
        "channel": channel_ref,
        "route_channel": route_channel,
        "handle": ack.handle,
        "pubkey": ack.pubkey,
    }))
}

async fn resolve_dispatch_channels(
    state: &Arc<DaemonState>,
    _workspace: &str,
    requested: &[String],
    create_if_absent: bool,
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
            Some(path) => resolve_channel_path(state, root, path, create_if_absent).await?,
            None => root.to_string(),
        };
        if !out.iter().any(|seen| seen == &channel) {
            out.push(channel);
        }
    }
    Ok(out)
}

async fn first_authorized_channel(
    state: &Arc<DaemonState>,
    signer: &str,
    target_channels: &[String],
) -> Result<String> {
    let mut first_err = None;
    for channel in target_channels {
        match state
            .provider()
            .verify_publish_scope(channel, signer, true)
            .await
        {
            Ok(()) => return Ok(channel.clone()),
            Err(err) => {
                if first_err.is_none() {
                    first_err = Some(err);
                }
            }
        }
    }
    Err(first_err.unwrap_or_else(|| {
        anyhow::anyhow!("dispatch requires at least one channel the signer belongs to")
    }))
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
    handle: Option<String>,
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
    let mut ack = dispatch_ack_from_events(&events, route_channel, &dispatch_event_id)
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
    if ack.handle.is_none() {
        ack.handle = state
            .with_store(|s| s.handle_for_pubkey(&ack.pubkey))
            .ok()
            .flatten();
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
        let mut h_tags = event.tags.iter().filter_map(|t| {
            let s = t.as_slice();
            (s.first().map(String::as_str) == Some("h"))
                .then(|| s.get(1).map(String::as_str))
                .flatten()
        });
        let matches_channel = match h_tags.next() {
            None => true,
            Some(first) => first == route_channel || h_tags.any(|h| h == route_channel),
        };
        let handle = event.tags.iter().find_map(|t| {
            let s = t.as_slice();
            (s.first().map(String::as_str) == Some("slug"))
                .then(|| s.get(1).map(|v| v.trim()))
                .flatten()
                .filter(|v| !v.is_empty())
                .map(ToString::to_string)
        });
        (matches_dispatch && matches_channel).then(|| DispatchAck {
            pubkey: event.pubkey.to_hex(),
            handle,
        })
    })
}

async fn send_dispatch_message(
    state: &Arc<DaemonState>,
    from: crate::domain::AgentRef,
    keys: &Keys,
    channel: &str,
    message: &str,
    ack: &DispatchAck,
) -> Result<String> {
    let chat = ChatMessage {
        from,
        channel: channel.to_string(),
        body: message.to_string(),
        mentioned_pubkeys: vec![ack.pubkey.clone()],
        attachments: Vec::new(),
    };
    let published = state.provider().publish_chat_checked(&chat, keys).await?;
    Ok(published.event_id)
}

#[cfg(test)]
mod tests;
