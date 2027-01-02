//! The daemon process: sole owner of state.db and Nostr provider I/O.
use super::protocol::{
    protocol_version, Hello, PleaseExit, Request, Response, Welcome, ERR_PROTOCOL_SKEW,
};
use super::tail_event::TailEvent;
use super::StartupLock;
use super::{socket_path, store_path};
use crate::config::{self, Config};
use crate::domain::{ChatMessage, DomainEvent};
use crate::fabric_provider::Nip29Provider;
use crate::identity;
use crate::runtime::EngineParams;
use crate::session::Harness;
use crate::state::Store;
use crate::util::{now_secs, pubkey_short};
use anyhow::{Context, Result};
use nostr::key::Keys;
use nostr::prelude::Event;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
mod agent_blacklist;
mod agent_config;
mod agent_discovery;
mod backend_profile;
mod background;
mod demux;
mod direct_mentions;
mod group_records;
mod invite_rpc;
mod managed_lifecycle;
mod management_command;
mod membership_cleanup;
mod my_session;
mod my_session_overview;
mod operator_sessions;
mod orchestration_handler;
mod pi_tools;
pub(crate) mod presence;
mod pty_rpc;
mod rpc;
pub(crate) mod session_delivery;
mod session_dispatch;
mod session_dispatch_handler;
pub(crate) mod session_ops;
mod session_records;
mod session_sleep;
mod state;
mod telemetry;
use background::spawn_pruner;
use demux::spawn_demux;
use management_command::{handle_management_command, is_management_command_for_backend};
use orchestration_handler::{claim_orchestration, orchestration_claim_keys, run_orchestration};
use session_dispatch_handler::{
    claim_session_dispatch, run_session_dispatch, session_dispatch_claim_key,
};
use session_records::{
    HostedAgent, MonitoredSession, PeerTracked, StatusTailKey, StatusTailSnapshot,
};
use state::{
    AgentConfigState, CatalogState, ConnectionState, DedupState, ProfileRefreshState,
    ReconcilerState, SessionRuntimeState, SubscriptionState,
};
/// Shared daemon state. `Store` is RAM-first and internally synchronized;
/// hot-path reads and writes never block on SQLite I/O.
pub struct DaemonState {
    store: Store,
    telemetry: Arc<telemetry::TelemetryState>,
    provider: Arc<RwLock<Arc<Nip29Provider>>>,
    nostr: Arc<RwLock<Arc<crate::nostr_runtime::NostrRuntime>>>,
    nip29_view: Arc<RwLock<Arc<crate::fabric::nip29::view::Nip29ViewStore>>>,
    /// Backend identity admitted at config load for exact-author signing and
    /// deterministic session-key derivation.
    backend_keys: RwLock<Keys>,
    cfg: RwLock<Config>,
    config_reload: tokio::sync::Mutex<()>,
    /// Serializes lifecycle-owned NIP-29 standing transitions. Relay writes
    /// are asynchronous, so an expired removal finishes before a concurrent
    /// exact-session re-admission decides whether it must add again.
    standing_sync: tokio::sync::Mutex<()>,
    /// (pubkey, channel) explicit leaves in flight. Their removed route plus
    /// member standing looks like durable cleanup work, which standing repair
    /// must leave to the leave itself until it finishes. In memory only: after
    /// a crash the set is empty and cleanup completes the interrupted leave.
    /// Counted, so one leave finishing never clears another for the same key.
    leaving: std::sync::Mutex<std::collections::BTreeMap<(String, String), usize>>,
    /// Makes remote caller correlation and first-session creation atomic across
    /// concurrent MCP requests for the same conversation.
    mcp_actor_sync: tokio::sync::Mutex<()>,
    agent_config: AgentConfigState,
    catalog: CatalogState,
    profile_refresh: ProfileRefreshState,
    runtime: SessionRuntimeState,
    subscriptions: SubscriptionState,
    reconcilers: ReconcilerState,
    connections: ConnectionState,
    dedup: DedupState,
}
impl DaemonState {
    /// Hex pubkey of the daemon-owned management identity.
    fn backend_pubkey(&self) -> String {
        self.provider().management_pubkey()
    }
    /// Parsed backend identity for local derivation. Configuration admission
    /// guarantees it exists and is valid before the daemon state is built.
    fn backend_keys(&self) -> Keys {
        self.backend_keys
            .read()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone()
    }
    #[track_caller]
    pub(crate) fn with_store<R>(&self, f: impl FnOnce(&Store) -> R) -> R {
        f(&self.store)
    }
    pub(crate) fn mutate_agent_config<R>(&self, operation: impl FnOnce() -> R) -> R {
        self.agent_config.mutate(operation)
    }
    pub(crate) fn per_session_rooms(&self) -> bool {
        self.config().per_session_rooms
    }
    pub(crate) fn emit_delivery_failure(
        &self,
        channel: &str,
        agent: &str,
        session: &str,
        detail: impl Into<String>,
    ) {
        self.emit_tail(TailEvent::delivery_failure(
            now_secs(),
            channel,
            agent,
            session,
            detail,
        ));
    }
    pub(crate) fn last_message_injection(&self, pubkey: &str) -> Option<u64> {
        self.runtime.last_message_injection(pubkey)
    }
    pub(crate) fn record_message_injection(&self, pubkey: &str, at: u64) {
        self.runtime.record_message_injection(pubkey, at);
    }
    pub(crate) fn prune_message_injection_debounce(
        &self,
        active_pubkeys: &std::collections::HashSet<String>,
        now: u64,
        scan_started_at: u64,
        window_secs: u64,
    ) {
        self.runtime.prune_message_injection_debounce(
            active_pubkeys,
            now,
            scan_started_at,
            window_secs,
        );
    }
    pub(crate) fn fabric_provider(&self) -> Arc<Nip29Provider> {
        self.provider()
    }
    pub(crate) fn rpc_registry(&self) -> &crate::session_host::transport::AcpRegistry {
        &self.runtime.rpc_registry
    }
    pub(crate) fn supervisor_reaper(&self) -> &crate::pty::SupervisorReaper {
        &self.runtime.supervisor_reaper
    }
    fn hosted_pubkeys(&self) -> Vec<String> {
        self.runtime
            .hosted
            .lock()
            .unwrap()
            .keys()
            .cloned()
            .collect()
    }
    /// The pubkey-owned read-side identity for a hosted session.
    pub(in crate::daemon) fn session_instance(
        &self,
        rec: &crate::state::Session,
    ) -> Result<crate::identity::SessionIdentity> {
        self.with_store(|store| store.session_identity(&rec.pubkey))?
            .with_context(|| {
                format!(
                    "live session {} is missing its identity projection",
                    crate::util::pubkey_short(&rec.pubkey)
                )
            })
    }
}
// ── entry point ──────────────────────────────────────────────────────────────
mod channel_init;
mod channel_membership_rpc;
mod channel_move;
mod channel_read_tail;
mod channel_resolve;
mod channel_search;
mod channel_send;
mod channel_wait;
mod channels_rpc;
mod chat_target;
mod chat_time;
mod config_reload;
mod config_state;
mod coordination_reminder;
mod cross_project_boundary;
mod diagnostics;
mod engine_lifecycle;
mod leaving;
mod lifecycle;
mod mcp_actor;
mod profile_retirement;
mod profile_rpc;
mod resolution;
mod session_end;
mod session_pty_wrap;
mod session_signing;
pub(crate) mod session_start;
mod session_termination;
mod subscriptions;
#[cfg(test)]
mod test_support;
mod turn_lifecycle;
pub(crate) mod turns;
mod who;
use backend_profile::rpc_backend_profile_refresh;
use channel_membership_rpc::{rpc_channel_join, rpc_channel_leave};
use channel_read_tail::{handle_channel_read, handle_tail};
use channel_resolve::{
    absolute, resolve_channel_path, root_channel, rpc_channel_resolve, ChannelResolution,
};
use channel_send::rpc_channel_send;
#[cfg(test)]
pub(crate) use channel_send::{
    channel_send_caller_params, validate_answer, validate_reply, validate_send,
};
use channels_rpc::{
    ensure_session_room, rpc_channel_archive, rpc_channel_create, rpc_channel_delete,
    rpc_channel_edit, rpc_channel_list,
};
use diagnostics::{log_nip29_role_decision, rpc_local_backend};
use engine_lifecycle::{cancel_session, engine_params_for, reconcile_sessions, spawn_session};
pub use lifecycle::run;
use lifecycle::{write_json, InitProgress};
use my_session::{rpc_my_session, rpc_my_session_status};
use profile_retirement::retire_reclaimed_profile;
use profile_rpc::{resolve_backend_pubkey, resolve_channel_member_pubkey_hex, resolve_pubkey_hex};
use resolution::{resolve_session, CallerAnchor};
use session_end::{rpc_session_end, rpc_session_kill};
use session_pty_wrap::rpc_session_pty_wrap;
pub(crate) use session_signing::{
    load_session_identity, prepare_session_identity, PreparedIdentity,
};
use session_sleep::rpc_session_sleep;
use session_start::rpc_session_start;
use subscriptions::{ensure_subscription, sync_subscriptions};
use turns::{rpc_turn_check, rpc_turn_end, rpc_turn_start};
use who::rpc_who;
mod dispatch;
use dispatch::dispatch;
impl DaemonState {
    fn tail_subscribe(&self) -> tokio::sync::broadcast::Receiver<TailEvent> {
        self.connections.tail_tx.subscribe()
    }
    fn emit_tail(&self, ev: TailEvent) {
        let _ = self.connections.tail_tx.send(ev);
    }
}
fn env_duration(key: &str, default: Duration) -> Duration {
    std::env::var(key)
        .ok()
        .and_then(|v| v.parse().ok())
        .map(Duration::from_millis)
        .unwrap_or(default)
}
fn env_u64(key: &str, default: u64) -> u64 {
    std::env::var(key)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}
fn presence_lease_ttl() -> Duration {
    Duration::from_secs(env_u64(
        "MOSAICO_PRESENCE_LEASE_TTL_S",
        crate::domain::PRESENCE_LEASE_TTL_SECS,
    ))
}
