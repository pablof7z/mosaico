use anyhow::{bail, Result};
use clap::{Args, Subcommand};

#[derive(Subcommand)]
pub(super) enum SessionAction {
    /// Change this session's broadcast status/title.
    Status(SessionStatusArgs),
    /// End a local session record (metadata only; the hosted process keeps running).
    End(SessionEndArgs),
    /// Kill this session's hosted process and mark it offline.
    Kill(SessionKillArgs),
    /// Arm turn-end sleep: stop this session's hosted process once the current
    /// turn finishes, preserving its identity, channels, and native resume
    /// locator. Optionally schedule a headless wake-up timer.
    Sleep(SessionSleepArgs),
    /// Re-home the caller's own session into a fresh daemon-owned PTY.
    ///
    /// For an agent whose harness was started manually outside a
    /// daemon-owned PTY (e.g. `codex --yolo resume <id>` typed into a raw
    /// terminal tab), so mentions remain queued between turns. This kills the manually-started
    /// process and resumes the SAME harness session (same resume token,
    /// same channel) inside a fresh daemon PTY supervisor. Only the
    /// harness's own persisted session state survives the hop — terminal
    /// scrollback from the killed process is lost.
    PtyWrapMe(SessionPtyWrapMeArgs),
}

#[derive(Args)]
pub(super) struct SessionStatusArgs {
    /// A broad session title of at most 15 words.
    #[arg(value_name = "TITLE")]
    pub(super) title: String,
}

#[derive(Args)]
pub(super) struct SessionEndArgs {
    /// End the session this command is running inside.
    #[arg(long = "self", conflicts_with = "session")]
    pub(super) self_session: bool,
    /// Public session identity (npub, hex pubkey, or handle) to end.
    pub(super) session: Option<String>,
}

#[derive(Args)]
pub(super) struct SessionKillArgs {
    /// Kill the session this command is running inside. Required: `session
    /// kill` never accepts a target other than the caller's own session, so
    /// agents may only kill themselves.
    #[arg(long = "self", required = true)]
    pub(super) self_session: bool,
}

#[derive(Args)]
pub(super) struct SessionSleepArgs {
    /// Arm turn-end sleep for the session this command is running inside.
    /// `sleep` never accepts a target other than the caller's own session.
    #[arg(long = "self", required = true)]
    pub(super) self_session: bool,
    /// Optional headless wake-up timer (e.g. `30s`, `15m`, `1h`, `2d`).
    /// Cancelled automatically if the session wakes earlier.
    #[arg(long = "wake-in", value_name = "DURATION")]
    pub(super) wake_in: Option<String>,
    /// Optional reminder message delivered when `--wake-in` fires.
    #[arg(long = "message", value_name = "TEXT", requires = "wake_in")]
    pub(super) message: Option<String>,
}

#[derive(Args)]
pub(super) struct SessionPtyWrapMeArgs {
    /// Confirm this re-homes the session this command runs inside.
    /// `pty-wrap-me` may only target the caller's own session — there is no
    /// positional target.
    #[arg(long = "self", required = true)]
    pub(super) self_session: bool,
}

pub(super) fn session(action: SessionAction) -> Result<()> {
    match action {
        SessionAction::Status(args) => status(args),
        SessionAction::End(args) => end(args),
        SessionAction::Kill(args) => kill(args),
        SessionAction::Sleep(args) => sleep(args),
        SessionAction::PtyWrapMe(args) => pty_wrap_me(args),
    }
}

fn status(args: SessionStatusArgs) -> Result<()> {
    let title = crate::session_title::normalize(&args.title)?;
    crate::daemon::blocking::call(
        "my_session_status",
        crate::cli::rpc_params(serde_json::json!({ "title": title })),
    )?;
    println!("Session status set: \"{title}\"");
    Ok(())
}

fn end(args: SessionEndArgs) -> Result<()> {
    let session = match (args.self_session, args.session) {
        (true, None) => {
            ensure_managed_session("end")?;
            None
        }
        (false, Some(session)) => Some(session),
        (false, None) => bail!("provide an npub, hex pubkey, or handle, or use `--self`"),
        (true, Some(_)) => unreachable!("clap conflicts_with prevents this"),
    };
    super::session_end(session)
}

fn kill(args: SessionKillArgs) -> Result<()> {
    // Clap's `required = true` on `--self` already enforces this, but the
    // check documents the invariant and stays correct if that constraint is
    // ever relaxed: `session kill` never accepts a target other than the
    // caller's own session.
    if !args.self_session {
        bail!("`mosaico my session kill` requires `--self`");
    }
    ensure_managed_session("kill")?;
    super::session_kill()
}

