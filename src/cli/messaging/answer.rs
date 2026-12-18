use super::*;
use anyhow::{bail, Context, Result};
use nip29_questions::QuestionAnswer;

pub(in crate::cli) struct ChannelAnswerRequest {
    pub id: String,
    pub answers: Vec<String>,
    pub answers_json: Option<String>,
    pub content: Option<String>,
    pub json: bool,
}

pub(in crate::cli) async fn channel_answer(req: ChannelAnswerRequest) -> Result<()> {
    let parsed = resolve_answers(&req.answers, req.answers_json.as_deref())?;
    let mut payload = serde_json::json!({
        "id": req.id,
        "answers": parsed,
    });
    if let Some(content) = req.content.filter(|s| !s.trim().is_empty()) {
        payload["content"] = serde_json::Value::String(expand_message_argument_newlines(content));
    }
    let params = crate::cli::rpc_params(payload);
    let v = daemon_call_async("channel_answer", params).await?;
    if req.json {
        println!("{}", serde_json::to_string_pretty(&v)?);
    } else {
        let id = v["id"].as_str().unwrap_or("?");
        println!("sent answer {id}");
    }
    Ok(())
}

pub(crate) fn resolve_answers(
    specs: &[String],
    answers_json: Option<&str>,
) -> Result<Vec<QuestionAnswer>> {
    match (specs.is_empty(), answers_json) {
        (true, Some(spec)) => parse_answers_json_spec(spec),
        (false, None) => parse_answer_specs(specs),
        (false, Some(_)) => bail!("pass either --answer or --answers-json, not both"),
        (true, None) => bail!("pass either --answer QID=VALUE or --answers-json"),
    }
}

fn parse_answers_json_spec(spec: &str) -> Result<Vec<QuestionAnswer>> {
    let raw = if spec == "-" {
        let mut buf = String::new();
        io::stdin()
            .read_to_string(&mut buf)
            .context("reading --answers-json from stdin")?;
        buf
    } else if let Some(path) = spec.strip_prefix('@') {
        std::fs::read_to_string(path)
            .with_context(|| format!("reading --answers-json from {path:?}"))?
    } else {
        spec.to_string()
    };
    let value: serde_json::Value = serde_json::from_str(&raw).context("parsing --answers-json")?;
    let answers: Vec<QuestionAnswer> = if value.is_array() {
        serde_json::from_value(value).context("decoding answers array")?
    } else if value.is_object() {
        let single: QuestionAnswer =
            serde_json::from_value(value).context("decoding answer object")?;
        vec![single]
    } else {
        bail!("--answers-json must be a JSON array of answers or a single answer object")
    };
    if answers.is_empty() {
        bail!("at least one answer is required");
    }
    Ok(answers)
}

pub(crate) fn parse_answer_specs(specs: &[String]) -> Result<Vec<QuestionAnswer>> {
    if specs.is_empty() {
        bail!("at least one --answer QID=VALUE is required");
    }
    let mut out: Vec<QuestionAnswer> = Vec::new();
    for raw in specs {
        let Some((qid, rhs)) = raw.split_once('=') else {
            bail!("invalid --answer {raw:?}: expected QID=VALUE");
        };
        let question_id = qid.trim();
        if nip29_questions::valid_identifier(question_id).is_none() {
            bail!("invalid question id {question_id:?} in --answer {raw:?}");
        }
        let value = rhs.trim();
        if value.is_empty() {
            bail!("--answer {raw:?} has an empty value");
        }
        if let Some(existing) = out.iter_mut().find(|a| a.question_id == question_id) {
            existing.values.push(value.to_string());
        } else {
            out.push(QuestionAnswer {
                question_id: question_id.to_string(),
                values: vec![value.to_string()],
            });
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_commas_in_freeform_answers_and_accumulates_repeated_qids() {
        let parsed = parse_answer_specs(&[
            "rollout=progressive".into(),
            "targets=ios".into(),
            "targets=mac".into(),
            "notes=Shipped cleanly, zero regressions, ready for prod".into(),
        ])
        .unwrap();
        assert_eq!(parsed.len(), 3);
        assert_eq!(parsed[0].question_id, "rollout");
        assert_eq!(parsed[0].values, vec!["progressive"]);
        assert_eq!(parsed[1].question_id, "targets");
        assert_eq!(parsed[1].values, vec!["ios", "mac"]);
        assert_eq!(parsed[2].question_id, "notes");
        assert_eq!(
            parsed[2].values,
            vec!["Shipped cleanly, zero regressions, ready for prod"]
        );
    }

    #[test]
    fn parses_answers_json_array_and_rejects_both_forms() {
        let json = r#"[{"question_id":"targets","values":["ios","mac"]}]"#;
        let parsed = resolve_answers(&[], Some(json)).unwrap();
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].values, vec!["ios", "mac"]);

        assert!(resolve_answers(&["q1=a".into()], Some(json)).is_err());
        assert!(resolve_answers(&[], None).is_err());
    }

    #[test]
    fn rejects_malformed_answer_specs() {
        assert!(parse_answer_specs(&["missing_equals".into()]).is_err());
        assert!(parse_answer_specs(&["q1=".into()]).is_err());
        assert!(parse_answer_specs(&["bad id=val".into()]).is_err());
    }
}
