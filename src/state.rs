//! Local persistence in SQLite (the persistence foundation).
//! The store contains only local plumbing the relay cannot carry: OS process
//! handles (`sessions`),
//!      joined-channel state (`session_channels`), typed runtime locators
//!      (`session_locators`), signer material, public handle leases, the inbound
//!      delivery ledger (`inbox`), work-start replay guards (`event_claims`), the
//!      pending channel-name reservations,
//!      generation-scoped progressive notice claims,
//! and on-disk workspace paths (`workspace_roots`). Relay-owned state is read
//! directly from the complete process-local NIP-29 view.
//!
//! A pubkey appears AT MOST ONCE per channel and is the durable agent identity.
//! The pubkey is the sole session identity. Harness-native ids and PTY endpoints
//! are typed locators that point to it. Runtime execution belongs to one
//! immutable workspace root; every channel scope is an explicit
//! `session_channels` membership.
use anyhow::{Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use std::path::Path;

pub use crate::domain::read_model::{
    archived_channel_about, is_archived_channel_about, Channel, ChannelMember, Message,
    MessageRecipient, Profile, ReactionRow, RelayEvent, Status, CHANNEL_ABOUT_MAX_CHARS,
};

pub struct Store {
    conn: Connection,
}

/// Fields reserved before starting one local runtime. A second active runtime
/// for the same pubkey is rejected by the store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegisterSession {
    pub pubkey: String,
    pub observed_harness: String,
    pub agent_slug: String,
    /// Channel membership requested by this launch. Empty means unscoped.
    pub launch_channel_h: String,
    /// Immutable top-level workspace root for this durable session identity.
    pub work_root: String,
    pub child_pid: Option<i32>,
    pub now: u64,
}

/// Immutable runtime facts admitted alongside a session generation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdmittedRuntimeFacts {
    pub observed_harness: String,
    pub claimed_harness: String,
    pub preset: String,
    pub transport: String,
    pub endpoint_provenance: String,
}

/// Aggregate local launch activity for one canonical agent profile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentUsage {
    pub agent_slug: String,
    pub recent_uses: u64,
    pub last_used: u64,
}

/// A typed host-local locator pointing to the sole session identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionLocator {
    pub harness: String,
    pub locator_kind: String,
    pub locator_value: String,
    pub pubkey: String,
    /// Zero for durable recovery locators; otherwise the sole runtime
    /// generation allowed to act through this endpoint.
    pub runtime_generation: u64,
    pub created_at: u64,
}

/// One inbound event addressed to a local agent, plus its delivery outcome. The
/// row's existence (and `state`) is the idempotency record — there is no separate
/// processed ledger.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InboxRow {
    pub event_id: String,
    pub target_pubkey: String,
    pub state: String,
    pub from_pubkey: String,
    pub channel_h: String,
    pub body: String,
    pub created_at: u64,
    pub delivered_at: u64,
    /// Joined from the canonical message row by `event_id`.
    pub attachment_dir: String,
}

mod agent_usage;
mod arrival_cursors;
mod lock;
pub use lock::{StoreLock, StoreLockGuard, StoreLockObserver};
mod locators;
pub(crate) use locators::{
    LOCATOR_ACP, LOCATOR_APP_SERVER, LOCATOR_NATIVE_RESUME, LOCATOR_PID, LOCATOR_PI_RPC,
    LOCATOR_PTY,
};
mod channel_readiness_attempts;
pub use channel_readiness_attempts::{ChannelReadinessAttempt, NewChannelReadinessAttempt};
mod channels;
mod core;
mod event_claims;
mod schema;
pub(crate) use event_claims::{
    ClaimRetry, ORCHESTRATION_CLAIM_PREFIX, SESSION_DISPATCH_CLAIM_PREFIX,
};
mod handle_leases;
mod inbox;
mod mcp_actors;
mod operator_projection;
pub(crate) use operator_projection::OperatorSessionAux;
mod messages;
mod native_turn_attempts;
mod session_signers;
pub use native_turn_attempts::{
    FinishNativeTurnAttempt, NativeTurnAttempt, NativeTurnDeliveryKind, NativeTurnOutcome,
    NewNativeTurnAttempt,
};
mod workspace_roots;
pub use workspace_roots::WorkspaceBinding;
mod retention;
pub(crate) mod work_start;
pub use retention::{RetentionPruneReport, COMPLETED_LEDGER_RETENTION_SECS};
mod profile_retirements;
mod session_lifecycle;
mod session_native;
mod session_recovery;
pub use session_lifecycle::{SessionWakeup, HEADLESS_IDLE_TIMEOUT_SECS};
mod session_routes;
pub use session_routes::{ConfirmedAdmissionCommit, LeavingRoute};
mod session_standing;
pub use session_standing::{SessionStanding, StandingState};
mod session_ty;
pub use session_ty::{
    PresentationState, RecoveryState, RuntimeState, Session, StopReason, WorkState,
};
mod sessions;
#[cfg(test)]
mod tests;
