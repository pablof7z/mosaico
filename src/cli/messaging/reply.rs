use super::*;
use crate::cli::context::CliRpcTransport;
use crate::client_ops;

pub(in crate::cli) async fn channel_reply(
    id: String,
    message: String,
    attachments: Vec<crate::attachment::Attachment>,
) -> Result<()> {
    let transport = CliRpcTransport::current_process();
    let v = client_ops::reply(
        &transport,
        client_ops::ReplyCommand {
            id,
            message,
            attachments,
        },
    )
    .await?;
    let id = v["id"].as_str().unwrap_or("?");
    println!("sent reply {id}");
    super::notices::print_send_notices(&v)?;
    Ok(())
}
