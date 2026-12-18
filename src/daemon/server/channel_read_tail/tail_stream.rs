use super::super::*;
use super::{chat_row_refs, stream_lag_error};
use crate::state::Message;

// ── tail (streaming) ──────────────────────────────────────────────────────────

/// Parameters for the `tail` RPC.
#[derive(serde::Deserialize, Default)]
pub(in crate::daemon::server) struct TailParams {
    #[serde(default)]
    channel: Option<String>,
    /// Number of backfill events (recent messages + roster snapshot), default 20.
    #[serde(default)]
    backfill: Option<u64>,
    /// Return only events after this unix timestamp.
    #[serde(default)]
    since: Option<u64>,
}

pub(in crate::daemon::server) async fn handle_tail<W: AsyncWriteExt + Unpin>(
    state: &Arc<DaemonState>,
    id: u64,
    params: &serde_json::Value,
    writer: &mut W,
) -> Result<()> {
    let p: TailParams = serde::Deserialize::deserialize(params).context("parsing tail params")?;
    let channel = p
        .channel
        .as_deref()
        .map(|reference| {
            super::super::channel_membership_rpc::resolve_target_channel(state, reference)
        })
        .transpose()?;
    let backfill_n = p.backfill.unwrap_or(20);
    let since = p.since.unwrap_or(0);

    // Ensure the requested channel is in the union subscription.
    if let Some(pr) = &channel {
        let _ = ensure_subscription(state, pr).await;
    }

    // Subscribe BEFORE backfill so we don't miss events that arrive during query.
    let mut rx = state.tail_subscribe();

    {
        *state.connections.open_clients.lock().unwrap() += 1;
    }
    let _guard = ClientGuard(state.clone());

    // ── Backfill ────────────────────────────────────────────────────────────
    if backfill_n > 0 {
        let backfill_events = build_backfill(state, channel.as_deref(), backfill_n, since);
        for ev in backfill_events {
            let Some(ev) = public_tail_event(state, ev) else {
                continue;
            };
            if write_json(writer, &Response::item(id, serde_json::to_value(&ev)?))
                .await
                .is_err()
            {
                let _ = write_json(writer, &Response::end(id)).await;
                return Ok(());
            }
        }
    }

    // ── Live stream ─────────────────────────────────────────────────────────
    loop {
        match rx.recv().await {
            Ok(ev) => {
                if tail_event_matches_channel(&ev, channel.as_deref()) && ev.ts() >= since {
                    let Some(ev) = public_tail_event(state, ev) else {
                        continue;
                    };
                    if write_json(writer, &Response::item(id, serde_json::to_value(&ev)?))
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
            }
            Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                let _ = write_json(writer, &stream_lag_error(id, "tail", skipped)).await;
                return Ok(());
            }
        }
    }
    let _ = write_json(writer, &Response::end(id)).await;
    Ok(())
}

fn public_tail_event(state: &Arc<DaemonState>, mut event: TailEvent) -> Option<TailEvent> {
    let Some(channel) = event.channel_mut() else {
        return Some(event);
    };
    let path = state.with_store(|store| crate::channel_ref::full_channel_ref(store, channel));
    if path.is_empty() {
        tracing::debug!(
            channel = %channel,
            "tail: withholding event whose public channel path is incomplete"
        );
        return None;
    }
    *channel = path;
    Some(event)
}

/// True when the event belongs to the requested channel scope (or no filter).
pub(in crate::daemon::server) fn tail_event_matches_channel(
    ev: &TailEvent,
    channel: Option<&str>,
) -> bool {
    let Some(pr) = channel else {
        return true;
    };
    let ev_channel = match ev {
        TailEvent::Msg { channel, .. } => channel.as_str(),
        TailEvent::Sync { channel, .. } => channel.as_str(),
        TailEvent::Turn { channel, .. } => channel.as_str(),
        TailEvent::Status { channel, .. } => channel.as_str(),
        TailEvent::Join { channel, .. } => channel.as_str(),
        TailEvent::Leave { channel, .. } => channel.as_str(),
        TailEvent::Sess { channel, .. } => channel.as_str(),
        TailEvent::Proj { channel, .. } => channel.as_str(),
        // Profiles are cross-channel; always include.
        TailEvent::Profile { .. } => return true,
    };
    ev_channel == pr
}

