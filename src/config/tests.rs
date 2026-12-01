use super::*;

#[test]
fn parses_real_tenex_shape_with_camelcase() {
    let json = r#"{
        "version": 3,
        "whitelistedPubkeys": ["aa", "bb"],
        "backendName": "pablos' laptop",
        "mosaicoPrivateKey": "deadbeef"
    }"#;
    let c = Config::from_json_str(json, "fallback").unwrap();
    assert_eq!(c.whitelisted_pubkeys, vec!["aa", "bb"]);
    assert_eq!(c.host, "pablos' laptop");
    assert!(c.relay.is_empty());
    assert_eq!(c.mosaico_private_key.as_deref(), Some("deadbeef"));
    assert_eq!(c.session_ikm_nsec().map(String::as_str), Some("deadbeef"));
    assert_eq!(c.management_nsec().map(String::as_str), Some("deadbeef"));
    assert_eq!(c.backend_nsec().map(String::as_str), Some("deadbeef"));
    assert!(c.user_nsec().is_none());
}

#[test]
fn key_accessors_split_when_both_present() {
    let json = r#"{
        "whitelistedPubkeys": [],
        "userNsec": "operatorkey",
        "mosaicoPrivateKey": "backendkey"
    }"#;
    let c = Config::from_json_str(json, "host").unwrap();
    assert_eq!(c.session_ikm_nsec().map(String::as_str), Some("backendkey"));
    assert_eq!(c.management_nsec().map(String::as_str), Some("backendkey"));
    assert_eq!(c.backend_nsec().map(String::as_str), Some("backendkey"));
    assert_eq!(c.user_nsec().map(String::as_str), Some("operatorkey"));
}

#[test]
fn user_nsec_alone_is_not_a_management_key() {
    let json = r#"{ "userNsec": "operatorkey" }"#;
    let c = Config::from_json_str(json, "host").unwrap();
    assert!(c.management_nsec().is_none());
    assert!(c.session_ikm_nsec().is_none());
    assert!(c.backend_nsec().is_none());
    assert_eq!(c.user_nsec().map(String::as_str), Some("operatorkey"));
}

#[test]
fn explicit_relay_wins_and_host_falls_back() {
    let json = r#"{"whitelistedPubkeys":[],"relay":"wss://r1"}"#;
    let c = Config::from_json_str(json, "fallback-host").unwrap();
    assert_eq!(c.relay, "wss://r1");
    assert_eq!(c.host, "fallback-host");
    assert!(c.whitelisted_pubkeys.is_empty());
}

#[test]
fn runtime_config_requires_an_explicit_relay() {
    let config = Config::from_json_str(r#"{"whitelistedPubkeys":[]}"#, "host").unwrap();
    let error = require_configured_relay(config).unwrap_err().to_string();

    assert!(error.contains("externally operated NIP-29 relay"));
    assert!(error.contains("mosaico setup --relay <ws-url>"));
}

#[test]
fn per_session_rooms_defaults_off_and_parses_when_set() {
    let off = Config::from_json_str(r#"{"whitelistedPubkeys":[]}"#, "host").unwrap();
    assert!(!off.per_session_rooms);
    let on = Config::from_json_str(
        r#"{"whitelistedPubkeys":[],"perSessionRooms":true}"#,
        "host",
    )
    .unwrap();
    assert!(on.per_session_rooms);
}

#[test]
fn attachment_directory_defaults_under_mosaico_home_and_resolves_relative_values() {
    let home = Path::new("/home/alice/.mosaico");
    assert_eq!(
        attachment_directory::resolve(None, home).unwrap(),
        home.join("tmp/attachments")
    );
    assert_eq!(
        attachment_directory::resolve(Some("shared/files".into()), home).unwrap(),
        home.join("shared/files")
    );
    assert_eq!(
        attachment_directory::resolve(Some("/var/tmp/mosaico".into()), home).unwrap(),
        PathBuf::from("/var/tmp/mosaico")
    );
}

#[test]
fn attachment_directory_absolutizes_relative_home_and_configured_value() {
    let current = std::env::current_dir().unwrap();
    assert_eq!(
        attachment_directory::resolve(
            Some("shared/../received".into()),
            Path::new("relative-mosaico-home"),
        )
        .unwrap(),
        current.join("relative-mosaico-home/received")
    );
    assert_eq!(
        attachment_directory::resolve(None, Path::new("relative-mosaico-home")).unwrap(),
        current.join("relative-mosaico-home/tmp/attachments")
    );
}

#[test]
fn daemon_upsert_persists_absolute_attachment_directory_and_unknown_fields() {
    let root = tempfile::tempdir().unwrap();
    let home = root.path().join("mosaico-home");
    std::fs::create_dir_all(&home).unwrap();
    let path = home.join("config.json");
    std::fs::write(
        &path,
        r#"{"relay":"wss://relay.example","unknown":{"keep":true}}"#,
    )
    .unwrap();
    let mut env = crate::test_env::EnvGuard::set("MOSAICO_HOME", &home);
    env.set_var("MOSAICO_CONFIG", &path);

    let directory = ensure_attachment_receive_directory().unwrap();
    let first = std::fs::read_to_string(&path).unwrap();
    ensure_attachment_receive_directory().unwrap();
    let second = std::fs::read_to_string(&path).unwrap();
    let json: serde_json::Value = serde_json::from_str(&second).unwrap();

    assert_eq!(directory, home.join("tmp/attachments"));
    assert_eq!(
        json["attachmentReceiveDirectory"],
        directory.display().to_string()
    );
    assert_eq!(json["unknown"]["keep"], true);
    assert_eq!(first, second);
}

#[test]
fn cross_project_boundary_defaults_to_warn_reads_and_deny_writes() {
    let config = Config::from_json_str(r#"{"relay":"wss://relay.example"}"#, "host").unwrap();

    assert_eq!(
        config.cross_project_boundary,
        CrossProjectBoundary {
            read: BoundaryAction::Warn,
            write: BoundaryAction::Deny,
        }
    );
}

#[test]
fn cross_project_boundary_accepts_every_configured_action() {
    for (value, expected) in [
        ("allow", BoundaryAction::Allow),
        ("warn", BoundaryAction::Warn),
        ("deny", BoundaryAction::Deny),
    ] {
        let body = format!(
            r#"{{
              "relay":"wss://relay.example",
              "agents":{{"behavior":{{"crossProjectBoundary":{{
                "read":"{value}",
                "write":"{value}"
              }}}}}}
            }}"#
        );
        let config = Config::from_json_str(&body, "host").unwrap();
        assert_eq!(config.cross_project_boundary.read, expected);
        assert_eq!(config.cross_project_boundary.write, expected);
    }
}

#[test]
fn cross_project_boundary_rejects_unknown_actions() {
    let error = Config::from_json_str(
        r#"{
          "relay":"wss://relay.example",
          "agents":{"behavior":{"crossProjectBoundary":{"read":"prompt"}}}
        }"#,
        "host",
    )
    .unwrap_err();

    assert!(error.to_string().contains("parsing mosaico config json"));
}

