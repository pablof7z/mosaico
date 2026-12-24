//! Typed persistence deltas emitted by [`crate::state::memory::MemoryState`].

use crate::state::memory::{
    ChannelResolutionIntentRow, EventClaimRow, HandleLeaseRow, InboxEntry, McpActorAliasRow,
    ProfileRetirementRow, SessionChannelRow,
};
use crate::state::{
    ChannelReadinessAttempt, NativeTurnAttempt, Session, SessionLocator, SessionStanding,
    SessionWakeup, WorkspaceBinding,
};

#[derive(Debug, Clone)]
pub(in crate::state) enum PersistOp {
    UpsertSession(Session),
    TouchSessions(Vec<TouchSessionDelta>),

    UpsertSessionWakeup(SessionWakeup),
    DeleteSessionWakeup(String),

    InsertSessionNotice {
        pubkey: String,
        runtime_generation: u64,
        code: String,
        shown_at: u64,
    },

    UpsertProfileRetirement(ProfileRetirementRow),
    DeleteProfileRetirement(String),
    ResetProfileRetirementBackoff,

    UpsertMcpActorAlias(McpActorAliasRow),

    UpsertSessionChannel(SessionChannelRow),
    DeleteSessionChannel {
        pubkey: String,
        channel_h: String,
    },
    DeleteSessionChannelsForPubkey(String),
    DeleteSessionChannelsForChannel(String),

    InsertEventArrival {
        sequence: i64,
        event_id: String,
    },
    DeleteEventArrivals(Vec<i64>),

    InsertMessageAttachment {
        event_id: String,
        directory: String,
    },

    UpsertSessionStanding(SessionStanding),
    DeleteSessionStandingForChannel(String),

    UpsertSessionLocator(SessionLocator),
    DeleteSessionLocator {
        harness: String,
        locator_kind: String,
        locator_value: String,
    },
    DeleteSessionLocatorsForPubkey(String),

    InsertSessionSigner {
        pubkey: String,
        signer_salt: String,
    },
    DeleteSessionSigner(String),

    UpsertHandleLease(HandleLeaseRow),
    DeleteHandleLease(String),

    UpsertInbox(InboxEntry),
    DeleteInbox {
        event_id: String,
        target_pubkey: String,
    },

    UpsertEventClaim(EventClaimRow),
    DeleteEventClaim {
        event_id: String,
        claim_key: String,
    },

    UpsertWorkspaceRoot(WorkspaceBinding),
    DeleteWorkspaceRoot(String),

    UpsertChannelResolutionIntent(ChannelResolutionIntentRow),
    DeleteChannelResolutionIntentsForChannel(String),

    InsertChannelReadinessAttempt(ChannelReadinessAttempt),
    DeleteChannelReadinessAttempts(Vec<i64>),

    UpsertNativeTurnAttempt(NativeTurnAttempt),
    DeleteNativeTurnAttempts(Vec<i64>),
}

#[derive(Debug, Clone)]
pub(in crate::state) struct TouchSessionDelta {
    pub(in crate::state) pubkey: String,
    pub(in crate::state) last_seen: u64,
    /// Present only when the pubkey currently has a `live = 1` handle lease.
    pub(in crate::state) live_handle: Option<String>,
}
