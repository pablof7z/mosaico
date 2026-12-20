use super::super::*;
use super::{reject_self_target, SelfTargetAction};
use anyhow::{bail, Context, Result};
use nostr::key::PublicKey;
use nostr::nips::nip19::ToBech32;

#[derive(serde::Deserialize, Default)]
struct ChannelReplyParams {
    id: String,
    message: String,
    #[serde(default)]
    attachments: Vec<crate::attachment::Attachment>,
}

fn parse_params(params: &serde_json::Value) -> Result<ChannelReplyParams> {
    super::params::validate_reply(params)?;
    serde::Deserialize::deserialize(params).context("parsing channel_reply params")
}

pub(in crate::daemon::server) async fn rpc_channel_reply(
    state: &Arc<DaemonState>,
    params: &serde_json::Value,
) -> Result<serde_json::Value> {
    let p = parse_params(params)?;
    if p.id.trim().is_empty() {
        bail!("reply id must not be empty");
    }
    if p.message.trim().is_empty() {
        bail!("reply message must not be empty");
    }
    let prepared_message = super::prepare_outbound_message(&p.message, &p.attachments)?;
    let rec = resolve_session(state, &CallerAnchor::from_params(params))?;
    let original = state
        .view()
        .get_message_by_prefix(p.id.trim())
        .with_context(|| format!("resolving reply id {:?}", p.id.trim()))?
        .with_context(|| format!("message not found for reply id {:?}", p.id.trim()))?;
    reject_self_target(
        &rec.pubkey,
        &original.author_pubkey,
        SelfTargetAction::Reply,
    )?;
    let reply_to = original.message_id.clone();
    let instance = state.session_instance(&rec)?;
    let keys = state.session_signing_keys(&rec.pubkey)?;
    let uploaded_attachments =
        crate::attachment::upload_all(&p.attachments, &[state.config().relay], &keys).await?;
    let body = reply_body(&original.author_pubkey, &prepared_message)?;
    let chat = ChatMessage {
        from: instance.agent_ref(),
        channel: original.channel_h.clone(),
        payload: crate::domain::ChatPayload::Plain {
            body: body.clone(),
            reply_to: Some(reply_to),
        },
        mentioned_pubkeys: vec![original.author_pubkey.clone()],
        attachments: uploaded_attachments.clone(),
    };
    let published = state.provider().publish_chat_checked(&chat, &keys).await?;
    state.record_coordination_action(&rec);
    let local_directory = match crate::attachment_receive::copy_local(
        &state.config().attachment_receive_directory,
        &published.event_id,
        &p.attachments,
    ) {
        Ok(directory) => directory,
        Err(error) => {
            tracing::warn!(
                event_id = published.event_id,
                %error,
                "local attachment copy failed; continuing without a local attachment directory"
            );
            None
        }
    };
    // The accepted write is not routed optimistically. If the relay returns it
    // through the active demand, it drives the same inbound path as every remote reply.
    super::persist_attachment_directory(&published.event_id, || match local_directory.as_ref() {
        Some(directory) => state
            .with_store(|store| store.set_message_attachment_dir(&published.event_id, directory)),
        None => Ok(false),
    });
    let mut notices = super::notice::unhosted_notices(
        state,
        &rec,
        &original.channel_h,
        std::slice::from_ref(&original.author_pubkey),
        false,
        now_secs(),
    );
    let view = state.view();
    notices.extend(state.with_store(|store| {
        super::notice::reply_suspension_notices(store, &view, &original, state.rpc_registry())
    })?);
    let mut result = serde_json::json!({"id": crate::util::short_id(&published.event_id)});
    if !notices.is_empty() {
        result["notices"] = serde_json::json!(notices);
    }
    Ok(result)
}

fn reply_body(author_pubkey: &str, message: &str) -> Result<String> {
    let pk = PublicKey::parse(author_pubkey)
        .with_context(|| format!("invalid author pubkey for reply: {author_pubkey}"))?;
    Ok(format!("nostr:{}: {message}", pk.to_bech32()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_channel_reply_rpc_field_is_rejected() {
        let error = match parse_params(&serde_json::json!({
            "id": "abc123",
            "message": "hello",
            "long_message": true,
        })) {
            Ok(_) => panic!("unknown channel_reply field was accepted"),
            Err(error) => error.to_string(),
        };
        assert!(error.contains("channel_reply received unknown field \"long_message\""));
    }
}
