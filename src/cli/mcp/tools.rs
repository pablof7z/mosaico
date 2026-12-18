use super::protocol::required_string;
use crate::cli::context::CliRpcTransport;
use crate::client_ops::{self, parse};
use anyhow::Result;
use serde_json::{json, Value};

mod search;
mod send;

#[cfg(test)]
use send::{attachment_specs, channel_send_params};

pub(super) fn list() -> Value {
    json!({ "tools": super::catalog::list() })
}

pub(super) async fn call(params: &Value) -> Result<Value> {
    call_with_policy(params, crate::cli::caller_identity(), false).await
}

pub(super) async fn call_as(params: &Value, caller: Option<&str>) -> Result<Value> {
    let mut identity = crate::cli::caller_identity();
    if let (Some(caller), Some(object)) = (caller, identity.as_object_mut()) {
        object.insert("session".into(), json!(caller));
    }
    call_with_policy(params, identity, false).await
}

async fn call_with_policy(
    params: &Value,
    identity: Value,
    allow_local_attachments: bool,
) -> Result<Value> {
    let name = required_string(params, "name")?;
    let args = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));
    if name == "mosaico.skill" {
        return Ok(
            match super::skill::tool_result(parse::optional_str(&args, "name").as_deref()) {
                Ok(value) => value,
                Err(err) => tool_error(format!("{err:#}")),
            },
        );
    }
    let transport = CliRpcTransport::with_identity(identity);
    if name == "mosaico.channel_search" {
        return Ok(match search::call(&args, &transport).await {
            Ok(value) => value,
            Err(err) => tool_error(format!("{err:#}")),
        });
    }
    let result: Result<String> = match name.as_str() {
        "mosaico.my_session" => client_ops::session_fabric(&transport).await,
        "mosaico.wait" => {
            let cmd = client_ops::WaitCommand::from_json(&args, "mosaico.wait")?;
            client_ops::wait_text(&transport, cmd).await
        }
        "mosaico.channel_list" => {
            let cmd = client_ops::ChannelListCommand::from_json(&args, "mosaico.channel_list")?;
            client_ops::channel_list_text(&transport, cmd).await
        }
        "mosaico.channel_read" => {
            let cmd = client_ops::ChannelReadCommand::from_tool_json(
                &args,
                "mosaico.channel_read",
                Some(20),
            )?;
            client_ops::channel_read_snapshot_text(&transport, cmd).await
        }
        "mosaico.channel_send" => {
            send::channel_send(&args, &transport, allow_local_attachments).await
        }
        "mosaico.channel_ask" => {
            let cmd = client_ops::AskCommand::from_json(&args, "mosaico.channel_ask")?;
            client_ops::ask_text(&transport, cmd).await
        }
        "mosaico.channel_answer" => {
            let cmd = client_ops::AnswerCommand::from_json(&args, "mosaico.channel_answer")?;
            client_ops::answer_text(&transport, cmd).await
        }
        "mosaico.dispatch" => {
            let cmd = client_ops::DispatchCommand::from_json(&args, "mosaico.dispatch")?;
            client_ops::dispatch_text(&transport, cmd).await
        }
        "mosaico.react" => {
            let cmd = client_ops::ReactCommand::from_json(&args, "mosaico.react")?;
            client_ops::react_text(&transport, cmd).await
        }
        "mosaico.channel_create" => {
            let cmd = client_ops::ChannelCreateCommand::from_json(&args, "mosaico.channel_create")?;
            client_ops::channel_create_text(&transport, cmd).await
        }
        "mosaico.channel_join" => {
            parse::allow_only(&args, &["channel"], "mosaico.channel_join")?;
            client_ops::channel_join_text(&transport, required_string(&args, "channel")?).await
        }
        "mosaico.channel_leave" => {
            parse::allow_only(&args, &["channel"], "mosaico.channel_leave")?;
            client_ops::channel_leave_text(&transport, required_string(&args, "channel")?).await
        }
        other => anyhow::bail!("unknown tool: {other}"),
    };
    Ok(match result {
        Ok(text) => tool_ok(text),
        Err(err) => tool_error(format!("{err:#}")),
    })
}

fn tool_ok(text: String) -> Value {
    json!({
        "content": [{ "type": "text", "text": text }],
        "isError": false,
    })
}

fn tool_error(message: String) -> Value {
    json!({
        "content": [{ "type": "text", "text": message }],
        "isError": true,
    })
}

#[cfg(test)]
fn caller_params(extra: Value, identity: &Value) -> Value {
    crate::cli::context::merge_rpc_params(identity.clone(), extra)
}

#[cfg(test)]
#[path = "tools/tests.rs"]
mod tests;
