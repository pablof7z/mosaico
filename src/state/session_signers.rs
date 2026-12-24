//! Pubkey-owned reconstruction material for ordinary session signers.

#[cfg(test)]
use super::persist::ops::PersistOp;
use super::*;
use std::collections::BTreeSet;

impl Store {
    #[cfg(test)]
    pub(crate) fn bind_session_signer(&self, pubkey: &str, signer_salt: &str) -> Result<()> {
        self.write_mem(|mem, ops| {
            if let Some(existing) = mem.session_signers.get(pubkey) {
                if existing != signer_salt {
                    anyhow::bail!("signer material changed for pubkey {pubkey:?}");
                }
                return Ok(());
            }
            mem.session_signers
                .insert(pubkey.to_string(), signer_salt.to_string());
            ops.push(PersistOp::InsertSessionSigner {
                pubkey: pubkey.to_string(),
                signer_salt: signer_salt.to_string(),
            });
            Ok(())
        })
    }

    pub(crate) fn session_signer_salt(&self, pubkey: &str) -> Result<Option<String>> {
        Ok(self.read_mem(|mem| mem.session_signers.get(pubkey).cloned()))
    }

    pub(crate) fn is_derived_session_pubkey(&self, pubkey: &str) -> Result<bool> {
        Ok(self.read_mem(|mem| mem.session_signers.contains_key(pubkey)))
    }

    pub(crate) fn list_local_session_pubkeys(&self) -> Result<Vec<String>> {
        Ok(self.read_mem(|mem| {
            let mut set = BTreeSet::new();
            for pk in mem.session_signers.keys() {
                set.insert(pk.clone());
            }
            for session in mem.sessions.values() {
                if session.recovery_state != RecoveryState::Revoked {
                    set.insert(session.pubkey.clone());
                }
            }
            set.into_iter().collect()
        }))
    }

    /// The subset of `candidates` this daemon has ever owned a session
    /// identity for, without loading every identity.
    pub(crate) fn owned_session_pubkeys_among(
        &self,
        candidates: &[String],
    ) -> Result<BTreeSet<String>> {
        Ok(self.read_mem(|mem| {
            let mut owned = BTreeSet::new();
            for candidate in candidates {
                if mem.session_signers.contains_key(candidate)
                    || mem.sessions.contains_key(candidate)
                {
                    owned.insert(candidate.clone());
                }
            }
            owned
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signer_material_is_immutable_and_owned_by_pubkey() {
        let store = Store::open_memory().unwrap();
        store.bind_session_signer("pk", "salt-a").unwrap();
        store.bind_session_signer("pk", "salt-a").unwrap();
        let error = store.bind_session_signer("pk", "salt-b").unwrap_err();
        assert!(error.to_string().contains("signer material changed"));
        assert_eq!(
            store.session_signer_salt("pk").unwrap().as_deref(),
            Some("salt-a")
        );
    }
}
