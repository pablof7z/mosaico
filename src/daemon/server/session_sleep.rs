//! Voluntary turn-end passivation RPC (`session_sleep`).

use super::*;
use crate::session_host::transport::HostedEndpoint;

#[derive(serde::Deserialize)]
struct SessionSleepParams {
    #[serde(default)]
    session: Option<String>,
    #[serde(default)]
    wake_in_secs: Option<u64>,
    #[serde(default)]
    wake_message: Option<String>,
}

pub(in crate::daemon::server) async fn rpc_session_sleep(
    state: &Arc<DaemonState>,
    params: &serde_json::Value,
) -> Result<serde_json::Value> {
    let parsed: SessionSleepParams =
        serde::Deserialize::deserialize(params).context("parsing session_sleep params")?;

    let wake_message = parsed.wake_message.as_deref().map(str::trim).unwrap_or("");
    if let Some(secs) = parsed.wake_in_secs {
        anyhow::ensure!(secs >= 1, "wake_in_secs must be at least 1 second");
    } else if !wake_message.is_empty() {
        anyhow::bail!("wake_message requires wake_in_secs");
    }

    let session = if let Some(selector) = parsed
        .session
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        state
            .with_store(|store| super::resolution::resolve_public_session(store, selector))?
            .with_context(|| format!("no local session matched {selector:?}"))?
    } else {
        resolve_session(state, &CallerAnchor::from_params(params))
            .context("session_sleep requires a session")?
    };
    anyhow::ensure!(
        session.is_running(),
        "session {} is not running",
        session.pubkey
    );

    let endpoint = state.with_store(|store| {
        crate::session_host::transport::hosted_endpoint_for(store, &session, state.rpc_registry())
    })?;
    if matches!(endpoint, HostedEndpoint::Unhosted) {
        anyhow::bail!(
            "cannot sleep an unhosted session; run `mosaico my session pty-wrap-me --self` first"
        );
    }

    let resumable = state
        .with_store(|store| {
            store.native_resume_locator(&session.pubkey, &session.observed_harness)
        })?
        .is_some();
    anyhow::ensure!(
        resumable,
        "session {} has no native resume locator; refusing to sleep an unresumable session",
        session.pubkey
    );

    let now = now_secs();
    let wake_at = parsed.wake_in_secs.map(|secs| now.saturating_add(secs));
    let armed = state.with_store(|store| {
        store.arm_session_sleep(
            &session.pubkey,
            session.runtime_generation,
            wake_at,
            wake_message,
            now,
        )
    })?;
    anyhow::ensure!(
        armed,
        "session {} lost its running generation before sleep was armed",
        session.pubkey
    );

    if !session.is_working() {
        super::managed_lifecycle::kick_sleep_passivation(state.clone());
    }

    Ok(serde_json::json!({
        "armed": true,
        "wake_at": wake_at,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{AdmittedRuntimeFacts, PresentationState, RegisterSession};

    const TEST_PUBKEY: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

    async fn seed_hosted_session(state: &Arc<DaemonState>, with_resume: bool, hosted: bool) -> u64 {
        let generation = state
            .with_store(|store| {
                store.reserve_session_with_facts(
                    &RegisterSession {
                        pubkey: TEST_PUBKEY.into(),
                        observed_harness: "agy".into(),
                        agent_slug: "agy".into(),
                        launch_channel_h: "root".into(),
                        work_root: "root".into(),
                        child_pid: None,
                        now: 1,
                    },
                    &AdmittedRuntimeFacts {
                        observed_harness: "agy".into(),
                        claimed_harness: if hosted { String::new() } else { "agy".into() },
                        preset: String::new(),
                        transport: if hosted { "pty".into() } else { String::new() },
                        endpoint_provenance: if hosted {
                            "launch".into()
                        } else {
                            "hook".into()
                        },
                    },
                )
            })
            .unwrap();
        if hosted {
            state
                .with_store(|store| {
                    store.put_session_locator(
                        "agy",
                        crate::state::LOCATOR_PTY,
                        "pty-sleep-1",
                        TEST_PUBKEY,
                        1,
                    )
                })
                .unwrap();
            state
                .with_store(|store| {
                    store.apply_session_presentation_edge(
                        TEST_PUBKEY,
                        generation,
                        1,
                        PresentationState::Headed,
                        2,
                    )
                })
                .unwrap();
        }
        if with_resume {
            state
                .with_store(|store| {
                    store.set_native_resume_locator(TEST_PUBKEY, "agy", "conv-agy-1", 1)
                })
                .unwrap();
        }
        generation
    }

    #[tokio::test]
    async fn rpc_session_sleep_refuses_unhosted_and_unresumable_sessions() {
        let unhosted = DaemonState::new_for_test().await;
        seed_hosted_session(&unhosted, true, false).await;
        let err = rpc_session_sleep(&unhosted, &serde_json::json!({"session": TEST_PUBKEY}))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("unhosted"));

        let unresumable = DaemonState::new_for_test().await;
        seed_hosted_session(&unresumable, false, true).await;
        let err = rpc_session_sleep(&unresumable, &serde_json::json!({"session": TEST_PUBKEY}))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("native resume locator"));
    }

    #[tokio::test]
    async fn rpc_session_sleep_arms_headed_working_session_with_wakeup_timer() {
        let state = DaemonState::new_for_test().await;
        let generation = seed_hosted_session(&state, true, true).await;
        state
            .with_store(|store| store.apply_session_turn_started(TEST_PUBKEY, generation, 10))
            .unwrap();

        let res = rpc_session_sleep(
            &state,
            &serde_json::json!({
                "session": TEST_PUBKEY,
                "wake_in_secs": 3600,
                "wake_message": "check queued build",
            }),
        )
        .await
        .unwrap();
        assert_eq!(res["armed"], true);
        let wake_at = res["wake_at"].as_u64().expect("wake_at set");
        assert!(wake_at >= now_secs());

        let session = state
            .with_store(|store| store.get_session(TEST_PUBKEY))
            .unwrap()
            .unwrap();
        assert!(session.is_running());
        assert!(session.is_working());
        assert!(session.sleep_armed);
        assert!(state
            .with_store(|store| store.list_due_sleep_sessions())
            .unwrap()
            .is_empty());
    }
}
