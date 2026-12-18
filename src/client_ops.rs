//! Shared typed client command layer beneath CLI, MCP, and Pi tool adapters.
//!
//! Owns argument validation, `send`/`ask` + correlated `wait` orchestration,
//! and plain-text tool rendering over an abstract [`RpcTransport`] seam so
//! CLI, MCP, and Pi tools remain thin parse/frame adapters over one source of
//! truth.

use anyhow::{bail, Context, Result};
use nip29_questions::{Question, QuestionAnswer};
use serde_json::{json, Value};
use std::future::Future;
use std::path::Path;

pub(crate) mod parse;

#[cfg(test)]
mod tests;

/// Abstract RPC seam implemented by both the out-of-process UDS daemon client
/// (CLI & MCP) and the in-process daemon server dispatcher (Pi tools).
pub(crate) trait RpcTransport {
    /// Invoke a caller-scoped daemon RPC method (caller identity is merged by
    /// the transport).
    fn call(&self, method: &str, params: Value) -> impl Future<Output = Result<Value>>;

    /// Invoke a query-only daemon RPC method (no caller identity required).
    fn call_query(&self, method: &str, params: Value) -> impl Future<Output = Result<Value>>;

    /// Fetch a one-shot snapshot of `channel_read` rows for `params`.
    fn read_snapshot(&self, params: Value) -> impl Future<Output = Result<Vec<Value>>>;
}

/// Outcome of a `send` or `ask` command, including an optional correlated reply
/// wait result when `wait_seconds` was requested.
pub(crate) struct SendOutcome {
    pub(crate) sent: Value,
    pub(crate) wait: Option<Value>,
}

// ── Shared validation helpers ────────────────────────────────────────────────

/// Validate a slice of structured questions and reject empty lists.
pub(crate) fn validate_questions(questions: &[Question]) -> Result<Vec<Question>> {
    let validated = nip29_questions::validate_questions(questions)
        .map_err(|error| anyhow::anyhow!("invalid questions: {error}"))?;
    if validated.is_empty() {
        bail!("questions must contain at least one question");
    }
    Ok(validated)
}

// ── Session ──────────────────────────────────────────────────────────────────

pub(crate) async fn session_fabric(transport: &impl RpcTransport) -> Result<String> {
    let value = transport.call("my_session", json!({})).await?;
    Ok(value["fabric"].as_str().unwrap_or_default().to_string())
}

// ── Wait ─────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WaitCommand {
    pub(crate) timeout_secs: u64,
    pub(crate) channels: Vec<String>,
    pub(crate) from_labels: Vec<String>,
}

impl WaitCommand {
    pub(crate) fn from_json(args: &Value, surface: &str) -> Result<Self> {
        parse::allow_only(args, &["seconds", "channels", "from"], surface)?;
        Ok(Self {
            timeout_secs: parse::required_positive_u64(args, "seconds")?,
            channels: parse::string_array(args, "channels")?,
            from_labels: parse::string_array(args, "from")?,
        })
    }

    pub(crate) fn to_rpc_params(&self) -> Value {
        json!({
            "timeout_secs": self.timeout_secs,
            "channels": self.channels,
            "from_labels": self.from_labels,
        })
    }
}

pub(crate) async fn wait(transport: &impl RpcTransport, cmd: WaitCommand) -> Result<Value> {
    transport.call("channel_wait", cmd.to_rpc_params()).await
}

pub(crate) async fn wait_text(transport: &impl RpcTransport, cmd: WaitCommand) -> Result<String> {
    let result = wait(transport, cmd).await?;
    crate::channel_render::format_wait_result(&result, crate::util::now_secs())
}

pub(crate) fn reply_wait_params(event_id: &str, timeout_secs: u64) -> Value {
    json!({
        "timeout_secs": timeout_secs,
        "reply_to": event_id,
    })
}

pub(crate) async fn wait_for_reply(
    transport: &impl RpcTransport,
    send_result: &Value,
    timeout_secs: u64,
) -> Result<Value> {
    let event_id = send_result["id"]
        .as_str()
        .context("channel send returned no id")?;
    transport
        .call("channel_wait", reply_wait_params(event_id, timeout_secs))
        .await
}

// ── Channel List ─────────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ChannelListCommand {
    pub(crate) workspace: Option<String>,
    pub(crate) all: bool,
    pub(crate) recursive: bool,
}

impl ChannelListCommand {
    pub(crate) fn new(workspace: Option<String>, all: bool, recursive: bool) -> Result<Self> {
        let workspace = workspace.filter(|value| !value.trim().is_empty());
        let selected = usize::from(workspace.is_some()) + usize::from(all) + usize::from(recursive);
        anyhow::ensure!(selected <= 1, "channel list accepts one selector");
        Ok(Self {
            workspace,
            all,
            recursive,
        })
    }

