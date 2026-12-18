use super::*;
use anyhow::{bail, Context, Result};
use nip29_questions::{Question, QuestionKind, QuestionOption};
use std::collections::BTreeSet;

pub(in crate::cli) struct ChannelAskRequest {
    pub message: Option<String>,
    pub questions_json: Option<String>,
    pub id: Option<String>,
    pub title: Option<String>,
    pub short_title: Option<String>,
    pub description: Option<String>,
    pub options: Vec<String>,
    pub multiple: bool,
    pub freeform: bool,
    pub tags: Vec<String>,
    pub force: bool,
    pub channel: Option<String>,
    pub wait: Option<u64>,
}

pub(in crate::cli) async fn channel_ask(req: ChannelAskRequest) -> Result<()> {
    let (message, questions) = resolve_ask_payload(&req)?;
    let wait_intent = req.wait.is_some();
    let params = crate::cli::rpc_params(serde_json::json!({
        "message": message,
        "attachments": [],
        "tags": req.tags,
        "force": req.force,
        "channel": req.channel,
        "wait_intent": wait_intent,
        "questions": questions,
    }));
    let v = daemon_call_async("channel_send", params).await?;
    super::notices::print_send_notices(&v)?;
    if let Some(timeout_secs) = req.wait {
        return super::wait::wait_for_reply(&v, timeout_secs).await;
    }
    let id = v["id"].as_str().unwrap_or("?");
    println!("sent question {id}");
    Ok(())
}

pub(crate) fn resolve_ask_payload(req: &ChannelAskRequest) -> Result<(String, Vec<Question>)> {
    let questions = match (&req.questions_json, &req.title) {
        (Some(spec), None) => parse_questions_json_spec(spec)?,
        (None, Some(title)) => vec![build_single_question(
            req.id.as_deref(),
            title,
            req.short_title.as_deref(),
            req.description.as_deref(),
            &req.options,
            req.multiple,
            req.freeform,
        )?],
        (Some(_), Some(_)) => bail!("pass either --questions-json or --title, not both"),
        (None, None) => bail!("pass either --questions-json or --title"),
    };
    let validated = nip29_questions::validate_questions(&questions)
        .map_err(|e| anyhow::anyhow!("invalid questions: {e}"))?;
    if validated.is_empty() {
        bail!("at least one question is required");
    }
    let message = match &req.message {
        Some(raw) if !raw.trim().is_empty() => expand_message_argument_newlines(raw.clone()),
        _ => validated[0].title.clone(),
    };
    Ok((message, validated))
}

fn parse_questions_json_spec(spec: &str) -> Result<Vec<Question>> {
    let raw = if spec == "-" {
        let mut buf = String::new();
        io::stdin()
            .read_to_string(&mut buf)
            .context("reading --questions-json from stdin")?;
        buf
    } else if let Some(path) = spec.strip_prefix('@') {
        std::fs::read_to_string(path)
            .with_context(|| format!("reading --questions-json from {path:?}"))?
    } else {
        spec.to_string()
    };
    let value: serde_json::Value =
        serde_json::from_str(&raw).context("parsing --questions-json")?;
    if value.is_array() {
        serde_json::from_value(value).context("decoding questions array")
    } else if value.is_object() {
        let single: Question = serde_json::from_value(value).context("decoding question object")?;
        Ok(vec![single])
    } else {
        bail!("--questions-json must be a JSON array of questions or a single question object")
    }
}

fn build_single_question(
    id: Option<&str>,
    title: &str,
    short_title: Option<&str>,
    description: Option<&str>,
    raw_options: &[String],
    multiple: bool,
    freeform: bool,
) -> Result<Question> {
    if multiple && freeform {
        bail!("--multiple and --freeform cannot be used together");
    }
    let kind = if freeform {
        QuestionKind::Freeform
    } else if multiple {
        QuestionKind::MultipleChoice
    } else {
        QuestionKind::SingleChoice
    };
    let mut used_ids = BTreeSet::new();
    let mut options = Vec::with_capacity(raw_options.len());
    for (index, raw) in raw_options.iter().enumerate() {
        options.push(parse_option_spec(raw, index, &mut used_ids)?);
    }
    Ok(Question {
        id: id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("q1")
            .to_string(),
        kind,
        short_title: short_title.unwrap_or_default().trim().to_string(),
        title: title.trim().to_string(),
        description: description
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        options,
    })
}

