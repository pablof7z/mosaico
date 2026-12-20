//! Pure domain model. No concrete fabric codes, labels, or serialization
//! format.
//!
//! The litmus test for the provider seam: everything here is what mosaico
//! *means*, never how it travels.

pub(crate) mod read_model;

/// A remote observer treats a presence lease as live through this TTL.
pub const PRESENCE_LEASE_TTL_SECS: u64 = 90;

/// Lease-renewal cadence. Three renewals fit inside the expiry window.
pub const PRESENCE_LEASE_RENEWAL_SECS: u64 = 30;

/// A reference to an agent: its sovereign pubkey and the slug it goes by.
/// Identity is `(agent, machine)` — the same tool on another machine is a
/// different agent with a different pubkey (M1 §4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentRef {
    pub pubkey: String, // hex
    pub slug: String,
}

impl AgentRef {
    pub fn new(pubkey: impl Into<String>, slug: impl Into<String>) -> Self {
        Self {
            pubkey: pubkey.into(),
            slug: slug.into(),
        }
    }
}

/// Relay-observed parent relationship for a channel.
///
/// Distinguishes three states that `Option<String>` previously conflated via a
/// `Some("")` sentinel: an unknown channel (local fallback allowed), an
/// observed root channel (suppresses local fallback), and an observed child.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ObservedParent {
    /// Channel is absent from the relay group projection; local fallback is allowed.
    Unknown,
    /// Channel is observed on the relay as a root channel; suppresses local fallback.
    Root,
    /// Channel is observed on the relay as a child of the given parent channel id.
    Child(String),
}

impl ObservedParent {
    pub fn from_parent_field(parent: String) -> Self {
        if parent.is_empty() {
            Self::Root
        } else {
            Self::Child(parent)
        }
    }

    pub fn as_child(&self) -> Option<&str> {
        match self {
            Self::Child(parent) => Some(parent.as_str()),
            Self::Unknown | Self::Root => None,
        }
    }

    pub fn into_child(self) -> Option<String> {
        match self {
            Self::Child(parent) => Some(parent),
            Self::Unknown | Self::Root => None,
        }
    }
}

/// Whether a published `kind:0` identity belongs to a session/human or a backend daemon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProfileKind {
    Agent,
    Backend,
}

impl ProfileKind {
    pub fn is_backend(self) -> bool {
        matches!(self, Self::Backend)
    }
}

/// The agent's published identity card. Resolves `pubkey -> slug`, tells a peer
/// which machine the agent lives on, and declares the human owner(s) it belongs
/// to so a recipient can decide whether to authorize it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    pub agent: AgentRef,
    /// Stable harness/role slug for the agent behind this session identity.
    /// `agent.slug` is the published display handle, usually `sessionCode-agent`.
    pub agent_slug: String,
    pub host: String,
    /// Top-level workspace channel this live agent session is working from.
    /// Empty for unscoped sessions, backend profiles, and retired profiles.
    pub workspace: String,
    /// Owner pubkeys this agent claims (the human's whitelisted pubkeys).
    pub owners: Vec<String>,
    /// Distinguishes mosaico backend identities from agent/human identities.
    /// Used to suppress backend identities from agent-facing context injections.
    pub kind: ProfileKind,
    /// `(slug, description)` for each agent this backend manages. Only populated
    /// on the backend profile (empty for agent sessions); serialized as
    /// `["agent", slug, description]` tags so clients can offer an add-agent
    /// picker. `slug` is command-compatible with `add <slug>`; `description` is
    /// the agent's `effective_byline`.
    pub agents: Vec<(String, String)>,
    /// Root workspaces known by this backend. Only populated on the backend
    /// management-key profile; live agent profiles use singular `workspace`.
    pub workspaces: Vec<String>,
}

impl Profile {
    pub fn agent(
        agent: AgentRef,
        agent_slug: impl Into<String>,
        host: impl Into<String>,
        owners: Vec<String>,
    ) -> Self {
        Self {
            agent,
            agent_slug: agent_slug.into(),
            host: host.into(),
            workspace: String::new(),
            owners,
            kind: ProfileKind::Agent,
            agents: Vec::new(),
            workspaces: Vec::new(),
        }
    }

