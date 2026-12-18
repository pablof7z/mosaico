use super::*;
mod answer;
mod ask;
mod notices;
mod reply;
mod send;
pub(super) use answer::{channel_answer, ChannelAnswerRequest};
pub(super) use ask::{channel_ask, ChannelAskRequest};
pub(super) use reply::channel_reply;
pub(super) use send::{channel_send, ChannelSendRequest};
mod wait;
pub(super) use wait::{parse_wait_seconds, wait, WaitArgs};
#[cfg(test)]
mod envelope;
#[cfg(test)]
pub(super) use envelope::{format_envelope, EnvelopeView};

pub(super) async fn channel_react(id: String, emoji: String) -> Result<()> {
    let transport = crate::cli::context::CliRpcTransport::current_process();
    let text =
        crate::client_ops::react_text(&transport, crate::client_ops::ReactCommand { id, emoji })
            .await?;
    println!("{text}");
    Ok(())
}

pub(super) struct ChannelReadRequest {
    pub id: Option<String>,
    pub since: Option<String>,
    pub limit: Option<u64>,
    pub offset: Option<u64>,
    pub tail: bool,
    pub live: bool,
    pub channel: Option<String>,
}

pub(super) async fn channel_read(req: ChannelReadRequest) -> Result<()> {
    let since_ts = req
        .since
        .as_deref()
        .map(crate::util::parse_time)
        .transpose()?;
    let effective_tail = req.tail || req.since.is_none();
    let effective_limit = req.limit.or_else(|| {
        if req.since.is_none() || req.tail {
            Some(10)
        } else {
            None
        }
    });
    let colors = crate::console_style::NameColors::for_stdout();
    let cmd = crate::client_ops::ChannelReadCommand {
        id: req.id,
        channel: req.channel,
        since: since_ts,
        limit: effective_limit,
        offset: req.offset.unwrap_or(0),
        tail: effective_tail,
        live: req.live,
    };

    let params = crate::cli::rpc_params(cmd.to_rpc_params());
    let mut client = crate::daemon::client::Client::connect_or_spawn().await?;
    client
        .stream("channel_read", params, move |item| {
            println!(
                "{}",
                crate::channel_render::render_channel_read_row(&item, colors)
            );
        })
        .await
}

pub(super) fn read_json_array_or_single<T: serde::de::DeserializeOwned>(
    spec: &str,
    flag: &str,
    noun_plural: &str,
    noun_singular: &str,
) -> Result<Vec<T>> {
    let raw = if spec == "-" {
        let mut buf = String::new();
        io::stdin()
            .read_to_string(&mut buf)
            .with_context(|| format!("reading {flag} from stdin"))?;
        buf
    } else if let Some(path) = spec.strip_prefix('@') {
        std::fs::read_to_string(path).with_context(|| format!("reading {flag} from {path:?}"))?
    } else {
        spec.to_string()
    };
    let value: serde_json::Value =
        serde_json::from_str(&raw).with_context(|| format!("parsing {flag}"))?;
    if value.is_array() {
        serde_json::from_value(value).with_context(|| format!("decoding {noun_plural} array"))
    } else if value.is_object() {
        let single: T = serde_json::from_value(value)
            .with_context(|| format!("decoding {noun_singular} object"))?;
        Ok(vec![single])
    } else {
        bail!("{flag} must be a JSON array of {noun_plural} or a single {noun_singular} object")
    }
}

pub(super) fn resolve_send_message_body(raw: Option<String>) -> Result<String> {
    match raw {
        Some(message) if message == "-" => read_stdin_message(),
        Some(message) if message.is_empty() => bail!("message must not be empty"),
        Some(message) => Ok(expand_message_argument_newlines(message)),
        None => {
            if io::stdin().is_terminal() {
                bail!(
                    "missing message; pass it positionally, via --message, \
                     or pipe/heredoc it on stdin"
                );
            }
            read_stdin_message()
        }
    }
}

pub(super) fn expand_message_argument_newlines(message: String) -> String {
    message.replace("\\n", "\n")
}

fn read_stdin_message() -> Result<String> {
    let mut message = String::new();
    io::stdin()
        .read_to_string(&mut message)
        .context("failed to read message from stdin")?;
    let message = strip_single_trailing_newline(message);
    if message.is_empty() {
        bail!("message from stdin was empty");
    }
    Ok(message)
}

fn strip_single_trailing_newline(mut s: String) -> String {
    if s.ends_with('\n') {
        s.pop();
        if s.ends_with('\r') {
            s.pop();
        }
    }
    s
}

#[cfg(test)]
mod tests;
