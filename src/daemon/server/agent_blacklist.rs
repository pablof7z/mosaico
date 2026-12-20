//! Daemon-owned mutation boundary for `agents.blacklist` in `config.json`.

use super::DaemonState;
use anyhow::{Context, Result};
use serde::Deserialize;
use std::collections::BTreeSet;
use std::sync::Arc;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AgentBlacklistParams {
    slugs: Vec<String>,
}

pub(super) async fn rpc_agent_blacklist(
    state: &Arc<DaemonState>,
    params: &serde_json::Value,
) -> Result<serde_json::Value> {
    let params: AgentBlacklistParams =
        serde::Deserialize::deserialize(params).context("agent_blacklist params")?;
    let _serial = state.config_reload.lock().await;
    let path = crate::config::config_path();
    let (blacklisted, added) = crate::config::add_blacklisted_agents(&path, &params.slugs)?;
    let updated: BTreeSet<String> = blacklisted.iter().cloned().collect();
    let changed = {
        let mut cfg = state
            .cfg
            .write()
            .unwrap_or_else(|poison| poison.into_inner());
        let previous = std::mem::replace(&mut cfg.blacklisted_agents, updated);
        previous != cfg.blacklisted_agents
    };
    if changed {
        state.schedule_backend_profile_refresh();
    }
    Ok(serde_json::json!({
        "blacklisted": blacklisted,
        "added": added,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_env::EnvGuard;

    fn isolated_config() -> (tempfile::TempDir, std::path::PathBuf, EnvGuard) {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join(".mosaico");
        std::fs::create_dir_all(&home).unwrap();
        let config_path = home.join("config.json");
        std::fs::write(
            &config_path,
            r#"{"relay":"wss://relay.example","unknown":{"keep":true}}"#,
        )
        .unwrap();
        let mut env = EnvGuard::set("HOME", root.path());
        env.set_var("MOSAICO_HOME", &home);
        env.set_var("MOSAICO_CONFIG", &config_path);
        env.set_var("MOSAICO_ISOLATED_HOME_OK", "1");
        (root, config_path, env)
    }

    #[tokio::test]
    async fn rpc_persists_blacklist_updates_live_state_synchronously_and_is_idempotent() {
        let (root, config_path, _env) = isolated_config();
        let home = root.path().join(".mosaico");
        crate::identity::add_local_agent(&home, "writer", "codex", None, None, 7).unwrap();
        let state = DaemonState::new_for_test().await;
        assert!(state
            .agent_inventory(None)
            .unwrap()
            .find("writer")
            .is_some());

        let first = rpc_agent_blacklist(
            &state,
            &serde_json::json!({ "slugs": ["writer", "claude"] }),
        )
        .await
        .unwrap();
        assert_eq!(
            first["blacklisted"],
            serde_json::json!(["claude", "writer"])
        );
        assert_eq!(first["added"], 2);
        assert!(state.config().blacklisted_agents.contains("claude"));
        assert!(state.config().blacklisted_agents.contains("writer"));
        assert!(state
            .agent_inventory(None)
            .unwrap()
            .find("writer")
            .is_none());
        assert!(home.join("agents/writer.json").is_file());

        let repeat = rpc_agent_blacklist(&state, &serde_json::json!({ "slugs": ["claude"] }))
            .await
            .unwrap();
        assert_eq!(
            repeat["blacklisted"],
            serde_json::json!(["claude", "writer"])
        );
        assert_eq!(repeat["added"], 0);

        let stored: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&config_path).unwrap()).unwrap();
        assert_eq!(stored["unknown"]["keep"], true);
        assert_eq!(
            stored["agents"]["blacklist"],
            serde_json::json!(["claude", "writer"])
        );
    }

    #[tokio::test]
    async fn rpc_rejects_unknown_fields_empty_and_invalid_slugs() {
        let (_root, _config_path, _env) = isolated_config();
        let state = DaemonState::new_for_test().await;

        assert!(rpc_agent_blacklist(
            &state,
            &serde_json::json!({ "slugs": ["claude"], "extra": true }),
        )
        .await
        .is_err());
        assert!(
            rpc_agent_blacklist(&state, &serde_json::json!({ "slugs": [] }))
                .await
                .is_err()
        );
        assert!(
            rpc_agent_blacklist(&state, &serde_json::json!({ "slugs": ["bad slug!"] }))
                .await
                .is_err()
        );
    }
}