    pub(crate) fn from_json(args: &Value, surface: &str) -> Result<Self> {
        parse::allow_only(args, &["workspace", "all", "recursive"], surface)?;
        Self::new(
            parse::optional_str(args, "workspace"),
            parse::bool_or(args, "all", false),
            parse::bool_or(args, "recursive", false),
        )
    }

    pub(crate) fn to_rpc_params(&self) -> Value {
        json!({
            "workspace": self.workspace,
            "all": self.all,
            "recursive": self.recursive,
        })
    }
}

pub(crate) async fn channel_list(
    transport: &impl RpcTransport,
    cmd: ChannelListCommand,
) -> Result<Value> {
    transport.call("channel_list", cmd.to_rpc_params()).await
}

pub(crate) async fn channel_list_text(
    transport: &impl RpcTransport,
    cmd: ChannelListCommand,
) -> Result<String> {
    let projection = channel_list(transport, cmd).await?;
    Ok(crate::channel_render::format_channel_list(&projection))
}

// ── Channel Search ───────────────────────────────────────────────────────────

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct SearchFilters {
    pub(crate) from: Vec<String>,
    pub(crate) to: Vec<String>,
    pub(crate) contains: Vec<String>,
    pub(crate) channels: Vec<String>,
    pub(crate) since: Option<u64>,
    pub(crate) until: Option<u64>,
    pub(crate) limit: Option<u64>,
}

impl SearchFilters {
    pub(crate) fn is_empty(&self) -> bool {
        self.from.is_empty()
            && self.to.is_empty()
            && self.contains.is_empty()
            && self.channels.is_empty()
            && self.since.is_none()
            && self.until.is_none()
            && self.limit.is_none()
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct SearchCommand {
    pub(crate) filters: SearchFilters,
    pub(crate) cursor: Option<String>,
}

impl SearchCommand {
    pub(crate) fn new(filters: SearchFilters, cursor: Option<String>) -> Result<Self> {
        let cursor = cursor.filter(|value| !value.trim().is_empty());
        if cursor.is_some() && !filters.is_empty() {
            bail!("cursor must be used alone; it already contains the normalized search query");
        }
        Ok(Self { filters, cursor })
    }

    pub(crate) fn from_json(args: &Value, surface: &str) -> Result<Self> {
        parse::allow_only(
            args,
            &[
                "from", "to", "contains", "channels", "since", "until", "limit", "cursor",
            ],
            surface,
        )?;
        let filters = SearchFilters {
            from: parse::string_array(args, "from")?,
            to: parse::string_array(args, "to")?,
            contains: parse::string_array(args, "contains")?,
            channels: parse::string_array(args, "channels")?,
            since: parse::optional_time(args, "since")?,
            until: parse::optional_time(args, "until")?,
            limit: args.get("limit").and_then(Value::as_u64),
        };
        let cursor = parse::optional_str(args, "cursor");
        Self::new(filters, cursor)
    }

    pub(crate) fn to_rpc_params(&self) -> Value {
        json!({
            "from": self.filters.from,
            "to": self.filters.to,
            "contains": self.filters.contains,
            "channels": self.filters.channels,
            "since": self.filters.since,
            "until": self.filters.until,
            "limit": self.filters.limit,
            "cursor": self.cursor,
        })
    }
}

pub(crate) async fn channel_search(
    transport: &impl RpcTransport,
    cmd: SearchCommand,
) -> Result<Value> {
    transport
        .call_query("channel_search", cmd.to_rpc_params())
        .await
}

pub(crate) async fn channel_search_text(
    transport: &impl RpcTransport,
    cmd: SearchCommand,
) -> Result<String> {
    let response = channel_search(transport, cmd).await?;
    crate::channel_render::format_search_response(&response)
}

// ── Channel Read ─────────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ChannelReadCommand {
    pub(crate) id: Option<String>,
    pub(crate) channel: Option<String>,
    pub(crate) since: Option<u64>,
    pub(crate) limit: Option<u64>,
    pub(crate) offset: u64,
    pub(crate) tail: bool,
    pub(crate) live: bool,
}

impl ChannelReadCommand {
    pub(crate) fn from_tool_json(
        args: &Value,
        surface: &str,
        default_limit: Option<u64>,
    ) -> Result<Self> {
        parse::allow_only(
            args,
            &["channel", "id", "since", "limit", "offset"],
            surface,
        )?;
        Ok(Self {
            id: parse::optional_str(args, "id"),
            channel: parse::optional_str(args, "channel"),
            since: parse::optional_time(args, "since")?,
            limit: args.get("limit").and_then(Value::as_u64).or(default_limit),
            offset: args.get("offset").and_then(Value::as_u64).unwrap_or(0),
            tail: true,
            live: false,
        })
    }

