use super::persist::ops::PersistOp;
use super::*;
use std::hash::{Hash, Hasher};

mod allocation;

pub(crate) const HANDLE_LEASE_GRACE_SECS: u64 = 7 * 24 * 60 * 60;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HandleAllocation {
    pub(crate) handle: String,
    pub(crate) reclaimed_pubkey: Option<String>,
}

impl Store {
    pub(crate) fn ensure_custom_handle_available(
        &self,
        agent_slug: &str,
        name: &str,
    ) -> Result<()> {
        let handle = custom_handle(agent_slug, name)?;
        let occupied = self.read_mem(|mem| {
            mem.handle_leases.get(&handle).is_some_and(|lease| {
                lease.live
                    || mem
                        .sessions
                        .get(&lease.pubkey)
                        .is_some_and(|s| s.runtime_state == RuntimeState::Running)
            })
        });
        if occupied {
            anyhow::bail!("session name {name:?} is already in use as {handle:?}");
        }
        Ok(())
    }

    pub(crate) fn handle_for_pubkey(&self, pubkey: &str) -> Result<Option<String>> {
        Ok(self.read_mem(|mem| mem.handle_by_pubkey.get(pubkey).cloned()))
    }

    pub(crate) fn pubkey_for_handle(&self, handle: &str) -> Result<Option<String>> {
        let key = handle.trim().trim_start_matches('@');
        Ok(self.read_mem(|mem| mem.handle_leases.get(key).map(|l| l.pubkey.clone())))
    }

    #[allow(dead_code)]
    pub(crate) fn touch_handle_for_pubkey(&self, pubkey: &str, at: u64) -> Result<()> {
        self.write_mem(|mem, ops| {
            if let Some(handle) = mem.handle_by_pubkey.get(pubkey).cloned() {
                if let Some(lease) = mem.handle_leases.get_mut(&handle) {
                    if lease.live {
                        lease.last_active_at = at;
                        ops.push(PersistOp::UpsertHandleLease(lease.clone()));
                    }
                }
            }
            Ok(())
        })
    }

    pub fn session_identity(
        &self,
        pubkey: &str,
    ) -> Result<Option<crate::identity::SessionIdentity>> {
        self.read_mem(|mem| {
            let Some(session) = mem.sessions.get(pubkey) else {
                return Ok(None);
            };
            let derived = mem.session_signers.contains_key(pubkey);
            let handle = mem.handle_by_pubkey.get(pubkey).cloned();
            identity(pubkey, session.agent_slug.clone(), derived, handle)
                .map(Some)
                .ok_or_else(|| anyhow::anyhow!("derived session {pubkey} has no handle lease"))
        })
    }
}

/// A durable agent's handle is its slug; a derived session's is its lease.
fn identity(
    pubkey: &str,
    agent_slug: String,
    derived: bool,
    handle: Option<String>,
) -> Option<crate::identity::SessionIdentity> {
    let handle = if derived { handle? } else { agent_slug.clone() };
    Some(crate::identity::SessionIdentity::new(
        pubkey.to_string(),
        agent_slug,
        handle,
        !derived,
    ))
}

pub(super) fn custom_handle(agent_slug: &str, name: &str) -> Result<String> {
    let name = name.trim();
    if name.is_empty() {
        anyhow::bail!("session name must not be empty");
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
    {
        anyhow::bail!(
            "session name {name:?} must use only ASCII letters, digits, hyphens, or underscores"
        );
    }
    Ok(crate::idref::session_handle(agent_slug, name))
}

pub(super) fn candidates(seed: &str) -> impl Iterator<Item = String> {
    let words = crate::util::CODE_WORDS_A
        .iter()
        .chain(crate::util::CODE_WORDS_B.iter())
        .copied()
        .collect::<Vec<_>>();
    let seed = seed_hash(seed);
    let tier1 = rotated(words.len(), seed).map({
        let words = words.clone();
        move |i| words[i].to_string()
    });
    let tier2_len = words.len() * 1000;
    let tier2 = rotated(tier2_len, seed.rotate_left(17)).map({
        let words = words.clone();
        move |i| format!("{}-{:03}", words[i / 1000], i % 1000)
    });
    let tier3_len = crate::util::CODE_WORDS_A.len() * crate::util::CODE_WORDS_B.len() * 1000;
    let tier3 = rotated(tier3_len, seed.rotate_left(33)).map(|i| {
        let number = i % 1000;
        let pair = i / 1000;
        format!(
            "{}-{}-{number:03}",
            crate::util::CODE_WORDS_A[pair / crate::util::CODE_WORDS_B.len()],
            crate::util::CODE_WORDS_B[pair % crate::util::CODE_WORDS_B.len()]
        )
    });
    tier1.chain(tier2).chain(tier3)
}

fn rotated(len: usize, seed: u64) -> impl Iterator<Item = usize> {
    let start = seed as usize % len;
    (0..len).map(move |offset| (start + offset) % len)
}

fn seed_hash(seed: &str) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    seed.hash(&mut hasher);
    hasher.finish()
}

#[cfg(test)]
#[path = "handle_leases/tests.rs"]
mod tests;
