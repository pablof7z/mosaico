use super::*;
use crate::state::{Session, Store};

mod public_session;
pub(super) use public_session::resolve as resolve_public_session;

/// Everything a caller knows about "which session am I" — one envelope, resolved
/// by ONE function, so every in-session command identifies its session the same
/// way every time.
///
/// Public identity is the session pubkey. Hosted sessions expose a typed PTY
/// locator from process birth, recorded at session-start. Native harness shells
/// outside a Mosaico-hosted launch use the
/// watched harness process (`watch_pid`) as their exact anchor.
/// `harness_session` covers harness-native resume locators reported by hooks.
#[derive(Default, Clone, Copy)]
pub(in crate::daemon::server) struct CallerAnchor<'a> {
    /// `--session` operator override: npub, hex pubkey, or current handle.
    pub explicit: Option<&'a str>,
    /// Ambient `MOSAICO_PUBKEY` inherited from process launch environment.
    /// Resolved first when present in local state, but falls through to live
    /// runtime locators (`pty_session` / `harness_session` / `watch_pid`) if
    /// local state was recreated and the live session re-registered.
    pub env_pubkey: Option<&'a str>,
    /// The hosted PTY session the caller runs in, resolved via its alias.
    pub pty_session: Option<&'a str>,
    /// Harness-native session id reported by a hook, resolved via its
    /// `harness_session` alias. Never the identity — only a locator.
    pub harness_session: Option<&'a str>,
    /// Watched harness process recorded by session-start. This is the exact
    /// native-harness-shell anchor when there is no hosted PTY session.
    pub watch_pid: Option<i32>,
    /// The harness that owns `harness_session` (e.g. `claude-code`). The alias
    /// table is keyed by `(harness, kind, external_id)`, so this full-keys the
    /// harness-session lookup — a harness-native id is only unique WITHIN its
    /// harness. (`pty_session` needs no harness.)
    pub harness: Option<&'a str>,
}

impl<'a> CallerAnchor<'a> {
    /// Build the anchor from raw RPC params — the SINGLE place wire field names
    /// map to anchor fields, so every handler resolves identically (SSOT).
    /// Borrows from `p`, so `p` must outlive the anchor. NOTE: the caller's
    /// agent slug is the `agent` key; `invite`
    /// carries two agents and builds its anchor by hand.
    pub(in crate::daemon::server) fn from_params(p: &'a serde_json::Value) -> Self {
        let s = |k: &str| p.get(k).and_then(|v| v.as_str()).filter(|x| !x.is_empty());
        let pid = |k: &str| {
            p.get(k).and_then(|v| {
                v.as_i64()
                    .and_then(|n| i32::try_from(n).ok())
                    .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
            })
        };
        CallerAnchor {
            explicit: s("session").or_else(|| s("pubkey")),
            env_pubkey: s("env_pubkey"),
            pty_session: s("pty_session"),
            harness_session: s("harness_session"),
            watch_pid: pid("watch_pid"),
            harness: s("harness"),
        }
    }
}

/// The root channel a routing scope belongs under: a top-level channel is its
/// own work root; sub-channels walk to the top-level channel root.
pub(in crate::daemon::server) fn work_root_for(
    s: &Store,
    view: &crate::fabric::nip29::view::Nip29View,
    scope: &str,
) -> Result<String> {
    crate::workspace::WorkspacePathResolver::new(s, view).root_for_channel(scope)
}