    pub(crate) fn to_rpc_params(&self) -> Value {
        json!({
            "id": self.id,
            "channel": self.channel,
            "since": self.since,
            "limit": self.limit,
            "offset": self.offset,
            "tail": self.tail,
            "live": self.live,
        })
    }
}

pub(crate) async fn channel_read_snapshot_text(
    transport: &impl RpcTransport,
    cmd: ChannelReadCommand,
) -> Result<String> {
    let rows = transport.read_snapshot(cmd.to_rpc_params()).await?;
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

// ── Send ─────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub(crate) struct SendCommand {
    pub(crate) message: String,
    pub(crate) attachments: Vec<crate::attachment::Attachment>,
    pub(crate) tags: Vec<String>,
    pub(crate) force: bool,
    pub(crate) channel: Option<String>,
    pub(crate) wait_seconds: Option<u64>,
}

impl SendCommand {
    pub(crate) fn from_json(
        args: &Value,
        surface: &str,
        base_dir: Option<&Path>,
        allow_local_attachments: bool,
    ) -> Result<Self> {
        if allow_local_attachments {
            parse::allow_only(
                args,
                &[
                    "message",
                    "channel",
                    "tags",
                    "force",
                    "attachments",
                    "seconds",
                ],
                surface,
            )?;
        } else {
            parse::allow_only(
                args,
                &["message", "channel", "tags", "force", "seconds"],
                surface,
            )?;
        }
        let attachments = if allow_local_attachments {
            parse::attachments(args, base_dir)?
        } else {
            Vec::new()
        };
        Ok(Self {
            message: parse::required_str(args, "message")?.to_string(),
            attachments,
            tags: parse::string_array(args, "tags")?,
            force: parse::bool_or(args, "force", false),
            channel: parse::optional_str(args, "channel"),
            wait_seconds: parse::optional_positive_u64(args, "seconds")?,
        })
    }

    pub(crate) fn to_rpc_params(&self) -> Value {
        json!({
            "message": self.message,
            "attachments": self.attachments,
            "tags": self.tags,
            "force": self.force,
            "channel": self.channel,
            "wait_intent": self.wait_seconds.is_some(),
        })
    }
}

pub(crate) async fn send_only(transport: &impl RpcTransport, cmd: &SendCommand) -> Result<Value> {
    transport.call("channel_send", cmd.to_rpc_params()).await
}

pub(crate) async fn send(transport: &impl RpcTransport, cmd: SendCommand) -> Result<SendOutcome> {
    let sent = send_only(transport, &cmd).await?;
    let wait = match cmd.wait_seconds {
        Some(timeout_secs) => Some(wait_for_reply(transport, &sent, timeout_secs).await?),
        None => None,
    };
    Ok(SendOutcome { sent, wait })
}

pub(crate) async fn send_text(transport: &impl RpcTransport, cmd: SendCommand) -> Result<String> {
    let outcome = send(transport, cmd).await?;
    crate::channel_render::format_send_result(
        &outcome.sent,
        outcome.wait.as_ref(),
        crate::util::now_secs(),
    )
}

// ── Ask ──────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub(crate) struct AskCommand {
    pub(crate) message: String,
    pub(crate) questions: Vec<Question>,
    pub(crate) tags: Vec<String>,
    pub(crate) force: bool,
    pub(crate) channel: Option<String>,
    pub(crate) wait_seconds: Option<u64>,
}

impl AskCommand {
    pub(crate) fn new(
        message: String,
        questions: Vec<Question>,
        tags: Vec<String>,
        force: bool,
        channel: Option<String>,
        wait_seconds: Option<u64>,
    ) -> Result<Self> {
        let questions = validate_questions(&questions)?;
        Ok(Self {
            message,
            questions,
            tags,
            force,
            channel,
            wait_seconds,
        })
    }

    pub(crate) fn from_json(args: &Value, surface: &str) -> Result<Self> {
        parse::allow_only(
            args,
            &[
                "message",
                "questions",
                "channel",
                "tags",
                "force",
                "seconds",
            ],
            surface,
        )?;
        let raw_questions = args
            .get("questions")
            .context("missing required argument: questions")?;
        let questions: Vec<Question> =
            serde_json::from_value(raw_questions.clone()).context("parsing questions")?;
        Self::new(
            parse::required_str(args, "message")?.to_string(),
            questions,
            parse::string_array(args, "tags")?,
            parse::bool_or(args, "force", false),
            parse::optional_str(args, "channel"),
            parse::optional_positive_u64(args, "seconds")?,
        )
    }

