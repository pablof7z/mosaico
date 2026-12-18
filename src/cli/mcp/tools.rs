use super::protocol::required_string;
use anyhow::Result;
use serde_json::{json, Value};

mod ask;
mod search;
mod send;
mod wait;

#[cfg(test)]
use ask::{channel_answer_params, channel_ask_params};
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
            match super::skill::tool_result(opt_string(&args, "name").as_deref()) {
                Ok(value) => value,
                Err(err) => tool_error(format!("{err:#}")),
            },
        );
    }
    if name == "mosaico.channel_search" {
        return Ok(match search::call(&args, &identity).await {
            Ok(value) => value,
            Err(err) => tool_error(format!("{err:#}")),
        });
    }
    let result: Result<String> = match name.as_str() {
        "mosaico.my_session" => my_session(&identity).await,
        "mosaico.wait" => wait_ambient(&args, &identity).await,
        "mosaico.channel_list" => channel_list(&args, &identity).await,
        "mosaico.channel_read" => channel_read(&args, &identity).await,
        "mosaico.channel_send" => {
            send::channel_send(&args, &identity, allow_local_attachments).await
        }
        "mosaico.channel_ask" => ask::channel_ask(&args, &identity).await,
        "mosaico.channel_answer" => ask::channel_answer(&args, &identity).await,
        "mosaico.dispatch" => dispatch(&args, &identity).await,
        "mosaico.react" => react(&args, &identity).await,
        "mosaico.channel_create" => channel_create(&args, &identity).await,
        "mosaico.channel_join" => channel_mutation("channel_join", &args, &identity).await,
        "mosaico.channel_leave" => channel_mutation("channel_leave", &args, &identity).await,
        other => anyhow::bail!("unknown tool: {other}"),
    };
    Ok(match result {
        Ok(text) => tool_ok(text),
        Err(err) => tool_error(format!("{err:#}")),
    })
}

async fn my_session(identity: &Value) -> Result<String> {
    let v = daemon_identity("my_session", json!({}), identity).await?;
    Ok(v["fabric"].as_str().unwrap_or_default().to_string())
}

async fn wait_ambient(args: &Value, identity: &Value) -> Result<String> {
    let v = wait::ambient(args, identity).await?;
    crate::channel_render::format_wait_result(&v, crate::util::now_secs())
}

async fn channel_list(args: &Value, identity: &Value) -> Result<String> {
    let v = daemon_identity(
        "channel_list",
        json!({
            "workspace": opt_string(args, "workspace"),
            "all": args.get("all").and_then(Value::as_bool).unwrap_or(false),
            "recursive": args
                .get("recursive")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        }),
        identity,
    )
    .await?;
    Ok(crate::channel_render::format_channel_list(&v))
}

async fn channel_read(args: &Value, identity: &Value) -> Result<String> {
    let since = parse_since_arg(args)?;
    let params = caller_params(
        json!({
            "id": opt_string(args, "id"),
            "channel": opt_string(args, "channel"),
            "since": since,
            "limit": args.get("limit").and_then(Value::as_u64).unwrap_or(20),
            "offset": args.get("offset").and_then(Value::as_u64).unwrap_or(0),
            "tail": true,
            "live": false,
        }),
        identity,
    );
    let mut client = crate::daemon::client::Client::connect_or_spawn().await?;
    let mut rows = Vec::new();
    client
        .stream("channel_read", params, |item| rows.push(item))
        .await?;
    Ok(rows
        .iter()
        .map(|row| {
            crate::channel_render::render_channel_read_row(
                row,
                crate::console_style::NameColors::Plain,
            )
        })
        .collect::<Vec<_>>()
        .join("\n"))
}

async fn dispatch(args: &Value, identity: &Value) -> Result<String> {
    let params = json!({
        "target": required_string(args, "target")?,
        "workspace": required_string(args, "workspace")?,
        "channels": args
            .get("channels")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default(),
        "message": required_string(args, "message")?,
    });
    let v = daemon_identity("dispatch", params, identity).await?;
    Ok(crate::channel_render::format_dispatch_result(&v))
}

async fn react(args: &Value, identity: &Value) -> Result<String> {
    let params = json!({
        "id": required_string(args, "id")?,
        "emoji": required_string(args, "emoji")?,
    });
    let v = daemon_identity("channel_react", params, identity).await?;
    Ok(crate::channel_render::format_react_result(&v))
}

async fn channel_create(args: &Value, identity: &Value) -> Result<String> {
    let v = daemon_identity(
        "channel_create",
        json!({
            "channel": required_string(args, "channel")?,
            "about": required_string(args, "about")?,
            "agents": agent_specs(args)?,
        }),
        identity,
    )
    .await?;
    Ok(crate::channel_render::format_channel_create_result(&v))
}

async fn channel_mutation(method: &str, args: &Value, identity: &Value) -> Result<String> {
    let v = daemon_identity(
        method,
        json!({ "channel": required_string(args, "channel")? }),
        identity,
    )
    .await?;
    if method == "channel_join" {
        Ok(crate::channel_render::format_channel_join_result(&v))
    } else {
        Ok(crate::channel_render::format_channel_leave_result(&v))
    }
}

fn agent_specs(args: &Value) -> Result<Vec<Value>> {
    match args.get("agents").and_then(Value::as_array) {
        Some(agents) => crate::channel_render::parse_agent_specs(agents),
        None => Ok(Vec::new()),
    }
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

fn opt_string(args: &Value, key: &str) -> Option<String> {
    args.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(ToString::to_string)
}

fn parse_since_arg(args: &Value) -> Result<Option<u64>> {
    match args.get("since") {
        None | Some(Value::Null) => Ok(None),
        Some(value) => {
            if let Some(ts) = value.as_u64() {
                return Ok(Some(ts));
            }
            if let Some(raw) = value.as_str() {
                if raw.trim().is_empty() {
                    return Ok(None);
                }
                return crate::util::parse_time(raw).map(Some);
            }
            anyhow::bail!("since must be a unix timestamp or duration like 2h")
        }
    }
}

async fn daemon_identity(method: &str, extra: Value, identity: &Value) -> Result<Value> {
    daemon_raw(method, caller_params(extra, identity)).await
}

fn caller_params(extra: Value, identity: &Value) -> Value {
    crate::cli::context::merge_rpc_params(identity.clone(), extra)
}

async fn daemon_raw(method: &str, params: Value) -> Result<Value> {
    let mut client = crate::daemon::client::Client::connect_or_spawn().await?;
    client.call(method, params).await
}

#[cfg(test)]
#[path = "tools/tests.rs"]
mod tests;
