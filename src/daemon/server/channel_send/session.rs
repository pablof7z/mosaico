use super::super::*;
use super::{
    body, reject_self_target, validate_authored_message, SelfTargetAction, TaggedRecipient,
};
use nostr::key::Keys;
use serde::Deserialize;

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct SessionSendParams<'a> {
    target: &'a str,
    nsec: &'a str,
    message: &'a str,
}

pub(in crate::daemon::server) async fn rpc_session_send(
    state: &Arc<DaemonState>,
    params: &serde_json::Value,
) -> Result<serde_json::Value> {
    let params = SessionSendParams::deserialize(params)
        .map_err(|_| anyhow::anyhow!("invalid session_send parameters"))?;
    let keys = Keys::parse(params.nsec)
        .map_err(|_| anyhow::anyhow!("invalid --nsec; expected a bech32 nsec or hex secret key"))?;
    anyhow::ensure!(
        !params.message.trim().is_empty(),
        "message must not be empty"
    );
    validate_authored_message(params.message)?;

    let target = state.with_store(|store| resolve_target(store, params.target))?;
    let signer = keys.public_key().to_hex();
    reject_self_target(
        &signer,
        &target.pubkey,
        SelfTargetAction::Tag(&target.label),
    )?;
    let formatted = body::format_tagged_body(params.message, std::slice::from_ref(&target))?;
    anyhow::ensure!(
        !formatted.message.trim().is_empty(),
        "message must not be empty"
    );

    let chat = ChatMessage {
        from: crate::domain::AgentRef::new(signer, ""),
        channel: target.channel,
        body: formatted.wire,
        mentioned_pubkeys: vec![target.pubkey.clone()],
        attachments: Vec::new(),
    };
    let published = state.provider().publish_chat_checked(&chat, &keys).await?;
    Ok(serde_json::json!({
        "id": published.event_id,
        "channel": chat.channel,
        "handle": target.label,
        "pubkey": target.pubkey,
    }))
}

fn resolve_target(store: &crate::state::Store, selector: &str) -> Result<TaggedRecipient> {
    let session = super::super::resolution::resolve_public_session(store, selector)?
        .with_context(|| format!("no local session matching {selector:?}"))?;
    let identity = store
        .session_identity(&session.pubkey)?
        .context("target session has no public identity")?;
    let routes = store.list_session_routes(&session.pubkey)?;
    // A dedicated session room takes precedence over passive workspace joins.
    let room = crate::util::session_room_id(&session.pubkey);
    let channel = [room.as_str(), session.work_root.as_str()]
        .into_iter()
        .find_map(|preferred| routes.iter().find(|(channel, _)| channel == preferred))
        .or(match routes.as_slice() {
            [only] => Some(only),
            _ => None,
        })
        .with_context(|| {
            if routes.is_empty() {
                format!("session @{} has no joined channel", identity.handle)
            } else {
                format!(
                    "session @{} has multiple joined channels and no primary channel",
                    identity.handle
                )
            }
        })?;
    Ok(TaggedRecipient {
        label: identity.handle,
        pubkey: session.pubkey,
        channel: channel.0.clone(),
    })
}
