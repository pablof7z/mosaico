//! Reattachable session hosting for mosaico.
//!
//! Two public surfaces:
//!
//!   • `ring_doorbells(state)` — called after chat delivery events.
//!     Finds sessions that have unread chat mentions + a live hosted endpoint,
//!     then delivers the rendered pending messages through its transport.
//!
//!   • `spawn_agent(state, slug, root, launch_args)` — spawns a new
//!     hosted harness. Manual spawns start clean; no prompt is injected.
//!
//! Delivery is fail-open: endpoint failures are logged and pending inbox rows are
//! returned to the queue so another path can deliver them.

mod admission;
mod agent_env;
mod delivery;
mod launch;
mod native_discovery;
pub mod transport;

pub use delivery::{deliver_spawn_prompt, inject_pending_messages_pty, ring_doorbells};
pub(crate) use delivery::{render_inbox_rows, session_has_live_delivery_path, session_is_headless};
pub(crate) use launch::spawn_ephemeral_agent_for_pubkey;
pub(crate) use launch::{
    adopt_native_session, resume_agent, resume_agent_in_channel, ResumeRequest,
};
pub(crate) use launch::{spawn_agent, LaunchIntent, SpawnRequest, UnknownAgent};
pub use launch::{spawn_dispatched_ephemeral_agent, spawn_ephemeral_agent};
pub(crate) use native_discovery::discover as discover_native_session;

/// Returns `(slug, harness, byline)` for configured local agents.
pub fn spawnable_agents() -> Vec<(String, String, Option<String>)> {
    crate::identity::list_local_agents(&crate::config::mosaico_home())
        .into_iter()
        .map(|agent| (agent.slug, agent.harness, agent.byline))
        .collect()
}

#[cfg(test)]
#[path = "session_host/tests.rs"]
mod session_host_tests;
