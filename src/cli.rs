#[cfg(test)]
use crate::state::Store;
use anyhow::{bail, Context, Result};
use crossterm::{
    cursor::{Hide, MoveTo, Show},
    event::{self, Event as TermEvent, KeyCode, KeyModifiers},
    execute,
    terminal::{self, Clear, ClearType, EnterAlternateScreen, LeaveAlternateScreen},
};
use owo_colors::OwoColorize;
use std::fmt::Write as _;
use std::io::{self, IsTerminal as _, Read as _, Write as _};
use std::time::Duration;

mod acp_smoke;
mod admin;
mod agents;
mod args;
mod channel_move;
mod context;
mod daemon_lifecycle;
mod dispatch;
mod harness;
mod hooks;
pub mod install;
mod interactive;
mod launch_cli;
mod mcp;
mod messaging;
mod my;
mod pty;
mod resume;
mod search;
mod session;
mod session_catalog;
mod turn;
mod uninstall;
mod who;

pub use args::{print_help_all, print_help_contextual, Cli};
use args::{Cmd, DaemonAction};
pub(crate) fn select_agent_env(active: Option<String>) -> Option<String> {
    active.filter(|s| !s.is_empty())
}

pub(crate) fn agent_env_slug() -> Option<String> {
    select_agent_env(std::env::var("MOSAICO_AGENT").ok())
}

/// Build the typed caller identity and channel it into the daemon's stable RPC
/// JSON shape. One definition keeps senders from drifting; merge call-specific
/// fields on top with [`rpc_params`].
pub(crate) fn caller_identity() -> serde_json::Value {
    context::InvocationContext::from_current_process().to_rpc_json()
}

/// Build RPC params from caller identity plus explicit non-null overrides.
pub(crate) fn rpc_params(extra: serde_json::Value) -> serde_json::Value {
    context::merge_rpc_params(caller_identity(), extra)
}

pub async fn run(cli: Cli) -> Result<()> {
    // Any explicit command that signals operator intent to use mosaico clears
    // the daemon stop-inhibit. Hooks, probes, stop, reset, and supervisors
    // honour the sentinel.
    if cli
        .cmd
        .as_ref()
        .is_none_or(|cmd| cmd.clears_daemon_inhibit())
        && crate::daemon::is_inhibited()
    {
        crate::daemon::clear_inhibit();
        eprintln!("[mosaico] stop inhibit cleared");
    }
    if let Some(values) = cli.yes_lets_move {
        if cli.cmd.is_some() {
            bail!("--yes-lets-move cannot be combined with another command");
        }
        let mut values = values.into_iter();
        let name = values.next().expect("clap requires a channel name");
        let about = values.next().expect("clap requires a channel about");
        return channel_move::accept(name, about).await;
    }
    match cli.cmd {
        None => interactive::session_picker::home().await,
        Some(Cmd::Who(args)) => who::who(args),
        Some(Cmd::Resume(args)) => resume::resume(args).await,
        Some(Cmd::Session { action }) => session_catalog::run(action).await,
        Some(Cmd::Channel { action }) => admin::channels(action).await,
        Some(Cmd::Wait(args)) => messaging::wait(args).await,
        Some(Cmd::Agents(args)) => agents::agents(args).await,
        Some(Cmd::Dispatch(args)) => dispatch::dispatch(args).await,
        Some(Cmd::Harness { action }) => harness::harness(action).await,
        Some(Cmd::Mcp(args)) => mcp::mcp(args).await,
        Some(Cmd::My { action }) => my::my(action),
        Some(Cmd::Daemon(args)) => match args.action {
            Some(DaemonAction::Restart) => daemon_lifecycle::restart().await,
            Some(DaemonAction::Stop) => daemon_lifecycle::stop(),
            Some(DaemonAction::Health(args)) => daemon_lifecycle::health(args).await,
            Some(DaemonAction::ResetState(args)) => daemon_lifecycle::reset_state(args),
            None => crate::daemon::server::run().await,
        },
        Some(Cmd::PtySupervisor(args)) => pty::pty_supervisor(args),
        Some(Cmd::Setup(args)) => install::setup(args).await,
        Some(Cmd::Uninstall(args)) => uninstall::uninstall(args).await,
        Some(Cmd::AcpSmoke(args)) => acp_smoke::acp_smoke(args).await,
        Some(Cmd::Fallback(args)) => {
            launch_cli::verbs::launch(launch_cli::LaunchRequest::from_external(args)?).await
        }
    }
}

// Session resolution and storage live in the daemon; CLI verbs are thin UDS clients.

// ── session-end ──────────────────────────────────────────────────────────────

