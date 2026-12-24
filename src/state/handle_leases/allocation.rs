//! Atomic public-handle and derived-session signer allocation.

use super::memory::{HandleLeaseRow, MemoryState};
use super::persist::ops::PersistOp;
use super::*;

impl Store {
    #[cfg(test)]
    pub(crate) fn reserve_handle_for_pubkey(
        &self,
        pubkey: &str,
        agent_slug: &str,
        session_name: Option<&str>,
        now: u64,
    ) -> Result<HandleAllocation> {
        self.write_mem(|mem, ops| match session_name {
            Some(name) => allocate_custom_handle_in(mem, ops, pubkey, agent_slug, name, now),
            None => allocate_handle_in(mem, ops, pubkey, agent_slug, now),
        })
    }

    #[cfg(test)]
    pub(crate) fn allocate_handle(
        &self,
        pubkey: &str,
        agent_slug: &str,
        now: u64,
    ) -> Result<HandleAllocation> {
        self.reserve_handle_for_pubkey(pubkey, agent_slug, None, now)
    }

    #[cfg(test)]
    pub(crate) fn allocate_custom_handle(
        &self,
        pubkey: &str,
        agent_slug: &str,
        name: &str,
        now: u64,
    ) -> Result<HandleAllocation> {
        self.reserve_handle_for_pubkey(pubkey, agent_slug, Some(name), now)
    }

    pub(crate) fn reserve_derived_identity<T>(
        &self,
        agent_slug: &str,
        session_name: Option<&str>,
        session_name_hint: Option<&str>,
        now: u64,
        derive: impl FnOnce(&str) -> Result<(T, String)>,
    ) -> Result<(T, String, HandleAllocation)> {
        let signer_salt = crate::identity::new_session_signer_salt();
        let (value, pubkey) = derive(&signer_salt)?;
        // Durable commit-ack: a newly minted session signer salt must survive
        // an immediate crash before the key is used on the relay.
        let allocation = self.write_mem_sync(|mem, ops| {
            if let Some(existing_salt) = mem.session_signers.get(&pubkey) {
                if existing_salt != &signer_salt {
                    anyhow::bail!("signer material changed for pubkey {pubkey:?}");
                }
            }
            // Allocate/validate the handle BEFORE mutating `session_signers` so
            // a rejected custom handle never leaves an orphaned signer salt in RAM.
            let allocation = match session_name {
                Some(name) => allocate_custom_handle_in(mem, ops, &pubkey, agent_slug, name, now)?,
                None => allocate_handle_in_with_hint(
                    mem,
                    ops,
                    &pubkey,
                    agent_slug,
                    session_name_hint,
                    now,
                )?,
            };
            if !mem.session_signers.contains_key(&pubkey) {
                mem.session_signers
                    .insert(pubkey.clone(), signer_salt.clone());
                ops.insert(
                    0,
                    PersistOp::InsertSessionSigner {
                        pubkey: pubkey.clone(),
                        signer_salt: signer_salt.clone(),
                    },
                );
            }
            Ok(allocation)
        })?;
        Ok((value, pubkey, allocation))
    }
}

fn lease_is_live(mem: &MemoryState, lease: &HandleLeaseRow) -> bool {
    lease.live
        || mem
            .sessions
            .get(&lease.pubkey)
            .is_some_and(|s| s.runtime_state == RuntimeState::Running)
}

fn allocate_handle_in(
    mem: &mut MemoryState,
    ops: &mut Vec<PersistOp>,
    pubkey: &str,
    agent_slug: &str,
    now: u64,
) -> Result<HandleAllocation> {
    if let Some(handle) = mem.handle_by_pubkey.get(pubkey).cloned() {
        if let Some(lease) = mem.handle_leases.get_mut(&handle) {
            lease.live = true;
            lease.last_active_at = now;
            ops.push(PersistOp::UpsertHandleLease(lease.clone()));
        }
        return Ok(HandleAllocation {
            handle,
            reclaimed_pubkey: None,
        });
    }
    for codename in candidates(pubkey) {
        let handle = crate::idref::session_handle(agent_slug, &codename);
        let reclaimed_pubkey = match mem.handle_leases.get(&handle) {
            None => None,
            Some(lease) if lease_is_live(mem, lease) => continue,
            Some(lease) if now.saturating_sub(lease.last_active_at) < HANDLE_LEASE_GRACE_SECS => {
                continue;
            }
            Some(lease) => Some(lease.pubkey.clone()),
        };
        if reclaimed_pubkey.is_some() {
            mem.remove_handle_lease(&handle);
            ops.push(PersistOp::DeleteHandleLease(handle.clone()));
        }
        let row = HandleLeaseRow {
            handle: handle.clone(),
            pubkey: pubkey.to_string(),
            agent_slug: agent_slug.to_string(),
            leased_at: now,
            last_active_at: now,
            live: true,
        };
        mem.insert_handle_lease(row.clone());
        ops.push(PersistOp::UpsertHandleLease(row));
        return Ok(HandleAllocation {
            handle,
            reclaimed_pubkey,
        });
    }
    anyhow::bail!("session handle space exhausted for agent {agent_slug:?}")
}