/// Resolve the caller's session through the single priority order:
///   1. explicit `--session` (operator/host override; may name a stopped session; fails closed)
///   2. ambient `MOSAICO_PUBKEY` (`env_pubkey`; falls through to live locators if missing from local state)
///   3. PTY session alias  (live only)
///   4. harness-session alias  (live only)
///   5. watch pid alias  (live only)
///
/// Typed runtime locators never become public selectors and never cross generations.
pub(in crate::daemon::server) fn resolve_session(
    state: &Arc<DaemonState>,
    anchor: &CallerAnchor,
) -> Result<Session> {
    // 1. Explicit `--session`: public operator identity only (fail closed).
    if let Some(selector) = anchor.explicit.filter(|s| !s.is_empty()) {
        return state
            .with_store(|s| resolve_public_session(s, selector))?
            .with_context(|| {
                format!("unknown public session {selector:?}; use an npub, hex pubkey, or handle")
            });
    }
    // 2. Ambient `MOSAICO_PUBKEY`: use it when persisted; if local state was
    // recreated while this process stayed alive, fall through to live runtime
    // locators so the re-registered session resolves transparently.
    if let Some(env_pubkey) = anchor.env_pubkey.filter(|s| !s.is_empty()) {
        if let Some(rec) = state.with_store(|s| resolve_public_session(s, env_pubkey))? {
            return Ok(rec);
        }
        let has_live_locator = anchor.pty_session.is_some_and(|s| !s.is_empty())
            || (anchor.harness_session.is_some_and(|s| !s.is_empty())
                && anchor.harness.is_some_and(|s| !s.is_empty()))
            || (anchor.watch_pid.is_some() && anchor.harness.is_some_and(|s| !s.is_empty()));
        if !has_live_locator {
            anyhow::bail!(
                "unknown public session {env_pubkey:?}; use an npub, hex pubkey, or handle"
            );
        }
    }
    // 2. Hosted PTY endpoint (fail closed: never fall through to weaker locators).
    if let Some(pty_session) = anchor.pty_session.filter(|s| !s.is_empty()) {
        return state
            .with_store(|s| {
                s.running_session_for_locator(None, crate::state::LOCATOR_PTY, pty_session)
            })?
            .with_context(|| {
                format!("no running mosaico session for hosted endpoint {pty_session:?}")
            });
    }
    // 3. Harness-native resume locator reported by a hook or thread env var
    // (live only, fail closed: never fall through to watch_pid).
    if let (Some(hs), Some(harness)) = (
        anchor.harness_session.filter(|s| !s.is_empty()),
        anchor.harness.filter(|harness| !harness.is_empty()),
    ) {
        let harness = crate::session::Harness::from_str(harness).as_str();
        return state
            .with_store(|s| {
                s.running_session_for_locator(
                    Some(harness),
                    crate::state::LOCATOR_NATIVE_RESUME,
                    hs,
                )
            })?
            .with_context(|| {
                format!("no running {harness} mosaico session for harness session {hs:?}")
            });
    }
    // 4. Watched harness process — exact for native harness shells that were
    // not launched through mosaico and therefore lack a PTY anchor.
    if let (Some(pid), Some(harness)) = (anchor.watch_pid, anchor.harness) {
        let harness = crate::session::Harness::from_str(harness).as_str();
        let pid = pid.to_string();
        if let Some(rec) = state.with_store(|s| {
            s.running_session_for_locator(Some(harness), crate::state::LOCATOR_PID, &pid)
        })? {
            return Ok(rec);
        }
    }
    anyhow::bail!(
        "must run inside a registered mosaico session or pass an npub, hex pubkey, or handle"
    )
}

#[cfg(test)]
mod tests {
    use super::{resolve_session, work_root_for, CallerAnchor, DaemonState};
    use crate::state::{RegisterSession, StopReason, Store, LOCATOR_NATIVE_RESUME, LOCATOR_PID};

    #[test]
    fn work_root_for_walks_to_top_level_root() {
        let store = Store::open_memory().unwrap();
        let view = crate::fabric::nip29::view::Nip29ViewStore::default();
        view.install_test_group_delivery(crate::fabric::nip29::view::TestGroupDelivery::new([
            crate::fabric::nip29::view::TestGroup::new("root").metadata("root", "", "", 1),
            crate::fabric::nip29::view::TestGroup::new("task").metadata("Task", "", "root", 1),
            crate::fabric::nip29::view::TestGroup::new("deep").metadata("Deep", "", "task", 1),
        ]));
        let snap = view.current();

        assert_eq!(work_root_for(&store, &snap, "deep").unwrap(), "root");
        assert_eq!(work_root_for(&store, &snap, "root").unwrap(), "root");
        assert!(work_root_for(&store, &snap, "unknown").is_err());
    }

    #[tokio::test]
    async fn harness_session_does_not_fall_through_to_watch_pid_when_stopped() {
        let state = DaemonState::new_for_test().await;
        state
            .with_store(|store| -> anyhow::Result<()> {
                store.reserve_hook_session_for_test(&RegisterSession {
                    pubkey: "pk-a".into(),
                    observed_harness: "codex".into(),
                    agent_slug: "codex".into(),
                    launch_channel_h: "mosaico".into(),
                    work_root: "mosaico".into(),
                    child_pid: Some(68975),
                    now: 1,
                })?;
                store.put_session_locator("codex", LOCATOR_NATIVE_RESUME, "thread-a", "pk-a", 1)?;
                store.mark_runtime_stopped("pk-a", StopReason::Superseded, 2)?;

                store.reserve_hook_session_for_test(&RegisterSession {
                    pubkey: "pk-b".into(),
                    observed_harness: "codex".into(),
                    agent_slug: "codex".into(),
                    launch_channel_h: "mosaico".into(),
                    work_root: "mosaico".into(),
                    child_pid: Some(68975),
                    now: 2,
                })?;
                store.put_session_locator("codex", LOCATOR_PID, "68975", "pk-b", 2)?;
                Ok(())
            })
            .unwrap();

        let anchor = CallerAnchor {
            harness: Some("codex"),
            harness_session: Some("thread-a"),
            watch_pid: Some(68975),
            ..Default::default()
        };
        let err = resolve_session(&state, &anchor)
            .expect_err("stopped harness_session must not fall through to sibling watch_pid");
        assert!(err.to_string().contains("thread-a"));
    }

