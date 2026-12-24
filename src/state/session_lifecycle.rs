//! Transactional reducer for persisted runtime lifecycle edges and deadlines.

use super::persist::ops::PersistOp;
use super::*;

pub const HEADLESS_IDLE_TIMEOUT_SECS: u64 = 10 * 60;

/// One persisted wake-up timer armed by voluntary `session_sleep`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionWakeup {
    pub pubkey: String,
    pub armed_generation: u64,
    pub wake_at: u64,
    pub message: String,
    pub created_at: u64,
}

impl Store {
    pub fn apply_session_presentation_edge(
        &self,
        pubkey: &str,
        generation: u64,
        attachment_epoch: u64,
        presentation: PresentationState,
        at: u64,
    ) -> Result<bool> {
        let idle_since = if presentation == PresentationState::Headless {
            at
        } else {
            0
        };
        let idle_deadline = idle_since.saturating_add(HEADLESS_IDLE_TIMEOUT_SECS);
        self.write_mem(|mem, ops| {
            let Some(session) = mem.sessions.get_mut(pubkey) else {
                return Ok(false);
            };
            let epoch_ok = session.attachment_epoch < attachment_epoch
                || (session.attachment_epoch == attachment_epoch
                    && session.presentation_state == PresentationState::Unavailable);
            if session.runtime_generation != generation
                || session.runtime_state != RuntimeState::Running
                || !epoch_ok
            {
                return Ok(false);
            }
            session.presentation_state = presentation;
            session.attachment_epoch = attachment_epoch;
            if presentation == PresentationState::Headless && session.work_state == WorkState::Idle
            {
                session.idle_since = idle_since;
                session.idle_deadline = idle_deadline;
            } else {
                session.idle_since = 0;
                session.idle_deadline = 0;
            }
            ops.push(PersistOp::UpsertSession(session.clone()));
            Ok(true)
        })
    }

    /// Persist loss of presentation observability without inventing an
    /// attachment edge. The expected epoch prevents a failed old probe from
    /// hiding a newer attach/detach transition.
    pub fn mark_session_presentation_unavailable(
        &self,
        pubkey: &str,
        generation: u64,
        attachment_epoch: u64,
        at: u64,
    ) -> Result<bool> {
        self.write_mem(|mem, ops| {
            let Some(session) = mem.sessions.get_mut(pubkey) else {
                return Ok(false);
            };
            if session.runtime_generation != generation
                || session.runtime_state != RuntimeState::Running
                || session.attachment_epoch != attachment_epoch
            {
                return Ok(false);
            }
            session.presentation_state = PresentationState::Unavailable;
            session.idle_since = 0;
            session.idle_deadline = 0;
            session.state_changed_at = at;
            ops.push(PersistOp::UpsertSession(session.clone()));
            Ok(true)
        })
    }