fn allocate_custom_handle_in(
    mem: &mut MemoryState,
    ops: &mut Vec<PersistOp>,
    pubkey: &str,
    agent_slug: &str,
    name: &str,
    now: u64,
) -> Result<HandleAllocation> {
    let handle = custom_handle(agent_slug, name)?;
    if let Some(existing) = mem.handle_by_pubkey.get(pubkey).cloned() {
        if existing != handle {
            anyhow::bail!(
                "session {pubkey:?} already uses {existing:?}, not requested name {name:?}"
            );
        }
        if let Some(lease) = mem.handle_leases.get_mut(&existing) {
            lease.live = true;
            lease.last_active_at = now;
            ops.push(PersistOp::UpsertHandleLease(lease.clone()));
        }
        return Ok(HandleAllocation {
            handle: existing,
            reclaimed_pubkey: None,
        });
    }
    claim_free_custom_handle(mem, ops, pubkey, agent_slug, &handle, now, Reclaim::AnyDead)?
        .ok_or_else(|| anyhow::anyhow!("session name {name:?} is already in use as {handle:?}"))
}

/// Which non-live leases a named claim may take over.
#[derive(Clone, Copy)]
enum Reclaim {
    /// An explicit `session_name` takes over any lease that is not live.
    AnyDead,
    /// A soft hint, like auto-naming, leaves a non-live lease alone until
    /// `HANDLE_LEASE_GRACE_SECS` after its last activity.
    AfterGrace,
}

fn claim_free_custom_handle(
    mem: &mut MemoryState,
    ops: &mut Vec<PersistOp>,
    pubkey: &str,
    agent_slug: &str,
    handle: &str,
    now: u64,
    reclaim: Reclaim,
) -> Result<Option<HandleAllocation>> {
    let reclaimed_pubkey = match mem.handle_leases.get(handle) {
        None => None,
        Some(lease) if lease_is_live(mem, lease) => return Ok(None),
        Some(lease)
            if matches!(reclaim, Reclaim::AfterGrace)
                && now.saturating_sub(lease.last_active_at) < HANDLE_LEASE_GRACE_SECS =>
        {
            return Ok(None);
        }
        Some(lease) => {
            let owner = lease.pubkey.clone();
            mem.remove_handle_lease(handle);
            ops.push(PersistOp::DeleteHandleLease(handle.to_string()));
            tracing::debug!(pubkey = %owner, %handle, "reclaiming dead custom handle lease");
            Some(owner)
        }
    };
    let row = HandleLeaseRow {
        handle: handle.to_string(),
        pubkey: pubkey.to_string(),
        agent_slug: agent_slug.to_string(),
        leased_at: now,
        last_active_at: now,
        live: true,
    };
    mem.insert_handle_lease(row.clone());
    ops.push(PersistOp::UpsertHandleLease(row));
    Ok(Some(HandleAllocation {
        handle: handle.to_string(),
        reclaimed_pubkey,
    }))
}

fn allocate_handle_in_with_hint(
    mem: &mut MemoryState,
    ops: &mut Vec<PersistOp>,
    pubkey: &str,
    agent_slug: &str,
    hint: Option<&str>,
    now: u64,
) -> Result<HandleAllocation> {
    if !mem.handle_by_pubkey.contains_key(pubkey) {
        let hinted_handle = hint
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .and_then(|name| custom_handle(agent_slug, &crate::slug::slugify(name)).ok());
        if let Some(handle) = hinted_handle {
            if let Some(allocation) = claim_free_custom_handle(
                mem,
                ops,
                pubkey,
                agent_slug,
                &handle,
                now,
                Reclaim::AfterGrace,
            )? {
                return Ok(allocation);
            }
        }
    }
    allocate_handle_in(mem, ops, pubkey, agent_slug, now)
}

#[cfg(test)]
#[path = "allocation/tests.rs"]
mod tests;
