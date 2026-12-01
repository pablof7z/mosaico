use super::*;

#[test]
fn home_dir_uses_home_env() {
    assert_eq!(
        home_dir_from_env(Some("/Users/alice".to_string())).unwrap(),
        PathBuf::from("/Users/alice")
    );
}

#[test]
fn home_dir_refuses_absent_or_empty_home() {
    for home in [None, Some(String::new())] {
        let err = home_dir_from_env(home).unwrap_err().to_string();
        assert!(err.contains("HOME is not set"));
        assert!(err.contains("MOSAICO and MOSAICO_HOME only select"));
    }
}

#[test]
fn installer_config_paths_honor_codex_and_xdg_env_overrides() {
    let dir = tempfile::tempdir().unwrap();
    let mut env = crate::test_env::EnvGuard::set("HOME", dir.path());
    env.set_var("CODEX_HOME", dir.path().join("custom-codex"));
    env.set_var("XDG_CONFIG_HOME", dir.path().join("custom-xdg"));
    let all = harnesses().unwrap();
    let codex = all.iter().find(|h| h.id == "codex").unwrap();
    let opencode = all.iter().find(|h| h.id == "opencode").unwrap();
    assert_eq!(
        codex.config_path,
        dir.path().join("custom-codex/hooks.json")
    );
    assert_eq!(
        opencode.config_path,
        dir.path().join("custom-xdg/opencode/plugin/mosaico.ts")
    );
}
