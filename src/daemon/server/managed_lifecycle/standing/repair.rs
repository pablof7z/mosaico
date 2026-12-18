use super::*;
use std::collections::{BTreeMap, BTreeSet};

const INITIAL_BACKOFF_SECS: u64 = 5;
const MAX_BACKOFF_SECS: u64 = 300;

#[derive(Default)]
pub(in crate::daemon::server::managed_lifecycle) struct RepairBackoff {
    entries: BTreeMap<(String, String), BackoffState>,
}

struct BackoffState {
    attempts: u32,
    next_retry_at: u64,
}

impl RepairBackoff {
    fn is_due(&self, key: &(String, String), now: u64) -> bool {
        self.entries
            .get(key)
            .is_none_or(|state| now >= state.next_retry_at)
    }

    fn record_failure(&mut self, key: (String, String), now: u64) -> u64 {
        let entry = self.entries.entry(key).or_insert(BackoffState {
            attempts: 0,
            next_retry_at: 0,
        });
        let shift = entry.attempts.min(10);
        let delay = INITIAL_BACKOFF_SECS
            .saturating_mul(1u64 << shift)
            .min(MAX_BACKOFF_SECS);
        entry.attempts = entry.attempts.saturating_add(1);
        entry.next_retry_at = now.saturating_add(delay);
        delay
    }

    fn clear(&mut self, key: &(String, String)) {
        self.entries.remove(key);
    }

    fn retain_keys(&mut self, active: &BTreeSet<(String, String)>) {
        self.entries.retain(|k, _| active.contains(k));
    }
}

pub(super) async fn compensate_due_admission(
    state: &Arc<DaemonState>,
    due: &crate::state::SessionStanding,
) -> bool {
    let removal = state
        .provider()
        .remove_member_published(&due.channel_h, &due.pubkey, &state.backend_keys())
        .await;
    if !removal.is_published() {
        tracing::warn!(
            pubkey = %pubkey_short(&due.pubkey),
            channel = %due.channel_h,
            ?removal,
            "admission compensation remains durably due"
        );
        return false;
    }
    match state.with_store(|store| {
        store.mark_member_standing_absent_if_epoch(
            &due.pubkey,
            &due.channel_h,
            due.standing_epoch,
            due.session_lifecycle_epoch,
            now_secs(),
        )
    }) {
        Ok(true) => {
            tracing::info!(
                pubkey = %pubkey_short(&due.pubkey),
                channel = %due.channel_h,
                "stale confirmed admission was removed"
            );
            true
        }
        Ok(false) => {
            tracing::debug!(
                pubkey = %pubkey_short(&due.pubkey),
                channel = %due.channel_h,
                "admission compensation was superseded while removal completed"
            );
            true
        }
        Err(error) => {
            tracing::error!(
                pubkey = %pubkey_short(&due.pubkey),
                channel = %due.channel_h,
                %error,
                "confirmed admission removal could not be persisted; cleanup remains due"
            );
            false
        }
    }
}

