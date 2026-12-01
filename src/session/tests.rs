use super::*;
use std::collections::HashMap;

#[test]
fn pi_is_a_canonical_harness_and_default_target() {
    let pi = Harness::from_str("pi");
    assert_eq!(pi.as_str(), "pi");
    assert_eq!(pi.agent_slug(), "pi");
    assert_eq!(pi.executable(), "pi");
}

#[test]
fn config_home_honors_harness_env_overrides_and_defaults() {
    let home = Path::new("/Users/alice");
    let empty = |_key: &str| None;
    assert_eq!(
        Harness::ClaudeCode.config_home_with(home, empty),
        home.join(".claude")
    );
    assert_eq!(
        Harness::Codex.config_home_with(home, empty),
        home.join(".codex")
    );
    assert_eq!(
        Harness::Opencode.config_home_with(home, empty),
        home.join(".config/opencode")
    );
    assert_eq!(
        Harness::Grok.config_home_with(home, empty),
        home.join(".grok")
    );
    assert_eq!(
        Harness::Goose.config_home_with(home, empty),
        home.join(".config/goose")
    );
    assert_eq!(
        Harness::Hermes.config_home_with(home, empty),
        home.join(".hermes")
    );
    assert_eq!(
        Harness::Kimi.config_home_with(home, empty),
        home.join(".kimi-code")
    );
    assert_eq!(
        Harness::Pi.config_home_with(home, empty),
        home.join(".pi/agent")
    );
    assert_eq!(
        Harness::Agy.config_home_with(home, empty),
        home.join(".gemini/config")
    );

    let overrides = HashMap::from([
        ("CODEX_HOME", "/tmp/codex"),
        ("XDG_CONFIG_HOME", "/tmp/xdg"),
        ("GROK_HOME", "/tmp/grok"),
        ("GOOSE_PATH_ROOT", "/tmp/goose-root"),
        ("HERMES_HOME", "/tmp/hermes"),
        ("KIMI_CODE_HOME", "/tmp/kimi"),
        ("PI_CODING_AGENT_DIR", "/tmp/pi-agent"),
    ]);
    let env = |key: &str| overrides.get(key).map(OsString::from);
    assert_eq!(
        Harness::Codex.config_home_with(home, env),
        PathBuf::from("/tmp/codex")
    );
    assert_eq!(
        Harness::Opencode.config_home_with(home, env),
        PathBuf::from("/tmp/xdg/opencode")
    );
    assert_eq!(
        Harness::Grok.config_home_with(home, env),
        PathBuf::from("/tmp/grok")
    );
    assert_eq!(
        Harness::Goose.config_home_with(home, env),
        PathBuf::from("/tmp/goose-root/config")
    );
    assert_eq!(
        Harness::Hermes.config_home_with(home, env),
        PathBuf::from("/tmp/hermes")
    );
    assert_eq!(
        Harness::Kimi.config_home_with(home, env),
        PathBuf::from("/tmp/kimi")
    );
    assert_eq!(
        Harness::Pi.config_home_with(home, env),
        PathBuf::from("/tmp/pi-agent")
    );

    let empty_str = |_key: &str| Some(OsString::new());
    assert_eq!(
        Harness::Codex.config_home_with(home, empty_str),
        home.join(".codex")
    );
    assert_eq!(
        Harness::Pi.config_home_with(home, empty_str),
        home.join(".pi/agent")
    );
}
