//! Pi's native agent-only tool surface over the daemon UDS.
//!
//! Thin parse/frame adapter over [`crate::client_ops`]: validates the Pi caller
//! envelope and routes tool invocations through an in-process [`RpcTransport`]
//! backed by [`DaemonState`].

use super::*;
use crate::client_ops::{self, parse, RpcTransport};
use serde_json::{json, Map, Value};
use std::path::Path;

pub(super) async fn rpc_call(state: &Arc<DaemonState>, params: &Value) -> Result<Value> {
    let result = execute(state, params).await;
    Ok(match result {
        Ok(value) => tool_ok(value),
        Err(error) => tool_error(format!("{error:#}")),
    })
}

async fn execute(state: &Arc<DaemonState>, params: &Value) -> Result<String> {
    validate_caller(params)?;
    let tool = parse::required_str(params, "tool")?;
    let args = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));
    let caller = caller(params)?;
    let cwd = caller
        .get("cwd")
        .and_then(Value::as_str)
        .context("Pi tool call has no cwd")?;
    let transport = PiRpcTransport {
        state,
        caller: &caller,
    };
    execute_tool(&transport, tool, Path::new(cwd), &args).await
}

async fn execute_tool(
    transport: &impl RpcTransport,
    tool: &str,
    cwd: &Path,
    args: &Value,
) -> Result<String> {
    const SURFACE: &str = "Pi tool";
    match tool {
        "mosaico_session" => {
            parse::allow_only(args, &[], SURFACE)?;
            client_ops::session_fabric(transport).await
        }
        "mosaico_wait" => {
            let cmd = client_ops::WaitCommand::from_json(args, SURFACE)?;
            client_ops::wait_text(transport, cmd).await
        }
        "mosaico_channel_list" => {
            let cmd = client_ops::ChannelListCommand::from_json(args, SURFACE)?;
            client_ops::channel_list_text(transport, cmd).await
        }
        "mosaico_channel_search" => {
            let cmd = client_ops::SearchCommand::from_json(args, SURFACE)?;
            client_ops::channel_search_text(transport, cmd).await
        }
        "mosaico_channel_read" => {
            let cmd = client_ops::ChannelReadCommand::from_tool_json(args, SURFACE, None)?;
            client_ops::channel_read_snapshot_text(transport, cmd).await
        }
        "mosaico_send" => {
            let cmd = client_ops::SendCommand::from_json(args, SURFACE, Some(cwd), true)?;
            client_ops::send_text(transport, cmd).await
        }
        "mosaico_ask" => {
            let cmd = client_ops::AskCommand::from_json(args, SURFACE)?;
            client_ops::ask_text(transport, cmd).await
        }
        "mosaico_answer" => {
            let cmd = client_ops::AnswerCommand::from_json(args, SURFACE)?;
            client_ops::answer_text(transport, cmd).await
        }
        "mosaico_reply" => {
            let cmd = client_ops::ReplyCommand::from_json(args, SURFACE, Some(cwd), true)?;
            client_ops::reply_text(transport, cmd).await
        }
        "mosaico_react" => {
            let cmd = client_ops::ReactCommand::from_json(args, SURFACE)?;
            client_ops::react_text(transport, cmd).await
        }
        "mosaico_channel_create" => {
            let cmd = client_ops::ChannelCreateCommand::from_json(args, SURFACE)?;
            client_ops::channel_create_text(transport, cmd).await
        }
        "mosaico_channel_join" => {
            parse::allow_only(args, &["channel"], SURFACE)?;
            client_ops::channel_join_text(
                transport,
                parse::required_str(args, "channel")?.to_string(),
            )
            .await
        }
        "mosaico_channel_leave" => {
            parse::allow_only(args, &["channel"], SURFACE)?;
            client_ops::channel_leave_text(
                transport,
                parse::required_str(args, "channel")?.to_string(),
            )
            .await
        }
        "mosaico_dispatch" => {
            let cmd = client_ops::DispatchCommand::from_json(args, SURFACE)?;
            client_ops::dispatch_text(transport, cmd).await
        }
        other => anyhow::bail!("unsupported Pi agent tool {other:?}"),
    }
}

struct PiRpcTransport<'a> {
    state: &'a Arc<DaemonState>,
    caller: &'a Map<String, Value>,
}

impl PiRpcTransport<'_> {
    fn merge_caller(&self, params: Value) -> Value {
        let mut merged = self.caller.clone();
        if let Value::Object(extra) = params {
            for (key, value) in extra {
                if value.is_null() && merged.get(&key).is_some_and(|current| !current.is_null()) {
                    continue;
                }
                merged.insert(key, value);
            }
        }
        Value::Object(merged)
    }
}

impl RpcTransport for PiRpcTransport<'_> {
    async fn call(&self, method: &str, params: Value) -> Result<Value> {
        let merged = self.merge_caller(params);
        match method {
            "my_session" => super::rpc_my_session(self.state, &merged),
            "channel_wait" => super::channel_wait::rpc_channel_wait(self.state, &merged).await,
            "channel_list" => super::rpc_channel_list(self.state, &merged),
            "channel_send" => super::rpc_channel_send(self.state, &merged).await,
            "channel_reply" => super::channel_send::rpc_channel_reply(self.state, &merged).await,
            "channel_answer" => super::channel_send::rpc_channel_answer(self.state, &merged).await,
            "channel_react" => super::channel_send::rpc_channel_react(self.state, &merged).await,
            "channel_create" => super::rpc_channel_create(self.state, &merged).await,
            "channel_join" => super::rpc_channel_join(self.state, &merged).await,
            "channel_leave" => super::rpc_channel_leave(self.state, &merged).await,
            "dispatch" => super::session_dispatch::rpc_dispatch(self.state, &merged).await,
            other => anyhow::bail!("unsupported Pi RPC method {other:?}"),
        }
    }

    async fn call_query(&self, method: &str, params: Value) -> Result<Value> {
        match method {
            "channel_search" => super::channel_search::rpc_channel_search(self.state, &params),
            other => anyhow::bail!("unsupported Pi query RPC method {other:?}"),
        }
    }

    async fn read_snapshot(&self, params: Value) -> Result<Vec<Value>> {
        let merged = self.merge_caller(params);
        super::channel_read_tail::channel_read_snapshot(self.state, &merged).await
    }
}

