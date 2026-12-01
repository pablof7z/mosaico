use super::*;

pub(super) fn record(
    state: &Arc<DaemonState>,
    session_id: &str,
    primary: String,
    mut requested: Vec<String>,
    _now: u64,
) -> Result<Vec<String>> {
    requested.extend(
        state
            .with_store(|store| store.list_session_routes(session_id))?
            .into_iter()
            .map(|(channel, _)| channel),
    );
    requested.retain(|channel| !channel.is_empty());
    if !primary.is_empty() {
        requested.push(primary);
    }
    requested.sort();
    requested.dedup();
    Ok(requested)
}

pub(super) fn schedule_admission(
    state: Arc<DaemonState>,
    pubkey: String,
    runtime_generation: u64,
    lifecycle_epoch: u64,
    joined_channels: &[String],
    primary_channel: &str,
) {
    let passive = joined_channels
        .iter()
        .filter(|channel| channel.as_str() != primary_channel)
        .cloned()
        .collect::<Vec<_>>();
    if passive.is_empty() {
        return;
    }
    tokio::spawn(async move {
        for channel in passive {
            let _lane = state.standing_sync.lock().await;
            if !super::super::managed_lifecycle::admission_is_current(
                &state,
                &pubkey,
                &channel,
                runtime_generation,
                lifecycle_epoch,
                true,
            ) {
                tracing::debug!(
                    pubkey,
                    %channel,
                    lifecycle_epoch,
                    "session_start passive admission was cancelled by newer membership state"
                );
                continue;
            }
            let already_member =
                match state.with_store(|store| store.is_channel_member(&channel, &pubkey)) {
                    Ok(member) => member,
                    Err(error) => {
                        tracing::warn!(
                            pubkey,
                            %channel,
                            %error,
                            "session_start passive admission could not check membership; skipping"
                        );
                        continue;
                    }
                };
            if !already_member {
                let outcome = state
                    .provider()
                    .grant_member_published(&channel, &pubkey, &state.backend_keys())
                    .await;
                if !outcome.is_published() {
                    tracing::warn!(pubkey, %channel, ?outcome, "session_start passive admission was not published");
                    continue;
                }
            }
            match super::super::managed_lifecycle::commit_confirmed_admission(
                &state,
                &pubkey,
                &channel,
                runtime_generation,
                lifecycle_epoch,
            )
            .await
            {
                Ok(true) => {}
                Ok(false) => {
                    tracing::warn!(pubkey, %channel, "published passive admission became stale")
                }
                Err(error) => {
                    tracing::error!(pubkey, %channel, %error, "published passive admission could not be recorded")
                }
            }
        }
        let _ = sync_subscriptions(&state).await;
    });
}

#[cfg(test)]
mod tests {
    use super::record;

    #[tokio::test]
    async fn unscoped_start_records_no_empty_channel_route() {
        let state = crate::daemon::server::DaemonState::new_for_test().await;
        assert!(record(&state, "pk", String::new(), vec![String::new()], 1)
            .unwrap()
            .is_empty());
    }
}
