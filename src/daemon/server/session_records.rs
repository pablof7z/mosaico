use nostr::key::Keys;
use std::time::{Duration, Instant};

#[derive(Clone)]
pub(super) struct HostedAgent {
    pub(super) keys: Keys,
}

pub(super) struct MonitoredSession {
    pub(super) runtime_generation: u64,
    pub(super) signing_keys: Keys,
    pub(super) watch_pid: Option<i32>,
    pub(super) presence_lease_interval: Duration,
    pub(super) process_probe_interval: Duration,
    pub(super) next_lease_at: Instant,
    pub(super) next_probe_at: Instant,
}

/// Metadata tracked only to derive ephemeral join/leave tail events from the
/// current complete product view.
#[derive(Clone)]
pub(super) struct PeerTracked {
    pub(super) first_seen: u64,
    pub(super) channel: String,
    pub(super) slug: String,
    pub(super) host: String,
}

pub(super) type StatusTailKey = (String, String);
pub(super) type StatusTailSnapshot = (String, crate::session_state::SessionState);
