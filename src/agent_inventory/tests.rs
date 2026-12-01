use super::*;
use crate::agent_catalog::DiscoveryRoots;

fn write(path: &Path, body: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, body).unwrap();
}

#[test]
fn one_role_uses_alphabetical_or_configured_harness_order() {
    let home = tempfile::tempdir().unwrap();
    write(
        &home.path().join(".codex/agents/writer.toml"),
        "name='writer'\ndescription='Writes with Codex'\ndeveloper_instructions='Write'",
    );
    write(
        &home.path().join(".claude/agents/writer.md"),
        "---\nname: writer\ndescription: Writes with Claude\n---\nWrite",
    );
    write(&home.path().join(".pi/writer/settings.json"), "{}");
    write(&home.path().join(".pi/editor/settings.json"), "{}");
    let catalog = AgentCatalog::discover(&DiscoveryRoots::for_user_home(home.path()), &[]).unwrap();
    let installed = [Harness::Pi, Harness::Codex, Harness::ClaudeCode];
    let inventory = AgentInventory::build(
        home.path(),
        &installed,
        &catalog,
        None,
        &BTreeSet::new(),
        &[],
    );
    let writer = inventory.find("writer").unwrap();
    assert_eq!(writer.harness, Harness::ClaudeCode);
    assert_eq!(writer.use_criteria, "Writes with Claude");
    assert_eq!(
        writer.native_harnesses,
        [Harness::ClaudeCode, Harness::Codex, Harness::Pi]
    );
    assert_eq!(
        inventory
            .agents
            .iter()
            .map(|agent| agent.slug.as_str())
            .collect::<Vec<_>>(),
        ["claude", "codex", "editor-pi", "pi", "writer"]
    );

    let order = [Harness::Kimi, Harness::Pi, Harness::Codex];
    let preferred = AgentInventory::build(
        home.path(),
        &installed,
        &catalog,
        None,
        &BTreeSet::new(),
        &order,
    );
    let writer = preferred.find("writer").unwrap();
    assert_eq!(writer.harness, Harness::Pi);
    assert!(
        matches!(&writer.source, AgentSource::DetectedProfile { profile }
        if profile.path == home.path().join(".pi/writer"))
    );
    assert!(!home.path().join("agents/writer.json").exists());

    crate::identity::add_local_agent(home.path(), "writer", "codex", None, None, 1).unwrap();
    let pinned = AgentInventory::build(
        home.path(),
        &installed,
        &catalog,
        None,
        &BTreeSet::new(),
        &order,
    );
    assert_eq!(pinned.agents.len(), preferred.agents.len());
    let writer = pinned.find("writer").unwrap();
    assert_eq!(writer.harness, Harness::Codex);
    assert_eq!(
        writer.native_harnesses,
        [Harness::Pi, Harness::Codex, Harness::ClaudeCode]
    );
}

#[test]
fn durable_agent_carries_canonical_harness_and_preset() {
    let home = tempfile::tempdir().unwrap();
    crate::identity::add_local_agent(
        home.path(),
        "writer",
        "codex",
        None,
        Some("unrestricted"),
        10,
    )
    .unwrap();
    let catalog = AgentCatalog::discover(&DiscoveryRoots::for_user_home(home.path()), &[]).unwrap();
    let inventory = AgentInventory::build(
        home.path(),
        &[Harness::Codex],
        &catalog,
        None,
        &BTreeSet::new(),
        &[],
    );
    let writer = inventory.find("writer").unwrap();
    assert_eq!(writer.harness, Harness::Codex);
    assert!(matches!(
        &writer.source,
        AgentSource::Durable { preset: Some(name), .. } if name == "unrestricted"
    ));
}

#[test]
fn daemon_inventory_wire_roundtrips_the_domain_model() {
    let inventory = AgentInventory {
        agents: vec![Agent {
            slug: "codex".into(),

            harness: Harness::Codex,
            use_criteria: "General coding".into(),
            available_since: 7,
            source: AgentSource::DetectedHarness,
            native_harnesses: Vec::new(),
        }],
        failures: vec![],
    };
    let decoded: AgentInventory =
        serde_json::from_value(serde_json::to_value(&inventory).unwrap()).unwrap();
    assert_eq!(decoded.agents, inventory.agents);
}

#[test]
fn blacklist_excludes_generic_native_durable_and_shared_roles() {
    let home = tempfile::tempdir().unwrap();
    write(
        &home.path().join(".codex/agents/writer.toml"),
        "name='writer'\ndescription='Writes with Codex'\ndeveloper_instructions='Write'",
    );
    write(
        &home.path().join(".claude/agents/writer.md"),
        "---\nname: writer\ndescription: Writes with Claude\n---\nWrite",
    );
    write(&home.path().join(".pi/infra/settings.json"), "{}");
    crate::identity::add_local_agent(home.path(), "claude", "claude-code", None, None, 10).unwrap();
    crate::identity::add_local_agent(home.path(), "planner", "codex", None, None, 10).unwrap();

    let catalog = AgentCatalog::discover(&DiscoveryRoots::for_user_home(home.path()), &[]).unwrap();
    let blacklist = BTreeSet::from([
        "claude".to_string(),
        "infra-pi".to_string(),
        "planner".to_string(),
        "writer".to_string(),
    ]);
    let inventory = AgentInventory::build(
        home.path(),
        &[Harness::ClaudeCode, Harness::Codex, Harness::Pi],
        &catalog,
        None,
        &blacklist,
        &[],
    );

    assert!(inventory.find("claude").is_none());
    assert!(inventory.find("infra-pi").is_none());
    assert!(inventory.find("planner").is_none());
    assert!(inventory.find("writer").is_none());
    assert!(inventory.find("codex").is_some());
    assert!(inventory.find("pi").is_some());
}
