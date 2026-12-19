//! JSON formatting helpers for `operator_sessions` workspace grouping,
//! native outcomes, and unbound live PTY supervisors.

use super::OperatorEndpoint;
use crate::fabric::nip29::view::Nip29View;
use crate::state::Store;
use anyhow::Result;
use std::collections::{BTreeMap, HashMap};

pub(super) fn native_outcome_value(row: crate::state::NativeTurnAttempt) -> serde_json::Value {
    serde_json::json!({
        "outcome": row.outcome.as_str(),
        "delivery_kind": row.delivery_kind.as_str(),
        "native_thread_id": row.native_thread_id,
        "native_turn_id": row.native_turn_id,
        "delivery_event_id": row.delivery_event_id,
        "error_message": row.error_message,
        "error_details": row.error_details,
        "finished_at": row.finished_at,
    })
}

pub(super) fn session_workspaces(
    store: &Store,
    view: &Nip29View,
    route_ids: &[String],
    channels: &HashMap<String, crate::state::Channel>,
    workspace_paths: &HashMap<String, String>,
    channel_roots: &mut HashMap<String, String>,
) -> Result<Vec<serde_json::Value>> {
    let mut grouped = BTreeMap::<String, Vec<&str>>::new();
    for channel_id in route_ids {
        let root_id = cached_root_for_channel(store, view, channel_id, channel_roots)?;
        grouped.entry(root_id).or_default().push(channel_id);
    }
    Ok(grouped
        .into_iter()
        .map(|(root_id, channel_ids)| {
            serde_json::json!({
                "id": root_id,
                "name": channel_name(channels.get(&root_id), &root_id),
                "path": workspace_paths.get(&root_id),
                "channels": channel_ids
                    .iter()
                    .map(|id| serde_json::json!({
                        "id": id,
                        "name": channel_name(channels.get(*id), id),
                    }))
                    .collect::<Vec<_>>(),
            })
        })
        .collect())
}

pub(super) fn unbound_endpoint_value(
    store: &Store,
    view: &Nip29View,
    host: &str,
    endpoint: &OperatorEndpoint,
    channels: &HashMap<String, crate::state::Channel>,
    workspace_paths: &HashMap<String, String>,
    channel_roots: &mut HashMap<String, String>,
) -> Result<serde_json::Value> {
    let meta = &endpoint.metadata;
    let workspace_name = channel_name(channels.get(&meta.root), &meta.root);
    let root_id = cached_root_for_channel(store, view, &meta.root, channel_roots)?;
    let workspace_path = workspace_paths
        .get(&root_id)
        .cloned()
        .or_else(|| Some(meta.cwd.clone()));
    Ok(serde_json::json!({
        "pubkey": "",
        "npub": "",
        "handle": meta.agent,
        "agent": meta.agent,
        "workspaces": [{
            "id": meta.root,
            "name": workspace_name,
            "path": workspace_path,
            "channels": [{"id": meta.root, "name": workspace_name}],
        }],
        "title": meta.command.join(" "),
        "activity": meta.cwd,
        "state": crate::session_state::SessionState::Suspended,
        "state_since": 0,
        "running": true,
        "resumable": false,
        "created_at": 0,
        "last_seen": 0,
        "turn_count": 0,
        "busy_seconds": 0,
        "turn_started_at": 0,
        "host": host,
        "harness": meta.agent,
        "transport": "pty",
        "child_pid": meta.supervisor_pid,
        "bound": false,
        "takeover": null,
        "native_outcome": null,
        "endpoint": {
            "id": meta.id,
            "kind": "pty",
            "live": endpoint.live,
            "attachable": endpoint.live,
            "cwd": meta.cwd,
            "command": meta.command,
        },
    }))
}

fn cached_root_for_channel(
    store: &Store,
    view: &Nip29View,
    channel_id: &str,
    cache: &mut HashMap<String, String>,
) -> Result<String> {
    if let Some(root) = cache.get(channel_id) {
        return Ok(root.clone());
    }
    let root =
        crate::workspace::WorkspacePathResolver::new(store, view).root_for_channel(channel_id)?;
    cache.insert(channel_id.to_string(), root.clone());
    Ok(root)
}

fn channel_name(channel: Option<&crate::state::Channel>, fallback: &str) -> String {
    channel
        .and_then(crate::state::Channel::human_name)
        .unwrap_or(fallback)
        .to_string()
}