/// Build the backfill event list from the current current NIP-29 rows plus local
/// session state.
///
/// Returns recent chat lines as `Msg` events plus a status snapshot for peers
/// and local agents, sorted ascending by time.
pub(in crate::daemon::server) fn build_backfill(
    state: &Arc<DaemonState>,
    channel: Option<&str>,
    limit: u64,
    since: u64,
) -> Vec<TailEvent> {
    let mut events: Vec<TailEvent> = Vec::new();
    let cap = limit.min(u32::MAX as u64) as u32;

    // ── Recent chat lines from Nostr runtime rows ──────────────────────────────────────
    let chat_rows: Vec<Message> = state.with_store(|s| match channel {
        Some(pr) => s
            .chat_messages_for_channel(pr, since, cap)
            .unwrap_or_default(),
        None => s.recent_chat_messages(since, cap).unwrap_or_default(),
    });
    for row in chat_rows {
        let (from_slug, _) = chat_row_refs(state, &row);
        let to = state.with_store(|s| {
            s.message_recipients(&row.message_id)
                .unwrap_or_default()
                .into_iter()
                .next()
                .map(|r| pubkey_short(&r.recipient_pubkey))
                .unwrap_or_else(|| "channel-chat".to_string())
        });
        events.push(TailEvent::Msg {
            ts: row.created_at,
            channel: row.channel_h.clone(),
            from: from_slug,
            to,
            body: row.body.chars().take(200).collect(),
        });
    }

    // ── Roster snapshot: live status rows (peers + local agents) ─────────────
    if let Some(pr) = channel {
        let statuses = state.with_store(|s| s.statuses_in_channel(pr).unwrap_or_default());
        for st in statuses {
            let host = state
                .with_store(|s| s.get_profile(&st.pubkey))
                .ok()
                .flatten()
                .map(|p| p.host)
                .unwrap_or_default();
            events.push(TailEvent::Join {
                ts: st.last_seen,
                channel: st.channel_h.clone(),
                agent: st.slug.clone(),
                host,
                session: st.pubkey.clone(),
                rel_cwd: String::new(),
            });
            if !st.title.is_empty() || st.state.is_working() {
                events.push(TailEvent::Status {
                    ts: st.last_seen,
                    channel: st.channel_h.clone(),
                    agent: st.slug.clone(),
                    text: st.title.clone(),
                    state: st.state,
                });
            }
        }
    }

    // ── This daemon's own live sessions as synthetic Sess/Turn events ────────
    let mine = state.with_store(|s| s.list_running_sessions().unwrap_or_default());
    for rec in mine {
        let routes = state
            .with_store(|store| store.list_session_routes(&rec.pubkey))
            .unwrap_or_default();
        for (route, _) in routes
            .into_iter()
            .filter(|(route, _)| channel.is_none_or(|requested| route == requested))
        {
            events.push(TailEvent::Sess {
                ts: rec.created_at,
                channel: route.clone(),
                agent: rec.agent_slug.clone(),
                session: rec.pubkey.clone(),
                state: "start".into(),
                rel_cwd: String::new(),
            });
            if rec.is_working() {
                events.push(TailEvent::Turn {
                    ts: rec.turn_started_at,
                    channel: route,
                    agent: rec.agent_slug.clone(),
                    session: rec.pubkey.clone(),
                    state: "working".into(),
                    elapsed_s: None,
                });
            }
        }
    }

    // Sort ascending by timestamp.
    events.sort_by_key(|e| e.ts());
    events
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{TestGroup, TestGroupDelivery};

    #[tokio::test]
    async fn public_tail_events_replace_internal_channel_ids_with_full_paths() {
        let state = DaemonState::new_for_test().await;
        state.with_store(|store| {
            store.install_test_group_delivery(TestGroupDelivery::new([
                TestGroup::new("root-h").metadata("root", "", "", 1),
                TestGroup::new("child-h").metadata("review", "", "root-h", 2),
            ]));
        });
        let event = TailEvent::Msg {
            ts: 3,
            channel: "child-h".into(),
            from: "agent".into(),
            to: "channel-chat".into(),
            body: "hello".into(),
        };

        let event = public_tail_event(&state, event).expect("complete public path");
        assert!(matches!(
            event,
            TailEvent::Msg { channel, .. } if channel == "#root-h/review"
        ));
    }
}
