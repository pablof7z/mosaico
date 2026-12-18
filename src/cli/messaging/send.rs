use super::*;
use crate::cli::context::CliRpcTransport;
use crate::client_ops;

pub(in crate::cli) struct ChannelSendRequest {
    pub message: String,
    pub attachments: Vec<crate::attachment::Attachment>,
    pub tags: Vec<String>,
    pub force: bool,
    pub channel: Option<String>,
    pub wait: Option<u64>,
}

pub(in crate::cli) async fn channel_send(req: ChannelSendRequest) -> Result<()> {
    let transport = CliRpcTransport::current_process();
    let cmd = client_ops::SendCommand {
        message: req.message,
        attachments: req.attachments,
        tags: req.tags,
        force: req.force,
        channel: req.channel,
        wait_seconds: req.wait,
    };
    let v = client_ops::send_only(&transport, &cmd).await?;
    super::notices::print_send_notices(&v)?;
    if let Some(timeout_secs) = cmd.wait_seconds {
        return super::wait::wait_for_reply(&transport, &v, timeout_secs).await;
    }
    let id = v["id"].as_str().unwrap_or("?");
    println!("sent chat {id}");
    Ok(())
}
