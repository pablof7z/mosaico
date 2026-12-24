use super::*;

pub(crate) mod bootstrap;
mod channel_ready;
mod effects;
mod joined_channels;
mod params;
mod replacement;
mod runtime;

pub(crate) use bootstrap::bootstrap_hosted_session_start;
use effects::ChannelReadyIntent;
use params::SessionStartParams;

pub(in crate::daemon::server) async fn rpc_session_start(
    state: &Arc<DaemonState>,
    params: &serde_json::Value,
    progress: Option<InitProgress>,
) -> Result<serde_json::Value> {
    progress_emit(&progress, "session_start", "parsing hook payload");
    let mut p: SessionStartParams =
        serde::Deserialize::deserialize(params).context("parsing session_start params")?;
    if p.agent.trim().is_empty() {
        anyhow::bail!("session_start requires an agent slug");
    }

    let facts = params::runtime_facts(&p)?;
    let harness = facts.observed_harness;
    let harness_name = harness.as_str();
    let located_pubkey = runtime::resolve_existing_pubkey(state, &p, harness_name)?;
    let persisted = runtime::reconcile_agent_from_pubkey(state, &mut p, located_pubkey.as_deref())?;
    if let Some(session) = persisted.as_ref().filter(|session| {
        !session.admitted_transport.is_empty()
            && facts.endpoint_provenance == "hook"
            && facts.claimed_harness != session.observed_harness
    }) {
        // A nested harness can inherit the parent's public key and launch
        // environment. Its claim is diagnostic and cannot rebind the parent.
        state.with_store(|store| {
            store.record_claimed_harness(&session.pubkey, &facts.claimed_harness)
        })?;
        anyhow::bail!(
            "hook harness {:?} does not match hosted harness {:?} for agent {:?}",
            facts.claimed_harness,
            session.observed_harness,
            session.agent_slug
        );
    }

    let mosaico_home = config::mosaico_home();
    config::ensure_dir(&mosaico_home)?;
    let cwd = p.resolve_cwd()?;
    state.refresh_agent_catalog()?;
    let work_root = crate::workspace::channel_for_path_or_unscoped(&cwd)?;
    let rel_cwd = crate::workspace::rel_cwd(&cwd)?;
    runtime::bind_workspace(state, &cwd, &work_root)?;
    let agent = if let Some(existing) = persisted.as_ref() {
        if state.with_store(|store| store.is_derived_session_pubkey(&existing.pubkey))? {
            identity::AgentIdentity::per_session(&existing.agent_slug, harness_name)
        } else {
            identity::load(&mosaico_home, &existing.agent_slug).with_context(|| {
                format!("loading persisted agent identity {:?}", existing.agent_slug)
            })?
        }
    } else if identity::is_configured(&mosaico_home, &p.agent) {
        identity::load(&mosaico_home, &p.agent).with_context(|| {
            located_pubkey.as_ref().map_or_else(
                || format!("loading agent identity {:?}", p.agent),
                |_| {
                    format!(
                        "identity configuration changed for live agent {:?}",
                        p.agent
                    )
                },
            )
        })?
    } else if state
        .resolve_native_agent(&p.agent, Some(&cwd), Some(harness))
        .is_ok()
        || (state.installed_harnesses().contains(&harness) && p.agent == harness.agent_slug())
    {
        identity::AgentIdentity::per_session(&p.agent, harness.as_str())
    } else {
        state.mutate_agent_config(|| {
            identity::load_or_create(
                &mosaico_home,
                &p.agent,
                harness.as_str(),
                p.profile.as_deref(),
                None,
                now_secs(),
            )
        })?
    };
    let prepared = match located_pubkey.as_deref() {
        Some(pubkey) => load_session_identity(state, pubkey, &agent)?,
        None => prepare_session_identity(
            state,
            &agent,
            p.session_name.as_deref(),
            p.session_name_hint.as_deref(),
        )?,
    };
    let pubkey = prepared.identity.pubkey.clone();
    let reclaimed_pubkey = p
        .reclaimed_pubkey
        .as_deref()
        .or(prepared.reclaimed_pubkey.as_deref())
        .map(str::to_string);

    let (mut channel, channel_provision_name) =
        if persisted.is_some() && p.channel.as_deref().is_none_or(str::is_empty) {
            (String::new(), None)
        } else {
            resolve_start_channel(state, &p, &work_root)?
        };
    let room_parent = if persisted.is_none()
        && p.channel.as_deref().is_none_or(str::is_empty)
        && state.per_session_rooms()
        && !work_root.is_empty()
    {
        channel = crate::util::session_room_id(&pubkey);
        Some(work_root.clone())
    } else {
        None
    };

    if !p.pid_is_shared {
        replacement::retire_conflicting_pid_runtime(
            state,
            &pubkey,
            &p.agent,
            harness_name,
            p.watch_pid,
            &work_root,
        )
        .await?;
    }
    // Serialize per-pubkey start transitions so a spawned harness's own
    // startup hook cannot race `bootstrap_hosted_session_start` across
    // `get_session` -> `reserve_generation` -> `spawn_session`.
    let start_lock = state.runtime.start_lock_for(&pubkey);
    let _start_guard = start_lock.lock().await;

    let existing = state.with_store(|store| store.get_session(&pubkey))?;
    let already_running = existing
        .as_ref()
        .is_some_and(|session| session.is_running())
        && state.runtime.engines.lock().unwrap().contains_key(&pubkey);
    let readiness_parent = channel_ready::session_parent_hint(
        state,
        &channel,
        &work_root,
        room_parent.as_deref(),
        existing.as_ref(),
    )?;
    let now = now_secs();
    let runtime_generation = runtime::reserve_generation(
        state,
        &p,
        &facts,
        &pubkey,
        &channel,
        &work_root,
        now,
        existing.as_ref(),
    )?;
    let mut reservation = (!already_running)
        .then(|| RuntimeReservation::new(state.clone(), pubkey.clone(), runtime_generation));

    state.with_store(|store| -> Result<()> {
        if !already_running {
            store.set_session_readiness_parent(&pubkey, &readiness_parent)?;
        }
        if !store.bind_runtime_process(&pubkey, runtime_generation, p.watch_pid)? {
            anyhow::bail!(
                "runtime generation {runtime_generation} for {pubkey} is no longer active"
            );
        }
        store.record_claimed_harness(&pubkey, &facts.claimed_harness)?;
        let admitted = store
            .get_session(&pubkey)?
            .context("reserved session disappeared before locator binding")?;
        if !facts.claimed_harness.is_empty() && facts.claimed_harness != admitted.observed_harness {
            tracing::warn!(
                pubkey = %pubkey,
                claimed_harness = %facts.claimed_harness,
                observed_harness = %admitted.observed_harness,
                "hook harness claim differs from admitted observation"
            );
        }
        runtime::bind_locators(store, &p, &admitted.observed_harness, &pubkey, now)?;
        if let Some((_, kind)) = p.hosted_endpoint()? {
            if matches!(
                kind,
                crate::session_host::transport::TransportKind::Acp
                    | crate::session_host::transport::TransportKind::AppServer
                    | crate::session_host::transport::TransportKind::PiRpc
            ) && admitted.presentation_state != crate::state::PresentationState::Headless
            {
                store.apply_session_presentation_edge(
                    &pubkey,
                    runtime_generation,
                    admitted.attachment_epoch.saturating_add(1),
                    crate::state::PresentationState::Headless,
                    now,
                )?;
            }
        }
        Ok(())
    })?;
    retire_reclaimed_profile(state, reclaimed_pubkey.as_deref())?;

    let watched_pty_id = match p.hosted_endpoint()? {
        Some((pty_id, crate::session_host::transport::TransportKind::Pty)) => {
            Some(pty_id.to_string())
        }
        _ => None,
    };
    let joined = joined_channels::record(state, &pubkey, channel.clone(), p.channels, now)?;

    if p.pty_session.is_some() {
        crate::daemon::server::session_ops::ring_doorbells(state.clone());
    }
    if already_running {
        if let Some(pty_id) = watched_pty_id {
            super::managed_lifecycle::watch_pty(state, pubkey.clone(), runtime_generation, pty_id);
        }
        let lifecycle_epoch = state
            .with_store(|store| store.get_session(&pubkey))?
            .map(|session| session.lifecycle_epoch)
            .unwrap_or(0);
        schedule_session_readiness(
            state,
            &pubkey,
            runtime_generation,
            lifecycle_epoch,
            &channel,
            room_parent,
            readiness_parent,
            channel_provision_name,
            &joined,
        );
        return Ok(serde_json::json!({ "pubkey": pubkey }));
    }

    let lifecycle_epoch = state
        .with_store(|store| store.get_session(&pubkey))?
        .map(|session| session.lifecycle_epoch)
        .context("reserved session disappeared before channel readiness")?;
    let engine = engine_params_for(
        &state.config(),
        prepared.identity,
        prepared.keys,
        runtime_generation,
        &work_root,
        &rel_cwd,
        p.dispatch_event.filter(|value| !value.is_empty()),
        p.watch_pid,
    );
    progress_emit(&progress, "engine", "starting session engine");
    spawn_session(state, engine).await?;

    if let Some(guard) = reservation.as_mut() {
        guard.disarm();
    }
    if let Some(pty_id) = watched_pty_id {
        super::managed_lifecycle::watch_pty(state, pubkey.clone(), runtime_generation, pty_id);
    }
    schedule_session_readiness(
        state,
        &pubkey,
        runtime_generation,
        lifecycle_epoch,
        &channel,
        room_parent,
        readiness_parent,
        channel_provision_name,
        &joined,
    );
    state.emit_tail(TailEvent::Sess {
        ts: now_secs(),
        channel: channel.clone(),
        agent: p.agent,
        session: pubkey.clone(),
        state: "start".into(),
        rel_cwd,
    });
    Ok(serde_json::json!({ "pubkey": pubkey }))
}

