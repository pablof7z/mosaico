use super::memory::SessionChannelRow;
use super::persist::ops::PersistOp;
use super::*;

mod validation;
use validation::validate_runtime_facts;

impl Store {
    #[cfg(test)]
    pub(crate) fn reserve_hook_session_for_test(&self, r: &RegisterSession) -> Result<u64> {
        let observed = r.observed_harness.clone();
        self.reserve_session_with_facts(
            r,
            &AdmittedRuntimeFacts {
                observed_harness: observed.clone(),
                claimed_harness: observed,
                preset: String::new(),
                transport: String::new(),
                endpoint_provenance: "hook".to_string(),
            },
        )
    }

    /// Reserve the sole running incarnation together with its admitted facts.
    pub fn reserve_session_with_facts(
        &self,
        r: &RegisterSession,
        facts: &AdmittedRuntimeFacts,
    ) -> Result<u64> {
        if r.pubkey.trim().is_empty() {
            anyhow::bail!("session pubkey must not be empty");
        }
        validate_runtime_facts(r, facts)?;
        self.write_mem(|mem, ops| {
            let joined_event_seq = mem.latest_arrival_sequence();
            if let Some(prev) = mem.sessions.get(&r.pubkey) {
                if prev.runtime_state != RuntimeState::Stopped {
                    anyhow::bail!("pubkey {} already has an active runtime", r.pubkey);
                }
                if prev.recovery_state == RecoveryState::Revoked {
                    anyhow::bail!("pubkey {} recovery authority is revoked", r.pubkey);
                }
                if prev.work_root != r.work_root {
                    anyhow::bail!(
                        "pubkey {} belongs to immutable work root {:?}, not {:?}",
                        r.pubkey,
                        prev.work_root,
                        r.work_root
                    );
                }
            }

            let session = match mem.sessions.get_mut(&r.pubkey) {
                Some(prev) => {
                    let generation = prev
                        .runtime_generation
                        .checked_add(1)
                        .context("runtime generation exhausted")?;
                    let keep_launch = facts.endpoint_provenance != "launch"
                        && prev.endpoint_provenance == "launch";
                    prev.runtime_generation = generation;
                    prev.agent_slug = r.agent_slug.clone();
                    if !keep_launch {
                        prev.observed_harness = facts.observed_harness.clone();
                        prev.admitted_preset = facts.preset.clone();
                        prev.admitted_transport = facts.transport.clone();
                        prev.endpoint_provenance = facts.endpoint_provenance.clone();
                    }
                    if !facts.claimed_harness.is_empty() {
                        prev.claimed_harness = facts.claimed_harness.clone();
                    }
                    prev.child_pid = r.child_pid;
                    prev.runtime_state = RuntimeState::Running;
                    prev.presentation_state = PresentationState::Unavailable;
                    prev.work_state = WorkState::Idle;
                    prev.lifecycle_epoch = prev.lifecycle_epoch.saturating_add(1);
                    prev.attachment_epoch = 0;
                    prev.idle_since = 0;
                    prev.idle_deadline = 0;
                    prev.stopped_at = 0;
                    prev.stop_reason = None;
                    prev.sleep_armed = false;
                    prev.created_at = r.now;
                    prev.last_seen = r.now;
                    prev.turn_started_at = 0;
                    prev.state_changed_at = r.now;
                    prev.clone()
                }
                None => {
                    let s = Session {
                        pubkey: r.pubkey.clone(),
                        runtime_generation: 1,
                        agent_slug: r.agent_slug.clone(),
                        work_root: r.work_root.clone(),
                        readiness_parent: String::new(),
                        observed_harness: facts.observed_harness.clone(),
                        claimed_harness: facts.claimed_harness.clone(),
                        admitted_preset: facts.preset.clone(),
                        admitted_transport: facts.transport.clone(),
                        endpoint_provenance: facts.endpoint_provenance.clone(),
                        child_pid: r.child_pid,
                        runtime_state: RuntimeState::Running,
                        presentation_state: PresentationState::Unavailable,
                        work_state: WorkState::Idle,
                        recovery_state: RecoveryState::Pending,
                        lifecycle_epoch: 1,
                        attachment_epoch: 0,
                        idle_since: 0,
                        idle_deadline: 0,
                        stopped_at: 0,
                        stop_reason: None,
                        sleep_armed: false,
                        turn_count: 0,
                        busy_seconds: 0,
                        created_at: r.now,
                        last_seen: r.now,
                        turn_started_at: 0,
                        seen_cursor: 0,
                        title: String::new(),
                        state_changed_at: r.now,
                    };
                    mem.sessions.insert(r.pubkey.clone(), s.clone());
                    s
                }
            };
            let generation = session.runtime_generation;
            let lifecycle_epoch = session.lifecycle_epoch;
            mem.dirty_last_seen.remove(&r.pubkey);
            ops.push(PersistOp::UpsertSession(session));

            if !r.launch_channel_h.trim().is_empty() {
                let route_key = (r.pubkey.clone(), r.launch_channel_h.clone());
                if !mem.session_channels.contains_key(&route_key) {
                    let row = SessionChannelRow {
                        pubkey: r.pubkey.clone(),
                        channel_h: r.launch_channel_h.clone(),
                        joined_at: r.now,
                        joined_event_seq,
                    };
                    mem.insert_session_channel(row.clone());
                    ops.push(PersistOp::UpsertSessionChannel(row));
                }
                if let std::collections::hash_map::Entry::Vacant(e) =
                    mem.session_standing.entry(route_key)
                {
                    let standing = SessionStanding {
                        pubkey: r.pubkey.clone(),
                        channel_h: r.launch_channel_h.clone(),
                        state: StandingState::Absent,
                        standing_epoch: 1,
                        session_lifecycle_epoch: lifecycle_epoch,
                        updated_at: r.now,
                    };
                    e.insert(standing.clone());
                    ops.push(PersistOp::UpsertSessionStanding(standing));
                }
            }

            if let Some(handle) = mem.handle_by_pubkey.get(&r.pubkey).cloned() {
                if let Some(lease) = mem.handle_leases.get_mut(&handle) {
                    lease.live = true;
                    lease.last_active_at = r.now;
                    ops.push(PersistOp::UpsertHandleLease(lease.clone()));
                }
            }
            if mem.session_wakeups.remove(&r.pubkey).is_some() {
                ops.push(PersistOp::DeleteSessionWakeup(r.pubkey.clone()));
            }

            Ok(generation)
        })
    }

