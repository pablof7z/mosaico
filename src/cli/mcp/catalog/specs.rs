use super::{Prop, ToolSpec};
use serde_json::{json, Value};

fn question_item_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "id": { "type": "string" },
            "kind": { "type": "string", "enum": ["single_choice", "multiple_choice", "freeform"] },
            "title": { "type": "string" },
            "short_title": { "type": "string" },
            "description": { "type": "string" },
            "options": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "id": { "type": "string" },
                        "title": { "type": "string" },
                        "description": { "type": "string" }
                    },
                    "required": ["id", "title"],
                    "additionalProperties": false
                }
            }
        },
        "required": ["id", "kind", "title"],
        "additionalProperties": false
    })
}

fn answer_item_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "question_id": { "type": "string" },
            "values": {
                "type": "array",
                "items": { "type": "string" }
            }
        },
        "required": ["question_id", "values"],
        "additionalProperties": false
    })
}

pub(super) const SPECS: &[ToolSpec] = &[
    ToolSpec {
        name: "mosaico.skill",
        description: "Load the mosaico agent skill (or a named reference page). \
                      Use before coordinating on the fabric when you lack a local \
                      skill install. Omit name for the entry; name=list for the index; \
                      name=identity-and-capabilities|coordination-guide|… for a page.",
        props: &[Prop::new(
            "name",
            "string",
            "Skill page: omit or \"skill\" for entry; \"list\" for index; or a reference stem.",
        )],
        required: &[],
        read_only: true,
        destructive: false,
    },
    ToolSpec {
        name: "mosaico.my_session",
        description: "Read the current agent session and full mosaico awareness.",
        props: &[],
        required: &[],
        read_only: true,
        destructive: false,
    },
    ToolSpec {
        name: "mosaico.wait",
        description: "Wait for the next matching message without polling. Returns a message or \
                      timeout outcome.",
        props: &[
            Prop::new("seconds", "integer", "Maximum seconds to wait."),
            Prop::new("channels", "array", "Optional joined channels to watch."),
            Prop::new("from", "array", "Optional human or agent author filters; matches any value."),
        ],
        required: &["seconds"],
        read_only: true,
        destructive: false,
    },
    ToolSpec {
        name: "mosaico.channel_list",
        description: "List the caller-aware workspace/channel forest with public paths. By \
                      default, own and joined workspaces are expanded and other workspaces are \
                      compact.",
        props: &[
            Prop::new(
                "workspace",
                "string",
                "Expand only this workspace root. Mutually exclusive with all and recursive.",
            ),
            Prop::new(
                "all",
                "boolean",
                "Return every workspace root as a compact inventory.",
            ),
            Prop::new(
                "recursive",
                "boolean",
                "Expand every known workspace and channel, including unjoined ones.",
            ),
        ],
        required: &[],
        read_only: true,
        destructive: false,
    },
    ToolSpec {
        name: "mosaico.channel_read",
        description: "Read recent messages from a channel.",
        props: &[
            Prop::new(
                "channel",
                "string",
                "Full channel path (#workspace/child). Must already be joined.",
            ),
            Prop::new("limit", "integer", "Maximum messages to return."),
            Prop::new("since", "string", "Unix timestamp or duration like 2h."),
            Prop::new("id", "string", "Read one message by id prefix."),
        ],
        required: &[],
        read_only: true,
        destructive: false,
    },
    ToolSpec {
        name: "mosaico.channel_search",
        description: "Search messages in the daemon's current Nostr runtime view, newest first.",
        props: &[
            Prop::new("from", "array", "Author identities; matches any value."),
            Prop::new(
                "to",
                "array",
                "Explicit recipient identities; matches any value.",
            ),
            Prop::new(
                "contains",
                "array",
                "Case-insensitive literal body substrings; matches any value.",
            ),
            Prop::new(
                "channels",
                "array",
                "Channel subtrees. Omit, or pass #, for every currently observed channel.",
            ),
            Prop::new("since", "string", "Unix timestamp or duration like 2h."),
            Prop::new("until", "string", "Unix timestamp or duration like 2h."),
            Prop::new("limit", "integer", "Maximum messages to return."),
            Prop::new(
                "cursor",
                "string",
                "Opaque cursor from an earlier page. Use alone; it contains the query.",
            ),
        ],
        required: &[],
        read_only: true,
        destructive: false,
    },
    ToolSpec {
        name: "mosaico.channel_send",
        description: "Send a message to a channel.",
        props: &[
            Prop::new("message", "string", "Message body."),
            Prop::new(
                "tags",
                "array",
                "Agent names to tag. Mosaico adds each mention; do not prefix the message with the agent name.",
            ),
            Prop::new(
                "force",
                "boolean",
                "Publish intentional mention-like or Name: text without notices.",
            ),
            Prop::new(
                "channel",
                "string",
                "Full channel path (#workspace/child). Must already be joined.",
            ),
            Prop::new(
                "seconds",
                "integer",
                "After sending, wait this many seconds for a correlated reply.",
            ),
            Prop::new(
                "reply_to",
                "string",
                "Reply to this message id (short prefix from channel_read). \
                 Threads the reply onto the original message and routes it to \
                 that channel; tags/force/channel are ignored when set.",
            ),
        ],
        required: &["message"],
        read_only: false,
        destructive: false,
    },
    ToolSpec {
        name: "mosaico.channel_ask",
        description: "Post a structured question (single_choice, multiple_choice, or freeform) \
                      to a channel, optionally waiting for a structured answer or human reply.",
        props: &[
            Prop::new("message", "string", "Message body introducing the question(s)."),
            Prop::array_of(
                "questions",
                "1..=3 structured question objects ({id, kind, title, short_title?, description?, options?}).",
                question_item_schema,
            ),
            Prop::new(
                "channel",
                "string",
                "Full channel path (#workspace/child). Must already be joined.",
            ),
            Prop::new(
                "tags",
                "array",
                "Agent names to tag in the message.",
            ),
            Prop::new(
                "force",
                "boolean",
                "Publish intentional mention-like or Name: text without notices.",
            ),
            Prop::new(
                "seconds",
                "integer",
                "After posting, wait this many seconds for a correlated answer or reply.",
            ),
        ],
        required: &["message", "questions"],
        read_only: false,
        destructive: false,
    },
    ToolSpec {
        name: "mosaico.channel_answer",
        description: "Submit a structured answer to a question-bearing channel message.",
        props: &[
            Prop::new("id", "string", "Question message id (full hex or 6+ char prefix)."),
            Prop::array_of(
                "answers",
                "Array of {question_id, values} objects answering the target message's questions.",
                answer_item_schema,
            ),
            Prop::new(
                "content",
                "string",
                "Optional custom readable summary text; auto-generated when omitted.",
            ),
        ],
        required: &["id", "answers"],
        read_only: false,
        destructive: false,
    },
    ToolSpec {
        name: "mosaico.channel_create",
        description: "Create and join a task channel.",
        props: &[
            Prop::new(
                "channel",
                "string",
                "Full absolute path for the new leaf (#workspace/epic/child).",
            ),
            Prop::new("about", "string", "Short stable channel description."),
            Prop::new("agents", "array", "Agent targets: slug for local agents, slug@backend for remote agents."),
        ],
        required: &["channel", "about"],
        read_only: false,
        destructive: false,
    },
    ToolSpec {
        name: "mosaico.react",
        description: "React to a specific message with an emoji — a non-disruptive \
                      acknowledgement that never interrupts the target's turn. Prefer \
                      this over a chat reply for a bare ack (\"got it\", 👍, ✅).",
        props: &[
            Prop::new("id", "string", "Target message id (6-char prefix)."),
            Prop::new("emoji", "string", "Reaction emoji (e.g. 👍 ✅ 👀) or +/-."),
        ],
        required: &["id", "emoji"],
        read_only: false,
        destructive: false,
    },
    ToolSpec {
        name: "mosaico.dispatch",
        description: "Start a new fabric agent session and join it to channels. \
                      Use to bring a capability online that is not already present; \
                      prefer messaging an existing session that already owns the work.",
        props: &[
            Prop::new(
                "target",
                "string",
                "Agent slug, or slug@backend for remote agents.",
            ),
            Prop::new("workspace", "string", "Workspace/root channel to run in."),
            Prop::new(
                "channels",
                "array",
                "Fully-qualified channels to join. Defaults to the workspace root.",
            ),
            Prop::new(
                "message",
                "string",
                "Opening message delivered after the new session ACKs.",
            ),
        ],
        required: &["target", "workspace", "message"],
        read_only: false,
        destructive: false,
    },
    channel_tool(
        "mosaico.channel_join",
        "Join a channel for passive context.",
        false,
    ),
    channel_tool(
        "mosaico.channel_leave",
        "Leave a passively joined channel.",
        true,
    ),
];

const CHANNEL_PROPS: &[Prop] = &[Prop::new(
    "channel",
    "string",
    "Full channel path (#workspace/child).",
)];

const fn channel_tool(
    name: &'static str,
    description: &'static str,
    destructive: bool,
) -> ToolSpec {
    ToolSpec {
        name,
        description,
        props: CHANNEL_PROPS,
        required: &["channel"],
        read_only: false,
        destructive,
    }
}
