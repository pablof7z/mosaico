use super::super::search::ChannelSearchArgs;
use clap::{Args, Subcommand};

/// Every channel-taking argument requires a full absolute path
/// (`#workspace/child`) — never a bare name or opaque channel id.
/// Fast, same-process rejection instead of a daemon round trip.
///
/// Always quote channel paths in the shell (`'#fava/reviews'`) so `#…` is not
/// treated as a comment. When the name is missing entirely, prefer
/// [`crate::channel_ref::MISSING_CHANNEL_NAME_HINT`].
pub(in crate::cli) fn parse_channel_path(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(crate::channel_ref::MISSING_CHANNEL_NAME_HINT.to_string());
    }
    let prefix = crate::channel_ref::CHANNEL_PATH_PREFIX;
    if !trimmed.starts_with(prefix) {
        return Err(format!(
            "channel must be a full path starting with \"{prefix}\", e.g. #workspace/child \
             (got {raw:?}); quote it in the shell so '#' is not a comment, e.g. '#channel'"
        ));
    }
    Ok(trimmed.to_string())
}

/// `channel add` targets. Exactly one of two shapes: a human member by id
/// (two positionals `<id> <channel>`) or an existing session pulled in
/// (`--session <npub|hex|current-handle> <channel>`). Session mode takes ONE positional
/// (the channel); human mode takes TWO. `--admin` is human-only; `--message`
/// posts a chat mentioning the brought-online session and is valid only with
/// `--session`.
#[derive(Args)]
pub(in crate::cli) struct AddArgs {
    /// Human mode: the member id (hex pubkey, npub, or nip05). Session mode: the
    /// full channel path (e.g. #workspace/child) to add into. Quote paths in the
    /// shell: `'#workspace/child'`.
    #[arg(value_name = "ID_OR_CHANNEL")]
    pub(in crate::cli::admin) first: Option<String>,
    /// Human mode only: the full channel path (second positional).
    #[arg(value_name = "CHANNEL")]
    pub(in crate::cli::admin) second: Option<String>,
    /// Pull an exact existing session by npub/hex or its current handle.
    #[arg(long, value_name = "HANDLE", conflicts_with = "admin")]
    pub(in crate::cli::admin) session: Option<String>,
    /// Grant admin rather than member. Human target only.
    #[arg(long)]
    pub(in crate::cli::admin) admin: bool,
    /// Also post a chat line into the channel mentioning the brought-online
    /// session. Literal `\n` sequences become line breaks. Valid only with
    /// `--session`.
    #[arg(long, value_name = "TEXT")]
    pub(in crate::cli::admin) message: Option<String>,
}

