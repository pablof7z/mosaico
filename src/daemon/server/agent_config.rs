//! Daemon-owned mutation boundary for durable agent identity configuration.

use anyhow::{Context, Result};
use serde::Deserialize;

use super::state::AgentConfigState;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AgentSaveParams {
    slug: String,
    harness: String,
    #[serde(default)]
    profile: Option<String>,
    #[serde(default)]
    preset: Option<String>,
    #[serde(default)]
    per_session_key: Option<bool>,
    #[serde(default)]
    require_native_profile: bool,
}

pub(super) fn rpc_agent_save(
    state: &AgentConfigState,
    params: &serde_json::Value,
) -> Result<serde_json::Value> {
    let params: AgentSaveParams =
        serde::Deserialize::deserialize(params).context("agent_save params")?;
    let (identity, created) = state.mutate(|| {
        crate::identity::save_local_agent(
            &crate::config::mosaico_home(),
            &params.slug,
            crate::identity::LocalAgentUpdate {
                harness: params.harness,
                profile: params.profile,
                preset: params.preset,
                per_session_key: params.per_session_key,
                require_native_profile: params.require_native_profile,
                byline: None,
            },
            crate::util::now_secs(),
        )
    })?;
    Ok(serde_json::json!({
        "created": created,
        "slug": identity.slug,
        "harness": identity.harness,
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AgentKeyParams {
    slug: String,
}

pub(super) fn rpc_agent_key_status(
    state: &AgentConfigState,
    params: &serde_json::Value,
) -> Result<serde_json::Value> {
    let params: AgentKeyParams =
        serde::Deserialize::deserialize(params).context("agent_key_status params")?;
    let status = state.mutate(|| {
        crate::identity::durable_key_status(&crate::config::mosaico_home(), &params.slug)
    })?;
    let status = match status {
        crate::identity::DurableKeyStatus::Absent => "absent",
        crate::identity::DurableKeyStatus::Ready => "ready",
        crate::identity::DurableKeyStatus::Missing => "missing",
    };
    Ok(serde_json::json!({ "status": status }))
}

pub(super) fn rpc_agent_key_create(
    state: &AgentConfigState,
    params: &serde_json::Value,
) -> Result<serde_json::Value> {
    let params: AgentKeyParams =
        serde::Deserialize::deserialize(params).context("agent_key_create params")?;
    let created = state.mutate(|| {
        crate::identity::create_missing_durable_key(&crate::config::mosaico_home(), &params.slug)
    })?;
    Ok(serde_json::json!({ "created": created }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AgentRemoveParams {
    slug: String,
}

pub(super) fn rpc_agent_remove(
    state: &AgentConfigState,
    params: &serde_json::Value,
) -> Result<serde_json::Value> {
    let params: AgentRemoveParams =
        serde::Deserialize::deserialize(params).context("agent_remove params")?;
    let removed = state.mutate(|| {
        crate::identity::remove_local_agent(&crate::config::mosaico_home(), &params.slug)
    })?;
    Ok(serde_json::json!({ "removed": removed }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_env::EnvGuard;
    use std::sync::{Arc, Barrier};

    fn isolated_home() -> (tempfile::TempDir, EnvGuard) {
        let root = tempfile::tempdir().unwrap();
        let mosaico_home = root.path().join(".mosaico");
        let mut env = EnvGuard::set("HOME", root.path());
        env.set_var("MOSAICO_HOME", &mosaico_home);
        env.set_var("MOSAICO_ISOLATED_HOME_OK", "1");
        (root, env)
    }

    #[test]
    fn daemon_rpc_owns_agent_record_save_and_remove() {
        let (root, _env) = isolated_home();
        let mosaico_home = root.path().join(".mosaico");
        let state = AgentConfigState::new();

        let saved = rpc_agent_save(
            &state,
            &serde_json::json!({
                "slug": "writer",
                "harness": "codex",
                "profile": "reviewer",
                "preset": "unrestricted",
                "per_session_key": true,
            }),
        )
        .unwrap();
        assert_eq!(saved["created"], true);
        assert_eq!(saved["harness"], "codex");
        assert!(mosaico_home.join("agents/writer.json").is_file());

        let removed = rpc_agent_remove(&state, &serde_json::json!({ "slug": "writer" })).unwrap();
        assert_eq!(removed["removed"], true);
        assert!(!mosaico_home.join("agents/writer.json").exists());
    }

    #[test]
    fn updating_a_corrupt_record_uses_the_canonical_parser() {
        let (root, _env) = isolated_home();
        let mosaico_home = root.path().join(".mosaico");
        std::fs::create_dir_all(mosaico_home.join("agents")).unwrap();
        std::fs::write(mosaico_home.join("agents/writer.json"), "not json").unwrap();
        let state = AgentConfigState::new();

        let error = rpc_agent_save(
            &state,
            &serde_json::json!({
                "slug": "writer",
                "harness": "codex",
            }),
        )
        .unwrap_err();
        assert!(
            error.to_string().contains("parsing agent record"),
            "unexpected error: {error:#}"
        );
    }

    #[test]
    fn durable_key_rpc_reports_and_repairs_only_missing_key_material() {
        let (root, _env) = isolated_home();
        let mosaico_home = root.path().join(".mosaico");
        std::fs::create_dir_all(mosaico_home.join("agents")).unwrap();
        let path = mosaico_home.join("agents/chief-of-staff.json");
        std::fs::write(
            &path,
            r#"{
  "slug": "chief-of-staff",
  "created_at": 7,
  "perSessionKey": false,
  "harness": "codex"
}"#,
        )
        .unwrap();
        let state = AgentConfigState::new();
        let params = serde_json::json!({ "slug": "chief-of-staff" });

        assert_eq!(
            rpc_agent_key_status(&state, &params).unwrap()["status"],
            "missing"
        );
        assert_eq!(
            rpc_agent_key_create(&state, &params).unwrap()["created"],
            true
        );
        assert_eq!(
            rpc_agent_key_status(&state, &params).unwrap()["status"],
            "ready"
        );
        assert_eq!(
            rpc_agent_key_create(&state, &params).unwrap()["created"],
            false
        );

        let stored: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        assert!(stored["secret_key"].as_str().is_some());
        assert!(stored["public_key"].as_str().is_some());
    }

    #[test]
    fn concurrent_saves_linearize_one_create_and_one_update() {
        let (root, _env) = isolated_home();
        let state = Arc::new(AgentConfigState::new());
        let start = Arc::new(Barrier::new(3));
        let calls = ["codex", "claude-code"].map(|harness| {
            let state = Arc::clone(&state);
            let start = Arc::clone(&start);
            std::thread::spawn(move || {
                start.wait();
                rpc_agent_save(
                    &state,
                    &serde_json::json!({ "slug": "writer", "harness": harness }),
                )
            })
        });

        start.wait();
        let saved = calls.map(|call| call.join().unwrap().unwrap());
        assert_eq!(
            saved
                .iter()
                .filter(|value| value["created"] == true)
                .count(),
            1
        );
        let path = root.path().join(".mosaico/agents/writer.json");
        let stored: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(stored["slug"], "writer");
        assert!(["codex", "claude-code"].contains(&stored["harness"].as_str().unwrap()));
        assert!(!path.with_extension("json.tmp").exists());
    }

    #[test]
    fn concurrent_save_and_remove_produce_a_linearized_final_state() {
        let (root, _env) = isolated_home();
        let state = Arc::new(AgentConfigState::new());
        rpc_agent_save(
            &state,
            &serde_json::json!({ "slug": "writer", "harness": "codex" }),
        )
        .unwrap();
        let start = Arc::new(Barrier::new(3));
        let save = {
            let state = Arc::clone(&state);
            let start = Arc::clone(&start);
            std::thread::spawn(move || {
                start.wait();
                rpc_agent_save(
                    &state,
                    &serde_json::json!({ "slug": "writer", "harness": "claude-code" }),
                )
            })
        };
        let remove = {
            let state = Arc::clone(&state);
            let start = Arc::clone(&start);
            std::thread::spawn(move || {
                start.wait();
                rpc_agent_remove(&state, &serde_json::json!({ "slug": "writer" }))
            })
        };

        start.wait();
        let saved = save.join().unwrap().unwrap();
        let removed = remove.join().unwrap().unwrap();
        assert_eq!(removed["removed"], true);
        let path = root.path().join(".mosaico/agents/writer.json");
        assert_eq!(path.exists(), saved["created"] == true);
        if path.exists() {
            let stored: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
            assert_eq!(stored["harness"], "claude-code");
        }
        assert!(!path.with_extension("json.tmp").exists());
    }
}
