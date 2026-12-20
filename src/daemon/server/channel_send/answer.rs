use super::super::*;
use anyhow::{bail, Context, Result};

#[derive(serde::Deserialize, Default)]
struct ChannelAnswerParams {
    id: String,
    #[serde(default)]
    answers: Vec<nip29_questions::QuestionAnswer>,
    #[serde(default)]
    content: Option<String>,
}

fn parse_params(params: &serde_json::Value) -> Result<ChannelAnswerParams> {
    super::params::validate_answer(params)?;
    serde::Deserialize::deserialize(params).context("parsing channel_answer params")
}

pub(in crate::daemon::server) async fn rpc_channel_answer(
    state: &Arc<DaemonState>,
    params: &serde_json::Value,
) -> Result<serde_json::Value> {
    let p = parse_params(params)?;
    let id = p.id.trim();
    if id.is_empty() {
        bail!("question message id must not be empty");
    }
    let rec = resolve_session(state, &CallerAnchor::from_params(params))?;
    let original = state
        .view()
        .get_message_by_prefix(id)
        .with_context(|| format!("resolving question id {id:?}"))?
        .with_context(|| format!("message not found for question id {id:?}"))?;
    if original.questions.is_empty() {
        bail!(
            "message {} has no structured questions to answer",
            crate::util::short_id(&original.message_id)
        );
    }
    if !nip29_questions::valid_question_answers(&original.questions, &p.answers) {
        bail!(
            "answers do not satisfy the structured questions on message {}",
            crate::util::short_id(&original.message_id)
        );
    }
    let content = p
        .content
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| nip29_questions::format_answer_content(&original.questions, &p.answers));
    let contribution =
        nip29_questions::AnswerContribution::new(original.message_id.clone(), content, p.answers)
            .map_err(|e| anyhow::anyhow!(e))?;

    let mentioned_pubkeys = if original.author_pubkey != rec.pubkey {
        vec![original.author_pubkey.clone()]
    } else {
        Vec::new()
    };
    let instance = state.session_instance(&rec)?;
    let keys = state.session_signing_keys(&rec.pubkey)?;
    let chat = ChatMessage {
        from: instance.agent_ref(),
        channel: original.channel_h.clone(),
        payload: crate::domain::ChatPayload::Answer(contribution.clone()),
        mentioned_pubkeys,
        attachments: Vec::new(),
    };
    let published = state.provider().publish_chat_checked(&chat, &keys).await?;
    state.record_coordination_action(&rec);
    let view = state.view();
    let channel_ref = state.with_store(|store| {
        super::super::channel_resolve::channel_reference_for(store, &view, &original.channel_h)
    })?;
    Ok(serde_json::json!({
        "id": crate::util::short_id(&published.event_id),
        "channel": channel_ref,
        "answers": contribution.answers(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_channel_answer_rpc_field_is_rejected() {
        let error = match parse_params(&serde_json::json!({
            "id": "abc123",
            "answers": [],
            "extra": true,
        })) {
            Ok(_) => panic!("unknown channel_answer field was accepted"),
            Err(error) => error.to_string(),
        };
        assert!(error.contains("channel_answer received unknown field \"extra\""));
    }
}
