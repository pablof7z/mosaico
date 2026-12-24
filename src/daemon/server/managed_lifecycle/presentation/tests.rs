use super::*;

fn reserve_rpc_session(
    state: &Arc<DaemonState>,
    pubkey: &str,
    harness: &str,
    transport: &str,
    locator_kind: &str,
) -> Session {
    state.with_store(|store| {
        store
            .reserve_session_with_facts(
                &crate::state::RegisterSession {
                    pubkey: pubkey.into(),
                    observed_harness: harness.into(),
                    agent_slug: pubkey.into(),
                    launch_channel_h: "room".into(),
                    work_root: "room".into(),
                    child_pid: Some(42),
                    now: 1,
                },
                &crate::state::AdmittedRuntimeFacts {
                    observed_harness: harness.into(),
                    claimed_harness: String::new(),
                    preset: String::new(),
                    transport: transport.into(),
                    endpoint_provenance: "launch".into(),
                },
            )
            .unwrap();
        store
            .put_session_locator(harness, locator_kind, pubkey, pubkey, 1)
            .unwrap();
        store.get_session(pubkey).unwrap().unwrap()
    })
}

#[tokio::test]
async fn rpc_transports_reconcile_as_headless_and_arm_idle_eviction() {
    let state = DaemonState::new_for_test().await;
    let sessions = [
        reserve_rpc_session(
            &state,
            "acp-pk",
            "claude-code",
            "acp",
            crate::state::LOCATOR_ACP,
        ),
        reserve_rpc_session(
            &state,
            "app-server-pk",
            "codex",
            "app-server",
            crate::state::LOCATOR_APP_SERVER,
        ),
        reserve_rpc_session(
            &state,
            "pi-rpc-pk",
            "pi",
            "pi-rpc",
            crate::state::LOCATOR_PI_RPC,
        ),
    ];
    let before = now_secs();

    for session in &sessions {
        assert!(ensure_rpc_headless(&state, session).unwrap());
    }

    let after = now_secs();
    state.with_store(|store| {
        for pubkey in ["acp-pk", "app-server-pk", "pi-rpc-pk"] {
            let session = store.get_session(pubkey).unwrap().unwrap();
            assert_eq!(session.presentation_state, PresentationState::Headless);
            assert!((before..=after).contains(&session.idle_since));
            assert_eq!(
                session.idle_deadline,
                session
                    .idle_since
                    .saturating_add(crate::state::HEADLESS_IDLE_TIMEOUT_SECS)
            );
        }
    });
}

#[tokio::test]
async fn rpc_transports_admit_directly_as_headless_in_session_start() {
    let home = tempfile::tempdir().unwrap();
    let _env = crate::test_env::EnvGuard::set("MOSAICO_HOME", home.path());
    let state = DaemonState::new_for_test().await;
    let before = now_secs();

    for (agent, harness, transport, endpoint_id) in [
        ("acp-agent", "claude-code", "acp", "acp-ep-1"),
        ("app-agent", "codex", "app-server", "app-ep-1"),
        ("pi-agent", "pi", "pi-rpc", "pi-ep-1"),
    ] {
        let resp = super::super::super::rpc_session_start(
            &state,
            &serde_json::json!({
                "agent": agent,
                "observed_harness": harness,
                "admitted_transport": transport,
                "endpoint_provenance": "launch",
                "cwd": home.path(),
                "channel": "room",
                "pty_session": endpoint_id,
                "endpoint_kind": transport,
            }),
            None,
        )
        .await
        .unwrap();
        let pubkey = resp["pubkey"].as_str().unwrap();
        let session = state
            .with_store(|store| store.get_session(pubkey))
            .unwrap()
            .unwrap();
        let after = now_secs();
        assert_eq!(
            session.presentation_state,
            PresentationState::Headless,
            "transport {transport} must be Headless immediately at admission"
        );
        assert!((before..=after).contains(&session.idle_since));
        assert_eq!(
            session.idle_deadline,
            session
                .idle_since
                .saturating_add(crate::state::HEADLESS_IDLE_TIMEOUT_SECS)
        );
    }
}