    /// Record a hook host claim without changing launch/process-observed facts.
    pub fn record_claimed_harness(&self, pubkey: &str, claimed_harness: &str) -> Result<()> {
        if claimed_harness.is_empty() {
            return Ok(());
        }
        self.write_mem(|mem, ops| {
            if let Some(session) = mem.sessions.get_mut(pubkey) {
                if session.claimed_harness != claimed_harness {
                    session.claimed_harness = claimed_harness.to_string();
                    ops.push(PersistOp::UpsertSession(session.clone()));
                }
            }
            Ok(())
        })
    }

    pub fn get_session(&self, pubkey: &str) -> Result<Option<Session>> {
        Ok(self.read_mem(|mem| mem.sessions.get(pubkey).cloned()))
    }

    pub(crate) fn session_exists(&self, pubkey: &str) -> Result<bool> {
        Ok(self.read_mem(|mem| mem.sessions.contains_key(pubkey)))
    }

    pub fn list_running_sessions(&self) -> Result<Vec<Session>> {
        Ok(self.read_mem(|mem| {
            let mut rows: Vec<Session> = mem
                .sessions
                .values()
                .filter(|s| s.runtime_state == RuntimeState::Running)
                .cloned()
                .collect();
            rows.sort_by_key(|a| std::cmp::Reverse(a.created_at));
            rows
        }))
    }

    pub fn list_stopping_sessions(&self) -> Result<Vec<Session>> {
        Ok(self.read_mem(|mem| {
            let mut rows: Vec<Session> = mem
                .sessions
                .values()
                .filter(|s| s.runtime_state == RuntimeState::Stopping)
                .cloned()
                .collect();
            rows.sort_by(|a, b| a.pubkey.cmp(&b.pubkey));
            rows
        }))
    }

    pub fn session_can_fresh_relaunch_exact(&self, pubkey: &str) -> Result<bool> {
        Ok(self.read_mem(|mem| {
            mem.sessions
                .get(pubkey)
                .is_some_and(Session::can_fresh_relaunch_exact)
        }))
    }