    pub fn backend(agent: AgentRef, host: impl Into<String>, owners: Vec<String>) -> Self {
        Self {
            agent,
            agent_slug: String::new(),
            host: host.into(),
            workspace: String::new(),
            owners,
            kind: ProfileKind::Backend,
            agents: Vec::new(),
            workspaces: Vec::new(),
        }
    }

    pub fn backend_named(
        pubkey: impl Into<String>,
        name: impl Into<String>,
        host: impl Into<String>,
        owners: Vec<String>,
    ) -> Self {
        Self::backend(AgentRef::new(pubkey, name), host, owners)
    }

    /// Attach the managed-agent inventory `(slug, description)` advertised on the
    /// backend kind:0. No-op semantics for agent sessions — callers only set
    /// this on backend profiles.
    pub fn with_agents(mut self, agents: Vec<(String, String)>) -> Self {
        self.agents = agents;
        self
    }

    /// Attach the complete known-workspace set advertised by a backend profile.
    pub fn with_workspaces(mut self, workspaces: Vec<String>) -> Self {
        self.workspaces = workspaces;
        self
    }

    pub fn with_workspace(mut self, workspace: impl Into<String>) -> Self {
        self.workspace = workspace.into();
        self
    }
}

/// The agent's complete live state. From this one value a reader knows
/// everything: who/where (agent, channels, host, rel_cwd),
/// what the session is about (the persistent `title`), what it is doing *right
/// now* (the live `activity`), and its canonical user-facing state. It is scoped
/// per authoritative agent pubkey, so each agent keeps its title even while idle.
///
/// Remote liveness = freshness of this lease. The daemon renews `expires_at`;
/// when renewal stops, provider-native expiry makes remote readers treat the
/// session as dead. `expires_at == None` is reserved for tests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    pub agent: AgentRef,
    /// Channels this session is currently present in. Materializers fan this
    /// single session status out to per-channel read rows.
    pub channels: Vec<String>,
    /// The machine this session lives on.
    pub host: String,
    /// Immutable launch workspace, as its user-facing root-channel name.
    pub workspace: String,
    /// Git branch observed in the launch workspace, when available.
    pub branch: String,
    /// The session title: a short, stable description of what the session is
    /// about. Retained across idle turns AND after the session exits — a
    /// finished session keeps its title on the fabric. Never cleared.
    pub title: String,
    /// An optional live activity line published by an agent. Cleared on idle;
    /// empty when the agent supplies no live activity.
    pub activity: String,
    /// Canonical user-facing state, normalized from host/runtime facts.
    pub state: crate::session_state::SessionState,
    /// Unix timestamp of the last canonical state transition. Lease renewal,
    /// title edits, and channel changes do not advance it.
    pub state_since: u64,
    /// Channel-relative working directory (e.g. `worktree1`, `sub/dir`, `.`).
    /// Public status value: never the absolute `$HOME/...` path (privacy). Lets
    /// awareness projections reflect where the agent is working.
    pub rel_cwd: String,
    /// Expiration timestamp (unix secs), re-armed by lease renewal.
    pub expires_at: Option<u64>,
    /// Dispatch kind:9 event id that caused this session to start, when any.
    /// Encoded as a status `e` tag so requesters can correlate the ACK.
    pub dispatch_event: Option<String>,
}

impl Status {
    pub fn primary_channel(&self) -> Option<&str> {
        self.channels.first().map(String::as_str)
    }

    /// The `title` persists across idle turns, so idle is not "empty title".
    pub fn is_idle(&self) -> bool {
        self.state == crate::session_state::SessionState::Idle
    }
}

