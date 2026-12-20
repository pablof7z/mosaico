use crate::client_ops::{self, parse, RpcTransport};
use anyhow::Result;
use serde_json::Value;

pub(super) async fn channel_send(
    args: &Value,
    transport: &impl RpcTransport,
    allow_local_attachments: bool,
) -> Result<String> {
    validate_channel_send_args(args, allow_local_attachments)?;
    let wait_seconds = parse::optional_positive_u64(args, "seconds")?;
    if let Some(reply_to) = parse::optional_str(args, "reply_to") {
        if wait_seconds.is_some() {
            anyhow::bail!("seconds is only valid when sending a new message");
        }
        let cmd = client_ops::ReplyCommand {
            id: reply_to,
            message: parse::required_str(args, "message")?.to_string(),
            attachments: attachment_specs(args, allow_local_attachments)?,
        };
        return client_ops::reply_text(transport, cmd).await;
    }
    let cmd = build_send_command(args, allow_local_attachments)?;
    client_ops::send_text(transport, cmd).await
}

fn build_send_command(
    args: &Value,
    allow_local_attachments: bool,
) -> Result<client_ops::SendCommand> {
    validate_channel_send_args(args, allow_local_attachments)?;
    Ok(client_ops::SendCommand {
        message: parse::required_str(args, "message")?.to_string(),
        attachments: attachment_specs(args, allow_local_attachments)?,
        tags: parse::string_array(args, "tags")?,
        force: parse::bool_or(args, "force", false),
        channel: parse::optional_str(args, "channel"),
        wait_seconds: parse::optional_positive_u64(args, "seconds")?,
    })
}

#[cfg(test)]
pub(super) fn channel_send_params(args: &Value, allow_local_attachments: bool) -> Result<Value> {
    Ok(build_send_command(args, allow_local_attachments)?.to_rpc_params())
}

fn validate_channel_send_args(args: &Value, allow_local_attachments: bool) -> Result<()> {
    if allow_local_attachments {
        parse::allow_only(
            args,
            &[
                "message",
                "tags",
                "force",
                "channel",
                "seconds",
                "reply_to",
                "attachments",
            ],
            "mosaico.channel_send",
        )
    } else {
        parse::allow_only(
            args,
            &["message", "tags", "force", "channel", "seconds", "reply_to"],
            "mosaico.channel_send",
        )
    }
}

pub(super) fn attachment_specs(
    args: &Value,
    allow_local_attachments: bool,
) -> Result<Vec<crate::attachment::Attachment>> {
    if args.get("attachments").is_some() && !allow_local_attachments {
        anyhow::bail!("attachments are available only to local native harness integrations");
    }
    parse::attachments(args, None)
}