    pub(crate) fn to_rpc_params(&self) -> Value {
        json!({
            "message": self.message,
            "attachments": [],
            "tags": self.tags,
            "force": self.force,
            "channel": self.channel,
            "wait_intent": self.wait_seconds.is_some(),
            "questions": self.questions,
        })
    }
}

pub(crate) async fn ask_only(transport: &impl RpcTransport, cmd: &AskCommand) -> Result<Value> {
    transport.call("channel_send", cmd.to_rpc_params()).await
}

pub(crate) async fn ask(transport: &impl RpcTransport, cmd: AskCommand) -> Result<SendOutcome> {
    let sent = ask_only(transport, &cmd).await?;
    let wait = match cmd.wait_seconds {
        Some(timeout_secs) => Some(wait_for_reply(transport, &sent, timeout_secs).await?),
        None => None,
    };
    Ok(SendOutcome { sent, wait })
}

pub(crate) async fn ask_text(transport: &impl RpcTransport, cmd: AskCommand) -> Result<String> {
    let outcome = ask(transport, cmd).await?;
    crate::channel_render::format_send_result(
        &outcome.sent,
        outcome.wait.as_ref(),
        crate::util::now_secs(),
    )
}

// ── Answer ───────────────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub(crate) struct AnswerCommand {
    pub(crate) id: String,
    pub(crate) answers: Vec<QuestionAnswer>,
    pub(crate) content: Option<String>,
}

impl AnswerCommand {
    pub(crate) fn new(
        id: String,
        answers: Vec<QuestionAnswer>,
        content: Option<String>,
    ) -> Result<Self> {
        if answers.is_empty() {
            bail!("answers must contain at least one answer");
        }
        Ok(Self {
            id,
            answers,
            content: content.filter(|value| !value.trim().is_empty()),
        })
    }

    pub(crate) fn from_json(args: &Value, surface: &str) -> Result<Self> {
        parse::allow_only(args, &["id", "answers", "content"], surface)?;
        let raw_answers = args
            .get("answers")
            .context("missing required argument: answers")?;
        let answers: Vec<QuestionAnswer> =
            serde_json::from_value(raw_answers.clone()).context("parsing answers")?;
        Self::new(
            parse::required_str(args, "id")?.to_string(),
            answers,
            parse::optional_str(args, "content"),
        )
    }

    pub(crate) fn to_rpc_params(&self) -> Value {
        let mut payload = json!({
            "id": self.id,
            "answers": self.answers,
        });
        if let Some(content) = &self.content {
            payload["content"] = Value::String(content.clone());
        }
        payload
    }
}

pub(crate) async fn answer(transport: &impl RpcTransport, cmd: AnswerCommand) -> Result<Value> {
    transport.call("channel_answer", cmd.to_rpc_params()).await
}

pub(crate) async fn answer_text(
    transport: &impl RpcTransport,
    cmd: AnswerCommand,
) -> Result<String> {
    let value = answer(transport, cmd).await?;
    Ok(crate::channel_render::format_answer_result(&value))
}

// ── Reply ────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub(crate) struct ReplyCommand {
    pub(crate) id: String,
    pub(crate) message: String,
    pub(crate) attachments: Vec<crate::attachment::Attachment>,
}

impl ReplyCommand {
    pub(crate) fn from_json(
        args: &Value,
        surface: &str,
        base_dir: Option<&Path>,
        allow_local_attachments: bool,
    ) -> Result<Self> {
        if allow_local_attachments {
            parse::allow_only(args, &["id", "message", "attachments"], surface)?;
        } else {
            parse::allow_only(args, &["id", "message"], surface)?;
        }
        let attachments = if allow_local_attachments {
            parse::attachments(args, base_dir)?
        } else {
            Vec::new()
        };
        Ok(Self {
            id: parse::required_str(args, "id")?.to_string(),
            message: parse::required_str(args, "message")?.to_string(),
            attachments,
        })
    }

    pub(crate) fn to_rpc_params(&self) -> Value {
        json!({
            "id": self.id,
            "message": self.message,
            "attachments": self.attachments,
        })
    }
}

pub(crate) async fn reply(transport: &impl RpcTransport, cmd: ReplyCommand) -> Result<Value> {
    transport.call("channel_reply", cmd.to_rpc_params()).await
}

