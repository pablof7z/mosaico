use super::*;
use crate::test_env::EnvGuard;

fn write(path: &std::path::Path, body: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, body).unwrap();
}

fn isolated_home() -> (tempfile::TempDir, std::path::PathBuf, EnvGuard) {
    let root = tempfile::tempdir().unwrap();
    let home = root.path().join("mosaico");
    let mut env = EnvGuard::set("MOSAICO_HOME", &home);
    env.set_var("MOSAICO_ISOLATED_HOME_OK", "1");
    env.set_var("HOME", root.path());
    (root, home, env)
}

#[test]
fn interactive_launch_uses_pty_with_codex_no_daemon() {
    let (_root, _home, _env) = isolated_home();
    let source = resolve_harness_source(
        crate::session::Harness::Codex,
        "codex",
        None,
        LaunchIntent::Interactive,
        &Default::default(),
        &Default::default(),
    )
    .unwrap();
    assert_eq!(source.command, ["codex", "--no-daemon"]);
    assert_eq!(
        source.transport.kind(),
        crate::session_host::transport::TransportKind::Pty
    );
    assert_eq!(source.preset, None);
}

#[test]
fn one_harness_and_preset_realize_per_launch_transport() {
    let (_root, home, _env) = isolated_home();
    write(
        &home.join("presets.json"),
        r#"{"unrestricted":{"codex":{"pty":["--yolo"],"app-server":["--server-arg"]}}}"#,
    );
    crate::identity::add_local_agent(&home, "reviewer", "codex", None, Some("unrestricted"), 1)
        .unwrap();

    let interactive = resolve_harness_source(
        crate::session::Harness::Codex,
        "reviewer",
        None,
        LaunchIntent::Interactive,
        &Default::default(),
        &Default::default(),
    )
    .unwrap();
    assert_eq!(interactive.command, ["codex", "--no-daemon", "--yolo"]);

    let managed = resolve_harness_source(
        crate::session::Harness::Codex,
        "reviewer",
        None,
        LaunchIntent::Managed,
        &Default::default(),
        &Default::default(),
    )
    .unwrap();
    assert_eq!(managed.command, ["codex", "app-server", "--server-arg"]);
    assert_eq!(managed.preset.as_deref(), Some("unrestricted"));
}

#[test]
fn missing_selected_preset_fails_loudly() {
    let (_root, home, _env) = isolated_home();
    crate::identity::add_local_agent(&home, "reviewer", "codex", None, Some("missing"), 1).unwrap();
    let error = resolve_harness_source(
        crate::session::Harness::Codex,
        "reviewer",
        None,
        LaunchIntent::Interactive,
        &Default::default(),
        &Default::default(),
    )
    .err()
    .unwrap();
    assert!(format!("{error:#}").contains("missing"));
}

#[test]
fn managed_resume_can_preserve_admitted_transport() {
    let (_root, _home, _env) = isolated_home();
    let source = resolve_harness_source(
        crate::session::Harness::Codex,
        "reviewer",
        Some("pty"),
        LaunchIntent::Managed,
        &Default::default(),
        &Default::default(),
    )
    .unwrap();
    assert_eq!(
        source.transport.kind(),
        crate::session_host::transport::TransportKind::Pty
    );
}

#[test]
fn agy_selects_pty_for_interactive_and_acp_for_managed_with_presets() {
    let (_root, home, _env) = isolated_home();
    write(
        &home.join("presets.json"),
        r#"{"lab":{"agy":{"pty":["--mode","auto"],"acp":["--sandbox"]}}}"#,
    );
    crate::identity::add_local_agent(&home, "agy-lab", "agy", None, Some("lab"), 1).unwrap();

    let interactive = resolve_harness_source(
        crate::session::Harness::Agy,
        "agy-lab",
        None,
        LaunchIntent::Interactive,
        &Default::default(),
        &Default::default(),
    )
    .unwrap();
    assert_eq!(interactive.command, ["agy", "--mode", "auto"]);
    assert_eq!(
        interactive.transport.kind(),
        crate::session_host::transport::TransportKind::Pty
    );

    let managed = resolve_harness_source(
        crate::session::Harness::Agy,
        "agy-lab",
        None,
        LaunchIntent::Managed,
        &Default::default(),
        &Default::default(),
    )
    .unwrap();
    assert_eq!(managed.command, ["agy", "acp", "--sandbox"]);
    assert_eq!(
        managed.transport.kind(),
        crate::session_host::transport::TransportKind::Acp
    );

    let resumed_pty = resolve_harness_source(
        crate::session::Harness::Agy,
        "agy-lab",
        Some("pty"),
        LaunchIntent::Managed,
        &Default::default(),
        &Default::default(),
    )
    .unwrap();
    assert_eq!(
        resumed_pty.transport.kind(),
        crate::session_host::transport::TransportKind::Pty
    );
}

#[tokio::test]
async fn blacklisted_agent_is_unknown_for_fresh_launch() {
    use std::os::unix::fs::PermissionsExt as _;

    let (root, home, mut env) = isolated_home();
    let bin = root.path().join(".local/bin");
    let codex_bin = bin.join("codex");
    write(&codex_bin, "#!/bin/sh\n");
    std::fs::set_permissions(&codex_bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    env.set_var("PATH", &bin);
    std::fs::create_dir_all(&home).unwrap();
    crate::identity::add_local_agent(&home, "reviewer", "codex", None, None, 1).unwrap();
    let state = crate::daemon::server::DaemonState::new_for_test().await;
    state.refresh_agent_catalog().unwrap();
    state.set_blacklisted_agents_for_test(["reviewer", "codex"]);

    for slug in ["reviewer", "codex"] {
        let error =
            resolve_agent_source(&state, slug, root.path(), LaunchIntent::Interactive, None)
                .err()
                .expect("blacklisted agent must not resolve for fresh launch");
        assert!(
            UnknownAgent::is_cause_of(&error),
            "expected UnknownAgent for {slug}, got: {error:#}"
        );
    }
}

#[test]
fn existing_sessions_keep_their_harness_when_the_role_is_rebound() {
    let (_root, home, _env) = isolated_home();
    crate::identity::add_local_agent(&home, "writer", "claude-code", None, None, 1).unwrap();
    let source = resolve_harness_source(
        crate::session::Harness::Codex,
        "writer",
        Some("pty"),
        LaunchIntent::Managed,
        &Default::default(),
        &Default::default(),
    )
    .unwrap();
    assert_eq!(source.harness, crate::session::Harness::Codex);
    assert_eq!(source.command, ["codex", "--no-daemon"]);
}
