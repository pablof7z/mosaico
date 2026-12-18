//! Local session-hosting primitives: transport adapters (PTY / ACP / RPC),
//! agent environment wiring, native session discovery, and delivery-path probes.
//!
//! Daemon-level orchestration (admission, launch/resume, doorbell delivery)
//! lives in `crate::daemon::server::session_ops` so `session_host` stays
//! strictly acyclic with `daemon`.

pub(crate) mod agent_env;
mod delivery;
mod native_discovery;
pub mod transport;

pub(crate) use delivery::{session_has_live_delivery_path, session_is_headless};
pub(crate) use native_discovery::discover as discover_native_session;

/// Returns `(slug, harness, byline)` for configured local agents.
pub fn spawnable_agents() -> Vec<(String, String, Option<String>)> {
    crate::identity::list_local_agents(&crate::config::mosaico_home())
        .into_iter()
        .map(|agent| (agent.slug, agent.harness, agent.byline))
        .collect()
}
