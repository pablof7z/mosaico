use super::*;
use std::collections::VecDeque;
use std::sync::Mutex;

struct MockTransport {
    calls: Mutex<Vec<(String, String, Value)>>,
    responses: Mutex<VecDeque<Result<Value>>>,
    snapshot_rows: Mutex<Vec<Value>>,
}

impl MockTransport {
    fn with_responses(responses: impl IntoIterator<Item = Value>) -> Self {
        Self {
            calls: Mutex::new(Vec::new()),
            responses: Mutex::new(responses.into_iter().map(Ok).collect()),
            snapshot_rows: Mutex::new(Vec::new()),
        }
    }

    fn with_snapshot(rows: Vec<Value>) -> Self {
        Self {
            calls: Mutex::new(Vec::new()),
            responses: Mutex::new(VecDeque::new()),
            snapshot_rows: Mutex::new(rows),
        }
    }

    fn recorded(&self) -> Vec<(String, String, Value)> {
        self.calls.lock().unwrap().clone()
    }
}

impl RpcTransport for MockTransport {
    async fn call(&self, method: &str, params: Value) -> Result<Value> {
        self.calls
            .lock()
            .unwrap()
            .push(("call".into(), method.into(), params));
        self.responses
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| Ok(json!({})))
    }

    async fn call_query(&self, method: &str, params: Value) -> Result<Value> {
        self.calls
            .lock()
            .unwrap()
            .push(("query".into(), method.into(), params));
        self.responses
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| Ok(json!({})))
    }

    async fn read_snapshot(&self, params: Value) -> Result<Vec<Value>> {
        self.calls
            .lock()
            .unwrap()
            .push(("snapshot".into(), "channel_read".into(), params));
        Ok(self.snapshot_rows.lock().unwrap().clone())
    }
}

#[tokio::test]
async fn send_with_seconds_orchestrates_channel_send_and_correlated_wait() {
    let transport = MockTransport::with_responses([
        json!({ "id": "evt123" }),
        json!({
            "outcome": "timeout",
            "timeout_secs": 30,
            "channels": ["#work"]
        }),
    ]);
    let cmd = SendCommand::from_json(
        &json!({
            "message": "hello",
            "channel": "#work",
            "seconds": 30,
        }),
        "Pi tool",
        None,
        true,
    )
    .unwrap();

    let text = send_text(&transport, cmd).await.unwrap();
    assert!(text.contains("sent chat evt123"), "{text}");

    let calls = transport.recorded();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].1, "channel_send");
    assert_eq!(calls[0].2["wait_intent"], true);
    assert_eq!(calls[1].1, "channel_wait");
    assert_eq!(calls[1].2["reply_to"], "evt123");
    assert_eq!(calls[1].2["timeout_secs"], 30);
}

#[tokio::test]
async fn ask_with_seconds_validates_questions_and_waits_for_reply() {
    let transport = MockTransport::with_responses([
        json!({ "id": "q999" }),
        json!({
            "outcome": "message",
            "message": {
                "id": "ans111",
                "channel": "#work",
                "from_slug": "pablo",
                "from_ref": "pablo",
                "body": "Gradual",
                "created_at": 1_000,
                "answers": [{ "question_id": "rollout", "values": ["gradual"] }]
            }
        }),
    ]);
    let cmd = AskCommand::from_json(
        &json!({
            "message": "Pick a rollout",
            "questions": [{
                "id": "rollout",
                "kind": "single_choice",
                "title": "Which rollout?",
                "options": [{ "id": "gradual", "title": "Gradual" }]
            }],
            "seconds": 60,
        }),
        "Pi tool",
    )
    .unwrap();

    let text = ask_text(&transport, cmd).await.unwrap();
    assert!(text.contains("sent chat q999"), "{text}");
    assert!(
        text.contains("<answer question_id=\"rollout\" values=\"gradual\" />"),
        "{text}"
    );

    let calls = transport.recorded();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].1, "channel_send");
    assert_eq!(calls[0].2["wait_intent"], true);
    assert_eq!(calls[0].2["questions"].as_array().unwrap().len(), 1);
    assert_eq!(calls[1].1, "channel_wait");
    assert_eq!(calls[1].2["reply_to"], "q999");
    assert_eq!(calls[1].2["timeout_secs"], 60);
}

#[tokio::test]
async fn answer_validates_and_formats_result() {
    let transport = MockTransport::with_responses([json!({ "id": "ans456" })]);
    let cmd = AnswerCommand::from_json(
        &json!({
            "id": "q999",
            "answers": [{ "question_id": "rollout", "values": ["gradual"] }],
            "content": "Going gradual",
        }),
        "Pi tool",
    )
    .unwrap();

    let text = answer_text(&transport, cmd).await.unwrap();
    assert_eq!(text, "sent answer ans456");

    let calls = transport.recorded();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].1, "channel_answer");
    assert_eq!(calls[0].2["id"], "q999");
    assert_eq!(calls[0].2["content"], "Going gradual");
}

