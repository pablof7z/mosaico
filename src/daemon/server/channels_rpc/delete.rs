use super::*;
use crate::domain::{AgentRef, ChatMessage};
use crate::session_presence;
use crate::session_state::SessionState;
use std::collections::BTreeSet;

pub(in crate::daemon::server) async fn rpc_channel_delete(
    state: &Arc<DaemonState>,
    params: &serde_json::Value,
) -> Result<serde_json::Value> {
    #[derive(serde::Deserialize)]
    struct P {
        channel: String,
    }
    let p: P = serde_json::from_value(params.clone()).context("channel_delete params")?;
    let channel = resolve_target_channel(state, &p.channel)?;
    delete_channel(state, &channel).await
}

/// Delete a channel via kind:9008 after notifying online agents.
///
/// Hierarchy: refuses when direct children still exist so operators delete
/// leaves first rather than orphaning subtrees into accidental roots.
pub(in crate::daemon::server) async fn delete_channel(
    state: &Arc<DaemonState>,
    channel: &str,
) -> Result<serde_json::Value> {
    let channel_ref = state
        .with_store(|store| super::super::channel_resolve::channel_reference_for(store, channel))?;
    // Workspace roots are deletable once empty of children. Hierarchy still
    // requires leaves first so subtrees are not promoted into accidental roots.
    // Check both the local view and a fresh relay snapshot so a cold view
    // cannot miss live children and orphan them via kind:9008.
    let mut child_ids: BTreeSet<String> = state
        .with_store(|s| s.list_child_channels(channel))?
        .into_iter()
        .map(|child| child.channel_h)
        .collect();
    let live_snapshot = state.provider().relay_group_snapshot(channel).await?;
    if let Some(metadata) = live_snapshot.metadata.as_ref() {
        child_ids.extend(metadata.child_ids());
    }
    if !child_ids.is_empty() {
        anyhow::bail!(
            "cannot delete {channel_ref}: it has {} child channel(s); delete children first",
            child_ids.len()
        );
    }

    let online = online_agents_in_channel(state, channel)?;
    let notice_event_id = if online.is_empty() {
        String::new()
    } else {
        publish_deletion_notice(state, channel, &online).await?
    };

    let mgmt_keys = state.backend_keys();
    let event_id = state
        .provider()
        .publish_group_delete(channel, &mgmt_keys)
        .await?
        .to_hex();

    state.with_store(|s| s.purge_deleted_channel(channel))?;

    Ok(serde_json::json!({
        "channel": channel_ref,
        "id": crate::util::short_id(&event_id),
        "notice_id": crate::util::short_id(&notice_event_id),
        "notified_agents": online
            .iter()
            .map(|agent| serde_json::json!({
                "pubkey": agent.pubkey,
                "slug": agent.slug,
            }))
            .collect::<Vec<_>>(),
        "deleted": true,
    }))
}

#[derive(Clone, Debug)]
struct OnlineAgent {
    pubkey: String,
    slug: String,
}

fn online_agents_in_channel(state: &Arc<DaemonState>, channel: &str) -> Result<Vec<OnlineAgent>> {
    let backend = state.backend_pubkey();
    state.with_store(|store| {
        let members = store
            .list_channel_members(channel)?
            .into_iter()
            .map(|m| m.pubkey)
            .collect::<BTreeSet<_>>();
        let mut seen = BTreeSet::new();
        let mut online = Vec::new();
        for status in store.statuses_in_channel(channel)? {
            if !members.contains(&status.pubkey) {
                continue;
            }
            if status.pubkey == backend {
                continue;
            }
            if store
                .get_profile(&status.pubkey)?
                .is_some_and(|p| p.is_backend)
            {
                continue;
            }
            let presence = session_presence::remote(&status);
            if presence.state == SessionState::Offline || !presence.state.is_live() {
                continue;
            }
            if !seen.insert(status.pubkey.clone()) {
                continue;
            }
            let slug = if status.slug.trim().is_empty() {
                store
                    .resolve_slug_for_pubkey(&status.pubkey)?
                    .unwrap_or_else(|| crate::util::pubkey_short(&status.pubkey))
            } else {
                status.slug.clone()
            };
            // Humans and unnamed identities are not tagged as agents.
            if slug.trim().is_empty() {
                continue;
            }
            online.push(OnlineAgent {
                pubkey: status.pubkey,
                slug,
            });
        }
        online.sort_by(|a, b| a.slug.cmp(&b.slug).then(a.pubkey.cmp(&b.pubkey)));
        Ok(online)
    })
}

async fn publish_deletion_notice(
    state: &Arc<DaemonState>,
    channel: &str,
    agents: &[OnlineAgent],
) -> Result<String> {
    let keys = state.backend_keys();
    let pubkey = keys.public_key().to_hex();
    let labels = agents
        .iter()
        .map(|a| format!("@{}", a.slug))
        .collect::<Vec<_>>()
        .join(" ");
    let body = format!(
        "This channel has been deleted.{tail}",
        tail = if labels.is_empty() {
            String::new()
        } else {
            format!(" {labels}")
        }
    );
    let chat = ChatMessage {
        from: AgentRef::new(pubkey, format!("{} (mosaico)", state.host())),
        channel: channel.to_string(),
        body,
        mentioned_pubkeys: agents.iter().map(|a| a.pubkey.clone()).collect(),
        attachments: Vec::new(),
    };
    let published = state.provider().publish_chat_checked(&chat, &keys).await?;
    Ok(published.event_id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{Status, Store};

    fn status(pubkey: &str, slug: &str, state: SessionState, now: u64) -> Status {
        Status {
            pubkey: pubkey.into(),
            channel_h: "chan".into(),
            slug: slug.into(),
            title: "work".into(),
            activity: String::new(),
            workspace: "root".into(),
            branch: String::new(),
            state,
            state_since: now,
            last_seen: now,
            updated_at: now,
            expiration: now + 60,
        }
    }

    #[test]
    fn live_status_projection_excludes_offline_state() {
        let store = Store::open_memory().expect("store");
        let now = 1_700_000_000u64;
        store.install_test_relay_delivery(crate::state::TestRelayDelivery::new().statuses([
            status("agent-pk", "coder", SessionState::Idle, now),
            status("offline-pk", "gone", SessionState::Offline, now),
        ]));
        let live = store
            .statuses_in_channel("chan")
            .unwrap()
            .into_iter()
            .filter(|s| session_presence::remote(s).state.is_live())
            .map(|s| s.pubkey)
            .collect::<Vec<_>>();
        assert_eq!(live, vec!["agent-pk".to_string()]);
    }
}
