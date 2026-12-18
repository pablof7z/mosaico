use super::*;

pub(super) async fn channel_create(path: String, about: String, agents: Vec<String>) -> Result<()> {
    crate::channel_ref::split_create_path(&path)?;
    let parsed = parse_agents(&agents)?;
    let v = daemon_call_async(
        "channel_create",
        crate::cli::rpc_params(serde_json::json!({
            "channel": path,
            "about": about,
            "agents": parsed,
        })),
    )
    .await?;
    let oid = v["orchestration_event_id"].as_str().unwrap_or("");
    if v["joined"].as_bool().unwrap_or(false) {
        println!("{path} created and joined");
    } else {
        println!("{path} created");
    }
    if !oid.is_empty() {
        println!("  orchestration kind:9 {}", &oid[..oid.len().min(8)]);
    }
    Ok(())
}

fn parse_agents(agents: &[String]) -> Result<Vec<serde_json::Value>> {
    agents
        .iter()
        .map(|a| crate::channel_render::parse_agent_spec(a))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_agents_requires_backend_qualified_targets() {
        assert!(parse_agents(&["agent".into()]).is_err());
        assert_eq!(
            parse_agents(&["agent@laptop".into()]).unwrap(),
            vec![serde_json::json!({"slug": "agent", "backend": "laptop"})]
        );
    }
}