#[test]
fn ask_and_answer_reject_empty_lists_and_unknown_arguments() {
    let empty_q = AskCommand::from_json(
        &json!({
            "message": "Pick",
            "questions": [],
        }),
        "Pi tool",
    )
    .unwrap_err()
    .to_string();
    assert!(empty_q.contains("at least one question"), "{empty_q}");

    let unknown_ask = AskCommand::from_json(
        &json!({
            "message": "Pick",
            "questions": [{
                "id": "q1",
                "kind": "freeform",
                "title": "Notes?"
            }],
            "extra": true,
        }),
        "Pi tool",
    )
    .unwrap_err()
    .to_string();
    assert!(
        unknown_ask.contains("unsupported Pi tool argument"),
        "{unknown_ask}"
    );

    let empty_ans = AnswerCommand::from_json(
        &json!({
            "id": "q999",
            "answers": [],
        }),
        "Pi tool",
    )
    .unwrap_err()
    .to_string();
    assert!(empty_ans.contains("at least one answer"), "{empty_ans}");
}

#[test]
fn search_command_enforces_cursor_alone_and_parses_typed_filters() {
    let cmd = SearchCommand::from_json(
        &json!({
            "from": ["@Pablo"],
            "channels": ["#fava"],
            "since": 1_785_348_600,
        }),
        "Pi tool",
    )
    .unwrap();
    let params = cmd.to_rpc_params();
    assert_eq!(params["from"], json!(["@Pablo"]));
    assert_eq!(params["channels"], json!(["#fava"]));
    assert_eq!(params["since"], 1_785_348_600);
    assert!(params.get("session").is_none());

    let err = SearchCommand::from_json(
        &json!({
            "cursor": "opaque",
            "contains": ["hello"],
        }),
        "Pi tool",
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("used alone"), "{err}");
}

#[test]
fn channel_list_rejects_multiple_selectors() {
    let err = ChannelListCommand::from_json(&json!({ "all": true, "recursive": true }), "Pi tool")
        .unwrap_err()
        .to_string();
    assert!(err.contains("one selector"), "{err}");
}

#[tokio::test]
async fn channel_read_snapshot_renders_plain_rows() {
    let transport = MockTransport::with_snapshot(vec![json!({
        "id": "abc123",
        "from_slug": "pablo",
        "from_ref": "pablo",
        "body": "hello world",
        "created_at": 1_000,
    })]);
    let cmd = ChannelReadCommand::from_tool_json(
        &json!({ "channel": "#work", "limit": 5 }),
        "Pi tool",
        None,
    )
    .unwrap();
    let rendered = channel_read_snapshot_text(&transport, cmd).await.unwrap();
    assert!(rendered.contains("<@pablo> hello world"), "{rendered}");
}

#[test]
fn attachments_resolve_relative_to_base_dir_when_provided() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("note.txt");
    std::fs::write(&file, "hi").unwrap();

    let parsed = parse::attachments(
        &json!({ "attachments": ["evidence=note.txt"] }),
        Some(dir.path()),
    )
    .unwrap();
    assert_eq!(parsed.len(), 1);
    assert_eq!(parsed[0].label, "evidence");
    assert_eq!(parsed[0].path, std::fs::canonicalize(file).unwrap());
}

#[test]
fn wait_timeouts_and_params_preserve_filters_and_reply_target() {
    assert_eq!(
        parse::required_positive_u64(&json!({ "seconds": 3 }), "seconds").unwrap(),
        3
    );
    assert!(parse::required_positive_u64(&json!({ "seconds": 0 }), "seconds").is_err());
    assert!(parse::required_positive_u64(&json!({ "seconds": "3" }), "seconds").is_err());

    assert_eq!(
        parse::optional_positive_u64(&json!({}), "seconds").unwrap(),
        None
    );
    assert_eq!(
        parse::optional_positive_u64(&json!({ "seconds": 9 }), "seconds").unwrap(),
        Some(9)
    );
    assert!(parse::optional_positive_u64(&json!({ "seconds": 0 }), "seconds").is_err());

    let ambient = WaitCommand::from_json(
        &json!({
            "seconds": 60,
            "channels": ["#mosaico/work"],
            "from": ["agent"],
        }),
        "mosaico.wait",
    )
    .unwrap()
    .to_rpc_params();
    assert_eq!(ambient["timeout_secs"], 60);
    assert_eq!(ambient["channels"], json!(["#mosaico/work"]));
    assert_eq!(ambient["from_labels"], json!(["agent"]));

    let reply = reply_wait_params("sent-event", 120);
    assert_eq!(reply["timeout_secs"], 120);
    assert_eq!(reply["reply_to"], "sent-event");
    assert!(reply.get("from_pubkeys").is_none());
    assert!(reply.get("from_labels").is_none());
}
