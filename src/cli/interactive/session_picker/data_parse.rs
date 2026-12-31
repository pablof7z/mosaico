use super::{ChannelRef, NativeOutcomeRow, SessionRow, WorkspaceGroup};
use crate::session_state::SessionState;

pub(in crate::cli) fn rows_from_value(value: &serde_json::Value) -> Vec<SessionRow> {
    let mut rows = value["sessions"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or(&[])
        .iter()
        .filter_map(parse_row)
        .collect::<Vec<_>>();
    rows.sort_by(|a, b| {
        state_rank(b.state)
            .cmp(&state_rank(a.state))
            .then_with(|| b.endpoint_live.cmp(&a.endpoint_live))
            .then_with(|| {
                if a.state == SessionState::Offline {
                    offline_recency(b).cmp(&offline_recency(a))
                } else {
                    std::cmp::Ordering::Equal
                }
            })
            .then_with(|| a.handle.to_lowercase().cmp(&b.handle.to_lowercase()))
            .then_with(|| a.pubkey.cmp(&b.pubkey))
    });
    rows
}

fn offline_recency(row: &SessionRow) -> (u64, u64) {
    let primary = if row.state_since > 0 {
        row.state_since
    } else {
        row.last_activity()
    };
    (primary, row.last_activity())
}

fn parse_row(value: &serde_json::Value) -> Option<SessionRow> {
    let pubkey = value["pubkey"].as_str()?.to_string();
    let npub = value["npub"].as_str()?.to_string();
    let endpoint = value.get("endpoint").filter(|value| !value.is_null());
    let takeover = value.get("takeover").filter(|value| !value.is_null());
    let (takeover_available, turn_open, takeover_turn_count) = match takeover {
        Some(takeover) => (
            true,
            takeover["turn_open"].as_bool()?,
            takeover["turn_count"].as_u64()?,
        ),
        None => (false, false, 0),
    };
    let workspaces = value["workspaces"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or(&[])
        .iter()
        .filter_map(parse_workspace)
        .collect::<Vec<_>>();
    let cwd = endpoint
        .and_then(|endpoint| endpoint["cwd"].as_str())
        .map(str::to_string)
        .or_else(|| {
            workspaces
                .iter()
                .find_map(|workspace| workspace.path.clone())
        });
    let state = value["state"]
        .as_str()
        .and_then(SessionState::parse)
        .unwrap_or_default();
    Some(SessionRow {
        pubkey,
        npub,
        handle: value["handle"].as_str().unwrap_or("?").to_string(),
        agent: value["agent"].as_str().unwrap_or("?").to_string(),
        workspaces,
        title: value["title"].as_str().unwrap_or("").to_string(),
        activity: value["activity"].as_str().unwrap_or("").to_string(),
        state,
        state_since: value["state_since"].as_u64().unwrap_or(0),
        running: value["running"]
            .as_bool()
            .unwrap_or(state != SessionState::Offline),
        resumable: value["resumable"].as_bool().unwrap_or(false),
        created_at: value["created_at"].as_u64().unwrap_or(0),
        last_seen: value["last_seen"].as_u64().unwrap_or(0),
        busy_seconds: value["busy_seconds"].as_u64().unwrap_or(0),
        turn_started_at: value["turn_started_at"].as_u64().unwrap_or(0),
        host: value["host"].as_str().unwrap_or("").to_string(),
        harness: value["harness"].as_str().unwrap_or("").to_string(),
        pty_id: endpoint
            .filter(|endpoint| endpoint["attachable"].as_bool().unwrap_or(false))
            .and_then(|endpoint| endpoint["id"].as_str())
            .map(str::to_string),
        endpoint_live: endpoint
            .and_then(|endpoint| endpoint["live"].as_bool())
            .unwrap_or(false),
        endpoint_attachable: endpoint
            .and_then(|endpoint| endpoint["attachable"].as_bool())
            .unwrap_or(false),
        cwd,
        transport: value["transport"].as_str().unwrap_or("").to_string(),
        takeover_available,
        turn_open,
        turn_count: value["turn_count"].as_u64().unwrap_or(takeover_turn_count),
        native_outcome: parse_native_outcome(value.get("native_outcome")),
    })
}

fn parse_native_outcome(value: Option<&serde_json::Value>) -> Option<NativeOutcomeRow> {
    let value = value.filter(|value| !value.is_null())?;
    Some(NativeOutcomeRow {
        outcome: value["outcome"].as_str()?.to_string(),
        error_message: value["error_message"].as_str().unwrap_or("").to_string(),
    })
}

fn state_rank(state: SessionState) -> u8 {
    match state {
        SessionState::Working => 3,
        SessionState::Idle => 2,
        SessionState::Suspended => 1,
        SessionState::Offline => 0,
    }
}

fn parse_workspace(value: &serde_json::Value) -> Option<WorkspaceGroup> {
    Some(WorkspaceGroup {
        id: value["id"].as_str()?.to_string(),
        name: value["name"].as_str().unwrap_or("").to_string(),
        path: value["path"].as_str().map(str::to_string),
        channels: value["channels"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or(&[])
            .iter()
            .filter_map(|channel| {
                Some(ChannelRef {
                    id: channel["id"].as_str()?.to_string(),
                    name: channel["name"].as_str().unwrap_or("").to_string(),
                })
            })
            .collect(),
    })
}
