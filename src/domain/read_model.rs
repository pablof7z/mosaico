//! Pure relay read-model DTOs projected from the current NIP-29 view.
//!
//! These structs carry relay-owned data only (never SQLite persistence), so
//! `fabric::nip29::view` can build them without depending on `state`.

use crate::domain::ProfileKind;

/// kind:0 metadata for any pubkey.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    pub pubkey: String,
    pub name: String,
    pub slug: String,
    pub agent_slug: String,
    pub host: String,
    pub kind: ProfileKind,
    pub agents: Vec<(String, String)>,
    pub workspaces: Vec<String>,
    pub updated_at: u64,
}

/// kind:30315 current activity for one agent session in one channel, projected
/// from the exact Nostr runtime subscription level. Nostr runtime applies
/// replacement and NIP-40 removal before this value reaches Mosaico.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    pub pubkey: String,
    pub channel_h: String,
    pub slug: String,
    pub title: String,
    pub activity: String,
    /// Immutable launch workspace advertised by the remote session.
    pub workspace: String,
    /// Launch branch when known; empty for non-git or older peers.
    pub branch: String,
    pub state: crate::session_state::SessionState,
    pub state_since: u64,
    pub last_seen: u64,
    pub updated_at: u64,
    pub expiration: u64,
}

impl Status {
    /// Whether this status is an active heartbeat: a live state carrying a
    /// NIP-40 expiration. The view only holds unexpired events, and a status
    /// without an expiration never lapses, so it is not a heartbeat. This is
    /// the one presence fact for every session, local or remote.
    pub(crate) fn is_heartbeat(&self) -> bool {
        self.state.is_live() && self.expiration != 0
    }
}

/// A verbatim relay event projected from Nostr runtime's current subscription level.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelayEvent {
    pub id: String,
    pub kind: u32,
    pub pubkey: String,
    pub created_at: u64,
    pub channel_h: String,
    pub d_tag: String,
    pub content: String,
    pub tags_json: String,
}

/// Current kind:9 row projected from Nostr runtime. The author's pubkey is the sole
/// sender identity; Mosaico does not persist message history.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub message_id: String,
    pub channel_h: String,
    pub author_pubkey: String,
    pub body: String,
    pub created_at: u64,
    pub attachment_dir: String,
    pub questions: Vec<nip29_questions::Question>,
    pub answer: Option<nip29_questions::AnswerContribution>,
}

/// One observed `p`-tag recipient on a kind:9 message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageRecipient {
    pub message_id: String,
    pub recipient_pubkey: String,
}

pub const CHANNEL_ABOUT_MAX_CHARS: usize = 80;
pub const ARCHIVED_CHANNEL_ABOUT_PREFIX: &str = "[ARCHIVED]";

pub fn is_archived_channel_about(about: &str) -> bool {
    about.starts_with(ARCHIVED_CHANNEL_ABOUT_PREFIX)
}

pub fn archived_channel_about(about: &str) -> String {
    let archived = if is_archived_channel_about(about) {
        about.to_string()
    } else if about.trim().is_empty() {
        ARCHIVED_CHANNEL_ABOUT_PREFIX.to_string()
    } else {
        format!("{ARCHIVED_CHANNEL_ABOUT_PREFIX} {about}")
    };
    archived.chars().take(CHANNEL_ABOUT_MAX_CHARS).collect()
}

/// kind:39000 group metadata. A channel is the one abstraction; `parent` is the
/// only distinction (`""` = a root channel at the top of the tree).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Channel {
    pub channel_h: String,
    pub name: String,
    pub about: String,
    pub parent: String,
    pub created_at: u64,
    pub updated_at: u64,
}

impl Channel {
    /// The channel's human display name, if it has one — the single source of
    /// truth for "is this channel named?".
    ///
    /// A ROOT channel (`parent` empty) keeps the workspace slug as its durable
    /// NIP-29 group id and uses `general` as its human channel name.
    /// A session/task room (`parent` set) whose `name` merely defaulted to its
    /// opaque id is genuinely unnamed. An empty `name` is always unnamed.
    pub fn human_name(&self) -> Option<&str> {
        let name = self.name.trim();
        if name.is_empty() {
            return None;
        }
        if !self.parent.is_empty() && name == self.channel_h {
            return None;
        }
        Some(name)
    }

    pub fn is_archived(&self) -> bool {
        is_archived_channel_about(&self.about)
    }
}

/// kind:39001 (admins) / kind:39002 (members) row. `role` of `"admin"` is the
/// only management authority over the channel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelMember {
    pub channel_h: String,
    pub pubkey: String,
    pub role: String,
}

/// One current NIP-25 reaction plus the target body projected from Nostr runtime.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReactionRow {
    pub reaction_id: String,
    pub target_message_id: String,
    pub channel_h: String,
    pub reactor_pubkey: String,
    pub emoji: String,
    pub created_at: u64,
    /// The reacted-to message body from the same Nostr runtime view. Reactions whose
    /// target is absent are excluded from `ReactionRow` queries.
    pub target_body: String,
}
