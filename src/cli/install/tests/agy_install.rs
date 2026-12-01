use super::*;

#[test]
fn agy_install_is_idempotent_and_preserves_unrelated_hook_groups() {
    let temp = tempfile::tempdir().unwrap();
    let hooks_path = temp.path().join(".gemini/config/hooks.json");
    write_text(
        &hooks_path,
        r#"{
  "lint-checker": {
    "PostToolUse": [
      {
        "matcher": "run_command",
        "hooks": [{"type": "command", "command": "./lint.sh", "timeout": 10}]
      }
    ]
  }
}
"#,
    )
    .unwrap();
    let h = harness("agy", hooks_path.clone());
    assert!(!is_installed(&h));

    agy::install(&h, &InstallOpts::default(), false).unwrap();
    assert!(is_installed(&h));

    // Repeated setup leaves exactly one Mosaico group and preserves unrelated groups.
    agy::install(&h, &InstallOpts::default(), false).unwrap();
    assert!(is_installed(&h));

    let parsed: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&hooks_path).unwrap()).unwrap();
    let obj = parsed.as_object().unwrap();
    assert_eq!(obj.len(), 2);
    assert!(obj.contains_key("lint-checker"));
    let mosaico = obj.get("mosaico").unwrap();
    assert_eq!(
        mosaico
            .pointer("/SessionStart/0/command")
            .and_then(|v| v.as_str()),
        Some("mosaico harness hook agy --type session-start")
    );
    assert_eq!(
        mosaico
            .pointer("/PreInvocation/0/command")
            .and_then(|v| v.as_str()),
        Some("mosaico harness hook agy --type pre-invocation")
    );
    assert_eq!(
        mosaico.pointer("/Stop/0/command").and_then(|v| v.as_str()),
        Some("mosaico harness hook agy --type stop")
    );

    // Uninstall removes only the Mosaico group.
    agy::install(
        &h,
        &InstallOpts::uninstall(Some("agy".to_string()), false),
        false,
    )
    .unwrap();
    assert!(!is_installed(&h));
    let after: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&hooks_path).unwrap()).unwrap();
    let after_obj = after.as_object().unwrap();
    assert_eq!(after_obj.len(), 1);
    assert!(after_obj.contains_key("lint-checker"));
    assert!(!after_obj.contains_key("mosaico"));
}

#[test]
fn agy_install_fails_explicitly_without_rewriting_malformed_json() {
    let temp = tempfile::tempdir().unwrap();
    let hooks_path = temp.path().join(".gemini/config/hooks.json");
    let broken = "{ not valid json";
    write_text(&hooks_path, broken).unwrap();
    let h = harness("agy", hooks_path.clone());

    assert!(agy::preflight(&h).is_err());
    assert!(agy::install(&h, &InstallOpts::default(), false).is_err());
    assert_eq!(std::fs::read_to_string(&hooks_path).unwrap(), broken);

    let non_object = "[\"not-an-object\"]";
    write_text(&hooks_path, non_object).unwrap();
    assert!(agy::preflight(&h).is_err());
    assert!(agy::install(&h, &InstallOpts::default(), false).is_err());
    assert_eq!(std::fs::read_to_string(&hooks_path).unwrap(), non_object);
}
