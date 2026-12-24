//! Typed host-local runtime locators. Locators are never identities: every row
//! resolves directly to the session pubkey.

use super::persist::ops::PersistOp;
use super::*;

mod kinds;
pub(crate) use kinds::*;

impl Store {
    pub fn put_session_locator(
        &self,
        harness: &str,
        locator_kind: &str,
        locator_value: &str,
        pubkey: &str,
        created_at: u64,
    ) -> Result<()> {
        validate_locator_kind(locator_kind)?;
        self.write_mem(|mem, ops| {
            let (recovery, generation) = mem
                .sessions
                .get(pubkey)
                .map(|s| (s.recovery_state, s.runtime_generation))
                .context("session locator has no session")?;
            let adds_delivery_path = matches!(
                locator_kind,
                LOCATOR_PTY | LOCATOR_ACP | LOCATOR_APP_SERVER | LOCATOR_PI_RPC
            ) && !mem.locators_by_pubkey.get(pubkey).is_some_and(|keys| {
                keys.iter().any(|key| {
                    key.0 == harness
                        && key.1 == locator_kind
                        && mem
                            .session_locators
                            .get(key)
                            .is_some_and(|loc| loc.runtime_generation == generation)
                })
            });

            if locator_kind == LOCATOR_NATIVE_RESUME {
                if recovery == RecoveryState::Revoked {
                    anyhow::bail!("pubkey {pubkey} recovery authority is revoked");
                }
                let to_remove: Vec<(String, String, String)> = mem
                    .locators_by_pubkey
                    .get(pubkey)
                    .into_iter()
                    .flat_map(|keys| keys.iter())
                    .filter(|(_, kind, _)| kind == LOCATOR_NATIVE_RESUME)
                    .cloned()
                    .collect();
                for (h, k, v) in to_remove {
                    if mem.remove_locator(&h, &k, &v).is_some() {
                        ops.push(PersistOp::DeleteSessionLocator {
                            harness: h,
                            locator_kind: k,
                            locator_value: v,
                        });
                    }
                }
            } else {
                let to_remove: Vec<(String, String, String)> = mem
                    .locators_by_pubkey
                    .get(pubkey)
                    .into_iter()
                    .flat_map(|keys| keys.iter())
                    .filter(|(h, kind, _)| h == harness && kind == locator_kind)
                    .cloned()
                    .collect();
                for (h, k, v) in to_remove {
                    if mem.remove_locator(&h, &k, &v).is_some() {
                        ops.push(PersistOp::DeleteSessionLocator {
                            harness: h,
                            locator_kind: k,
                            locator_value: v,
                        });
                    }
                }
            }

            if adds_delivery_path {
                if let Some(session) = mem.sessions.get_mut(pubkey) {
                    if session.runtime_generation == generation
                        && session.runtime_state == RuntimeState::Running
                        && session.work_state == WorkState::Idle
                    {
                        session.state_changed_at = created_at;
                        ops.push(PersistOp::UpsertSession(session.clone()));
                    }
                }
            }

            let locator_generation = if locator_kind == LOCATOR_NATIVE_RESUME {
                0
            } else {
                generation
            };
            let locator = SessionLocator {
                harness: harness.to_string(),
                locator_kind: locator_kind.to_string(),
                locator_value: locator_value.to_string(),
                pubkey: pubkey.to_string(),
                runtime_generation: locator_generation,
                created_at,
            };
            mem.insert_locator(locator.clone());
            ops.push(PersistOp::UpsertSessionLocator(locator));

            if locator_kind == LOCATOR_NATIVE_RESUME {
                if let Some(session) = mem.sessions.get_mut(pubkey) {
                    session.recovery_state = RecoveryState::Ready;
                    ops.push(PersistOp::UpsertSession(session.clone()));
                }
            }
            Ok(())
        })
    }

    pub fn resolve_pubkey_by_locator(
        &self,
        harness: &str,
        locator_kind: &str,
        locator_value: &str,
    ) -> Result<Option<String>> {
        validate_locator_kind(locator_kind)?;
        Ok(self.read_mem(|mem| {
            mem.session_locators
                .get(&(
                    harness.to_string(),
                    locator_kind.to_string(),
                    locator_value.to_string(),
                ))
                .map(|loc| loc.pubkey.clone())
        }))
    }