    pub fn apply_session_turn_started(
        &self,
        pubkey: &str,
        generation: u64,
        at: u64,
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
            let was_idle = session.work_state == WorkState::Idle;
            if was_idle {
                session.turn_started_at = at;
                session.turn_count = session.turn_count.saturating_add(1);
                session.state_changed_at = at;
                session.sleep_armed = false;
            }
            session.work_state = WorkState::Working;
            session.idle_since = 0;
            session.idle_deadline = 0;
            ops.push(PersistOp::UpsertSession(session.clone()));
            if was_idle && mem.session_wakeups.remove(pubkey).is_some() {
                ops.push(PersistOp::DeleteSessionWakeup(pubkey.to_string()));
            }
            Ok(true)
        })
    }

    pub fn apply_session_turn_ended(&self, pubkey: &str, generation: u64, at: u64) -> Result<bool> {
        self.write_mem(|mem, ops| {
            let Some(session) = mem.sessions.get_mut(pubkey) else {
                return Ok(false);
            };
            if session.runtime_generation != generation
                || session.runtime_state != RuntimeState::Running
                || session.work_state != WorkState::Working
            {
                return Ok(false);
            }
            if session.turn_started_at > 0 {
                session.busy_seconds = session
                    .busy_seconds
                    .saturating_add(at.saturating_sub(session.turn_started_at));
            }
            session.work_state = WorkState::Idle;
            session.turn_started_at = 0;
            session.state_changed_at = at;
            if session.presentation_state == PresentationState::Headless {
                session.idle_since = at;
                session.idle_deadline = at.saturating_add(HEADLESS_IDLE_TIMEOUT_SECS);
            } else {
                session.idle_since = 0;
                session.idle_deadline = 0;
            }
            ops.push(PersistOp::UpsertSession(session.clone()));

            if let Some(event_ids) = mem.inbox_by_target.get(pubkey).cloned() {
                for event_id in event_ids {
                    if let Some(entry) = mem.inbox.get_mut(&(event_id, pubkey.to_string())) {
                        if entry.state == "injected" {
                            entry.state = "echo_consumed".to_string();
                            ops.push(PersistOp::UpsertInbox(entry.clone()));
                        }
                    }
                }
            }
            Ok(true)
        })
    }

    pub fn cancel_session_idle_deadline_for_delivery(
        &self,
        pubkey: &str,
        generation: u64,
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
            session.idle_since = 0;
            session.idle_deadline = 0;
            ops.push(PersistOp::UpsertSession(session.clone()));
            Ok(true)
        })
    }

    pub fn list_due_idle_evictions(&self, now: u64) -> Result<Vec<Session>> {
        Ok(self.read_mem(|mem| {
            let mut rows: Vec<Session> = mem
                .sessions
                .values()
                .filter(|s| {
                    s.runtime_state == RuntimeState::Running
                        && s.presentation_state == PresentationState::Headless
                        && s.work_state == WorkState::Idle
                        && s.idle_deadline > 0
                        && s.idle_deadline <= now
                        && !mem.has_active_inbox_for(&s.pubkey)
                })
                .cloned()
                .collect();
            rows.sort_by(|a, b| {
                a.idle_deadline
                    .cmp(&b.idle_deadline)
                    .then_with(|| a.pubkey.cmp(&b.pubkey))
            });
            rows
        }))
    }

    pub fn reserve_due_idle_eviction(
        &self,
        pubkey: &str,
        generation: u64,
        lifecycle_epoch: u64,
        attachment_epoch: u64,
        now: u64,
    ) -> Result<Option<Session>> {
        self.write_mem(|mem, ops| {
            if mem.has_active_inbox_for(pubkey) {
                return Ok(None);
            }
            let Some(session) = mem.sessions.get_mut(pubkey) else {
                return Ok(None);
            };
            if session.runtime_generation != generation
                || session.lifecycle_epoch != lifecycle_epoch
                || session.attachment_epoch != attachment_epoch
                || session.runtime_state != RuntimeState::Running
                || session.presentation_state != PresentationState::Headless
                || session.work_state != WorkState::Idle
                || session.idle_deadline == 0
                || session.idle_deadline > now
            {
                return Ok(None);
            }
            session.runtime_state = RuntimeState::Stopping;
            session.lifecycle_epoch = session.lifecycle_epoch.saturating_add(1);
            session.idle_since = 0;
            session.idle_deadline = 0;
            session.stopped_at = now;
            session.stop_reason = Some(StopReason::IdleEvicted);
            session.state_changed_at = now;
            let updated = session.clone();
            ops.push(PersistOp::UpsertSession(updated.clone()));
            Ok(Some(updated))
        })
    }

    pub fn cancel_idle_eviction_on_presentation_change(
        &self,
        pubkey: &str,
        generation: u64,
        stopping_lifecycle_epoch: u64,
        attachment_epoch: u64,
        presentation: PresentationState,
        at: u64,
    ) -> Result<bool> {
        self.write_mem(|mem, ops| {
            let Some(session) = mem.sessions.get_mut(pubkey) else {
                return Ok(false);
            };
            let epoch_ok = session.attachment_epoch < attachment_epoch
                || (presentation == PresentationState::Unavailable
                    && session.attachment_epoch == attachment_epoch);
            if session.runtime_generation != generation
                || session.runtime_state != RuntimeState::Stopping
                || session.lifecycle_epoch != stopping_lifecycle_epoch
                || !epoch_ok
            {
                return Ok(false);
            }
            session.runtime_state = RuntimeState::Running;
            session.presentation_state = presentation;
            session.stop_reason = None;
            session.attachment_epoch = attachment_epoch;
            session.lifecycle_epoch = session.lifecycle_epoch.saturating_add(1);
            session.stopped_at = 0;
            session.state_changed_at = at;
            if presentation == PresentationState::Headless {
                session.idle_since = at;
                session.idle_deadline = at.saturating_add(HEADLESS_IDLE_TIMEOUT_SECS);
            } else {
                session.idle_since = 0;
                session.idle_deadline = 0;
            }
            ops.push(PersistOp::UpsertSession(session.clone()));
            Ok(true)
        })
    }

    pub fn finalize_runtime_stopped_if_epoch(
        &self,
        pubkey: &str,
        generation: u64,
        stopping_lifecycle_epoch: u64,
        reason: StopReason,
        stopped_at: u64,
    ) -> Result<Option<Session>> {
        self.write_mem(|mem, ops| {
            let Some(session) = mem.sessions.get_mut(pubkey) else {
                return Ok(None);
            };
            if session.runtime_generation != generation
                || session.runtime_state != RuntimeState::Stopping
                || session.lifecycle_epoch != stopping_lifecycle_epoch
            {
                return Ok(None);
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
            session.stopped_at = stopped_at;
            session.stop_reason = Some(reason);
            session.idle_since = 0;
            session.idle_deadline = 0;
            session.sleep_armed = false;
            session.turn_started_at = 0;
            session.state_changed_at = stopped_at;
            let final_last_seen = session.last_seen;
            let updated = session.clone();
            mem.dirty_last_seen.remove(pubkey);
            ops.push(PersistOp::UpsertSession(updated.clone()));

            if let Some(handle) = mem.handle_by_pubkey.get(pubkey).cloned() {
                if let Some(lease) = mem.handle_leases.get_mut(&handle) {
                    lease.live = false;
                    lease.last_active_at =
                        lease.last_active_at.max(stopped_at).max(final_last_seen);
                    ops.push(PersistOp::UpsertHandleLease(lease.clone()));
                }
            }
            Ok(Some(updated))
        })
    }

    /// Arm voluntary turn-end sleep for one running generation, optionally
    /// persisting a generation-fenced wake-up timer.
    pub fn arm_session_sleep(
        &self,
        pubkey: &str,
        generation: u64,
        wake_at: Option<u64>,
        wake_message: &str,
        now: u64,
    ) -> Result<bool> {
        if let Some(wake_at) = wake_at {
            anyhow::ensure!(
                generation > 0,
                "session wakeup armed_generation must be > 0"
            );
            anyhow::ensure!(wake_at > 0, "session wakeup wake_at must be > 0");
            anyhow::ensure!(now > 0, "session wakeup created_at must be > 0");
        }
        self.write_mem(|mem, ops| {
            let Some(session) = mem.sessions.get_mut(pubkey) else {
                return Ok(false);
            };
            if session.runtime_generation != generation
                || session.runtime_state != RuntimeState::Running
            {
                return Ok(false);
            }
            session.sleep_armed = true;
            ops.push(PersistOp::UpsertSession(session.clone()));
            match wake_at {
                Some(wake_at) => {
                    let wakeup = SessionWakeup {
                        pubkey: pubkey.to_string(),
                        armed_generation: generation,
                        wake_at,
                        message: wake_message.to_string(),
                        created_at: now,
                    };
                    mem.session_wakeups
                        .insert(pubkey.to_string(), wakeup.clone());
                    ops.push(PersistOp::UpsertSessionWakeup(wakeup));
                }
                None => {
                    if mem.session_wakeups.remove(pubkey).is_some() {
                        ops.push(PersistOp::DeleteSessionWakeup(pubkey.to_string()));
                    }
                }
            }
            Ok(true)
        })
    }

    /// Running sessions whose current turn has settled (`idle`) with voluntary
    /// sleep armed and no pending/in-flight inbox work.
    pub fn list_due_sleep_sessions(&self) -> Result<Vec<Session>> {
        Ok(self.read_mem(|mem| {
            let mut rows: Vec<Session> = mem
                .sessions
                .values()
                .filter(|s| {
                    s.runtime_state == RuntimeState::Running
                        && s.work_state == WorkState::Idle
                        && s.sleep_armed
                        && !mem.has_active_inbox_for(&s.pubkey)
                })
                .cloned()
                .collect();
            rows.sort_by(|a, b| {
                a.state_changed_at
                    .cmp(&b.state_changed_at)
                    .then_with(|| a.pubkey.cmp(&b.pubkey))
            });
            rows
        }))
    }

    /// Atomically transition a settled sleep-armed session to `stopping` so
    /// the termination coordinator can shut down its hosted process (headed or
    /// headless).
    pub fn reserve_sleep_stop(
        &self,
        pubkey: &str,
        generation: u64,
        lifecycle_epoch: u64,
        now: u64,
    ) -> Result<Option<Session>> {
        self.write_mem(|mem, ops| {
            if mem.has_active_inbox_for(pubkey) {
                return Ok(None);
            }
            let Some(session) = mem.sessions.get_mut(pubkey) else {
                return Ok(None);
            };
            if session.runtime_generation != generation
                || session.lifecycle_epoch != lifecycle_epoch
                || session.runtime_state != RuntimeState::Running
                || session.work_state != WorkState::Idle
                || !session.sleep_armed
            {
                return Ok(None);
            }
            session.runtime_state = RuntimeState::Stopping;
            session.lifecycle_epoch = session.lifecycle_epoch.saturating_add(1);
            session.sleep_armed = false;
            session.idle_since = 0;
            session.idle_deadline = 0;
            session.stopped_at = now;
            session.stop_reason = Some(StopReason::SelfSleep);
            session.state_changed_at = now;
            let updated = session.clone();
            ops.push(PersistOp::UpsertSession(updated.clone()));
            Ok(Some(updated))
        })
    }

    /// Stopped, non-revoked sessions whose generation-fenced wake-up timer is due.
    pub fn list_due_session_wakeups(&self, now: u64) -> Result<Vec<(SessionWakeup, Session)>> {
        Ok(self.read_mem(|mem| {
            let mut rows: Vec<(SessionWakeup, Session)> = mem
                .session_wakeups
                .values()
                .filter(|w| w.wake_at <= now)
                .filter_map(|w| {
                    let s = mem.sessions.get(&w.pubkey)?;
                    if s.runtime_state == RuntimeState::Stopped
                        && s.runtime_generation == w.armed_generation
                        && s.recovery_state != RecoveryState::Revoked
                    {
                        Some((w.clone(), s.clone()))
                    } else {
                        None
                    }
                })
                .collect();
            rows.sort_by(|a, b| {
                a.0.wake_at
                    .cmp(&b.0.wake_at)
                    .then_with(|| a.0.pubkey.cmp(&b.0.pubkey))
            });
            rows
        }))
    }

    /// Delete one wake-up row if it still belongs to the given armed generation.
    pub fn clear_session_wakeup(&self, pubkey: &str, armed_generation: u64) -> Result<bool> {
        self.write_mem(|mem, ops| {
            let matches = mem
                .session_wakeups
                .get(pubkey)
                .is_some_and(|w| w.armed_generation == armed_generation);
            if !matches {
                return Ok(false);
            }
            mem.session_wakeups.remove(pubkey);
            ops.push(PersistOp::DeleteSessionWakeup(pubkey.to_string()));
            Ok(true)
        })
    }
}

#[cfg(test)]
#[path = "session_lifecycle/busy_tests.rs"]
mod busy_tests;
#[cfg(test)]
#[path = "session_lifecycle/presentation_tests.rs"]
mod presentation_tests;
#[cfg(test)]
#[path = "session_lifecycle/tests.rs"]
mod tests;