fn parse_option_spec(
    raw: &str,
    index: usize,
    used_ids: &mut BTreeSet<String>,
) -> Result<QuestionOption> {
    let (head, description) = match raw.split_once("::") {
        Some((h, d)) => (
            h.trim(),
            Some(d.trim().to_string()).filter(|s| !s.is_empty()),
        ),
        None => (raw.trim(), None),
    };
    if head.is_empty() {
        bail!("option {} must not be empty", index + 1);
    }
    let (explicit_id, title) = match head.split_once('=') {
        Some((left, right))
            if nip29_questions::valid_identifier(left.trim()).is_some()
                && !right.trim().is_empty() =>
        {
            (Some(left.trim().to_string()), right.trim().to_string())
        }
        _ => (None, head.to_string()),
    };
    let id = match explicit_id {
        Some(id) => {
            if !used_ids.insert(id.clone()) {
                bail!("duplicate option id '{id}'");
            }
            id
        }
        None => unique_slug(&title, index, used_ids),
    };
    Ok(QuestionOption {
        id,
        title,
        description,
    })
}

fn unique_slug(title: &str, index: usize, used_ids: &mut BTreeSet<String>) -> String {
    let mut base = String::new();
    let mut prev_sep = false;
    for ch in title.chars() {
        if ch.is_ascii_alphanumeric() {
            base.push(ch.to_ascii_lowercase());
            prev_sep = false;
        } else if !prev_sep && !base.is_empty() {
            base.push('_');
            prev_sep = true;
        }
    }
    while base.ends_with('_') {
        base.pop();
    }
    if base.is_empty() {
        base = format!("opt_{}", index + 1);
    }
    if base.len() > nip29_questions::MAX_ID_BYTES {
        base.truncate(nip29_questions::MAX_ID_BYTES);
    }
    if used_ids.insert(base.clone()) {
        return base;
    }
    for suffix in 2.. {
        let suffix_part = format!("_{suffix}");
        let max_base = nip29_questions::MAX_ID_BYTES.saturating_sub(suffix_part.len());
        let candidate = format!("{}{suffix_part}", &base[..base.len().min(max_base)]);
        if used_ids.insert(candidate.clone()) {
            return candidate;
        }
    }
    unreachable!()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_single_choice_with_auto_slug_and_explicit_ids_and_descriptions() {
        let req = ChannelAskRequest {
            message: None,
            questions_json: None,
            id: Some("rollout".into()),
            title: Some("Which rollout should we use?".into()),
            short_title: Some("Rollout".into()),
            description: Some("Pick exposure".into()),
            options: vec![
                "Progressive::Start small".into(),
                "all_at_once=All at once::Ship to everyone".into(),
            ],
            multiple: false,
            freeform: false,
            tags: Vec::new(),
            force: false,
            channel: None,
            wait: None,
        };
        let (msg, questions) = resolve_ask_payload(&req).unwrap();
        assert_eq!(msg, "Which rollout should we use?");
        assert_eq!(questions.len(), 1);
        assert_eq!(questions[0].id, "rollout");
        assert_eq!(questions[0].kind, QuestionKind::SingleChoice);
        assert_eq!(questions[0].options[0].id, "progressive");
        assert_eq!(
            questions[0].options[0].description.as_deref(),
            Some("Start small")
        );
        assert_eq!(questions[0].options[1].id, "all_at_once");
        assert_eq!(questions[0].options[1].title, "All at once");
        assert_eq!(
            questions[0].options[1].description.as_deref(),
            Some("Ship to everyone")
        );
    }

    #[test]
    fn parses_questions_json_array() {
        let json = r#"[{"id":"q1","kind":"freeform","title":"Any notes?"}]"#;
        let req = ChannelAskRequest {
            message: Some("Please weigh in".into()),
            questions_json: Some(json.into()),
            id: None,
            title: None,
            short_title: None,
            description: None,
            options: Vec::new(),
            multiple: false,
            freeform: false,
            tags: Vec::new(),
            force: false,
            channel: None,
            wait: None,
        };
        let (msg, questions) = resolve_ask_payload(&req).unwrap();
        assert_eq!(msg, "Please weigh in");
        assert_eq!(questions.len(), 1);
        assert_eq!(questions[0].kind, QuestionKind::Freeform);
    }

    #[test]
    fn unique_slug_collision_never_exceeds_max_id_bytes() {
        let long_label = "a".repeat(80);
        let req = ChannelAskRequest {
            message: None,
            questions_json: None,
            id: Some("q1".into()),
            title: Some("Pick one".into()),
            short_title: None,
            description: None,
            options: vec![long_label.clone(), long_label],
            multiple: false,
            freeform: false,
            tags: Vec::new(),
            force: false,
            channel: None,
            wait: None,
        };
        let (_, questions) = resolve_ask_payload(&req).unwrap();
        assert_eq!(questions[0].options.len(), 2);
        assert_ne!(questions[0].options[0].id, questions[0].options[1].id);
        assert!(questions[0].options[0].id.len() <= nip29_questions::MAX_ID_BYTES);
        assert!(questions[0].options[1].id.len() <= nip29_questions::MAX_ID_BYTES);
        assert!(nip29_questions::validate_questions(&questions).is_ok());
    }
}
