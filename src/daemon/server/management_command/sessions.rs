//! Session listing for backend-addressed management commands.

use super::super::DaemonState;
use crate::session_state::SessionState;
use crate::state::{Status, Store};
use anyhow::Result;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

pub(super) fn list_sessions(
    state: &Arc<DaemonState>,
    scope_root: Option<&str>,
    signer: &str,
) -> Result<String> {
    let now = crate::util::now_secs();
    let summaries =
        state.with_store(|s| session_summaries_from_store(s, scope_root, Some(signer)))?;
    if summaries.is_empty() {
        let scope = scope_root
            .map(|h| format!(" in {}", super::channel_label(state, h)))
            .unwrap_or_else(|| " in all channels".to_string());
        return Ok(format!("mgmt ok: no sessions{scope}"));
    }

    let scope = scope_root
        .map(|h| format!(" under {}", super::channel_label(state, h)))
        .unwrap_or_else(|| " across all channels".to_string());
    let mut lines = vec![format!("mgmt ok: {} session(s){}", summaries.len(), scope)];
    for row in summaries {
        let text = status_text(&row);
        lines.push(format!(
            "- @{} ({}) [{}] {}: {} (last active {})",
            row.agent,
            row.npub,
            row.channels.into_iter().collect::<Vec<_>>().join(", "),
            row.state,
            text,
            age(row.last_seen, now)
        ));
    }
    Ok(lines.join("\n"))
}

#[derive(Debug, Clone)]
struct SessionSummary {
    pubkey: String,
    npub: String,
    agent: String,
    channels: BTreeSet<String>,
    title: String,
    activity: String,
    state: SessionState,
    last_seen: u64,
    selected_at: u64,
}

fn session_summaries_from_store(
    store: &Store,
    scope_root: Option<&str>,
    admin_signer: Option<&str>,
) -> Result<Vec<SessionSummary>> {
    let channels = store
        .list_channels()?
        .into_iter()
        .map(|c| (c.channel_h.clone(), c))
        .collect::<HashMap<_, _>>();
    let scope = match (scope_root, admin_signer) {
        (Some(root), _) => Some(channel_subtree(&channels, root)),
        (None, Some(signer)) => {
            let admin_channels: BTreeSet<String> = store
                .list_channels_where_admin(signer)?
                .into_iter()
                .collect();
            Some(admin_channels)
        }
        (None, None) => None,
    };
    let mut rows: BTreeMap<String, SessionSummary> = BTreeMap::new();
    for status in store.list_status_sessions(None, None)? {
        if let Some(scope) = &scope {
            if !scope.contains(&status.channel_h) {
                continue;
            }
        }
        let label = channel_label_from_map(&channels, &status.channel_h);
        let profile = store.get_profile(&status.pubkey).ok().flatten();
        let agent = session_handle(&status, profile.as_ref());
        let presence = projected_presence(store, &status);
        let key = status.pubkey.clone();
        rows.entry(key)
            .and_modify(|row| {
                row.channels.insert(label.clone());
                if status.last_seen >= row.selected_at {
                    row.title = presence.title.clone();
                    row.activity = presence.activity.clone();
                    row.state = presence.state;
                    row.selected_at = status.last_seen;
                }
                row.last_seen = row.last_seen.max(status.last_seen);
            })
            .or_insert_with(|| {
                let mut row = SessionSummary {
                    pubkey: status.pubkey.clone(),
                    npub: crate::idref::npub(&status.pubkey)
                        .unwrap_or_else(|| status.pubkey.clone()),
                    agent,
                    channels: BTreeSet::new(),
                    title: presence.title,
                    activity: presence.activity,
                    state: presence.state,
                    last_seen: presence.observed_at,
                    selected_at: status.last_seen,
                };
                row.channels.insert(label);
                row
            });
    }
    let mut out = rows.into_values().collect::<Vec<_>>();
    out.sort_by(|a, b| {
        b.last_seen
            .cmp(&a.last_seen)
            .then_with(|| a.agent.cmp(&b.agent))
            .then_with(|| a.pubkey.cmp(&b.pubkey))
    });
    Ok(out)
}

fn projected_presence(store: &Store, status: &Status) -> crate::session_presence::PublicPresence {
    store
        .get_session(&status.pubkey)
        .ok()
        .flatten()
        .filter(|session| session.is_running())
        .map(|session| crate::session_presence::local(store, &session, Some(status)))
        .unwrap_or_else(|| crate::session_presence::remote(status))
}

fn channel_subtree(
    channels: &HashMap<String, crate::state::Channel>,
    root: &str,
) -> BTreeSet<String> {
    let mut out = BTreeSet::from([root.to_string()]);
    for id in channels.keys() {
        if is_descendant(channels, id, root) {
            out.insert(id.clone());
        }
    }
    out
}