#[test]
fn agents_blacklist_defaults_empty_and_normalizes_entries() {
    let empty = Config::from_json_str(r#"{"relay":"wss://relay.example"}"#, "host").unwrap();
    assert!(empty.blacklisted_agents.is_empty());

    let parsed = Config::from_json_str(
        r#"{
          "relay": "wss://relay.example",
          "agents": { "blacklist": [" infra-pi ", "claude", "", "claude"] }
        }"#,
        "host",
    )
    .unwrap();
    assert_eq!(
        parsed.blacklisted_agents,
        BTreeSet::from(["claude".to_string(), "infra-pi".to_string()])
    );
}

#[test]
fn add_blacklisted_agents_persists_sorted_deduped_and_preserves_other_fields() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("config.json");
    std::fs::write(
        &path,
        r#"{
          "relay": "wss://relay.example",
          "unknown": { "keep": true },
          "agents": {
            "behavior": { "crossProjectBoundary": { "read": "allow", "write": "warn" } }
          }
        }"#,
    )
    .unwrap();

    let (list, added) =
        add_blacklisted_agents(&path, &["infra-pi".into(), "claude".into()]).unwrap();
    assert_eq!(list, vec!["claude", "infra-pi"]);
    assert_eq!(added, 2);

    let (repeat, added_repeat) = add_blacklisted_agents(&path, &["claude".into()]).unwrap();
    assert_eq!(repeat, vec!["claude", "infra-pi"]);
    assert_eq!(added_repeat, 0);

    let body = std::fs::read_to_string(&path).unwrap();
    let json: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(json["unknown"]["keep"], true);
    assert_eq!(
        json["agents"]["behavior"]["crossProjectBoundary"]["read"],
        "allow"
    );
    assert_eq!(
        json["agents"]["blacklist"],
        serde_json::json!(["claude", "infra-pi"])
    );
    let parsed = Config::from_json_str(&body, "host").unwrap();
    assert_eq!(
        parsed.blacklisted_agents,
        BTreeSet::from(["claude".to_string(), "infra-pi".to_string()])
    );
}

#[test]
fn add_blacklisted_agents_rejects_empty_and_invalid_slugs() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("config.json");
    std::fs::write(&path, r#"{"relay":"wss://relay.example"}"#).unwrap();

    assert!(add_blacklisted_agents(&path, &[]).is_err());
    assert!(add_blacklisted_agents(&path, &["bad slug!".into()]).is_err());
}

#[test]
fn harness_order_accepts_partial_lists_of_canonical_names() {
    use crate::session::Harness;

    let config = Config::from_json_str(
        r#"{"agents":{"harnessOrder":["codex","claude-code"]}}"#,
        "host",
    )
    .unwrap();
    assert_eq!(config.harness_order, [Harness::Codex, Harness::ClaudeCode]);
    assert!(Config::from_json_str("{}", "host")
        .unwrap()
        .harness_order
        .is_empty());

    for (names, diagnostic) in [
        (r#"["claude"]"#, "unknown harness"),
        (r#"["pi","pi"]"#, "duplicate harness"),
    ] {
        let body = format!(r#"{{"agents":{{"harnessOrder":{names}}}}}"#);
        let error = Config::from_json_str(&body, "host").unwrap_err();
        assert!(error.to_string().contains(diagnostic), "{error:#}");
    }
}