    pub fn running_session_for_locator(
        &self,
        harness: Option<&str>,
        locator_kind: &str,
        locator_value: &str,
    ) -> Result<Option<Session>> {
        validate_locator_kind(locator_kind)?;
        Ok(self.read_mem(|mem| match harness {
            Some(harness) => mem
                .session_locators
                .get(&(
                    harness.to_string(),
                    locator_kind.to_string(),
                    locator_value.to_string(),
                ))
                .and_then(|loc| {
                    let s = mem.sessions.get(&loc.pubkey)?;
                    if s.runtime_state == RuntimeState::Running
                        && (loc.runtime_generation == 0
                            || loc.runtime_generation == s.runtime_generation)
                    {
                        Some(s.clone())
                    } else {
                        None
                    }
                }),
            None => mem
                .session_locators
                .values()
                .filter(|loc| {
                    loc.locator_kind == locator_kind && loc.locator_value == locator_value
                })
                .filter_map(|loc| {
                    let s = mem.sessions.get(&loc.pubkey)?;
                    if s.runtime_state == RuntimeState::Running
                        && (loc.runtime_generation == 0
                            || loc.runtime_generation == s.runtime_generation)
                    {
                        Some((loc.created_at, s))
                    } else {
                        None
                    }
                })
                .max_by_key(|(created_at, _)| *created_at)
                .map(|(_, s)| s.clone()),
        }))
    }

    pub fn session_for_runtime_locator(
        &self,
        locator_kind: &str,
        locator_value: &str,
    ) -> Result<Option<Session>> {
        validate_locator_kind(locator_kind)?;
        Ok(self.read_mem(|mem| {
            mem.session_locators
                .values()
                .filter(|loc| {
                    loc.locator_kind == locator_kind
                        && loc.locator_value == locator_value
                        && loc.runtime_generation > 0
                })
                .filter_map(|loc| {
                    let s = mem.sessions.get(&loc.pubkey)?;
                    (s.runtime_generation == loc.runtime_generation).then_some((loc.created_at, s))
                })
                .max_by_key(|(created_at, _)| *created_at)
                .map(|(_, s)| s.clone())
        }))
    }

    pub fn locators_for_value(
        &self,
        harness: Option<&str>,
        locator_kind: &str,
        locator_value: &str,
    ) -> Result<Vec<SessionLocator>> {
        validate_locator_kind(locator_kind)?;
        Ok(self.read_mem(|mem| {
            let mut rows: Vec<SessionLocator> = match harness {
                Some(harness) => mem
                    .session_locators
                    .get(&(
                        harness.to_string(),
                        locator_kind.to_string(),
                        locator_value.to_string(),
                    ))
                    .cloned()
                    .into_iter()
                    .collect(),
                None => mem
                    .session_locators
                    .values()
                    .filter(|loc| {
                        loc.locator_kind == locator_kind && loc.locator_value == locator_value
                    })
                    .cloned()
                    .collect(),
            };
            rows.sort_by_key(|a| std::cmp::Reverse(a.created_at));
            rows
        }))
    }

    pub fn list_locators_of_kind(&self, locator_kind: &str) -> Result<Vec<SessionLocator>> {
        validate_locator_kind(locator_kind)?;
        Ok(self.read_mem(|mem| {
            let mut rows: Vec<SessionLocator> = mem
                .session_locators
                .values()
                .filter(|loc| loc.locator_kind == locator_kind)
                .cloned()
                .collect();
            rows.sort_by_key(|a| std::cmp::Reverse(a.created_at));
            rows
        }))
    }

    pub fn locators_for_pubkey(&self, pubkey: &str) -> Result<Vec<SessionLocator>> {
        Ok(self.read_mem(|mem| {
            let mut rows: Vec<SessionLocator> = mem
                .locators_by_pubkey
                .get(pubkey)
                .into_iter()
                .flat_map(|keys| keys.iter())
                .filter_map(|key| mem.session_locators.get(key).cloned())
                .collect();
            rows.sort_by_key(|a| std::cmp::Reverse(a.created_at));
            rows
        }))
    }

    pub fn runtime_locator_for_session(
        &self,
        pubkey: &str,
        runtime_generation: u64,
        locator_kind: &str,
    ) -> Result<Option<SessionLocator>> {
        validate_locator_kind(locator_kind)?;
        Ok(self.read_mem(|mem| {
            let observed_harness = &mem.sessions.get(pubkey)?.observed_harness;
            mem.locators_by_pubkey.get(pubkey)?.iter().find_map(|key| {
                let loc = mem.session_locators.get(key)?;
                if loc.runtime_generation == runtime_generation
                    && loc.locator_kind == locator_kind
                    && loc.harness == *observed_harness
                {
                    Some(loc.clone())
                } else {
                    None
                }
            })
        }))
    }