fn is_descendant(
    channels: &HashMap<String, crate::state::Channel>,
    channel_h: &str,
    root: &str,
) -> bool {
    let mut cur = channel_h;
    let mut guard = 0usize;
    while guard < 32 {
        guard += 1;
        if cur == root {
            return true;
        }
        let Some(channel) = channels.get(cur) else {
            return false;
        };
        if channel.parent.is_empty() {
            return false;
        }
        cur = &channel.parent;
    }
    false
}

fn session_handle(status: &Status, profile: Option<&crate::state::Profile>) -> String {
    let slug = if !status.slug.is_empty() {
        status.slug.as_str()
    } else if let Some(profile) = profile {
        profile.slug.as_str()
    } else {
        ""
    };
    if slug.is_empty() {
        return crate::util::pubkey_short(&status.pubkey);
    }
    if profile.is_some_and(|p| !p.agent_slug.is_empty()) {
        return slug.to_string();
    }
    let host = profile.map(|p| p.host.as_str()).unwrap_or_default();
    if host.is_empty() {
        slug.to_string()
    } else {
        crate::idref::agent_label(slug, host)
    }
}

fn channel_label_from_map(
    channels: &HashMap<String, crate::state::Channel>,
    channel_h: &str,
) -> String {
    channels
        .get(channel_h)
        .and_then(|c| c.human_name().map(str::to_string))
        .unwrap_or_else(|| channel_h.to_string())
}

fn status_text(row: &SessionSummary) -> String {
    let raw = if row.state.is_working() && !row.activity.trim().is_empty() {
        row.activity.trim()
    } else if !row.title.trim().is_empty() {
        row.title.trim()
    } else {
        "-"
    };
    truncate(raw, 96)
}

fn truncate(s: &str, max_chars: usize) -> String {
    let mut out = String::new();
    for (idx, ch) in s.chars().enumerate() {
        if idx == max_chars {
            out.push_str("...");
            return out;
        }
        out.push(ch);
    }
    out
}

fn age(ts: u64, now: u64) -> String {
    let secs = now.saturating_sub(ts);
    if secs < 60 {
        format!("{secs}s ago")
    } else if secs < 60 * 60 {
        format!("{}m ago", secs / 60)
    } else if secs < 24 * 60 * 60 {
        format!("{}h ago", secs / (60 * 60))
    } else {
        format!("{}d ago", secs / (24 * 60 * 60))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nostr::key::Keys;

    fn status(pubkey: &str, channel: &str, seen: u64) -> Status {
        Status {
            pubkey: pubkey.to_string(),
            channel_h: channel.to_string(),
            slug: "coder".to_string(),
            title: "fixing parser".to_string(),
            activity: "running tests".to_string(),
            workspace: String::new(),
            branch: String::new(),
            state: SessionState::Working,
            state_since: seen,
            last_seen: seen,
            updated_at: seen,
            expiration: seen + 90,
        }
    }

    #[test]
    fn scoped_session_list_includes_descendants_and_dedups_sessions() {
        let store = Store::open_memory().unwrap();
        let pk1 = Keys::generate().public_key().to_hex();
        let pk2 = Keys::generate().public_key().to_hex();
        store.install_test_group_delivery(crate::state::TestGroupDelivery::new([
            crate::state::TestGroup::new("root").metadata("proj", "", "", 1),
            crate::state::TestGroup::new("child").metadata("planning", "", "root", 2),
            crate::state::TestGroup::new("grandchild").metadata("review", "", "child", 3),
            crate::state::TestGroup::new("other").metadata("other", "", "", 4),
        ]));
        store.install_test_relay_delivery(
            crate::state::TestRelayDelivery::new()
                .profiles([crate::state::Profile {
                    pubkey: pk1.clone(),
                    name: "coder@laptop".into(),
                    slug: "coder".into(),
                    agent_slug: "coder".into(),
                    host: "laptop".into(),
                    is_backend: false,
                    agents: Vec::new(),
                    workspaces: Vec::new(),
                    updated_at: 1,
                }])
                .statuses([
                    status(&pk1, "root", 100),
                    status(&pk1, "grandchild", 101),
                    status(&pk2, "other", 102),
                ]),
        );

        let rows = session_summaries_from_store(&store, Some("root"), None).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].pubkey, pk1);
        assert_eq!(rows[0].npub, crate::idref::npub(&pk1).unwrap());
        assert_eq!(
            rows[0].channels,
            BTreeSet::from(["proj".to_string(), "review".to_string()])
        );
    }
}
