use clap::{Args, Command, CommandFactory, Parser, Subcommand};

use super::admin::ChannelAction;
use super::agents::AgentsArgs;
use super::dispatch::DispatchArgs;
use super::harness::HarnessAction;
use super::install::SetupArgs;
use super::mcp::McpArgs;
use super::messaging::WaitArgs;
use super::my::MyAction;
use super::pty::PtySupervisorArgs;
use super::session_catalog::SessionCatalogAction;
use super::uninstall::UninstallArgs;
use super::who::WhoArgs;

/// Print the top-level help with every hidden subcommand unhidden, for
/// `mosaico --help --all`. Recursively clears `hide` on subcommands only;
/// hidden args stay hidden (they are internal modifiers).
pub fn print_help_all() {
    let mut cmd = Cli::command();
    unhide_subcommands(&mut cmd);
    let _ = cmd.print_help();
}

fn unhide_subcommands(cmd: &mut Command) {
    for sub in cmd.get_subcommands_mut() {
        let owned = std::mem::take(sub);
        *sub = owned.hide(false);
        unhide_subcommands(sub);
    }
}

/// Print top-level help for the current caller context. Human operators see
/// their local-management commands; agents see their self-service commands.
/// Internal/debug commands remain hidden in both contexts; use `--help --all`
/// to see everything.
pub fn print_help_contextual() {
    let in_agent = super::agent_env_slug().is_some();
    let mut cmd = command_for_context(in_agent);
    if !in_agent {
        cmd = cmd.after_help(
            "Run `mosaico` without a command to browse sessions and launchable agents together.\n\
             Run `mosaico <name>` to attach to a session or launch an agent directly.",
        );
    }
    let _ = cmd.print_help();
}

fn command_for_context(in_agent: bool) -> Command {
    let mut cmd = Cli::command();
    let visible: &[&str] = if in_agent {
        &["wait", "dispatch", "session", "my"]
    } else {
        &["who", "resume", "session", "agents", "setup", "uninstall"]
    };
    for sub in cmd.get_subcommands_mut() {
        if visible.contains(&sub.get_name()) {
            let owned = std::mem::take(sub);
            *sub = owned.hide(false);
        }
    }
    cmd
}

#[derive(Parser)]
#[command(
    name = "mosaico",
    about = "An identity and awareness fabric for the coding agents you already run.",
    disable_help_subcommand = true
)]
pub struct Cli {
    /// Show all commands, including hidden ones.
    #[arg(long, hide = true)]
    pub all: bool,

    /// Accept the pending channel-topology suggestion using this child name and
    /// about. Hidden: agents are told about it in the topology nudge at the
    /// moment it applies, so it is never something to discover from `--help`.
    #[arg(
        long,
        hide = true,
        num_args = 2,
        value_names = ["NEW-CHANNEL-NAME", "ABOUT"]
    )]
    pub(super) yes_lets_move: Option<Vec<String>>,

    #[command(subcommand)]
    pub(super) cmd: Option<Cmd>,
}

