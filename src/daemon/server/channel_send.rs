use super::chat_target::resolve_chat_target;
use super::resolution::work_root_for;
use super::*;
use crate::util::CHANNEL_MESSAGE_CHAR_LIMIT;
use anyhow::bail;

mod answer;
mod body;
mod mention_guard;
mod notice;
mod params;
mod react;
mod recipient;
mod reply;
mod session;
#[cfg(test)]
mod tests;
pub(in crate::daemon::server) use answer::rpc_channel_answer;
pub(in crate::daemon::server) use params::caller_params;
#[cfg(test)]
pub(crate) use params::{
    caller_params as channel_send_caller_params, validate_answer, validate_reply, validate_send,
};
pub(in crate::daemon::server) use react::rpc_channel_react;
pub(in crate::daemon::server) use recipient::resolve_recipient;
use recipient::TaggedRecipient;
pub(in crate::daemon::server) use reply::rpc_channel_reply;
pub(in crate::daemon::server) use session::rpc_session_send;

pub(super) enum SelfTargetAction<'a> {
    Reply,
    Tag(&'a str),
}

pub(super) fn reject_self_target(
    sender_pubkey: &str,
    target_pubkey: &str,
    action: SelfTargetAction<'_>,
) -> Result<()> {
    if sender_pubkey != target_pubkey {
        return Ok(());
    }
    match action {
        SelfTargetAction::Reply => bail!(
            "you are trying to reply to your own message; replying to yourself is not allowed. \
             This is probably a mistake; did you mean to reply to someone else's message?"
        ),
        SelfTargetAction::Tag(label) => bail!(
            "you are trying to --tag yourself ({label}); tagging yourself is not allowed. \
             This is probably a mistake; did you mean to tag a different agent?"
        ),
    }
}

const COORDINATION_GUIDE: &str = "~/.agents/skills/mosaico/references/coordination-guide.md";

#[derive(serde::Deserialize, Default)]
pub(in crate::daemon::server) struct ChannelSendParams {
    message: String,
    #[serde(default)]
    attachments: Vec<crate::attachment::Attachment>,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    force: bool,
    #[serde(default)]
    channel: Option<String>,
    #[serde(default)]
    wait_intent: bool,
    #[serde(default)]
    questions: Vec<nip29_questions::Question>,
}

fn parse_params(params: &serde_json::Value) -> Result<ChannelSendParams> {
    self::params::validate_send(params)?;
    serde::Deserialize::deserialize(params).context("parsing channel_send params")
}

fn validate_authored_message(message: &str) -> Result<()> {
    if message.chars().count() > CHANNEL_MESSAGE_CHAR_LIMIT {
        bail!(
            "your message is too long; keep authored chat under \
             {CHANNEL_MESSAGE_CHAR_LIMIT} characters. Put detailed material in a file and send \
             it with --attach FILE. Read {COORDINATION_GUIDE}"
        );
    }
    Ok(())
}

fn prepare_outbound_message(
    message: &str,
    attachments: &[crate::attachment::Attachment],
) -> Result<String> {
    validate_authored_message(message)?;
    crate::attachment::prepare_message(message, attachments)
}

fn persist_attachment_directory(event_id: &str, persist: impl FnOnce() -> Result<bool>) {
    if let Err(error) = persist() {
        tracing::warn!(
            event_id,
            %error,
            "local attachments were copied but their directory could not be persisted; \
             continuing without a local attachment directory"
        );
    }
}

fn chat_publish_scope(
    selected_destination: &str,
    pinned_destination: Option<&str>,
    mention_channel: Option<&str>,
) -> String {
    pinned_destination
        .or(mention_channel)
        .unwrap_or(selected_destination)
        .to_string()
}