    #[tokio::test]
    async fn pty_session_does_not_fall_through_to_watch_pid() {
        let state = DaemonState::new_for_test().await;
        state
            .with_store(|store| -> anyhow::Result<()> {
                store.reserve_hook_session_for_test(&RegisterSession {
                    pubkey: "pk-b".into(),
                    observed_harness: "codex".into(),
                    agent_slug: "codex".into(),
                    launch_channel_h: "mosaico".into(),
                    work_root: "mosaico".into(),
                    child_pid: Some(68975),
                    now: 1,
                })?;
                store.put_session_locator("codex", LOCATOR_PID, "68975", "pk-b", 1)?;
                Ok(())
            })
            .unwrap();

        let anchor = CallerAnchor {
            pty_session: Some("missing-pty"),
            harness: Some("codex"),
            watch_pid: Some(68975),
            ..Default::default()
        };
        let err = resolve_session(&state, &anchor)
            .expect_err("missing pty_session must not fall through to watch_pid");
        assert!(err.to_string().contains("missing-pty"));
    }

    #[tokio::test]
    async fn stale_env_pubkey_falls_through_to_live_pty_session() {
        let state = DaemonState::new_for_test().await;
        state
            .with_store(|store| -> anyhow::Result<()> {
                store.reserve_hook_session_for_test(&RegisterSession {
                    pubkey: "pk-reregistered".into(),
                    observed_harness: "agy".into(),
                    agent_slug: "agy".into(),
                    launch_channel_h: "household".into(),
                    work_root: "household".into(),
                    child_pid: None,
                    now: 1,
                })?;
                store.put_session_locator(
                    "agy",
                    crate::state::LOCATOR_PTY,
                    "pty-live",
                    "pk-reregistered",
                    1,
                )?;
                Ok(())
            })
            .unwrap();

        let anchor = CallerAnchor {
            env_pubkey: Some("143747e659bb9908fbca2c2e0efcd13ddc53061f10cb9b14ccb7ee7750ad9b70"),
            pty_session: Some("pty-live"),
            ..Default::default()
        };
        let resolved = resolve_session(&state, &anchor).unwrap();
        assert_eq!(resolved.pubkey, "pk-reregistered");
    }

    #[tokio::test]
    async fn explicit_session_selector_still_fails_closed_with_live_pty_session() {
        let state = DaemonState::new_for_test().await;
        state
            .with_store(|store| -> anyhow::Result<()> {
                store.reserve_hook_session_for_test(&RegisterSession {
                    pubkey: "pk-reregistered".into(),
                    observed_harness: "agy".into(),
                    agent_slug: "agy".into(),
                    launch_channel_h: "household".into(),
                    work_root: "household".into(),
                    child_pid: None,
                    now: 1,
                })?;
                store.put_session_locator(
                    "agy",
                    crate::state::LOCATOR_PTY,
                    "pty-live",
                    "pk-reregistered",
                    1,
                )?;
                Ok(())
            })
            .unwrap();

        let anchor = CallerAnchor {
            explicit: Some("143747e659bb9908fbca2c2e0efcd13ddc53061f10cb9b14ccb7ee7750ad9b70"),
            pty_session: Some("pty-live"),
            ..Default::default()
        };
        let err = resolve_session(&state, &anchor)
            .expect_err("explicit --session selector must fail closed");
        assert!(err.to_string().contains("unknown public session"));
    }

    #[tokio::test]
    async fn stale_env_pubkey_without_live_locators_errors() {
        let state = DaemonState::new_for_test().await;
        let anchor = CallerAnchor {
            env_pubkey: Some("143747e659bb9908fbca2c2e0efcd13ddc53061f10cb9b14ccb7ee7750ad9b70"),
            ..Default::default()
        };
        let err = resolve_session(&state, &anchor)
            .expect_err("stale env_pubkey with no live locators must fail");
        assert!(err.to_string().contains("unknown public session"));
    }
}
