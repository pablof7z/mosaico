use super::*;
use crate::session::Harness;

fn scratch() -> tempfile::TempDir {
    tempfile::tempdir().unwrap()
}

#[test]
fn every_declared_driver_cell_looks_up() {
    for declared in driver::all() {
        let resolved = driver::lookup(declared.harness, declared.transport).unwrap();
        assert_eq!(resolved.harness, declared.harness);
        assert_eq!(resolved.transport, declared.transport);
    }
}

#[test]
fn every_canonical_harness_has_a_driver() {
    for harness in Harness::ALL {
        assert!(
            driver::all().iter().any(|driver| driver.harness == harness),
            "{} has no driver",
            harness.as_str()
        );
    }
}

#[test]
fn codex_pty_default_launch_disables_shared_daemon() {
    let resolved = resolve_with(
        &PresetsConfig::default(),
        Harness::Codex,
        Transport::Pty,
        None,
        None,
        scratch().path(),
    )
    .unwrap();
    assert_eq!(resolved.base_argv, ["codex", "--no-daemon"]);
    assert_eq!(resolved.preset, None);
}

#[test]
fn selected_preset_applies_only_selected_transport_args() {
    let presets: PresetsConfig = serde_json::from_str(
        r#"{"unrestricted":{"codex":{"pty":["--yolo"],"app-server":["--server-arg"]}}}"#,
    )
    .unwrap();
    let resolved = resolve_with(
        &presets,
        Harness::Codex,
        Transport::Pty,
        None,
        Some("unrestricted"),
        scratch().path(),
    )
    .unwrap();
    assert_eq!(resolved.base_argv, ["codex", "--no-daemon", "--yolo"]);
    assert_eq!(resolved.preset.as_deref(), Some("unrestricted"));
}

#[test]
fn pty_resume_capability_matches_driver_table() {
    assert!(driver::supports_pty_resume(Harness::Codex));
    assert!(driver::supports_pty_resume(Harness::ClaudeCode));
    assert!(!driver::supports_pty_resume(Harness::Unknown));
}

#[test]
fn canonical_harness_can_resolve_different_transports() {
    for transport in [Transport::Pty, Transport::AppServer] {
        let resolved = resolve_with(
            &PresetsConfig::default(),
            Harness::Codex,
            transport,
            None,
            None,
            scratch().path(),
        )
        .unwrap();
        assert_eq!(resolved.harness, Harness::Codex);
        assert_eq!(resolved.transport, transport);
    }
}

#[test]
fn pi_rpc_is_a_driver_of_the_pi_harness() {
    let pi = driver::lookup(Harness::Pi, Transport::PiRpc).unwrap();
    assert_eq!(pi.base_argv, ["pi", "--mode", "rpc"]);
    assert_eq!(pi.resume, ResumeMechanism::RpcSpawnFlag("--session"));
    assert_eq!(pi.steer, SteerPrimitive::PiRpcSteer);
    assert_eq!(pi.profile, ProfileMechanism::Unsupported);
}

#[test]
fn agy_registers_canonical_pty_and_acp_drivers() {
    assert_eq!(Harness::Agy.as_str(), "agy");
    assert_eq!(Harness::Agy.agent_slug(), "agy");
    assert_eq!(Harness::from_str("agy"), Harness::Agy);
    assert_eq!(serde_json::to_string(&Harness::Agy).unwrap(), "\"agy\"");

    let pty = driver::lookup(Harness::Agy, Transport::Pty).unwrap();
    assert_eq!(pty.base_argv, ["agy"]);
    assert_eq!(pty.resume, ResumeMechanism::AppendFlag("--conversation"));
    assert_eq!(pty.steer, SteerPrimitive::PtyPaste);
    assert_eq!(pty.turn, TurnModel::InteractivePty);
    assert_eq!(pty.profile, ProfileMechanism::CliFlag { flag: "--agent" });

    let acp = driver::lookup(Harness::Agy, Transport::Acp).unwrap();
    assert_eq!(acp.base_argv, ["agy", "acp"]);
    assert_eq!(acp.resume, ResumeMechanism::AcpSessionLoad);
    assert_eq!(acp.steer, SteerPrimitive::None);
    assert_eq!(acp.turn, TurnModel::RpcTurn);
    assert_eq!(acp.profile, ProfileMechanism::CliFlag { flag: "--agent" });

    let presets: PresetsConfig = serde_json::from_str(
        r#"{"fast":{"agy":{"pty":["--model","gemini-2.5-flash"],"acp":["--sandbox"]}}}"#,
    )
    .unwrap();
    let pty_resolved = resolve_with(
        &presets,
        Harness::Agy,
        Transport::Pty,
        Some("reviewer"),
        Some("fast"),
        scratch().path(),
    )
    .unwrap();
    assert_eq!(
        pty_resolved.base_argv,
        ["agy", "--model", "gemini-2.5-flash", "--agent", "reviewer"]
    );
    let acp_resolved = resolve_with(
        &presets,
        Harness::Agy,
        Transport::Acp,
        Some("reviewer"),
        Some("fast"),
        scratch().path(),
    )
    .unwrap();
    assert_eq!(
        acp_resolved.base_argv,
        ["agy", "acp", "--sandbox", "--agent", "reviewer"]
    );
}

#[test]
fn invalid_driver_cells_are_absent() {
    assert!(driver::lookup(Harness::Codex, Transport::Acp).is_none());
    assert!(driver::lookup(Harness::Grok, Transport::AppServer).is_none());
    assert!(driver::lookup(Harness::Pi, Transport::Acp).is_none());
    assert!(driver::lookup(Harness::Pi, Transport::AppServer).is_none());
    assert!(driver::lookup(Harness::Agy, Transport::AppServer).is_none());
    assert!(driver::lookup(Harness::Agy, Transport::PiRpc).is_none());
}

#[test]
fn missing_driver_pair_fails() {
    assert!(resolve_with(
        &PresetsConfig::default(),
        Harness::Grok,
        Transport::Acp,
        None,
        None,
        scratch().path(),
    )
    .is_err());
}

#[test]
fn pi_native_agent_directory_is_applied_to_both_transports() {
    let scratch = tempfile::tempdir().unwrap();
    let profile = scratch.path().join("writer");
    for transport in [Transport::Pty, Transport::PiRpc] {
        assert!(supports_native_agent(Harness::Pi, transport));
        let mut resolved = resolve_with(
            &PresetsConfig::default(),
            Harness::Pi,
            transport,
            None,
            None,
            scratch.path(),
        )
        .unwrap();
        apply_native_agent(
            &mut resolved,
            &crate::agent_catalog::NativeAgentActivation::PiAgentDir(profile.clone()),
            scratch.path(),
        )
        .unwrap();
        assert_eq!(
            resolved.profile.extra_env,
            [(
                "PI_CODING_AGENT_DIR".into(),
                profile.to_str().unwrap().into()
            )]
        );
    }
}
