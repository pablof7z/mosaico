use super::persist::ops::PersistOp;
use super::*;

impl Store {
    /// Bind or rotate the one harness-native resume locator for a pubkey.
    pub fn set_native_resume_locator(
        &self,
        pubkey: &str,
        harness: &str,
        native_resume: &str,
        now: u64,
    ) -> Result<()> {
        if !self.session_exists(pubkey)? {
            anyhow::bail!("cannot bind native resume locator for unknown pubkey {pubkey}");
        }
        self.put_session_locator(harness, LOCATOR_NATIVE_RESUME, native_resume, pubkey, now)
    }

    /// Claim an unowned native locator without ever stealing an existing
    /// mapping. Returns the authoritative owner, which is `pubkey` when this
    /// call won the claim.
    pub fn claim_native_resume_locator(
        &self,
        pubkey: &str,
        harness: &str,
        native_resume: &str,
        now: u64,
    ) -> Result<String> {
        self.write_mem(|mem, ops| {
            let session = mem.sessions.get(pubkey).with_context(|| {
                format!("cannot claim native locator for unknown pubkey {pubkey}")
            })?;
            if session.recovery_state == RecoveryState::Revoked {
                anyhow::bail!("pubkey {pubkey} recovery authority is revoked");
            }
            let key = (
                harness.to_string(),
                LOCATOR_NATIVE_RESUME.to_string(),
                native_resume.to_string(),
            );
            if let Some(existing) = mem.session_locators.get(&key) {
                return Ok(existing.pubkey.clone());
            }
            let already_owns_native = mem.locators_by_pubkey.get(pubkey).is_some_and(|keys| {
                keys.iter()
                    .any(|(_, kind, _)| kind == LOCATOR_NATIVE_RESUME)
            });
            anyhow::ensure!(
                !already_owns_native,
                "pubkey {pubkey} already owns a native resume locator"
            );
            let locator = SessionLocator {
                harness: harness.to_string(),
                locator_kind: LOCATOR_NATIVE_RESUME.to_string(),
                locator_value: native_resume.to_string(),
                pubkey: pubkey.to_string(),
                runtime_generation: 0,
                created_at: now,
            };
            mem.insert_locator(locator.clone());
            ops.push(PersistOp::UpsertSessionLocator(locator));

            if let Some(session) = mem.sessions.get_mut(pubkey) {
                session.recovery_state = RecoveryState::Ready;
                ops.push(PersistOp::UpsertSession(session.clone()));
            }
            Ok(pubkey.to_string())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn register(store: &Store, pubkey: &str) {
        store
            .reserve_hook_session_for_test(&RegisterSession {
                pubkey: pubkey.into(),
                observed_harness: "codex".into(),
                agent_slug: "codex".into(),
                launch_channel_h: "mosaico".into(),
                work_root: "mosaico".into(),
                child_pid: None,
                now: 1,
            })
            .unwrap();
    }

    #[test]
    fn native_locator_claim_never_steals_the_winner() {
        let store = Store::open_memory().unwrap();
        register(&store, "pk-one");
        register(&store, "pk-two");

        assert_eq!(
            store
                .claim_native_resume_locator("pk-one", "codex", "native-1", 2)
                .unwrap(),
            "pk-one"
        );
        assert_eq!(
            store
                .claim_native_resume_locator("pk-two", "codex", "native-1", 3)
                .unwrap(),
            "pk-one"
        );
    }
}
