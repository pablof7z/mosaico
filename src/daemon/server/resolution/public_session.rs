//! Public local-session selection by authoritative pubkey or handle.

use crate::state::{Session, Store};
use anyhow::Result;

/// Resolve only user-facing identity forms. Runtime ids and locator aliases are
/// deliberately excluded; callers that own a typed runtime locator resolve it
/// through the lifecycle path that owns that locator.
pub(in crate::daemon::server) fn resolve(store: &Store, selector: &str) -> Result<Option<Session>> {
    let selector = selector.trim().trim_start_matches('@');
    let pubkey = match crate::idref::normalize_pubkey(selector) {
        Some(pubkey) => Some(pubkey),
        None => store.pubkey_for_handle(selector)?.or_else(|| {
            crate::identity::keystore_entries(&crate::config::mosaico_home())
                .into_iter()
                .find(|entry| entry.slug == selector && !entry.per_session_key)
                .and_then(|entry| entry.pubkey)
        }),
    };
    let Some(pubkey) = pubkey else {
        return Ok(None);
    };
    store.get_session(&pubkey)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::{save_local_agent, LocalAgentUpdate};
    use crate::state::{RegisterSession, LOCATOR_NATIVE_RESUME};
    use crate::test_env::EnvGuard;
    use nostr::key::Keys;

    #[test]
    fn resolves_npub_hex_and_handle_but_not_private_runtime_id() {
        let store = Store::open_memory().unwrap();
        let pubkey = Keys::generate().public_key().to_hex();
        store
            .reserve_hook_session_for_test(&RegisterSession {
                pubkey: pubkey.clone(),
                observed_harness: "codex".into(),
                agent_slug: "codex".into(),
                launch_channel_h: "root".into(),
                work_root: "root".into(),
                child_pid: None,
                now: 1,
            })
            .unwrap();
        store
            .put_session_locator("codex", LOCATOR_NATIVE_RESUME, "native-1", &pubkey, 1)
            .unwrap();
        let handle = store.allocate_handle(&pubkey, "codex", 1).unwrap().handle;
        let npub = crate::idref::npub(&pubkey).unwrap();
        let mentioned_handle = format!("@{handle}");

        for selector in [&pubkey, &npub, &handle, &mentioned_handle] {
            assert_eq!(resolve(&store, selector).unwrap().unwrap().pubkey, pubkey);
        }
        assert!(resolve(&store, "native-1").unwrap().is_none());
    }

    #[test]
    fn resolves_the_configured_handle_of_a_durable_session_without_a_lease() {
        let home = tempfile::tempdir().unwrap();
        let mut env = EnvGuard::set("HOME", home.path());
        let mosaico_home = home.path().join(".mosaico");
        env.set_var("MOSAICO_HOME", &mosaico_home);
        env.set_var("MOSAICO_ISOLATED_HOME_OK", "1");
        let (agent, _) = save_local_agent(
            &mosaico_home,
            "durable",
            LocalAgentUpdate {
                harness: "codex".into(),
                profile: None,
                preset: None,
                per_session_key: Some(false),
                require_native_profile: false,
                byline: None,
            },
            1,
        )
        .unwrap();
        let store = Store::open_memory().unwrap();
        let pubkey = agent.pubkey_hex().unwrap();
        store
            .reserve_hook_session_for_test(&RegisterSession {
                pubkey: pubkey.clone(),
                observed_harness: "codex".into(),
                agent_slug: "durable".into(),
                launch_channel_h: "root".into(),
                work_root: "root".into(),
                child_pid: None,
                now: 1,
            })
            .unwrap();

        assert!(store.pubkey_for_handle("durable").unwrap().is_none());
        assert_eq!(resolve(&store, "@durable").unwrap().unwrap().pubkey, pubkey);
    }
}
