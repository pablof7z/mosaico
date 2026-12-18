use super::*;
use anyhow::{bail, Context};

pub(super) async fn channel_ask(args: &Value, identity: &Value) -> Result<String> {
    let params = channel_ask_params(args)?;
    let wait_seconds = wait::send_timeout(args)?;
    let send = daemon_identity("channel_send", params, identity).await?;
    let outcome = match wait_seconds {
        Some(timeout_seconds) => Some(wait::for_reply(&send, timeout_seconds, identity).await?),
        None => None,
    };
    crate::channel_render::format_send_result(&send, outcome.as_ref(), crate::util::now_secs())
}

pub(super) async fn channel_answer(args: &Value, identity: &Value) -> Result<String> {
    let params = channel_answer_params(args)?;
    let v = daemon_identity("channel_answer", params, identity).await?;
    Ok(crate::channel_render::format_answer_result(&v))
}

pub(super) fn channel_ask_params(args: &Value) -> Result<Value> {
    const ALLOWED: &[&str] = &[
        "message",
        "questions",
        "channel",
        "tags",
        "force",
        "seconds",
    ];
    let object = args
        .as_object()
        .context("mosaico.channel_ask arguments must be an object")?;
    if let Some(unknown) = object.keys().find(|key| !ALLOWED.contains(&key.as_str())) {
        bail!("unsupported mosaico.channel_ask argument {unknown:?}");
    }
    let raw_questions = args
        .get("questions")
        .context("missing required argument: questions")?;
    let questions: Vec<nip29_questions::Question> =
        serde_json::from_value(raw_questions.clone()).context("parsing questions")?;
    let validated = nip29_questions::validate_questions(&questions)
        .map_err(|e| anyhow::anyhow!("invalid questions: {e}"))?;
    if validated.is_empty() {
        bail!("questions must contain at least one question");
    }
    Ok(json!({
        "message": required_string(args, "message")?,
        "attachments": [],
        "tags": args.get("tags").and_then(Value::as_array).cloned().unwrap_or_default(),
        "force": args.get("force").and_then(Value::as_bool).unwrap_or(false),
        "channel": opt_string(args, "channel"),
        "wait_intent": args.get("seconds").is_some(),
        "questions": validated,
    }))
}

pub(super) fn channel_answer_params(args: &Value) -> Result<Value> {
    const ALLOWED: &[&str] = &["id", "answers", "content"];
    let object = args
        .as_object()
        .context("mosaico.channel_answer arguments must be an object")?;
    if let Some(unknown) = object.keys().find(|key| !ALLOWED.contains(&key.as_str())) {
        bail!("unsupported mosaico.channel_answer argument {unknown:?}");
    }
    let raw_answers = args
        .get("answers")
        .context("missing required argument: answers")?;
    let answers: Vec<nip29_questions::QuestionAnswer> =
        serde_json::from_value(raw_answers.clone()).context("parsing answers")?;
    if answers.is_empty() {
        bail!("answers must contain at least one answer");
    }
    let mut payload = json!({
        "id": required_string(args, "id")?,
        "answers": answers,
    });
    if let Some(content) = opt_string(args, "content") {
        payload["content"] = Value::String(content);
    }
    Ok(payload)
}