fn validate_caller(params: &Value) -> Result<()> {
    anyhow::ensure!(
        params.get("harness").and_then(Value::as_str) == Some("pi"),
        "Pi tool calls require harness=pi"
    );
    for key in ["harness_session", "cwd"] {
        anyhow::ensure!(
            params
                .get(key)
                .and_then(Value::as_str)
                .is_some_and(|value| !value.trim().is_empty()),
            "Pi tool calls require {key}"
        );
    }
    anyhow::ensure!(
        params.get("session").is_none(),
        "Pi tools cannot override session identity"
    );
    Ok(())
}

fn caller(params: &Value) -> Result<Map<String, Value>> {
    super::channel_send::caller_params(params)
        .as_object()
        .cloned()
        .context("Pi caller identity must be an object")
}

fn tool_ok(text: String) -> Value {
    json!({"content":[{"type":"text","text":text}],"is_error":false})
}

fn tool_error(message: String) -> Value {
    json!({"content":[{"type":"text","text":message}],"is_error":true})
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::sync::Mutex;

    struct StubTransport {
        calls: Mutex<Vec<(String, Value)>>,
        responses: Mutex<VecDeque<Value>>,
    }

    impl StubTransport {
        fn with_responses(responses: impl IntoIterator<Item = Value>) -> Self {
            Self {
                calls: Mutex::new(Vec::new()),
                responses: Mutex::new(responses.into_iter().collect()),
            }
        }

        fn calls(&self) -> Vec<(String, Value)> {
            self.calls.lock().unwrap().clone()
        }
    }

    impl RpcTransport for StubTransport {
        async fn call(&self, method: &str, params: Value) -> Result<Value> {
            self.calls
                .lock()
                .unwrap()
                .push((method.to_string(), params));
            Ok(self
                .responses
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| json!({})))
        }

        async fn call_query(&self, method: &str, params: Value) -> Result<Value> {
            self.calls
                .lock()
                .unwrap()
                .push((method.to_string(), params));
            Ok(self
                .responses
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| json!({})))
        }

        async fn read_snapshot(&self, params: Value) -> Result<Vec<Value>> {
            self.calls
                .lock()
                .unwrap()
                .push(("channel_read".to_string(), params));
            Ok(Vec::new())
        }
    }

    #[tokio::test]
    async fn pi_ask_parity_posts_structured_questions_and_waits_for_answer() {
        let transport = StubTransport::with_responses([
            json!({ "id": "ask001" }),
            json!({
                "outcome": "message",
                "message": {
                    "id": "ans002",
                    "channel": "#mosaico",
                    "from_slug": "pablo",
                    "from_ref": "pablo",
                    "body": "Gradual",
                    "created_at": 1_000,
                    "answers": [{ "question_id": "rollout", "values": ["gradual"] }]
                }
            }),
        ]);
        let args = json!({
            "message": "Pick a rollout",
            "questions": [{
                "id": "rollout",
                "kind": "single_choice",
                "title": "Which rollout?",
                "options": [{ "id": "gradual", "title": "Gradual" }]
            }],
            "channel": "#mosaico",
            "seconds": 45,
        });

        let text = execute_tool(&transport, "mosaico_ask", Path::new("/tmp"), &args)
            .await
            .unwrap();
        assert!(text.contains("sent chat ask001"), "{text}");
        assert!(
            text.contains("<answer question_id=\"rollout\" values=\"gradual\" />"),
            "{text}"
        );

        let calls = transport.calls();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].0, "channel_send");
        assert_eq!(calls[0].1["wait_intent"], true);
        assert_eq!(calls[0].1["questions"].as_array().unwrap().len(), 1);
        assert_eq!(calls[1].0, "channel_wait");
        assert_eq!(calls[1].1["reply_to"], "ask001");
        assert_eq!(calls[1].1["timeout_secs"], 45);
    }

    #[tokio::test]
    async fn pi_answer_parity_submits_answers_and_validates_arguments() {
        let transport = StubTransport::with_responses([json!({ "id": "ans003" })]);
        let args = json!({
            "id": "ask001",
            "answers": [{ "question_id": "rollout", "values": ["gradual"] }],
            "content": "Gradual rollout",
        });

        let text = execute_tool(&transport, "mosaico_answer", Path::new("/tmp"), &args)
            .await
            .unwrap();
        assert_eq!(text, "sent answer ans003");

        let calls = transport.calls();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, "channel_answer");
        assert_eq!(calls[0].1["id"], "ask001");
        assert_eq!(calls[0].1["content"], "Gradual rollout");

        let err = execute_tool(
            &transport,
            "mosaico_answer",
            Path::new("/tmp"),
            &json!({
                "id": "ask001",
                "answers": [{ "question_id": "rollout", "values": ["gradual"] }],
                "bogus": true,
            }),
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(err.contains("unsupported Pi tool argument"), "{err}");
    }

    #[tokio::test]
    async fn pi_ask_rejects_empty_questions() {
        let transport = StubTransport::with_responses([]);
        let err = execute_tool(
            &transport,
            "mosaico_ask",
            Path::new("/tmp"),
            &json!({ "message": "Pick", "questions": [] }),
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(err.contains("at least one question"), "{err}");
    }
}