#[allow(clippy::too_many_arguments)]
fn schedule_session_readiness(
    state: &Arc<DaemonState>,
    pubkey: &str,
    runtime_generation: u64,
    lifecycle_epoch: u64,
    channel: &str,
    room_parent: Option<String>,
    readiness_parent: String,
    channel_provision_name: Option<String>,
    joined: &[String],
) {
    if !channel.is_empty() {
        effects::schedule_channel_ready(
            state.clone(),
            pubkey.to_string(),
            runtime_generation,
            lifecycle_epoch,
            ChannelReadyIntent {
                channel_h: channel.to_string(),
                room_parent,
                readiness_parent: (!readiness_parent.is_empty()).then_some(readiness_parent),
                name: channel_provision_name,
                pubkey: pubkey.to_string(),
            },
        );
    }
    joined_channels::schedule_admission(
        state.clone(),
        pubkey.to_string(),
        runtime_generation,
        lifecycle_epoch,
        joined,
        channel,
    );
}
fn resolve_start_channel(
    _state: &Arc<DaemonState>,
    p: &SessionStartParams,
    work_root: &str,
) -> Result<(String, Option<String>)> {
    let Some(channel_h) = p.channel.as_deref().filter(|value| !value.is_empty()) else {
        return Ok((work_root.to_string(), None));
    };
    Ok((channel_h.to_string(), None))
}
fn progress_emit(progress: &Option<InitProgress>, stage: &str, message: &str) {
    if let Some(progress) = progress {
        progress.emit(stage, message);
    }
}
struct RuntimeReservation {
    state: Arc<DaemonState>,
    pubkey: String,
    generation: u64,
    armed: bool,
}
impl RuntimeReservation {
    fn new(state: Arc<DaemonState>, pubkey: String, generation: u64) -> Self {
        Self {
            state,
            pubkey,
            generation,
            armed: true,
        }
    }
    fn disarm(&mut self) {
        self.armed = false;
    }
}
impl Drop for RuntimeReservation {
    fn drop(&mut self) {
        if self.armed {
            let _ = self.state.with_store(|store| {
                store.mark_runtime_stopped_if_generation(
                    &self.pubkey,
                    self.generation,
                    crate::state::StopReason::Unknown,
                    now_secs(),
                )
            });
        }
    }
}