pub(in crate::daemon::server) async fn rpc_channel_send(
    state: &Arc<DaemonState>,
    params: &serde_json::Value,
) -> Result<serde_json::Value> {
    let p = parse_params(params)?;
    let validated_questions =
        nip29_questions::validate_questions(&p.questions).map_err(|e| anyhow::anyhow!(e))?;
    let prepared_message = prepare_outbound_message(&p.message, &p.attachments)?;
    mention_guard::check(&p.message, &p.tags, p.force)?;
    let anchor = CallerAnchor::from_params(params);
    let rec = resolve_session(state, &anchor)?;
    let target = resolve_chat_target(state, &rec, p.channel.as_deref(), "channel send")?;
    // `--channel` is destination selection only. When present it pins the event
    // to that channel; it never changes caller identity or message content.
    let destination = target.channel_h;
    super::mcp_actor::ensure_membership_if_actor(state, &rec, &destination).await?;
    let pinned_destination = target.explicit.then_some(destination.clone());
    let view = state.view();
    let mut tagged = Vec::new();
    for raw in &p.tags {
        let label = raw.trim().trim_start_matches('@');
        if label.is_empty() {
            bail!("tag must not be empty");
        }
        let target = state
            .with_store(|s| resolve_recipient(s, &view, &destination, &state.host(), label))
            .with_context(|| format!("resolving --tag {raw:?}"))?;
        reject_self_target(&rec.pubkey, &target.pubkey, SelfTargetAction::Tag(label))?;
        let same_work_root = state.with_store(|s| -> Result<bool> {
            Ok(work_root_for(s, &view, &destination)? == work_root_for(s, &view, &target.channel)?)
        })?;
        if target.channel != destination && !same_work_root {
            let (target_ref, destination_ref) = state.with_store(|store| {
                (
                    channel_resolve::channel_reference_for(store, &view, &target.channel),
                    channel_resolve::channel_reference_for(store, &view, &destination),
                )
            });
            bail!(
                "tagged agent is in channel {}, but this chat is for channel {}",
                target_ref?,
                destination_ref?
            );
        }
        if tagged
            .iter()
            .any(|entry: &TaggedRecipient| entry.pubkey == target.pubkey)
        {
            continue;
        }
        tagged.push(TaggedRecipient {
            label: label.to_string(),
            pubkey: target.pubkey,
            channel: target.channel,
        });
    }
    let mentioned_pubkeys = tagged
        .iter()
        .map(|target| target.pubkey.clone())
        .collect::<Vec<_>>();
    let publish_scope = chat_publish_scope(
        &destination,
        pinned_destination.as_deref(),
        tagged.first().map(|target| target.channel.as_str()),
    );
    let channel_ref = state.with_store(|store| {
        super::channel_resolve::channel_reference_for(store, &view, &publish_scope)
    })?;
    let ambient_prefix_notice = if p.tags.is_empty() && !p.force {
        let backend_pubkey = state.backend_pubkey();
        match state.with_store(|store| {
            notice::untagged_agent_prefix(
                store,
                &view,
                &p.message,
                &publish_scope,
                channel_ref.clone(),
                &rec.pubkey,
                &backend_pubkey,
                state.rpc_registry(),
            )
        }) {
            Ok(n) => n,
            Err(error) => {
                tracing::debug!(%error, "optional untagged-recipient notice unavailable");
                None
            }
        }
    } else {
        None
    };

    // The authored text limit and every label check have passed before the
    // first upload, so an overlong/unsafe request cannot orphan a Blossom blob.
    let instance = state.session_instance(&rec)?;
    let chat_signing_keys = state.session_signing_keys(&rec.pubkey)?;
    let relays = vec![state.config().relay];
    let uploaded_attachments =
        crate::attachment::upload_all(&p.attachments, &relays, &chat_signing_keys).await?;
    let formatted = body::format_tagged_body(&prepared_message, &tagged)?;
    let body_to_send = formatted.wire;
    let payload = if validated_questions.is_empty() {
        crate::domain::ChatPayload::Plain {
            body: body_to_send.clone(),
            reply_to: None,
        }
    } else {
        crate::domain::ChatPayload::Questions {
            body: body_to_send.clone(),
            questions: validated_questions,
        }
    };
    let chat = ChatMessage {
        from: instance.agent_ref(),
        channel: publish_scope.clone(),
        payload,
        mentioned_pubkeys: mentioned_pubkeys.clone(),
        attachments: uploaded_attachments.clone(),
    };
    let published = state
        .provider()
        .publish_chat_checked(&chat, &chat_signing_keys)
        .await?;
    let event_id = published.event_id;
    let local_directory = match crate::attachment_receive::copy_local(
        &state.config().attachment_receive_directory,
        &event_id,
        &p.attachments,
    ) {
        Ok(directory) => directory,
        Err(error) => {
            tracing::warn!(
                event_id,
                %error,
                "local attachment copy failed; continuing without a local attachment directory"
            );
            None
        }
    };
    // Publish acceptance is not observation. Keep only the product-local file
    // path here; the Nostr runtime Added row is the sole trigger for message routing.
    persist_attachment_directory(&event_id, || match local_directory.as_ref() {
        Some(directory) => {
            state.with_store(|store| store.set_message_attachment_dir(&event_id, directory))
        }
        None => Ok(false),
    });

    let mut notices = Vec::new();
    if let Some(label) = formatted.stripped_label {
        notices.push(notice::redundant_prefix(label));
    }
    if let Some(n) = notice::ack_like(&formatted.message) {
        notices.push(n);
    }
    if let Some(n) = ambient_prefix_notice {
        notices.push(n);
    }
    notices.extend(notice::unhosted_notices(
        state,
        &rec,
        &publish_scope,
        &mentioned_pubkeys,
        p.wait_intent,
        now_secs(),
    ));
    let view = state.view();
    notices.extend(state.with_store(|store| {
        notice::suspension_notices(store, &view, &tagged, state.rpc_registry())
    })?);
    let mut result = serde_json::json!({"id": crate::util::short_id(&event_id)});
    if !notices.is_empty() {
        result["notices"] = serde_json::json!(notices);
    }
    Ok(result)
}
