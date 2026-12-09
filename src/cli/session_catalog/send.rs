use anyhow::{Context, Result};
use clap::Args;
use serde::Deserialize;

#[derive(Args)]
pub(in crate::cli) struct SendArgs {
    /// Session handle (with optional @), npub, or hex pubkey.
    #[arg(value_name = "HANDLE")]
    target: String,

    /// Signing key as a bech32 nsec or hex secret key.
    #[arg(long, value_name = "NSEC")]
    nsec: String,

    /// Message text. Use "-" to read from stdin.
    #[arg(value_name = "MESSAGE", conflicts_with = "message_flag")]
    message: Option<String>,

    /// Message text. Use "-" to read from stdin.
    #[arg(long = "message", value_name = "MESSAGE")]
    message_flag: Option<String>,

    /// Print JSON with the full event ID, relay channel ID, handle, and hex pubkey.
    #[arg(long)]
    json: bool,
}

#[derive(Deserialize)]
struct SendReceipt {
    id: String,
    channel: String,
    handle: String,
}

pub(super) async fn run(args: SendArgs) -> Result<()> {
    let message =
        crate::cli::messaging::resolve_send_message_body(args.message_flag.or(args.message))?;
    let response = crate::cli::daemon_call_async(
        "session_send",
        serde_json::json!({"target": args.target, "nsec": args.nsec, "message": message}),
    )
    .await?;
    if args.json {
        println!("{response}");
    } else {
        let receipt: SendReceipt =
            serde_json::from_value(response).context("reading send receipt")?;
        println!(
            "Sent chat {} to @{} in {}",
            receipt.id, receipt.handle, receipt.channel
        );
    }
    Ok(())
}