    /// Update `last_seen` (and live handle lease `last_active_at`) in RAM only.
    /// Dirty entries are flushed to SQLite in one batched transaction every 60s,
    /// on session stop, or on graceful shutdown.
    pub fn touch_session(&self, pubkey: &str, last_seen: u64) -> Result<()> {
        let mut guard = self
            .inner
            .state
            .write()
            .unwrap_or_else(|poison| poison.into_inner());
        let mut touched = false;
        if let Some(session) = guard.sessions.get_mut(pubkey) {
            session.last_seen = last_seen;
            touched = true;
        }
        if let Some(handle) = guard.handle_by_pubkey.get(pubkey).cloned() {
            if let Some(lease) = guard.handle_leases.get_mut(&handle) {
                if lease.live {
                    lease.last_active_at = last_seen;
                    touched = true;
                }
            }
        }
        if touched {
            guard.dirty_last_seen.insert(pubkey.to_string());
        }
        Ok(())
    }

    pub fn bind_runtime_process(
        &self,
        pubkey: &str,
        runtime_generation: u64,
        child_pid: Option<i32>,
    ) -> Result<bool> {
        let now = crate::util::now_secs();
        self.write_mem(|mem, ops| {
            let Some(session) = mem.sessions.get_mut(pubkey) else {
                return Ok(false);
            };
            if session.runtime_generation != runtime_generation
                || session.runtime_state != RuntimeState::Running
                || session.recovery_state == RecoveryState::Revoked
            {
                return Ok(false);
            }
            session.child_pid = child_pid;
            session.last_seen = now;
            let updated = session.clone();
            ops.push(PersistOp::UpsertSession(updated));
            Ok(true)
        })
    }

    pub fn mark_runtime_stopped_if_generation(
        &self,
        pubkey: &str,
        generation: u64,
        reason: StopReason,
        stopped_at: u64,
    ) -> Result<bool> {
        self.write_mem(|mem, ops| {
            let Some(session) = mem.sessions.get_mut(pubkey) else {
                return Ok(false);
            };
            if session.runtime_generation != generation
                || session.runtime_state != RuntimeState::Running
            {
                return Ok(false);
            }
            if session.work_state == WorkState::Working && session.turn_started_at > 0 {
                session.busy_seconds = session
                    .busy_seconds
                    .saturating_add(stopped_at.saturating_sub(session.turn_started_at));
            }
            session.runtime_state = RuntimeState::Stopped;
            session.presentation_state = PresentationState::Unavailable;
            session.work_state = WorkState::Idle;
            session.lifecycle_epoch = session.lifecycle_epoch.saturating_add(1);
            session.idle_since = 0;
            session.idle_deadline = 0;
            session.sleep_armed = false;
            session.stopped_at = stopped_at;
            session.stop_reason = Some(reason);
            session.turn_started_at = 0;
            session.state_changed_at = stopped_at;
            let final_last_seen = session.last_seen;
            let updated = session.clone();
            mem.dirty_last_seen.remove(pubkey);
            ops.push(PersistOp::UpsertSession(updated));

            if let Some(handle) = mem.handle_by_pubkey.get(pubkey).cloned() {
                if let Some(lease) = mem.handle_leases.get_mut(&handle) {
                    lease.live = false;
                    lease.last_active_at = lease.last_active_at.max(final_last_seen);
                    ops.push(PersistOp::UpsertHandleLease(lease.clone()));
                }
            }
            Ok(true)
        })
    }

    pub fn mark_runtime_stopped(
        &self,
        pubkey: &str,
        reason: StopReason,
        stopped_at: u64,
    ) -> Result<bool> {
        let generation =
            self.read_mem(|mem| mem.sessions.get(pubkey).map(|s| s.runtime_generation));
        match generation {
            Some(generation) => {
                self.mark_runtime_stopped_if_generation(pubkey, generation, reason, stopped_at)
            }
            None => Ok(false),
        }
    }

    /// Persist the caller-declared title used by local and relay status views.
    pub fn set_session_title(&self, pubkey: &str, title: &str) -> Result<()> {
        self.write_mem(|mem, ops| {
            if let Some(session) = mem.sessions.get_mut(pubkey) {
                session.title = title.to_string();
                ops.push(PersistOp::UpsertSession(session.clone()));
            }
            Ok(())
        })
    }