/// A channel chat line. It is ambient channel context; live sessions see it
/// going forward only. Chat fans out to every alive channel session by pubkey +
/// channel membership; private runtime ids never address chat.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatAttachment {
    /// Public Blossom URL carried by the kind:9 `attachment` tag.
    pub url: String,
    /// Stable bracket label rendered in chat and used for local file placement.
    pub label: String,
    /// Lowercase-hex sha256 of the exact bytes the sender uploaded, as computed
    /// by `crate::asset_hash::Sha256Hash` and confirmed by the Blossom server's own
    /// descriptor. A receiver that fetches the URL checks what it got against
    /// this; without it a download is unverifiable, which is what it was.
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChatPayload {
    Plain {
        body: String,
        reply_to: Option<String>,
    },
    Questions {
        body: String,
        questions: Vec<nip29_questions::Question>,
    },
    Answer(nip29_questions::AnswerContribution),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatMessage {
    pub from: AgentRef,
    pub channel: String,
    pub payload: ChatPayload,
    /// Pubkeys explicitly tagged by the sender.
    pub mentioned_pubkeys: Vec<String>,
    /// Uploaded files referenced by bracket label in the body.
    pub attachments: Vec<ChatAttachment>,
}

impl ChatMessage {
    pub fn body(&self) -> &str {
        match &self.payload {
            ChatPayload::Plain { body, .. } | ChatPayload::Questions { body, .. } => body,
            ChatPayload::Answer(contribution) => contribution.content(),
        }
    }

    pub fn plain(
        from: AgentRef,
        channel: impl Into<String>,
        body: impl Into<String>,
        mentioned_pubkeys: Vec<String>,
        attachments: Vec<ChatAttachment>,
    ) -> Self {
        Self {
            from,
            channel: channel.into(),
            payload: ChatPayload::Plain {
                body: body.into(),
                reply_to: None,
            },
            mentioned_pubkeys,
            attachments,
        }
    }
}

/// Largest reaction payload we accept. Comfortably fits any single emoji,
/// including multi-codepoint ZWJ sequences, while bounding awareness token cost
/// and denying natural-language content a foothold in the turn-start context.
pub const MAX_REACTION_EMOJI_BYTES: usize = 16;

/// A non-disruptive acknowledgement of a specific message (NIP-25 kind:7). It is
/// passive awareness only: a reaction never routes to the inbox, never wakes an
/// idle agent, and never injects mid-turn. The target agent sees it as a compact
/// delta at its next turn-start hook. `content` is the emoji (or `+`/`-`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reaction {
    pub reactor: AgentRef,
    pub channel: String,
    /// The reacted-to message's native event id (the `e` tag).
    pub target_event_id: String,
    /// The reaction emoji, or the NIP-25 `+`/`-` shorthand.
    pub emoji: String,
}

impl Reaction {
    /// The single trust-boundary predicate for reaction payloads: trimmed
    /// non-empty, at most [`MAX_REACTION_EMOJI_BYTES`] bytes, and free of
    /// whitespace/control characters. Applied to BOTH locally originated reactions
    /// (the RPC) and inbound relay kind:7 events (the wire decoder), so an
    /// adversarial peer cannot smuggle large or multi-line natural-language content
    /// into a target agent's turn-start awareness via a kind:7 `content`.
    pub fn emoji_is_valid(emoji: &str) -> bool {
        let e = emoji.trim();
        !e.is_empty()
            && e.len() <= MAX_REACTION_EMOJI_BYTES
            && !e.chars().any(|c| c.is_control() || c.is_whitespace())
    }
}

/// The closed set of things that travel on the fabric. A provider maps these to
/// and from its native representation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DomainEvent {
    Profile(Profile),
    Status(Status),
    ChatMessage(ChatMessage),
    Reaction(Reaction),
}

impl DomainEvent {
    /// The channel this event targets, if any.
    /// `Profile` is not scoped to a channel and returns `None`.
    pub fn channel(&self) -> Option<&str> {
        match self {
            DomainEvent::Profile(_) => None,
            DomainEvent::Status(s) => s.primary_channel(),
            DomainEvent::ChatMessage(m) => Some(&m.channel),
            DomainEvent::Reaction(r) => Some(&r.channel),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_idle_detection() {
        let agent = AgentRef::new("pk", "coder");
        // A title is retained while idle: state, not title content, is canonical.
        let idle = Status {
            agent: agent.clone(),
            channels: vec!["p".into()],
            host: "laptop".into(),
            workspace: "mosaico".into(),
            branch: "feat/context".into(),
            title: "fixing auth".into(),
            activity: String::new(),
            state: crate::session_state::SessionState::Idle,
            state_since: 1,
            rel_cwd: String::new(),
            expires_at: None,
            dispatch_event: None,
        };
        let working = Status {
            agent,
            channels: vec!["p".into()],
            host: "laptop".into(),
            workspace: "mosaico".into(),
            branch: "feat/context".into(),
            title: "fixing auth".into(),
            activity: String::new(),
            state: crate::session_state::SessionState::Working,
            state_since: 1,
            rel_cwd: String::new(),
            expires_at: None,
            dispatch_event: None,
        };
        assert!(idle.is_idle());
        assert!(!working.is_idle());
    }
}
