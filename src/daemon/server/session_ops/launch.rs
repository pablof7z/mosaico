use super::admission;
use crate::daemon::server::DaemonState;
use anyhow::{Context, Result};
use std::sync::Arc;

mod hosted;
mod resume;
mod source;
mod spawn;
pub(crate) use resume::{adopt_native_session, resume_agent, resume_agent_in_channel};
use source::resolve_agent_source;
pub(crate) use source::UnknownAgent;
pub(crate) use spawn::spawn_ephemeral_agent_for_pubkey;
pub(crate) use spawn::{spawn_agent, SpawnRequest};
pub use spawn::{spawn_dispatched_ephemeral_agent, spawn_ephemeral_agent};

#[derive(Clone, Copy)]
pub(crate) struct ResumeRequest<'a> {
    pub(super) intent: LaunchIntent,
    pub(super) extra_args: &'a [String],
}

impl<'a> ResumeRequest<'a> {
    pub(crate) fn with_args(intent: LaunchIntent, extra_args: &'a [String]) -> Self {
        Self { intent, extra_args }
    }

    pub(crate) fn without_args(intent: LaunchIntent) -> Self {
        Self {
            intent,
            extra_args: &[],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LaunchIntent {
    /// A human invoked a direct launch and needs an attachable PTY.
    Interactive,
    /// Fabric provisioning prefers the harness's hosted RPC transport.
    Managed,
}

pub(super) fn workspace_abs_path(
    state: &Arc<DaemonState>,
    channel: &str,
    client_cwd: Option<&std::path::Path>,
) -> Result<String> {
    if let Some(cwd) = client_cwd {
        let abs = cwd.to_string_lossy().to_string();
        if !channel.is_empty() {
            let now = crate::util::now_secs();
            // The recorded workspace path is what the resume path reads back; if
            // the write is dropped, a later resume falls into the "no workspace"
            // branch and we'd spawn in the wrong directory. Unscoped launches
            // deliberately have no shared root binding.
            let view = state.view();
            state
                .with_store(|s| {
                    crate::workspace::WorkspacePathResolver::new(s, &view)
                        .bind_root_path(channel, cwd, now)
                })
                .with_context(|| format!("recording workspace path for {channel:?}"))?;
        }
        state
            .refresh_agent_catalog()
            .context("refreshing native agents for recorded workspace")?;
        return Ok(abs);
    }
    // Resume path (no client cwd): the workspace path MUST already be recorded.
    // Never guess the daemon's current_dir here; an unrelated daemon cwd would
    // land the agent in the wrong directory. Fail loud on a read error or
    // missing row.
    let view = state.view();
    let abs = state
        .with_store(|s| {
            crate::workspace::WorkspacePathResolver::new(s, &view).path_for_channel(channel)
        })
        .with_context(|| format!("looking up workspace path for {channel:?}"))?;
    abs.ok_or_else(|| {
        anyhow::anyhow!("cannot resolve workspace path for {channel:?} (no recorded path)")
    })
}