/// Subgroup task channels under a root (child channels).
#[derive(Subcommand)]
pub(in crate::cli) enum ChannelAction {
    /// Add a member to a channel: a human by id or an existing session
    /// (`--session <npub|hex|current-handle>`).
    Add(AddArgs),
    /// Read channel chat history.
    Read {
        /// Read one exact message by id; returns the full untruncated body.
        #[arg(long = "id")]
        id: Option<String>,
        /// Only show messages after this time (unix timestamp or duration like "1h").
        #[arg(long)]
        since: Option<String>,
        /// Maximum messages to print.
        #[arg(long)]
        limit: Option<u64>,
        /// Skip this many messages after ordering/filtering.
        #[arg(long)]
        offset: Option<u64>,
        /// Page from the newest messages; output remains chronological.
        #[arg(long)]
        tail: bool,
        /// Keep the channel reader open and print new messages as they arrive.
        #[arg(long)]
        live: bool,
        /// Full channel path (e.g. #workspace/child). Quote in the shell:
        /// `'#workspace/child'`. Required when this session is joined to more
        /// than one channel; inferred only when exactly one joined channel
        /// exists. No inference is possible when the joined set is empty. Must
        /// already be joined when given explicitly.
        #[arg(long, value_parser = parse_channel_path)]
        channel: Option<String>,
    },
    /// Search messages in the daemon's current Nostr runtime view.
    Search(ChannelSearchArgs),
    /// Send a chat line to a joined channel. Reads body from arg, --message, or stdin.
    Send {
        /// Message body. Positional or --message text expands literal `\n`;
        /// piped stdin is used verbatim.
        #[arg(value_name = "MESSAGE")]
        message: Option<String>,
        #[arg(long = "message", value_name = "MESSAGE")]
        message_flag: Option<String>,
        /// Upload FILE to Blossom, or use LABEL=FILE for a custom bracket
        /// label. Absent labels are appended to the message. Repeat for files.
        #[arg(
            long = "attach",
            value_name = "FILE|LABEL=FILE",
            value_parser = crate::attachment::parse_spec
        )]
        attachments: Vec<crate::attachment::Attachment>,
        /// Agent to tag in the message. Repeat to tag multiple agents. The
        /// visible `nostr:npub...` address prefix is added automatically; do
        /// not repeat the agent label at the start of the message.
        #[arg(long = "tag", value_name = "AGENT")]
        tags: Vec<String>,
        /// Publish intentional mention-like or `Name:` text without notices.
        #[arg(long)]
        force: bool,
        /// Full channel path (e.g. #workspace/child). Quote in the shell:
        /// `'#workspace/child'`. Required when this session is joined to more
        /// than one channel; inferred only when exactly one joined channel
        /// exists. No inference is possible when the joined set is empty. Must
        /// already be joined when given explicitly.
        #[arg(long, value_parser = parse_channel_path)]
        channel: Option<String>,
        /// Block for up to SECONDS until a correlated reply arrives.
        #[arg(long, value_name = "SECONDS", value_parser = crate::cli::messaging::parse_wait_seconds)]
        wait: Option<u64>,
    },
    /// Post a structured question (single-choice, multiple-choice, or freeform) to a joined channel.
    Ask {
        /// Optional message body introducing the question(s). Defaults to the first question title.
        #[arg(value_name = "MESSAGE")]
        message: Option<String>,
        #[arg(long = "message", value_name = "MESSAGE")]
        message_flag: Option<String>,
        /// Full questions JSON array (or @PATH, or - for stdin).
        #[arg(long = "questions-json", value_name = "JSON|@PATH|-")]
        questions_json: Option<String>,
        /// Question identifier (defaults to "q1" when using --title).
        #[arg(long, value_name = "ID")]
        id: Option<String>,
        /// Single-question title (alternative to --questions-json).
        #[arg(long, value_name = "QUESTION")]
        title: Option<String>,
        /// Short label for the question (<= 40 chars).
        #[arg(long = "short-title", value_name = "LABEL")]
        short_title: Option<String>,
        /// Optional longer description for the question.
        #[arg(long, value_name = "DESC")]
        description: Option<String>,
        /// Choice option: LABEL, ID=LABEL, or ID=LABEL::DESCRIPTION. Repeat for multiple options.
        #[arg(long = "option", value_name = "LABEL|ID=LABEL|ID=LABEL::DESC")]
        options: Vec<String>,
        /// Allow selecting multiple options.
        #[arg(long, conflicts_with = "freeform")]
        multiple: bool,
        /// Ask for a freeform text answer (no --option flags).
        #[arg(long, conflicts_with = "multiple")]
        freeform: bool,
        /// Agent to tag in the message. Repeat to tag multiple agents.
        #[arg(long = "tag", value_name = "AGENT")]
        tags: Vec<String>,
        /// Publish intentional mention-like or `Name:` text without notices.
        #[arg(long)]
        force: bool,
        /// Full channel path (e.g. #workspace/child). Quote in the shell.
        #[arg(long, value_parser = parse_channel_path)]
        channel: Option<String>,
        /// Block for up to SECONDS (default 300) until an answer arrives.
        #[arg(
            long,
            value_name = "SECONDS",
            num_args = 0..=1,
            default_missing_value = "300",
            value_parser = crate::cli::messaging::parse_wait_seconds
        )]
        wait: Option<u64>,
    },
    /// Answer a structured question message by event id or 6-char prefix.
    Answer {
        /// Event id or 6-character prefix of the question message.
        id: String,
        /// Structured answer pair: QID=VALUE. Repeat the same QID for multiple-choice values.
        #[arg(long = "answer", value_name = "QID=VALUE")]
        answers: Vec<String>,
        /// Full answers JSON array (or @PATH, or - for stdin).
        #[arg(long = "answers-json", value_name = "JSON|@PATH|-")]
        answers_json: Option<String>,
        /// Optional custom readable content override.
        #[arg(long, value_name = "TEXT")]
        content: Option<String>,
        /// Print full JSON response.
        #[arg(long)]
        json: bool,
    },
    /// Reply to a specific channel message by short id.
    Reply {
        /// 6-character message id.
        id: String,
        /// Reply body. Positional or --message text expands literal `\n`;
        /// piped stdin is used verbatim.
        #[arg(value_name = "MESSAGE")]
        message: Option<String>,
        #[arg(long = "message", value_name = "MESSAGE")]
        message_flag: Option<String>,
        /// Upload FILE to Blossom, or use LABEL=FILE for a custom bracket
        /// label. Absent labels are appended to the message. Repeat for files.
        #[arg(
            long = "attach",
            value_name = "FILE|LABEL=FILE",
            value_parser = crate::attachment::parse_spec
        )]
        attachments: Vec<crate::attachment::Attachment>,
    },
    /// React to a specific channel message with an emoji (a non-disruptive ACK).
    /// Unlike a chat reply, a reaction NEVER interrupts the target's turn — it
    /// surfaces as compact awareness at their next turn start. Use it for a bare
    /// acknowledgement ("got it", 👍, ✅) instead of sending a chat line.
    React {
        /// 6-character message id.
        id: String,
        /// The reaction emoji (e.g. 👍 ✅ 👀 🎉) or `+`/`-`.
        #[arg(value_name = "EMOJI")]
        emoji: String,
    },
    /// Create one channel at an explicit path. When run as an agent, creation
    /// additively joins the new channel without leaving any existing channels.
    /// If `--agent slug@backend` targets are named, one kind:9
    /// orchestration event asks those backends to add their agents.
    Create {
        /// Full absolute path of the channel to create, e.g.
        /// `'#workspace/epic/planning'`. Quote the path so the shell does not
        /// treat `#…` as a comment. The parent chain (everything but the last
        /// segment) must already exist; only the final segment is minted.
        #[arg(value_name = "PATH", value_parser = parse_channel_path)]
        path: String,
        /// Short, stable channel description (max 80 chars), not status text.
        #[arg(long, value_parser = crate::channel_about::parse_channel_about)]
        about: String,
        /// Optional, repeatable `slug@backend`. Omit to create an empty channel.
        #[arg(long = "agent", value_name = "SLUG@BACKEND")]
        agents: Vec<String>,
    },
    /// Edit metadata on an existing subgroup task channel.
    Edit {
        /// Full channel path (e.g. #workspace/child). Quote in the shell.
        #[arg(value_parser = parse_channel_path)]
        channel: String,
        /// New durable channel description.
        #[arg(long, value_parser = crate::channel_about::parse_channel_about)]
        about: String,
    },
    /// List the channel forest. From an agent session, your own and joined
    /// workspaces expand while other known workspaces stay compact. From a
    /// non-agent interactive terminal with no flags, opens the channel manager
    /// TUI (navigate, edit about, delete).
    List {
        /// Expand only this workspace. Useful outside an agent session.
        #[arg(
            long,
            value_name = "WORKSPACE",
            conflicts_with_all = ["all", "recursive"]
        )]
        workspace: Option<String>,
        /// Show every workspace root as a compact inventory.
        #[arg(short = 'a', long, conflicts_with = "recursive")]
        all: bool,
        /// Expand every known workspace and channel, including unjoined ones.
        #[arg(short = 'r', long)]
        recursive: bool,
    },
    /// Register the current directory as a mosaico workspace. Maps
    /// the directory's basename as a slug in `~/.mosaico/workspaces.json` so a
    /// non-git directory resolves to a workspace. Refuses if the slug is already
    /// mapped to a different path; pass `--force` to overwrite. No-op if the
    /// slug already maps to this exact path.
    Init {
        /// Overwrite an existing slug->path mapping that points elsewhere.
        #[arg(long)]
        force: bool,
    },
    /// Join a channel for passive context and direct-mention delivery.
    Join {
        /// Full channel path (e.g. #workspace/child). Quote in the shell.
        #[arg(value_parser = parse_channel_path)]
        channel: String,
    },
    /// Stop listening to a passively joined channel.
    Leave {
        /// Full channel path (e.g. #workspace/child). Quote in the shell.
        #[arg(value_parser = parse_channel_path)]
        channel: String,
    },
    /// Mark a channel archived and remove all non-admin members.
    Archive {
        /// Full channel path (e.g. #workspace/child). Quote in the shell.
        #[arg(value_parser = parse_channel_path)]
        channel: String,
    },
}

#[cfg(test)]
mod tests;
