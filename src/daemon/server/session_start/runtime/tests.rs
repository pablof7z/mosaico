use super::*;

#[tokio::test]
async fn mapped_pubkey_overrides_stale_hook_agent_claim() {
    let state = DaemonState::new_for_test().await;
    state
        .with_store(|store| {
            store.reserve_hook_session_for_test(&crate::state::RegisterSession {
                pubkey: "mapped-pubkey".into(),
                observed_harness: "claude-code".into(),
                agent_slug: "claude".into(),
                launch_channel_h: "mosaico".into(),
                work_root: "mosaico".into(),
                child_pid: None,
                now: 1,
            })
        })
        .unwrap();
    let mut params = SessionStartParams {
        agent: "developer".into(),
        profile: Some("developer".into()),
        ..Default::default()
    };

    let persisted = reconcile_agent_from_pubkey(&state, &mut params, Some("mapped-pubkey"))
        .unwrap()
        .unwrap();

    assert_eq!(persisted.agent_slug, "claude");
    assert_eq!(params.agent, "claude");
    assert_eq!(params.profile, None);
}

#[tokio::test]
async fn endpoint_without_kind_cannot_resolve_or_persist() {
    let state = DaemonState::new_for_test().await;
    let params = SessionStartParams {
        pty_session: Some("untyped-endpoint".into()),
        ..Default::default()
    };

    let resolve_error = resolve_existing_pubkey(&state, &params, "codex")
        .unwrap_err()
        .to_string();
    assert!(resolve_error.contains("requires explicit endpoint_kind"));

    let store = crate::state::Store::open_memory().unwrap();
    let persist_error = bind_locators(&store, &params, "codex", "pk", 1)
        .unwrap_err()
        .to_string();
    assert!(persist_error.contains("requires explicit endpoint_kind"));
    assert!(store.locators_for_pubkey("pk").unwrap().is_empty());
}

#[test]
fn bind_locators_records_native_resume_locator() {
    let store = crate::state::Store::open_memory().unwrap();
    store
        .reserve_hook_session_for_test(&crate::state::RegisterSession {
            pubkey: "pk".into(),
            observed_harness: "claude-code".into(),
            agent_slug: "claude".into(),
            launch_channel_h: "root".into(),
            work_root: "root".into(),
            child_pid: None,
            now: 1,
        })
        .unwrap();
    let params = SessionStartParams {
        pty_session: Some("acp-claude-endpoint".into()),
        endpoint_kind: Some(crate::session_host::transport::TransportKind::Acp),
        resume_id: Some("acp-session-123".into()),
        ..Default::default()
    };

    bind_locators(&store, &params, "claude-code", "pk", 1).unwrap();

    let locator = store
        .native_resume_locator("pk", "claude-code")
        .unwrap()
        .expect("hosted ACP launch must record a native_resume locator");
    assert_eq!(locator.locator_value, "acp-session-123");
}

#[tokio::test]
async fn shared_pid_does_not_bind_or_resolve_pid_locator() {
    let state = DaemonState::new_for_test().await;
    state
        .with_store(|store| -> anyhow::Result<()> {
            store.reserve_hook_session_for_test(&crate::state::RegisterSession {
                pubkey: "pk-a".into(),
                observed_harness: "codex".into(),
                agent_slug: "codex".into(),
                launch_channel_h: "mosaico".into(),
                work_root: "mosaico".into(),
                child_pid: Some(68975),
                now: 1,
            })?;
            let params = SessionStartParams {
                harness_session: Some("thread-a".into()),
                watch_pid: Some(68975),
                pid_is_shared: true,
                ..Default::default()
            };
            bind_locators(store, &params, "codex", "pk-a", 1)?;
            assert_eq!(
                store
                    .resolve_pubkey_by_locator(
                        "codex",
                        crate::state::LOCATOR_NATIVE_RESUME,
                        "thread-a"
                    )?
                    .as_deref(),
                Some("pk-a")
            );
            assert_eq!(
                store.resolve_pubkey_by_locator("codex", crate::state::LOCATOR_PID, "68975")?,
                None
            );
            Ok(())
        })
        .unwrap();

    // Even if a legacy pid locator existed, pid_is_shared refuses to resolve via PID.
    state
        .with_store(|store| {
            store.put_session_locator("codex", crate::state::LOCATOR_PID, "68975", "pk-a", 2)
        })
        .unwrap();
    let shared_lookup = SessionStartParams {
        watch_pid: Some(68975),
        pid_is_shared: true,
        ..Default::default()
    };
    assert_eq!(
        resolve_existing_pubkey(&state, &shared_lookup, "codex").unwrap(),
        None
    );
}

#[tokio::test]
async fn stale_hook_pubkey_without_persisted_session_falls_back_to_live_locator_or_reregister() {
    let state = DaemonState::new_for_test().await;
    let stale_pubkey = "143747e659bb9908fbca2c2e0efcd13ddc53061f10cb9b14ccb7ee7750ad9b70";
    let params = SessionStartParams {
        agent: "agy".into(),
        pubkey: Some(stale_pubkey.into()),
        pty_session: Some("agy-live-pty".into()),
        endpoint_kind: Some(crate::session_host::transport::TransportKind::Pty),
        endpoint_provenance: Some("hook".into()),
        ..Default::default()
    };

    // First hook after state.db wipe: stale pubkey is absent and PTY has not
    // re-registered yet, so resolve_existing_pubkey yields None (fresh register).
    assert_eq!(
        resolve_existing_pubkey(&state, &params, "agy").unwrap(),
        None
    );

    // Once the live PTY re-registers under a new pubkey, subsequent hooks
    // carrying the same stale MOSAICO_PUBKEY resolve to the new pubkey via PTY.
    state
        .with_store(|store| -> anyhow::Result<()> {
            store.reserve_hook_session_for_test(&crate::state::RegisterSession {
                pubkey: "reregistered-pk".into(),
                observed_harness: "agy".into(),
                agent_slug: "agy".into(),
                launch_channel_h: "household".into(),
                work_root: "household".into(),
                child_pid: None,
                now: 2,
            })?;
            store.put_session_locator(
                "agy",
                crate::state::LOCATOR_PTY,
                "agy-live-pty",
                "reregistered-pk",
                2,
            )?;
            Ok(())
        })
        .unwrap();

    assert_eq!(
        resolve_existing_pubkey(&state, &params, "agy")
            .unwrap()
            .as_deref(),
        Some("reregistered-pk")
    );
}

#[tokio::test]
async fn launch_pubkey_without_persisted_session_still_fails_reconcile() {
    let state = DaemonState::new_for_test().await;
    let missing_pubkey = "143747e659bb9908fbca2c2e0efcd13ddc53061f10cb9b14ccb7ee7750ad9b70";
    let mut params = SessionStartParams {
        agent: "agy".into(),
        pubkey: Some(missing_pubkey.into()),
        endpoint_provenance: Some("launch".into()),
        ..Default::default()
    };

    let located = resolve_existing_pubkey(&state, &params, "agy").unwrap();
    assert_eq!(located.as_deref(), Some(missing_pubkey));
    let err = reconcile_agent_from_pubkey(&state, &mut params, located.as_deref())
        .unwrap_err()
        .to_string();
    assert!(err.contains("has no persisted session"));
}
