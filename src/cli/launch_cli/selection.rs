use anyhow::Result;

pub(super) async fn validate_fresh_agent(requested: &str, cwd: &std::path::Path) -> Result<()> {
    let value =
        crate::cli::daemon_call_async("agent_inventory", serde_json::json!({ "cwd": cwd })).await?;
    let inventory: crate::agent_inventory::AgentInventory = serde_json::from_value(value)?;
    anyhow::ensure!(
        inventory.find(requested).is_some(),
        "no available agent named {requested:?}"
    );
    Ok(())
}