pub(super) async fn reconcile_running(state: &Arc<DaemonState>, backoff: &mut RepairBackoff) {
    let now = now_secs();
    let mut active_keys = BTreeSet::new();

    let due = state
        .with_store(|store| store.list_cleanup_due_member_standing())
        .unwrap_or_else(|error| {
            tracing::error!(%error, "standing cleanup scan failed");
            Vec::new()
        });
    for standing in due {
        let key = (standing.pubkey.clone(), standing.channel_h.clone());
        active_keys.insert(key.clone());
        if !backoff.is_due(&key, now) {
            continue;
        }
        let _lane = state.standing_sync.lock().await;
        let still_due = cleanup_still_due(state, &standing).unwrap_or_else(|error| {
            tracing::error!(
                pubkey = %pubkey_short(&standing.pubkey),
                channel = %standing.channel_h,
                %error,
                "standing cleanup revalidation failed"
            );
            false
        });
        if still_due {
            if compensate_due_admission(state, &standing).await {
                backoff.clear(&key);
            } else {
                backoff.record_failure(key, now_secs());
            }
        } else {
            backoff.clear(&key);
        }
    }

    let sessions = state.with_store(|store| store.list_running_sessions().unwrap_or_default());
    for session in sessions {
        let routes = state
            .with_store(|store| store.list_session_routes(&session.pubkey))
            .unwrap_or_default();
        for (channel, _) in routes {
            let member = state
                .with_store(|store| store.get_session_standing(&session.pubkey, &channel))
                .ok()
                .flatten()
                .is_some_and(|standing| standing.state == crate::state::StandingState::Member);
            if !member {
                let key = (session.pubkey.clone(), channel.clone());
                active_keys.insert(key.clone());
                if !backoff.is_due(&key, now) {
                    continue;
                }
                if repair_one(state, &session, &channel).await {
                    backoff.clear(&key);
                } else {
                    let retry_in_secs = backoff.record_failure(key, now_secs());
                    tracing::warn!(
                        pubkey = %session.pubkey,
                        %channel,
                        retry_in_secs,
                        "running session standing remains retryable"
                    );
                }
            }
        }
    }

    backoff.retain_keys(&active_keys);
}

/// Revalidate one cleanup-due standing under `standing_sync`. An explicit
/// leave in flight owns its removed-route/member pair: its presence
/// withdrawal must land before the relay removal, so repair waits for it.
pub(in crate::daemon::server::managed_lifecycle) fn cleanup_still_due(
    state: &Arc<DaemonState>,
    standing: &crate::state::SessionStanding,
) -> Result<bool> {
    if state.is_leaving(&standing.pubkey, &standing.channel_h) {
        return Ok(false);
    }
    state.with_store(|store| {
        let current = store.get_session_standing(&standing.pubkey, &standing.channel_h)?;
        let routed = store.has_session_route(&standing.pubkey, &standing.channel_h)?;
        Ok(current.as_ref() == Some(standing) && !routed)
    })
}

async fn repair_one(state: &Arc<DaemonState>, session: &Session, channel: &str) -> bool {
    let _lane = state.standing_sync.lock().await;
    if !admission_is_current(
        state,
        &session.pubkey,
        channel,
        session.runtime_generation,
        session.lifecycle_epoch,
        false,
    ) {
        tracing::debug!(
            pubkey = %session.pubkey,
            %channel,
            "running-standing repair was cancelled because its route is no longer current"
        );
        return true;
    }
    let relay_parent = state.with_store(|store| {
        store
            .channel_parent(channel)
            .unwrap_or(crate::domain::ObservedParent::Unknown)
    });
    let parent = crate::fabric::nip29::readiness::effective_parent_hint(
        relay_parent,
        (!session.readiness_parent.is_empty()).then_some(session.readiness_parent.as_str()),
        channel,
    );
    let confirmed = matches!(
        tokio::time::timeout(
            Duration::from_secs(15),
            state.provider().ensure_channel_ready(
                crate::fabric::nip29::readiness::ChannelCtx {
                    channel,
                    expect_member: Some(&session.pubkey),
                    parent_hint: parent.as_deref(),
                    name: None,
                },
                &state.backend_keys(),
            ),
        )
        .await,
        Ok(gate) if gate.is_ready()
    );
    if !confirmed {
        return false;
    }
    match commit_confirmed_admission(
        state,
        &session.pubkey,
        channel,
        session.runtime_generation,
        session.lifecycle_epoch,
    )
    .await
    {
        Ok(true) => true,
        Ok(false) => {
            tracing::warn!(pubkey = %session.pubkey, %channel, "running-standing repair became stale");
            true
        }
        Err(error) => {
            tracing::error!(pubkey = %session.pubkey, %channel, %error, "running-standing repair persistence failed");
            false
        }
    }
}
