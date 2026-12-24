//! Parameters for daemon-monitored session engines.

use nostr::key::Keys;
use std::time::Duration;

pub struct EngineParams {
    /// The session's read-side identity: selected pubkey, slug, and display name.
    /// Every live publish derives its wire identity from this.
    pub identity: crate::identity::SessionIdentity,
    /// The keypair selected for this session: derived or durable-agent config.
    pub keys: Keys,
    /// Top-level workspace channel containing `channel`.
    pub workspace: String,
    pub runtime_generation: u64,
    pub host: String,
    /// Channel-relative working directory (§8e), advertised on presence/status.
    pub rel_cwd: String,
    pub dispatch_event: Option<String>,
    /// The human owner pubkey(s) — p-tagged on our profile + presence.
    pub owners: Vec<String>,
    pub watch_pid: Option<i32>,
    /// Periodic renewal of the signed remote-observer presence lease.
    pub presence_lease_interval: Duration,
    /// Host-process liveness sampling. This never classifies semantic state.
    pub process_probe_interval: Duration,
}

#[cfg(test)]
mod tests {
    #[test]
    fn current_pid_is_alive() {
        assert!(crate::liveness::pid_alive(std::process::id() as i32));
    }
}