    /// Advance the awareness cursor only if the caller still owns the value it read.
    pub fn advance_cursor_if_current(
        &self,
        pubkey: &str,
        expected: u64,
        seen_cursor: u64,
    ) -> Result<bool> {
        self.write_mem(|mem, ops| {
            let Some(session) = mem.sessions.get_mut(pubkey) else {
                return Ok(false);
            };
            if session.seen_cursor != expected {
                return Ok(false);
            }
            session.seen_cursor = seen_cursor;
            ops.push(PersistOp::UpsertSession(session.clone()));
            Ok(true)
        })
    }

    /// Claim a notice code exactly once for one runtime generation.
    pub(crate) fn claim_session_notice(
        &self,
        pubkey: &str,
        runtime_generation: u64,
        code: &str,
        shown_at: u64,
    ) -> Result<bool> {
        if pubkey.is_empty() || runtime_generation == 0 || code.is_empty() {
            anyhow::bail!("session notice requires pubkey, generation, and code");
        }
        self.write_mem(|mem, ops| {
            let key = (pubkey.to_string(), runtime_generation, code.to_string());
            if mem.session_notices.contains_key(&key) {
                return Ok(false);
            }
            mem.session_notices.insert(key, shown_at);
            ops.push(PersistOp::InsertSessionNotice {
                pubkey: pubkey.to_string(),
                runtime_generation,
                code: code.to_string(),
                shown_at,
            });
            Ok(true)
        })
    }

    /// Local sessions that carry an agent slug, without loading full rows.
    pub(crate) fn list_named_session_pubkeys(&self) -> Result<Vec<String>> {
        Ok(self.read_mem(|mem| {
            mem.sessions
                .values()
                .filter(|s| !s.agent_slug.trim().is_empty())
                .map(|s| s.pubkey.clone())
                .collect()
        }))
    }

    /// Every durable local session, newest activity first.
    pub fn list_sessions(&self) -> Result<Vec<Session>> {
        Ok(self.read_mem(|mem| {
            let mut rows: Vec<Session> = mem.sessions.values().cloned().collect();
            rows.sort_by(|a, b| {
                let a_max = a.last_seen.max(a.stopped_at).max(a.created_at);
                let b_max = b.last_seen.max(b.stopped_at).max(b.created_at);
                b_max.cmp(&a_max).then_with(|| a.pubkey.cmp(&b.pubkey))
            });
            rows
        }))
    }

    /// Recent sessions that have a native resume locator.
    pub fn list_resumable_sessions(&self, limit: u32) -> Result<Vec<Session>> {
        Ok(self.read_mem(|mem| {
            let mut rows: Vec<Session> = mem
                .sessions
                .values()
                .filter(|s| {
                    mem.locators_by_pubkey.get(&s.pubkey).is_some_and(|keys| {
                        keys.iter()
                            .any(|(_, kind, _)| kind == LOCATOR_NATIVE_RESUME)
                    })
                })
                .cloned()
                .collect();
            rows.sort_by_key(|a| std::cmp::Reverse(a.created_at));
            rows.truncate(limit as usize);
            rows
        }))
    }

    pub fn set_session_readiness_parent(&self, pubkey: &str, readiness_parent: &str) -> Result<()> {
        self.write_mem(|mem, ops| {
            if let Some(session) = mem.sessions.get_mut(pubkey) {
                session.readiness_parent = readiness_parent.to_string();
                ops.push(PersistOp::UpsertSession(session.clone()));
            }
            Ok(())
        })
    }

    pub fn session_readiness_parent(&self, channel_h: &str) -> Result<Option<String>> {
        Ok(self.read_mem(|mem| {
            mem.session_channels
                .values()
                .filter(|route| route.channel_h == channel_h)
                .filter_map(|route| {
                    let session = mem.sessions.get(&route.pubkey)?;
                    if session.readiness_parent.is_empty() {
                        return None;
                    }
                    Some((
                        session.runtime_state == RuntimeState::Running,
                        route.joined_at,
                        session.created_at,
                        session.readiness_parent.as_str(),
                    ))
                })
                .max_by(|a, b| {
                    a.0.cmp(&b.0)
                        .then_with(|| a.1.cmp(&b.1))
                        .then_with(|| a.2.cmp(&b.2))
                })
                .map(|(_, _, _, parent)| parent.to_string())
        }))
    }
}
