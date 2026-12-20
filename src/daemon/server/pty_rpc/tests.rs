use super::*;

#[tokio::test]
async fn resumable_sessions_expose_only_full_public_channel_paths() {
    let state = DaemonState::new_for_test().await;
    state.install_test_group_delivery(crate::fabric::nip29::view::TestGroupDelivery::new([
        crate::fabric::nip29::view::TestGroup::new("root").metadata("general", "", "", 1),
        crate::fabric::nip29::view::TestGroup::new("opaque-child").metadata(
            "development",
            "",
            "root",
            2,
        ),
    ]));
    state
        .with_store(|store| {
            let generation =
                store.reserve_hook_session_for_test(&crate::state::RegisterSession {
                    pubkey: "resumable-pubkey".into(),
                    observed_harness: "codex".into(),
                    agent_slug: "codex".into(),
                    launch_channel_h: "root".into(),
                    work_root: "root".into(),
                    child_pid: None,
                    now: 3,
                })?;
            store.grant_session_route("resumable-pubkey", "opaque-child", 4)?;
            store.set_native_resume_locator("resumable-pubkey", "codex", "native-resume", 5)?;
            store.mark_runtime_stopped_if_generation(
                "resumable-pubkey",
                generation,
                crate::state::StopReason::Crash,
                6,
            )?;
            Ok::<_, anyhow::Error>(())
        })
        .unwrap();

    let response = rpc_pty_resumable(&state).await.unwrap();
    let row = &response["resumable"][0];
    assert_eq!(row["work_root"], "#root");
    assert_eq!(
        row["channels"],
        serde_json::json!(["#root", "#root/development"])
    );
    assert!(!response.to_string().contains("opaque-child"));
}

#[tokio::test]
async fn launch_existing_distinguishes_missing_resume_token_from_non_resumable_harness() {
    let state = DaemonState::new_for_test().await;
    let codex_pk = "a".repeat(64);
    state
        .with_store(|store| {
            let generation =
                store.reserve_hook_session_for_test(&crate::state::RegisterSession {
                    pubkey: codex_pk.clone(),
                    observed_harness: "codex".into(),
                    agent_slug: "codex".into(),
                    launch_channel_h: "root".into(),
                    work_root: "root".into(),
                    child_pid: None,
                    now: 3,
                })?;
            store.mark_runtime_stopped_if_generation(
                &codex_pk,
                generation,
                crate::state::StopReason::Crash,
                4,
            )?;
            Ok::<_, anyhow::Error>(())
        })
        .unwrap();

    let missing = rpc_pty_launch_existing(
        &state,
        &serde_json::json!({ "session": codex_pk, "extra_args": [] }),
    )
    .await
    .unwrap();
    assert_eq!(missing["action"], "missing-resume-token");
    assert_eq!(
        existing::missing_token_action("codex"),
        "missing-resume-token"
    );
    assert_eq!(existing::missing_token_action("unknown"), "not-resumable");
}