#[derive(Subcommand)]
pub(super) enum Cmd {
    // session-start / turn-start / turn-check / turn-end are NOT
    // subcommands. They are hook-driven lifecycle steps invoked only through
    // `harness <name> hook --type <…>`, which parses the harness's stdin payload and calls the
    // corresponding private fn (session_start_inner / turn_start / turn_check /
    // turn_end). Session end has a small public surface for agents to end
    // themselves explicitly.
    /// Show the human/operator fabric view.
    #[command(hide = true)]
    Who(WhoArgs),
    /// Resume a session by its native Claude, Codex, Grok, Hermes, Kimi, Pi, AGY, or OpenCode id.
    #[command(hide = true)]
    Resume(ResumeArgs),
    /// Find, list, or send messages to local agent sessions.
    #[command(hide = true)]
    Session {
        #[command(subcommand)]
        action: SessionCatalogAction,
    },
    /// Read/send chat and manage channels (read, send, create, edit, list, init, join, leave, archive).
    Channel {
        #[command(subcommand)]
        action: ChannelAction,
    },
    /// Block until matching chat arrives or the timeout passes.
    #[command(hide = true)]
    Wait(WaitArgs),
    /// Launch, configure, or remove local agents and harness profiles.
    #[command(hide = true)]
    Agents(AgentsArgs),
    /// Start an agent session on a backend/workspace and hand it a message after ACK.
    #[command(hide = true)]
    Dispatch(DispatchArgs),
    /// Hook integration for any supported agent harness.
    #[command(hide = true)]
    Harness {
        #[command(subcommand)]
        action: HarnessAction,
    },
    /// Start an MCP server over stdio or HTTP.
    Mcp(McpArgs),
    /// Inspect and manage your own session.
    #[command(hide = true)]
    My {
        #[command(subcommand)]
        action: MyAction,
    },
    /// Internal portable-pty supervisor process.
    #[command(name = "__pty-supervisor", hide = true)]
    PtySupervisor(PtySupervisorArgs),
    /// Configure Mosaico and install selected agent-harness integrations.
    #[command(hide = true)]
    Setup(SetupArgs),
    /// Remove all integrations, or only one named harness integration.
    #[command(hide = true)]
    Uninstall(UninstallArgs),
    /// Manage the selected Mosaico daemon instance.
    #[command(name = "daemon")]
    Daemon(DaemonArgs),
    /// Debug: drive a harness over its managed RPC transport end-to-end.
    #[command(name = "__acp-smoke", hide = true)]
    AcpSmoke(super::acp_smoke::AcpSmokeArgs),
    /// Attach to a matching session or launch a matching agent.
    #[command(external_subcommand)]
    Fallback(Vec<String>),
}

#[derive(Args)]
pub(super) struct ResumeArgs {
    /// Harness-native session identifier.
    pub(super) harness_id: String,
    /// Existing workspace path when native metadata has no usable cwd.
    #[arg(long, value_name = "PATH")]
    pub(super) workspace: Option<std::path::PathBuf>,
    /// Arguments appended to the resumed harness command.
    #[arg(last = true, value_name = "ARG")]
    pub(super) extra_args: Vec<String>,
}

#[derive(Args)]
pub(super) struct DaemonArgs {
    #[command(subcommand)]
    pub(super) action: Option<DaemonAction>,
}

#[derive(Subcommand)]
pub(super) enum DaemonAction {
    /// Restart the daemon while preserving detached agent sessions.
    Restart,
    /// Stop the daemon and prevent hooks from restarting it.
    Stop,
    /// Probe the running daemon's lock-free readiness and telemetry snapshot.
    Health(DaemonHealthArgs),
    /// Permanently wipe runtime state for the selected instance while keeping
    /// its configuration, harness definitions, and agent profile declarations.
    ResetState(ResetStateArgs),
}

#[derive(Args)]
pub(super) struct DaemonHealthArgs {
    /// Output the full HealthSnapshot as JSON.
    #[arg(long)]
    pub(super) json: bool,
}

impl Cmd {
    /// Whether invoking this command signals operator intent to resume using
    /// Mosaico and should therefore clear the `daemon.inhibit` sentinel.
    /// Exhaustive match so new read-only/probe subcommands must decide explicitly.
    pub(super) fn clears_daemon_inhibit(&self) -> bool {
        match self {
            Cmd::Harness { action } => !action.is_hook(),
            Cmd::PtySupervisor(_) => false,
            Cmd::Daemon(args) => match args.action.as_ref() {
                Some(
                    DaemonAction::Stop | DaemonAction::ResetState(_) | DaemonAction::Health(_),
                ) => false,
                Some(DaemonAction::Restart) | None => true,
            },
            Cmd::Who(_)
            | Cmd::Resume(_)
            | Cmd::Session { .. }
            | Cmd::Channel { .. }
            | Cmd::Wait(_)
            | Cmd::Agents(_)
            | Cmd::Dispatch(_)
            | Cmd::Mcp(_)
            | Cmd::My { .. }
            | Cmd::Setup(_)
            | Cmd::Uninstall(_)
            | Cmd::AcpSmoke(_)
            | Cmd::Fallback(_) => true,
        }
    }
}

#[derive(Args)]
pub(super) struct ResetStateArgs {
    /// Confirm deletion of SQLite, Nostr runtime, sessions, attachments, and logs.
    #[arg(long, action = clap::ArgAction::SetTrue, required = true)]
    pub(super) yes_i_know_this_wipes_local_state: bool,
}

#[cfg(test)]
#[path = "args/tests.rs"]
mod tests;
