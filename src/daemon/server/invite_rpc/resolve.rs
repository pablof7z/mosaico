//! Resolve `channel add --session` by permanent npub/hex identity or by the
//! exact current leased handle. Raw session ids are internal and never accepted.

use crate::daemon::server::DaemonState;
use anyhow::Result;
use std::sync::Arc;

pub(super) struct RemoteSession {
    pub(super) pubkey: String,
    pub(super) slug: String,
    pub(super) backend: String,
}

pub(super) fn remote_session(state: &Arc<DaemonState>, selector: &str) -> Result<RemoteSession> {
    let selector = selector.trim().trim_start_matches('@');
    let matches = remote_sessions(&state.view(), selector)?;
    one_remote_session(selector, matches)
}

fn remote_sessions(
    view: &crate::fabric::nip29::view::Nip29View,
    selector: &str,
) -> Result<Vec<RemoteSession>> {
    if let Some(pubkey) = crate::idref::normalize_pubkey(selector) {
        let Some(profile) = view.get_profile(&pubkey) else {
            return Ok(Vec::new());
        };
        if profile.kind.is_backend()
            || profile.agent_slug.is_empty()
            || profile.name == profile.agent_slug
            || profile.slug == profile.agent_slug
        {
            return Ok(Vec::new());
        }
        return Ok(vec![RemoteSession {
            pubkey,
            slug: profile.slug,
            backend: profile.host,
        }]);
    }

    let Some(pubkey) = view.resolve_profile_handle_pubkey(selector)? else {
        return Ok(Vec::new());
    };
    let Some(profile) = view.get_profile(&pubkey) else {
        return Ok(Vec::new());
    };
    if profile.name == profile.agent_slug || profile.slug == profile.agent_slug {
        return Ok(Vec::new());
    }
    Ok(vec![RemoteSession {
        pubkey,
        slug: profile.slug,
        backend: profile.host,
    }])
}

fn one_remote_session(selector: &str, matches: Vec<RemoteSession>) -> Result<RemoteSession> {
    match matches.as_slice() {
        [one] => Ok(RemoteSession {
            pubkey: one.pubkey.clone(),
            slug: one.slug.clone(),
            backend: one.backend.clone(),
        }),
        [] => anyhow::bail!("no session matching {selector:?}; use its npub or current handle"),
        _ => anyhow::bail!("session selector is ambiguous; use the full npub"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fabric::nip29::view::TestRelayDelivery;
    use crate::state::{Profile, Status};
    use nostr::key::Keys;
    use nostr::nips::nip19::ToBech32;

    fn profile(pubkey: &str, handle: &str) -> Profile {
        Profile {
            pubkey: pubkey.into(),
            name: handle.into(),
            slug: handle.into(),
            agent_slug: "codex".into(),
            host: "remote".into(),
            kind: crate::domain::ProfileKind::Agent,
            agents: Vec::new(),
            workspaces: Vec::new(),
            updated_at: 1,
        }
    }

    #[test]
    fn historical_remote_npub_resolves_without_status() {
        let view = crate::fabric::nip29::view::Nip29ViewStore::default();
        let pubkey = Keys::generate().public_key();
        view.install_test_relay_delivery(
            TestRelayDelivery::new().profiles([profile(&pubkey.to_hex(), "old-codex")]),
        );

        let matches = remote_sessions(&view.current(), &pubkey.to_bech32().unwrap()).unwrap();
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].pubkey, pubkey.to_hex());
        assert_eq!(matches[0].backend, "remote");
    }

    #[test]
    fn expired_remote_handle_remains_resolvable() {
        let view = crate::fabric::nip29::view::Nip29ViewStore::default();
        let pubkey = Keys::generate().public_key().to_hex();
        let status = Status {
            pubkey: pubkey.clone(),
            channel_h: "root".into(),
            slug: "old-codex".into(),
            title: String::new(),
            activity: String::new(),
            workspace: String::new(),
            branch: String::new(),
            state: crate::session_state::SessionState::Idle,
            state_since: 1,
            last_seen: 1,
            updated_at: 1,
            expiration: 1,
        };
        view.install_test_relay_delivery(
            TestRelayDelivery::new()
                .profiles([profile(&pubkey, "old-codex")])
                .statuses([status]),
        );

        let matches = remote_sessions(&view.current(), "old-codex").unwrap();
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].pubkey, pubkey);
    }

    #[test]
    fn backend_npub_is_not_a_resumable_session() {
        let view = crate::fabric::nip29::view::Nip29ViewStore::default();
        let pubkey = Keys::generate().public_key();
        let mut profile = profile(&pubkey.to_hex(), "remote");
        profile.agent_slug = "remote".into();
        profile.kind = crate::domain::ProfileKind::Backend;
        view.install_test_relay_delivery(TestRelayDelivery::new().profiles([profile]));

        assert!(
            remote_sessions(&view.current(), &pubkey.to_bech32().unwrap())
                .unwrap()
                .is_empty()
        );
    }
}
