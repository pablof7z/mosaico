use super::{extract_agent_flag, harness_from_process, is_shared_host_process};

fn argv(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|s| s.to_string()).collect()
}

#[test]
fn extract_agent_flag_finds_space_separated_form() {
    let a = argv(&["claude", "--agent", "chief-of-staff"]);
    assert_eq!(extract_agent_flag(&a).as_deref(), Some("chief-of-staff"));
}

#[test]
fn extract_agent_flag_finds_equals_form() {
    let a = argv(&["claude", "--agent=chief-of-staff"]);
    assert_eq!(extract_agent_flag(&a).as_deref(), Some("chief-of-staff"));
}

#[test]
fn extract_agent_flag_ignores_agents_flag() {
    let a = argv(&["claude", "--agents", r#"{"x":1}"#]);
    assert_eq!(extract_agent_flag(&a), None);
}

#[test]
fn detects_hermes_python_entrypoint_without_matching_hook_arguments() {
    assert_eq!(
        harness_from_process(
            "/opt/hermes/bin/python3",
            "/opt/hermes/bin/python3 /opt/hermes/bin/hermes acp"
        ),
        Some("hermes")
    );
    assert_eq!(
        harness_from_process("mosaico", "mosaico harness hook hermes --type stop"),
        None
    );
}

#[test]
fn detects_pi_node_entrypoint_without_matching_hook_arguments() {
    assert_eq!(
        harness_from_process(
            "/usr/local/bin/node",
            "/usr/local/bin/node /opt/node_modules/@earendil-works/pi-coding-agent/dist/cli.js --mode rpc"
        ),
        Some("pi")
    );
    assert_eq!(harness_from_process("mosaico", "harness hook pi"), None);
}

#[test]
fn detects_only_the_exact_pi_executable_basename() {
    assert_eq!(harness_from_process("pi", "pi"), Some("pi"));
    assert_eq!(
        harness_from_process("/usr/local/bin/pi", "/usr/local/bin/pi"),
        Some("pi")
    );
    assert_eq!(harness_from_process("pipeline", "pipeline"), None);
    assert_eq!(harness_from_process("python", "python script.py"), None);
}

#[test]
fn detects_only_the_exact_agy_cli_executable_basename() {
    assert_eq!(harness_from_process("agy", "agy"), Some("agy"));
    assert_eq!(
        harness_from_process(
            "/Users/dev/.local/bin/agy",
            "/Users/dev/.local/bin/agy --agent reviewer"
        ),
        Some("agy")
    );
    assert_eq!(
        harness_from_process(
            "antigravity",
            "/Applications/Antigravity.app/Contents/MacOS/Antigravity"
        ),
        None
    );
    assert_eq!(
        harness_from_process("mosaico", "mosaico harness hook agy --type pre-invocation"),
        None
    );
}

#[test]
fn extract_user_prompt_reads_agy_last_user_input() {
    let payload = serde_json::json!({
        "hookEventName": "PreInvocation",
        "conversationId": "conv-123",
        "invocationNum": 0,
        "initialNumSteps": 1,
        "lastUserInput": "Remember cedar-pty-418."
    });
    assert_eq!(
        crate::cli::hooks::prompt::extract_user_prompt(payload.as_object()).as_deref(),
        Some("Remember cedar-pty-418.")
    );
}

#[test]
fn extract_agent_flag_absent_when_no_flag() {
    let a = argv(&["claude", "--dangerously-skip-permissions"]);
    assert_eq!(extract_agent_flag(&a), None);
}

#[test]
fn extract_agent_flag_dangling_flag_at_end_yields_none() {
    let a = argv(&["claude", "--agent"]);
    assert_eq!(extract_agent_flag(&a), None);
}

#[test]
fn session_start_params_forward_agent_session_name_as_a_soft_hint() {
    let host = crate::cli::hooks::find_hook_host("codex").expect("codex hook host");
    let env = |key: &str| match key {
        "AGENT_SESSION_NAME" => Some("orchestrator-child-7".to_string()),
        "MOSAICO_SESSION_NAME" => Some(String::new()),
        _ => None,
    };
    let obs = super::SessionObservation {
        host,
        observed_harness: "codex",
        agent_slug: "codex",
        cwd: std::path::Path::new("/tmp"),
        harness_session_id: None,
        resume_id: None,
        watch_pid: None,
        profile: None,
    };
    let params = super::session_start_params(env, &obs, false);

    assert_eq!(params["session_name_hint"], "orchestrator-child-7");
    assert_eq!(params["pid_is_shared"], false);
    assert!(params["session_name"].is_null());
}

#[test]
fn detects_shared_codex_app_server_host_processes() {
    assert!(is_shared_host_process(
        "codex",
        "/users/dev/.codex/packages/app-server-daemon/releases/1.0/app-server-daemon",
        "/users/dev/.codex/packages/app-server-daemon/releases/1.0/app-server-daemon"
    ));
    assert!(is_shared_host_process(
        "codex",
        "/usr/local/bin/codex",
        "/usr/local/bin/codex app-server --listen stdio://"
    ));
    assert!(!is_shared_host_process(
        "codex",
        "/usr/local/bin/codex",
        "/usr/local/bin/codex --yolo"
    ));
    assert!(!is_shared_host_process(
        "agy",
        "agy",
        "agy --dangerously-skip-permissions"
    ));
}