    pub fn locator_for_session(
        &self,
        pubkey: &str,
        harness: &str,
        locator_kind: &str,
    ) -> Result<Option<SessionLocator>> {
        validate_locator_kind(locator_kind)?;
        Ok(self.read_mem(|mem| {
            mem.locators_by_pubkey
                .get(pubkey)?
                .iter()
                .filter_map(|key| {
                    let loc = mem.session_locators.get(key)?;
                    (loc.harness == harness && loc.locator_kind == locator_kind).then_some(loc)
                })
                .max_by_key(|loc| loc.created_at)
                .cloned()
        }))
    }

    pub fn native_resume_locator(
        &self,
        pubkey: &str,
        harness: &str,
    ) -> Result<Option<SessionLocator>> {
        Ok(self.read_mem(|mem| {
            mem.locators_by_pubkey.get(pubkey)?.iter().find_map(|key| {
                let loc = mem.session_locators.get(key)?;
                (loc.harness == harness && loc.locator_kind == LOCATOR_NATIVE_RESUME)
                    .then(|| loc.clone())
            })
        }))
    }

    pub fn clear_locator_kind(&self, pubkey: &str, locator_kind: &str) -> Result<()> {
        validate_locator_kind(locator_kind)?;
        self.write_mem(|mem, ops| {
            let to_remove: Vec<(String, String, String)> = mem
                .locators_by_pubkey
                .get(pubkey)
                .into_iter()
                .flat_map(|keys| keys.iter())
                .filter(|(_, kind, _)| kind == locator_kind)
                .cloned()
                .collect();
            for (h, k, v) in to_remove {
                if mem.remove_locator(&h, &k, &v).is_some() {
                    ops.push(PersistOp::DeleteSessionLocator {
                        harness: h,
                        locator_kind: k,
                        locator_value: v,
                    });
                }
            }
            if locator_kind == LOCATOR_NATIVE_RESUME {
                if let Some(session) = mem.sessions.get_mut(pubkey) {
                    if session.recovery_state == RecoveryState::Ready {
                        session.recovery_state = RecoveryState::Pending;
                        ops.push(PersistOp::UpsertSession(session.clone()));
                    }
                }
            }
            Ok(())
        })
    }

    pub fn clear_runtime_locator_if_generation(
        &self,
        pubkey: &str,
        locator_kind: &str,
        runtime_generation: u64,
    ) -> Result<bool> {
        validate_locator_kind(locator_kind)?;
        let now = crate::util::now_secs();
        self.write_mem(|mem, ops| {
            let Some(observed_harness) =
                mem.sessions.get(pubkey).map(|s| s.observed_harness.clone())
            else {
                return Ok(false);
            };
            let to_remove: Vec<(String, String, String)> = mem
                .locators_by_pubkey
                .get(pubkey)
                .into_iter()
                .flat_map(|keys| keys.iter())
                .filter(|key| {
                    mem.session_locators.get(key).is_some_and(|loc| {
                        loc.locator_kind == locator_kind
                            && loc.runtime_generation == runtime_generation
                            && loc.harness == observed_harness
                    })
                })
                .cloned()
                .collect();
            let removed = !to_remove.is_empty();
            for (h, k, v) in to_remove {
                if mem.remove_locator(&h, &k, &v).is_some() {
                    ops.push(PersistOp::DeleteSessionLocator {
                        harness: h,
                        locator_kind: k,
                        locator_value: v,
                    });
                }
            }
            if removed
                && matches!(
                    locator_kind,
                    LOCATOR_PTY | LOCATOR_ACP | LOCATOR_APP_SERVER | LOCATOR_PI_RPC
                )
            {
                if let Some(session) = mem.sessions.get_mut(pubkey) {
                    if session.runtime_generation == runtime_generation
                        && session.runtime_state == RuntimeState::Running
                        && session.work_state == WorkState::Idle
                    {
                        session.state_changed_at = now;
                        ops.push(PersistOp::UpsertSession(session.clone()));
                    }
                }
            }
            Ok(removed)
        })
    }

    pub fn clear_session_locator_kind(
        &self,
        pubkey: &str,
        harness: &str,
        locator_kind: &str,
    ) -> Result<()> {
        validate_locator_kind(locator_kind)?;
        self.write_mem(|mem, ops| {
            let to_remove: Vec<(String, String, String)> = mem
                .locators_by_pubkey
                .get(pubkey)
                .into_iter()
                .flat_map(|keys| keys.iter())
                .filter(|(h, kind, _)| h == harness && kind == locator_kind)
                .cloned()
                .collect();
            for (h, k, v) in to_remove {
                if mem.remove_locator(&h, &k, &v).is_some() {
                    ops.push(PersistOp::DeleteSessionLocator {
                        harness: h,
                        locator_kind: k,
                        locator_value: v,
                    });
                }
            }
            Ok(())
        })
    }
}

#[cfg(test)]
#[path = "locators/tests.rs"]
mod tests;
