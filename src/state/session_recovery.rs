//! Two-phase destruction of exact-session recovery authority.

use super::persist::ops::PersistOp;
use super::*;

impl Store {
    /// Durably prohibit another runtime reservation for this exact generation.
    /// Runtime locators, signers, and routes remain intact so a failed process
    /// termination can be inspected and retried safely.
    pub fn revoke_session_recovery_if_generation(
        &self,
        pubkey: &str,
        runtime_generation: u64,
    ) -> Result<bool> {
        self.write_mem(|mem, ops| {
            let Some(session) = mem.sessions.get_mut(pubkey) else {
                return Ok(false);
            };
            if session.runtime_generation != runtime_generation {
                return Ok(false);
            }
            session.recovery_state = RecoveryState::Revoked;
            ops.push(PersistOp::UpsertSession(session.clone()));
            Ok(true)
        })
    }

    /// Finalize an already-revoked generation after its process termination is
    /// confirmed. This is deliberately idempotent with respect to the revoked
    /// state so a failed or interrupted first attempt can finish on retry.
    pub fn finalize_session_recovery_revocation(
        &self,
        pubkey: &str,
        runtime_generation: u64,
        now: u64,
    ) -> Result<bool> {
        self.write_mem(|mem, ops| {
            let Some(session) = mem.sessions.get_mut(pubkey) else {
                return Ok(false);
            };
            if session.runtime_generation != runtime_generation
                || session.recovery_state != RecoveryState::Revoked
            {
                return Ok(false);
            }
            if session.work_state == WorkState::Working && session.turn_started_at > 0 {
                session.busy_seconds = session
                    .busy_seconds
                    .saturating_add(now.saturating_sub(session.turn_started_at));
            }
            session.runtime_state = RuntimeState::Stopped;
            session.presentation_state = PresentationState::Unavailable;
            session.work_state = WorkState::Idle;
            session.lifecycle_epoch = session.lifecycle_epoch.saturating_add(1);
            session.idle_since = 0;
            session.idle_deadline = 0;
            session.sleep_armed = false;
            session.stopped_at = now;
            session.stop_reason = Some(StopReason::Revoked);
            session.turn_started_at = 0;
            session.state_changed_at = now;
            let lifecycle_epoch = session.lifecycle_epoch;
            let final_last_seen = session.last_seen;
            let updated_session = session.clone();
            mem.dirty_last_seen.remove(pubkey);
            ops.push(PersistOp::UpsertSession(updated_session));

            if let Some(handle) = mem.handle_by_pubkey.get(pubkey).cloned() {
                if let Some(lease) = mem.handle_leases.get_mut(&handle) {
                    lease.live = false;
                    lease.last_active_at = lease.last_active_at.max(now).max(final_last_seen);
                    ops.push(PersistOp::UpsertHandleLease(lease.clone()));
                }
            }

            let route_channels: Vec<String> = mem
                .channels_by_pubkey
                .get(pubkey)
                .map(|set| set.iter().cloned().collect())
                .unwrap_or_default();
            for channel_h in route_channels {
                let key = (pubkey.to_string(), channel_h.clone());
                if let std::collections::hash_map::Entry::Vacant(e) =
                    mem.session_standing.entry(key)
                {
                    let row = SessionStanding {
                        pubkey: pubkey.to_string(),
                        channel_h,
                        state: StandingState::Absent,
                        standing_epoch: 1,
                        session_lifecycle_epoch: lifecycle_epoch,
                        updated_at: now,
                    };
                    e.insert(row.clone());
                    ops.push(PersistOp::UpsertSessionStanding(row));
                }
            }
            for standing in mem.session_standing.values_mut() {
                if standing.pubkey == pubkey && standing.state == StandingState::Member {
                    standing.standing_epoch = standing.standing_epoch.saturating_add(1);
                    standing.session_lifecycle_epoch = lifecycle_epoch;
                    standing.updated_at = now;
                    ops.push(PersistOp::UpsertSessionStanding(standing.clone()));
                }
            }

            mem.remove_all_locators_for_pubkey(pubkey);
            ops.push(PersistOp::DeleteSessionLocatorsForPubkey(
                pubkey.to_string(),
            ));

            if mem.session_signers.remove(pubkey).is_some() {
                ops.push(PersistOp::DeleteSessionSigner(pubkey.to_string()));
            }

            mem.remove_all_session_channels_for_pubkey(pubkey);
            ops.push(PersistOp::DeleteSessionChannelsForPubkey(
                pubkey.to_string(),
            ));

            if mem.session_wakeups.remove(pubkey).is_some() {
                ops.push(PersistOp::DeleteSessionWakeup(pubkey.to_string()));
            }

            Ok(true)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn registration(at: u64) -> RegisterSession {
        RegisterSession {
            pubkey: "pk".into(),
            observed_harness: "codex".into(),
            agent_slug: "codex".into(),
            launch_channel_h: "root".into(),
            work_root: "root".into(),
            child_pid: None,
            now: at,
        }
    }

    fn reserve(store: &Store, at: u64) -> Result<u64> {
        store.reserve_session_with_facts(
            &registration(at),
            &AdmittedRuntimeFacts {
                observed_harness: "codex".into(),
                claimed_harness: String::new(),
                preset: String::new(),
                transport: "pty".into(),
                endpoint_provenance: "launch".into(),
            },
        )
    }

    #[test]
    fn revocation_fence_survives_exit_before_finalize_and_blocks_respawn() {
        let store = Store::open_memory().unwrap();
        let generation = reserve(&store, 1).unwrap();
        let lifecycle_epoch = store.get_session("pk").unwrap().unwrap().lifecycle_epoch;
        store
            .mark_session_standing_member_if_running("pk", "root", lifecycle_epoch, 1)
            .unwrap()
            .unwrap();
        store.bind_session_signer("pk", "salt").unwrap();
        store
            .put_session_locator("codex", LOCATOR_PTY, "pty-1", "pk", 2)
            .unwrap();

        assert!(store
            .revoke_session_recovery_if_generation("pk", generation)
            .unwrap());
        assert!(!store
            .bind_runtime_process("pk", generation, Some(42))
            .unwrap());
        assert!(store
            .mark_runtime_stopped_if_generation("pk", generation, StopReason::Crash, 3)
            .unwrap());
        assert!(reserve(&store, 4).is_err());
        assert!(store
            .runtime_locator_for_session("pk", generation, LOCATOR_PTY)
            .unwrap()
            .is_some());
        assert!(store.session_signer_salt("pk").unwrap().is_some());
        assert!(!store.list_session_routes("pk").unwrap().is_empty());

        assert!(store
            .finalize_session_recovery_revocation("pk", generation, 5)
            .unwrap());
        assert!(store.locators_for_pubkey("pk").unwrap().is_empty());
        assert!(store.list_session_routes("pk").unwrap().is_empty());
        assert!(store.session_signer_salt("pk").unwrap().is_none());
        let cleanup_due = store.list_cleanup_due_member_standing().unwrap();
        assert_eq!(cleanup_due.len(), 1);
        assert_eq!(cleanup_due[0].state, StandingState::Member);
    }

    #[test]
    fn stale_generation_cannot_revoke_a_new_current_runtime() {
        let store = Store::open_memory().unwrap();
        let first = reserve(&store, 1).unwrap();
        store
            .mark_runtime_stopped_if_generation("pk", first, StopReason::Crash, 2)
            .unwrap();
        let second = reserve(&store, 3).unwrap();

        assert!(!store
            .revoke_session_recovery_if_generation("pk", first)
            .unwrap());
        assert!(store
            .revoke_session_recovery_if_generation("pk", second)
            .unwrap());
        assert_eq!(
            store.get_session("pk").unwrap().unwrap().recovery_state,
            RecoveryState::Revoked
        );
    }

    #[test]
    fn finalize_requires_a_durable_revocation_fence() {
        let store = Store::open_memory().unwrap();
        let generation = reserve(&store, 1).unwrap();

        assert!(!store
            .finalize_session_recovery_revocation("pk", generation, 2)
            .unwrap());
        assert!(store.get_session("pk").unwrap().unwrap().is_running());
    }
}
