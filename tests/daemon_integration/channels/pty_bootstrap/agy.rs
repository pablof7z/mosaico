use super::*;

#[test]
fn agy_pty_hooks_bind_conversation_corroborate_seed_and_resume_exact_id() {
    let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let home = Home::new();
    write_config(&home, false);

    let channel = unique_session("agy-pty");
    let work_dir = home.dir.path().join(&channel);
    add_workspace_mapping(&home, &channel, &work_dir);

    let agent = "agy-pty-agent";
    std::fs::write(
        home.dir.path().join("presets.json"),
        serde_json::json!({
            "test-agy": {"agy": {"pty": ["forever"]}}
        })
        .to_string(),
    )
    .unwrap();
    mosaico::identity::add_local_agent(home.dir.path(), agent, "agy", None, Some("test-agy"), 1)
        .unwrap();

    let pty_id = rt().block_on(async {
        let mut c = Client::connect_or_spawn().await.expect("connect");
        let v = c
            .call(
                "pty_spawn",
                serde_json::json!({
                    "agent": agent,
                    "root": &channel,
                    "channel": &channel,
                    "cwd": &work_dir,
                }),
            )
            .await
            .expect("pty_spawn");
        v["pty_id"].as_str().unwrap().to_string()
    });
    let spawned = wait_for_alive(&home, agent, &channel);
    assert_eq!(spawned.observed_harness, "agy");
    assert_eq!(spawned.admitted_transport, "pty");
    let meta = pty_meta(&pty_id);
    let conversation_id = unique_session("agy-conv");

    let hook_env = [
        ("MOSAICO_PTY_SESSION", pty_id.as_str()),
        ("MOSAICO_OBSERVED_HARNESS", "agy"),
        ("MOSAICO_AGENT", agent),
        ("MOSAICO_PUBKEY", spawned.pubkey.as_str()),
    ];
    let pre_payload = serde_json::json!({
        "hookEventName": "PreInvocation",
        "conversationId": conversation_id,
        "cwd": work_dir,
        "invocationNum": 0,
        "initialNumSteps": 1,
        "lastUserInput": "Remember cedar-pty-418.",
        "transcriptPath": format!("{}/.gemini/antigravity-cli/brain/{}/transcript.jsonl", home.dir.path().display(), conversation_id),
        "artifactDirectoryPath": format!("{}/.gemini/antigravity-cli/brain/{}", home.dir.path().display(), conversation_id),
        "pid": meta.supervisor_pid
    });
    let pre_out = run_cli_stdin_with_env(
        &home,
        &["harness", "hook", "agy", "--type", "pre-invocation"],
        &pre_payload.to_string(),
        &hook_env,
    );
    assert!(
        pre_out.status.success(),
        "agy pre-invocation hook failed: {}",
        String::from_utf8_lossy(&pre_out.stderr)
    );
    let pre_stdout = String::from_utf8_lossy(&pre_out.stdout);
    let parsed: serde_json::Value = serde_json::from_str(pre_stdout.trim()).unwrap_or_else(|e| {
        panic!("expected JSON injectSteps from agy hook, got {pre_stdout:?}: {e}")
    });
    let injected = parsed
        .pointer("/injectSteps/0/systemMessage/systemMessage")
        .and_then(|v| v.as_str())
        .expect("injectSteps[0].systemMessage.systemMessage");
    assert!(injected.contains("<mosaico>"), "injected={injected:?}");

    let store = Store::open(&home.store_path()).unwrap();
    let locator = store
        .native_resume_locator(&spawned.pubkey, "agy")
        .unwrap()
        .expect("agy native resume locator bound from PreInvocation");
    assert_eq!(locator.locator_value, conversation_id);

    let stop_payload = serde_json::json!({
        "hookEventName": "Stop",
        "conversationId": conversation_id,
        "cwd": work_dir,
        "executionNum": 0,
        "terminationReason": "NO_TOOL_CALL",
        "fullyIdle": true,
        "continuationActive": false,
        "transcriptPath": format!("{}/.gemini/antigravity-cli/brain/{}/transcript.jsonl", home.dir.path().display(), conversation_id),
        "pid": meta.supervisor_pid
    });
    let stop_out = run_cli_stdin_with_env(
        &home,
        &["harness", "hook", "agy", "--type", "stop"],
        &stop_payload.to_string(),
        &hook_env,
    );
    assert!(stop_out.status.success());

    // Stop the PTY and verify exact `--conversation` resume preserves the handle & locator.
    let _ = mosaico::pty::kill(&pty_id);
    assert!(wait_until(Duration::from_secs(10), || {
        Store::open(&home.store_path())
            .ok()
            .and_then(|s| s.get_session(&spawned.pubkey).ok().flatten())
            .is_some_and(|s| !s.is_running())
    }));

    let resumed = rt().block_on(async {
        let mut c = Client::connect_or_spawn().await.expect("connect");
        c.call(
            "pty_resume_native",
            serde_json::json!({
                "native_id": &conversation_id,
            }),
        )
        .await
        .expect("pty_resume_native")
    });
    assert_eq!(resumed["action"], "resumed");
    assert_eq!(resumed["pubkey"], spawned.pubkey);
    let resumed_pty = resumed["pty_id"].as_str().unwrap().to_string();
    let resumed_meta = pty_meta(&resumed_pty);
    assert_eq!(
        resumed_meta.command,
        ["agy", "forever", "--conversation", conversation_id.as_str()]
    );

    let _ = mosaico::pty::kill(&resumed_pty);
    stop_daemon(&home);
}