pub(super) fn session_end(session: Option<String>) -> Result<()> {
    if crate::daemon::is_inhibited() {
        return Ok(());
    }
    let (label, params) = match session {
        Some(selector) => (
            selector.clone(),
            serde_json::json!({"session": selector, "cause": "manual"}),
        ),
        None => (
            "current".to_string(),
            rpc_params(serde_json::json!({"cause": "manual"})),
        ),
    };
    let v = crate::daemon::blocking::call("session_end", params)?;
    if v["ended"].as_bool().unwrap_or(false) {
        eprintln!("session {label} ended");
    } else {
        eprintln!("no such session: {label}");
    }
    Ok(())
}

/// Ask the daemon's `session_kill` RPC to stop this session's hosted process
/// and mark it offline (the process-termination counterpart to
/// [`session_end`], which only touches metadata). Exits non-zero when the
/// daemon reports process termination failed.
pub(super) fn session_kill() -> Result<()> {
    if crate::daemon::is_inhibited() {
        return Ok(());
    }
    let v = crate::daemon::blocking::call("session_kill", rpc_params(serde_json::json!({})))?;
    if v["killed"].as_bool().unwrap_or(false) {
        eprintln!("session killed");
        return Ok(());
    }
    let reason = v["reason"].as_str().unwrap_or("process termination failed");
    bail!("could not kill session: {reason}")
}

/// Arm voluntary turn-end sleep via `session_sleep`. The daemon stops this
/// session's hosted process once the current turn finishes and optionally
/// schedules a headless wake-up timer.
pub(super) fn session_sleep(
    wake_in: Option<(String, u64)>,
    wake_message: Option<String>,
) -> Result<()> {
    if crate::daemon::is_inhibited() {
        return Ok(());
    }
    let wake_in_secs = wake_in.as_ref().map(|(_, secs)| *secs);
    crate::daemon::blocking::call(
        "session_sleep",
        rpc_params(serde_json::json!({
            "wake_in_secs": wake_in_secs,
            "wake_message": wake_message,
        })),
    )?;
    match wake_in {
        Some((label, _)) => {
            println!("Session sleep armed; runtime will stop when this turn ends (headless wake-up in {label}).");
        }
        None => {
            println!("Session sleep armed; runtime will stop when this turn ends.");
        }
    }
    Ok(())
}

/// Re-home the caller's own session into a fresh daemon-owned PTY. Runs
/// server-side as one RPC (`session_pty_wrap`) — see
/// `src/daemon/server/session_pty_wrap.rs` for the kill-then-resume sequence.
pub(super) fn session_pty_wrap_me() -> Result<()> {
    if crate::daemon::is_inhibited() {
        return Ok(());
    }
    let v = crate::daemon::blocking::call(
        "session_pty_wrap",
        rpc_params(serde_json::json!({
            "interrupt_working": false,
            "turn_count": 0,
        })),
    )?;
    if v["wrapped"].as_bool().unwrap_or(false) {
        let pty_id = v["pty_id"].as_str().unwrap_or("?");
        eprintln!("session re-homed into daemon PTY {pty_id}");
        return Ok(());
    }
    let reason = v["reason"].as_str().unwrap_or("re-home refused");
    if v["refusal"].as_str() == Some("already_wrapped") {
        eprintln!("{reason}");
        return Ok(());
    }
    bail!("cannot pty-wrap-me: {reason}")
}

pub(super) async fn session_end_hook(
    budget: &hooks::HookBudget,
    session: String,
    harness: &str,
) -> Result<()> {
    if crate::daemon::is_inhibited() {
        return Ok(());
    }
    let pubkey = std::env::var("MOSAICO_PUBKEY")
        .ok()
        .filter(|value| !value.is_empty());
    let pty_session = std::env::var("MOSAICO_PTY_SESSION")
        .ok()
        .filter(|value| !value.is_empty());
    if let Err(e) = budget
        .call(
            "session_end",
            serde_json::json!({
                "env_pubkey": pubkey,
                "pty_session": pty_session,
                "harness_session": session,
                "harness": harness,
                "cause": "harness_hook",
            }),
        )
        .await
    {
        eprintln!("[mosaico] session-end hook skipped: {e:#}");
    }
    Ok(())
}

/// Async daemon call for non-hook CLI verbs.
pub(super) async fn daemon_call_async(
    method: &str,
    params: serde_json::Value,
) -> Result<serde_json::Value> {
    let mut client = crate::daemon::client::Client::connect_or_spawn().await?;
    client.call(method, params).await
}

#[cfg(test)]
#[path = "cli/tests/turn_context.rs"]
mod turn_context_tests;

#[cfg(test)]
mod cli_unit_tests {
    use super::select_agent_env;

    #[test]
    fn agent_env_accepts_only_non_empty_active_slug() {
        assert_eq!(
            select_agent_env(Some("haiku".into())).as_deref(),
            Some("haiku")
        );
        assert_eq!(select_agent_env(None), None);
        assert_eq!(select_agent_env(Some(String::new())), None);
    }
}
