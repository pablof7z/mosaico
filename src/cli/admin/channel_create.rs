use super::*;
use crate::cli::context::CliRpcTransport;
use crate::client_ops;

pub(super) async fn channel_create(path: String, about: String, agents: Vec<String>) -> Result<()> {
    crate::channel_ref::split_create_path(&path)?;
    let cmd = client_ops::ChannelCreateCommand::from_raw_agents(path, about, &agents)?;
    let transport = CliRpcTransport::current_process();
    println!(
        "{}",
        client_ops::channel_create_text(&transport, cmd).await?
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_agents_requires_backend_qualified_targets() {
        assert!(client_ops::ChannelCreateCommand::from_raw_agents(
            "#work/sub".into(),
            "Sub".into(),
            &["agent".into()],
        )
        .is_err());
        let cmd = client_ops::ChannelCreateCommand::from_raw_agents(
            "#work/sub".into(),
            "Sub".into(),
            &["agent@laptop".into()],
        )
        .unwrap();
        assert_eq!(
            cmd.agents,
            vec![serde_json::json!({"slug": "agent", "backend": "laptop"})]
        );
    }
}