fn sleep(args: SessionSleepArgs) -> Result<()> {
    if !args.self_session {
        bail!("`mosaico my session sleep` requires `--self`");
    }
    let wake_in = match args.wake_in {
        Some(raw) => Some((raw.clone(), crate::util::parse_duration_secs(&raw)?)),
        None => {
            if args
                .message
                .as_deref()
                .is_some_and(|text| !text.trim().is_empty())
            {
                bail!("`--message` requires `--wake-in`");
            }
            None
        }
    };
    ensure_managed_session("sleep")?;
    super::session_sleep(wake_in, args.message)
}

fn pty_wrap_me(args: SessionPtyWrapMeArgs) -> Result<()> {
    // Same rationale as `kill`: clap's `required = true` already enforces
    // this, but the check keeps the invariant correct (and testable) if that
    // constraint is ever relaxed. `pty-wrap-me` never accepts a target other
    // than the caller's own session.
    if !args.self_session {
        bail!("`mosaico my session pty-wrap-me` requires `--self`");
    }
    ensure_managed_session("pty-wrap-me")?;
    super::session_pty_wrap_me()
}

fn ensure_managed_session(verb: &str) -> Result<()> {
    let has_anchor = std::env::var("MOSAICO_PUBKEY")
        .ok()
        .is_some_and(|value| !value.is_empty())
        || std::env::var("MOSAICO_PTY_SESSION")
            .ok()
            .is_some_and(|value| !value.is_empty());
    if has_anchor {
        Ok(())
    } else {
        bail!("`mosaico my session {verb} --self` must run inside a managed mosaico session")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_env::EnvGuard;

    fn outside_any_session() -> EnvGuard {
        let mut guard = EnvGuard::set("MOSAICO_PUBKEY", "");
        guard.set_var("MOSAICO_PTY_SESSION", "");
        guard
    }

    #[test]
    fn kill_requires_self_flag() {
        let err = kill(SessionKillArgs {
            self_session: false,
        })
        .unwrap_err();

        assert!(err.to_string().contains("requires `--self`"));
    }

    #[test]
    fn kill_outside_session_reports_clear_diagnostic() {
        let _env = outside_any_session();

        let err = kill(SessionKillArgs { self_session: true }).unwrap_err();

        assert_eq!(
            err.to_string(),
            "`mosaico my session kill --self` must run inside a managed mosaico session"
        );
    }

    #[test]
    fn end_self_outside_session_reports_clear_diagnostic() {
        let _env = outside_any_session();

        let err = end(SessionEndArgs {
            self_session: true,
            session: None,
        })
        .unwrap_err();

        assert_eq!(
            err.to_string(),
            "`mosaico my session end --self` must run inside a managed mosaico session"
        );
    }

    #[test]
    fn end_without_self_or_session_is_rejected() {
        let err = end(SessionEndArgs {
            self_session: false,
            session: None,
        })
        .unwrap_err();

        assert!(err
            .to_string()
            .contains("provide an npub, hex pubkey, or handle, or use `--self`"));
    }

    #[test]
    fn pty_wrap_me_requires_self_flag() {
        let err = pty_wrap_me(SessionPtyWrapMeArgs {
            self_session: false,
        })
        .unwrap_err();

        assert!(err.to_string().contains("requires `--self`"));
    }

    #[test]
    fn pty_wrap_me_outside_session_reports_clear_diagnostic() {
        let _env = outside_any_session();

        let err = pty_wrap_me(SessionPtyWrapMeArgs { self_session: true }).unwrap_err();

        assert_eq!(
            err.to_string(),
            "`mosaico my session pty-wrap-me --self` must run inside a managed mosaico session"
        );
    }

    #[test]
    fn sleep_requires_self_flag() {
        let err = sleep(SessionSleepArgs {
            self_session: false,
            wake_in: None,
            message: None,
        })
        .unwrap_err();

        assert!(err.to_string().contains("requires `--self`"));
    }

    #[test]
    fn sleep_outside_session_reports_clear_diagnostic() {
        let _env = outside_any_session();

        let err = sleep(SessionSleepArgs {
            self_session: true,
            wake_in: Some("1h".into()),
            message: Some("check job".into()),
        })
        .unwrap_err();

        assert_eq!(
            err.to_string(),
            "`mosaico my session sleep --self` must run inside a managed mosaico session"
        );
    }
}
