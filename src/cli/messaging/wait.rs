use super::*;
use crate::cli::context::CliRpcTransport;
use crate::client_ops::{self, RpcTransport};
use clap::Args;

#[derive(Args)]
pub(in crate::cli) struct WaitArgs {
    /// Maximum number of seconds to wait.
    #[arg(value_name = "SECONDS", value_parser = parse_wait_seconds)]
    pub(in crate::cli) timeout_secs: u64,
    /// Narrow the wait to a joined channel. Repeat for several channels.
    #[arg(long = "channel", value_name = "CHANNEL")]
    pub(in crate::cli) channels: Vec<String>,
    /// Only return chat authored by this human or agent. Repeat to match any author.
    #[arg(long = "from", value_name = "MEMBER")]
    pub(in crate::cli) from: Vec<String>,
}

pub(in crate::cli) fn parse_wait_seconds(raw: &str) -> std::result::Result<u64, String> {
    let seconds = raw
        .parse::<u64>()
        .map_err(|_| format!("invalid wait duration {raw:?}: expected whole seconds"))?;
    if seconds == 0 {
        return Err("wait duration must be at least 1 second".to_string());
    }
    Ok(seconds)
}

pub(in crate::cli) async fn wait(args: WaitArgs) -> Result<()> {
    let transport = CliRpcTransport::current_process();
    let cmd = client_ops::WaitCommand {
        timeout_secs: args.timeout_secs,
        channels: args.channels,
        from_labels: args.from,
    };
    println!("{}", client_ops::wait_text(&transport, cmd).await?);
    Ok(())
}

pub(super) async fn wait_for_reply(
    transport: &impl RpcTransport,
    send_result: &serde_json::Value,
    timeout_secs: u64,
) -> Result<()> {
    let result = client_ops::wait_for_reply(transport, send_result, timeout_secs).await?;
    println!(
        "{}",
        crate::channel_render::format_wait_result(&result, crate::util::now_secs())?
    );
    Ok(())
}

#[cfg(test)]
#[path = "wait/tests.rs"]
mod tests;
