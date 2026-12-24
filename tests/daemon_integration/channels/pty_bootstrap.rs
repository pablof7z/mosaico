use super::*;
use std::path::Path;
use std::time::Duration;

#[path = "pty_bootstrap/agy.rs"]
mod agy;
#[path = "pty_bootstrap/deleted_binary.rs"]
mod deleted_binary;
#[path = "pty_bootstrap/launch.rs"]
mod launch;
#[path = "pty_bootstrap/named.rs"]
mod named;
#[path = "pty_bootstrap/native_resume.rs"]
mod native_resume;
#[path = "pty_bootstrap/reassert.rs"]
mod reassert;
#[path = "pty_bootstrap/stale_daemon_cwd.rs"]
mod stale_daemon_cwd;
#[path = "pty_bootstrap/startup_failure.rs"]
mod startup_failure;
#[path = "pty_bootstrap/unscoped.rs"]
mod unscoped;

fn add_workspace_mapping(home: &Home, channel: &str, path: &Path) {
    std::fs::create_dir_all(path).unwrap();
    let map_path = home.dir.path().join("workspaces.json");
    let mut map = std::fs::read_to_string(&map_path)
        .ok()
        .and_then(|s| serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(&s).ok())
        .unwrap_or_default();
    map.insert(
        channel.to_string(),
        serde_json::Value::String(path.to_string_lossy().to_string()),
    );
    std::fs::write(&map_path, serde_json::to_string(&map).unwrap()).unwrap();
}

fn wait_for_alive(home: &Home, agent: &str, channel: &str) -> mosaico::state::Session {
    let mut found = None;
    assert!(
        wait_until(Duration::from_secs(25), || {
            found = Store::open(&home.store_path()).ok().and_then(|s| {
                s.list_running_sessions().ok()?.into_iter().find(|rec| {
                    rec.agent_slug == agent
                        && if channel.is_empty() {
                            s.list_session_routes(&rec.pubkey)
                                .is_ok_and(|routes| routes.is_empty())
                        } else {
                            s.has_session_route(&rec.pubkey, channel).unwrap_or(false)
                        }
                })
            });
            found.is_some()
        }),
        "session {agent} in {channel} did not become alive; daemon_log={}",
        std::fs::read_to_string(home.dir.path().join("daemon.log"))
            .unwrap_or_else(|e| format!("<unreadable: {e}>"))
    );
    found.unwrap()
}

fn pty_meta(pty_id: &str) -> mosaico::pty::LaunchMetadata {
    mosaico::pty::read_all_metadata()
        .into_iter()
        .find(|meta| meta.id == pty_id)
        .expect("pty metadata")
}

#[test]
fn pty_spawn_bootstraps_session_without_child_session_start_hook() {
    let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let home = Home::new();
    write_config(&home, false);

    let channel = unique_session("pty-bootstrap");
    let work_dir = home.dir.path().join(&channel);
    add_workspace_mapping(&home, &channel, &work_dir);
    let agent = "no-hook-agent";
    configure_pty_agent(&home, agent, "forever");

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

    let rec = wait_for_alive(&home, agent, &channel);
    assert_eq!(rec.observed_harness, "opencode");
    assert_eq!(rec.claimed_harness, "");
    assert_eq!(rec.admitted_preset, "test-pty");
    assert_eq!(rec.admitted_transport, "pty");
    assert_eq!(rec.endpoint_provenance, "launch");
    let store = Store::open(&home.store_path()).unwrap();
    let locators = store.locators_for_pubkey(&rec.pubkey).unwrap();
    assert_eq!(
        locators
            .iter()
            .find(|locator| locator.locator_kind == "pty")
            .map(|locator| locator.locator_value.clone()),
        Some(pty_id.clone())
    );
    // Membership is relay-owned, so observe it through the daemon current view.
    // view rather than reopening SQLite as a relay-state cache.
    let channel_path = format!("#{channel}");
    assert!(
        wait_until(Duration::from_secs(25), || {
            observed_channel_has_role(&channel_path, &rec.pubkey, "member")
        }),
        "agent {} was not delivered by Nostr runtime as a member of {channel}; daemon_log={}",
        rec.pubkey,
        std::fs::read_to_string(home.dir.path().join("daemon.log"))
            .unwrap_or_else(|e| format!("<unreadable: {e}>"))
    );

    let _ = mosaico::pty::kill(&pty_id);
    stop_daemon(&home);
}