pub(crate) async fn reply_text(transport: &impl RpcTransport, cmd: ReplyCommand) -> Result<String> {
    let value = reply(transport, cmd).await?;
    crate::channel_render::format_reply_result(&value)
}

// ── React ────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ReactCommand {
    pub(crate) id: String,
    pub(crate) emoji: String,
}

impl ReactCommand {
    pub(crate) fn from_json(args: &Value, surface: &str) -> Result<Self> {
        parse::allow_only(args, &["id", "emoji"], surface)?;
        Ok(Self {
            id: parse::required_str(args, "id")?.to_string(),
            emoji: parse::required_str(args, "emoji")?.to_string(),
        })
    }

    pub(crate) fn to_rpc_params(&self) -> Value {
        json!({
            "id": self.id,
            "emoji": self.emoji,
        })
    }
}

pub(crate) async fn react(transport: &impl RpcTransport, cmd: ReactCommand) -> Result<Value> {
    transport.call("channel_react", cmd.to_rpc_params()).await
}

pub(crate) async fn react_text(transport: &impl RpcTransport, cmd: ReactCommand) -> Result<String> {
    let value = react(transport, cmd).await?;
    Ok(crate::channel_render::format_react_result(&value))
}

// ── Channel Create / Join / Leave ────────────────────────────────────────────

#[derive(Debug, Clone)]
pub(crate) struct ChannelCreateCommand {
    pub(crate) channel: String,
    pub(crate) about: String,
    pub(crate) agents: Vec<Value>,
}

impl ChannelCreateCommand {
    pub(crate) fn from_raw_agents(
        channel: String,
        about: String,
        agents: &[String],
    ) -> Result<Self> {
        let parsed = agents
            .iter()
            .map(|spec| crate::channel_render::parse_agent_spec(spec))
            .collect::<Result<Vec<_>>>()?;
        Ok(Self {
            channel,
            about,
            agents: parsed,
        })
    }

    pub(crate) fn from_json(args: &Value, surface: &str) -> Result<Self> {
        parse::allow_only(args, &["channel", "about", "agents"], surface)?;
        Ok(Self {
            channel: parse::required_str(args, "channel")?.to_string(),
            about: parse::required_str(args, "about")?.to_string(),
            agents: parse::agent_specs(args)?,
        })
    }

    pub(crate) fn to_rpc_params(&self) -> Value {
        json!({
            "channel": self.channel,
            "about": self.about,
            "agents": self.agents,
        })
    }
}

pub(crate) async fn channel_create_text(
    transport: &impl RpcTransport,
    cmd: ChannelCreateCommand,
) -> Result<String> {
    let value = transport
        .call("channel_create", cmd.to_rpc_params())
        .await?;
    Ok(crate::channel_render::format_channel_create_result(&value))
}

pub(crate) async fn channel_join_text(
    transport: &impl RpcTransport,
    channel: String,
) -> Result<String> {
    let value = transport
        .call("channel_join", json!({ "channel": channel }))
        .await?;
    Ok(crate::channel_render::format_channel_join_result(&value))
}

pub(crate) async fn channel_leave_text(
    transport: &impl RpcTransport,
    channel: String,
) -> Result<String> {
    let value = transport
        .call("channel_leave", json!({ "channel": channel }))
        .await?;
    Ok(crate::channel_render::format_channel_leave_result(&value))
}

// ── Dispatch ─────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DispatchCommand {
    pub(crate) target: String,
    pub(crate) workspace: String,
    pub(crate) channels: Vec<String>,
    pub(crate) message: String,
}

impl DispatchCommand {
    pub(crate) fn from_json(args: &Value, surface: &str) -> Result<Self> {
        parse::allow_only(
            args,
            &["target", "workspace", "channels", "message"],
            surface,
        )?;
        Ok(Self {
            target: parse::required_str(args, "target")?.to_string(),
            workspace: parse::required_str(args, "workspace")?.to_string(),
            channels: parse::string_array(args, "channels")?,
            message: parse::required_str(args, "message")?.to_string(),
        })
    }

    pub(crate) fn to_rpc_params(&self) -> Value {
        json!({
            "target": self.target,
            "workspace": self.workspace,
            "channels": self.channels,
            "message": self.message,
        })
    }
}

pub(crate) async fn dispatch_text(
    transport: &impl RpcTransport,
    cmd: DispatchCommand,
) -> Result<String> {
    let value = transport.call("dispatch", cmd.to_rpc_params()).await?;
    Ok(crate::channel_render::format_dispatch_result(&value))
}