#[test]
fn late_session_start_hook_reasserts_pty_bootstrap_session() {
    let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let home = Home::new();
    write_config(&home, false);

    let channel = unique_session("pty-reassert");
    let work_dir = home.dir.path().join(&channel);
    add_workspace_mapping(&home, &channel, &work_dir);
    let agent = "late-hook-agent";
    configure_pty_agent(&home, agent, "forever");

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
    let first = wait_for_alive(&home, agent, &channel);
    let meta = pty_meta(&pty_id);
    let native_session = unique_session("native-hook");

    let reasserted = rt().block_on(async {
        let mut c = Client::connect_or_spawn().await.expect("connect");
        c.call(
            "session_start",
            serde_json::json!({
                "agent": agent,
                "claimed_harness": "opencode",
                "observed_harness": "opencode",
                "admitted_transport": "pty",
                "endpoint_provenance": "hook",
                "harness_session": &native_session,
                "cwd": &work_dir,
                "channel": &channel,
                "watch_pid": i32::try_from(meta.supervisor_pid).ok(),
                "pty_session": &pty_id,
                "endpoint_kind": "pty",
            }),
        )
        .await
        .expect("session_start")
    });

    assert_eq!(reasserted["pubkey"].as_str(), Some(first.pubkey.as_str()));
    let store = Store::open(&home.store_path()).unwrap();
    let alive = store
        .list_running_sessions()
        .unwrap()
        .into_iter()
        .filter(|rec| {
            rec.agent_slug == agent
                && store
                    .has_session_route(&rec.pubkey, &channel)
                    .unwrap_or(false)
        })
        .collect::<Vec<_>>();
    assert_eq!(
        alive.len(),
        1,
        "late hook should not mint a duplicate session"
    );
    assert_eq!(
        store
            .resolve_pubkey_by_locator("opencode", "native_resume", &native_session,)
            .unwrap()
            .as_deref(),
        Some(first.pubkey.as_str())
    );
    let reasserted = store.get_session(&first.pubkey).unwrap().unwrap();
    assert_eq!(reasserted.observed_harness, "opencode");
    assert_eq!(reasserted.claimed_harness, "opencode");
    assert_eq!(reasserted.admitted_preset, "test-pty");
    assert_eq!(reasserted.admitted_transport, "pty");
    assert_eq!(reasserted.endpoint_provenance, "launch");

    let nested_session = unique_session("nested-codex");
    let error = rt().block_on(async {
        let mut c = Client::connect_or_spawn().await.expect("connect");
        c.call(
            "session_start",
            serde_json::json!({
                "agent": "codex",
                "pubkey": &first.pubkey,
                "claimed_harness": "codex",
                "observed_harness": "opencode",
                "endpoint_provenance": "hook",
                "harness_session": &nested_session,
                "cwd": &work_dir,
                "watch_pid": 9999,
            }),
        )
        .await
        .expect_err("nested hook must not reassert its parent's session")
    });
    assert!(error.to_string().contains("does not match hosted harness"));
    let after_nested_hook = store.get_session(&first.pubkey).unwrap().unwrap();
    assert_eq!(after_nested_hook.claimed_harness, "codex");
    assert_eq!(after_nested_hook.child_pid, reasserted.child_pid);
    assert_eq!(
        store
            .native_resume_locator(&first.pubkey, "opencode")
            .unwrap()
            .unwrap()
            .locator_value,
        native_session
    );

    let _ = mosaico::pty::kill(&pty_id);
    stop_daemon(&home);
}
