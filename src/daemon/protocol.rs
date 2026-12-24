//! Wire protocol for a selected-instance daemon (newline-delimited JSON over a UDS).
//!
//! Framing: one JSON object per line. A request carries an `id`, a `method`, and
//! `params`. A response carries the same `id` and either `ok` (single result),
//! `error`, or — for streaming verbs (`tail`) — zero or more `item` frames
//! terminated by an `end` frame. The handshake (`hello`/`welcome`) carries a
//! protocol-version integer so a newer client can detect an older daemon and ask
//! it to exit + re-exec rather than speak a stale protocol.

use serde::{Deserialize, Serialize};
use std::time::Duration;

/// The compiled-in protocol version, bumped when client and daemon RPC
/// contracts must agree.
// Request envelopes now carry required `CallContext` (`caller`, optional
// `trace_id` and `deadline_ms`) and the daemon exposes the lock-free `health` RPC.
pub(crate) const PROTOCOL_VERSION_BASE: u32 = 74;

/// Effective protocol version. A client refuses to talk to a daemon whose
/// protocol differs (older daemon → ask it to exit & respawn; newer daemon →
/// tell the human to restart the session). `$MOSAICO_PROTOCOL` overrides it
/// for tests that need to simulate a binary upgrade (a newer client meeting an
/// older daemon) without two binaries.
pub fn protocol_version() -> u32 {
    std::env::var("MOSAICO_PROTOCOL")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(PROTOCOL_VERSION_BASE)
}

/// Maximum time a spawning client waits for a daemon to become handshake-ready.
pub(crate) const DAEMON_STARTUP_TIMEOUT: Duration = Duration::from_secs(30);
/// Per-connect/read timeout for the daemon hello/welcome handshake.
pub(crate) const DAEMON_HANDSHAKE_IO_TIMEOUT: Duration = Duration::from_secs(2);
/// Short grace period after asking an older daemon to exit before respawning.
pub(crate) const DAEMON_RESPAWN_GRACE: Duration = Duration::from_millis(200);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HandshakeDecision {
    Ready,
    AskOlderDaemonToExit,
    DaemonTooNew {
        daemon_protocol: u32,
        client_protocol: u32,
    },
}

fn compare_protocols(daemon_protocol: u32, client_protocol: u32) -> HandshakeDecision {
    match daemon_protocol.cmp(&client_protocol) {
        std::cmp::Ordering::Equal => HandshakeDecision::Ready,
        std::cmp::Ordering::Less => HandshakeDecision::AskOlderDaemonToExit,
        std::cmp::Ordering::Greater => HandshakeDecision::DaemonTooNew {
            daemon_protocol,
            client_protocol,
        },
    }
}

pub(crate) fn handshake_decision(daemon_protocol: u32) -> HandshakeDecision {
    compare_protocols(daemon_protocol, protocol_version())
}

pub(crate) fn client_hello() -> Hello {
    Hello {
        protocol: protocol_version(),
        client_version: env!("CARGO_PKG_VERSION").to_string(),
    }
}

pub(crate) fn please_exit() -> PleaseExit {
    PleaseExit {
        protocol: protocol_version(),
    }
}

pub(crate) fn daemon_too_new_message(daemon_protocol: u32, client_protocol: u32) -> String {
    format!(
        "daemon protocol {daemon_protocol} is newer than this binary's {client_protocol} — restart your mosaico session (or reinstall)"
    )
}

// ── handshake ────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Hello {
    pub protocol: u32,
    pub client_version: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Welcome {
    pub protocol: u32,
    pub daemon_version: String,
}

// ── requests ───────────────────────────────────────────────────────────────

fn default_empty_object() -> serde_json::Value {
    serde_json::Value::Object(serde_json::Map::new())
}

fn deserialize_params_object<'de, D>(
    deserializer: D,
) -> std::result::Result<serde_json::Value, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let val = serde_json::Value::deserialize(deserializer)?;
    Ok(match val {
        serde_json::Value::Null => default_empty_object(),
        other => other,
    })
}

/// Opaque caller class attached to every daemon RPC request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CallerKind {
    Hook,
    Cli,
    Mcp,
    Pi,
    Probe,
}

/// Execution context propagated across the UDS RPC boundary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallContext {
    pub caller: CallerKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trace_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deadline_ms: Option<u64>,
}

impl CallContext {
    pub fn new(caller: CallerKind) -> Self {
        Self {
            caller,
            trace_id: None,
            deadline_ms: None,
        }
    }
}

/// A single RPC request line: `{"id":1,"method":"who","params":{…},"context":{"caller":"cli"}}`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Request {
    pub id: u64,
    pub method: String,
    #[serde(
        default = "default_empty_object",
        deserialize_with = "deserialize_params_object"
    )]
    pub params: serde_json::Value,
    pub context: CallContext,
}

/// Control frame: a newer client asking an older daemon to exit so it can be
/// re-spawned at the new binary's protocol version.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PleaseExit {
    pub protocol: u32,
}

// ── responses ────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RpcError {
    pub code: String,
    pub message: String,
}

/// Terminal or streaming payload of a single [`Response`] frame.
/// Wire format is flattened onto [`Response`]:
///   - `{"id":1,"ok":...}`
///   - `{"id":1,"error":{"code":...,"message":...}}`
///   - `{"id":1,"item":...}`
///   - `{"id":1,"end":true}`
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ResponsePayload {
    Ok(serde_json::Value),
    Error(RpcError),
    Item(serde_json::Value),
    End(bool),
}

/// One response frame.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Response {
    pub id: u64,
    #[serde(flatten)]
    pub payload: ResponsePayload,
}

impl Response {
    pub fn ok(id: u64, val: serde_json::Value) -> Self {
        Response {
            id,
            payload: ResponsePayload::Ok(val),
        }
    }
    pub fn err(id: u64, code: &str, message: impl Into<String>) -> Self {
        Response {
            id,
            payload: ResponsePayload::Error(RpcError {
                code: code.into(),
                message: message.into(),
            }),
        }
    }
    pub fn item(id: u64, val: serde_json::Value) -> Self {
        Response {
            id,
            payload: ResponsePayload::Item(val),
        }
    }
    pub fn end(id: u64) -> Self {
        Response {
            id,
            payload: ResponsePayload::End(true),
        }
    }
}

/// Error code used when the daemon's protocol is older than the client's; the
/// client treats this as "exit-and-respawn", not a hard failure.
pub const ERR_PROTOCOL_SKEW: &str = "protocol_skew";

/// Error code returned when a request arrives with an already-expired deadline.
pub const ERR_DEADLINE_EXCEEDED: &str = "deadline_exceeded";

// The `who` snapshot DTO is `crate::who_snapshot::WhoSnapshot` (Serialize/
// Deserialize): the daemon serializes the exact struct the CLI renderers
// consume, so `who` output is byte-identical by construction without making
// the daemon depend on CLI presentation modules.
// `agent_inventory` likewise serializes `crate::agent_inventory::AgentInventory`;
// no CLI process reads agent files or harness discovery state.

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protocol_compare_covers_equal_older_and_newer_daemons() {
        assert_eq!(compare_protocols(62, 62), HandshakeDecision::Ready);
        assert_eq!(
            compare_protocols(61, 62),
            HandshakeDecision::AskOlderDaemonToExit
        );
        assert_eq!(
            compare_protocols(63, 62),
            HandshakeDecision::DaemonTooNew {
                daemon_protocol: 63,
                client_protocol: 62
            }
        );
    }

    #[test]
    fn daemon_too_new_message_matches_client_paths() {
        let msg = daemon_too_new_message(58, 57);
        assert!(msg.contains("daemon protocol 58 is newer"));
        assert!(msg.contains("restart your mosaico session"));
    }

    #[test]
    fn response_payload_wire_format_is_flattened_for_external_clients() {
        let ok_null = Response::ok(1, serde_json::Value::Null);
        assert_eq!(
            serde_json::to_value(&ok_null).unwrap(),
            serde_json::json!({"id": 1, "ok": null})
        );
        assert_eq!(
            serde_json::from_str::<Response>(&serde_json::to_string(&ok_null).unwrap()).unwrap(),
            ok_null
        );

        let ok_obj = Response::ok(2, serde_json::json!({"pong": true}));
        assert_eq!(
            serde_json::to_value(&ok_obj).unwrap(),
            serde_json::json!({"id": 2, "ok": {"pong": true}})
        );

        let err = Response::err(3, "bad", "nope");
        assert_eq!(
            serde_json::to_value(&err).unwrap(),
            serde_json::json!({"id": 3, "error": {"code": "bad", "message": "nope"}})
        );
        assert_eq!(
            serde_json::from_str::<Response>(&serde_json::to_string(&err).unwrap()).unwrap(),
            err
        );

        let item = Response::item(4, serde_json::json!({"kind": "progress"}));
        assert_eq!(
            serde_json::to_value(&item).unwrap(),
            serde_json::json!({"id": 4, "item": {"kind": "progress"}})
        );

        let end = Response::end(5);
        assert_eq!(
            serde_json::to_value(&end).unwrap(),
            serde_json::json!({"id": 5, "end": true})
        );
        assert_eq!(
            serde_json::from_str::<Response>(&serde_json::to_string(&end).unwrap()).unwrap(),
            end
        );
    }

    #[test]
    fn omitted_or_null_request_params_default_to_empty_object() {
        let omitted: Request =
            serde_json::from_str(r#"{"id":7,"method":"who","context":{"caller":"cli"}}"#).unwrap();
        assert_eq!(omitted.params, serde_json::json!({}));
        assert_eq!(omitted.context.caller, CallerKind::Cli);
        let explicit_null: Request = serde_json::from_str(
            r#"{"id":8,"method":"who","params":null,"context":{"caller":"hook","deadline_ms":4500}}"#,
        )
        .unwrap();
        assert_eq!(explicit_null.params, serde_json::json!({}));
        assert_eq!(explicit_null.context.caller, CallerKind::Hook);
        assert_eq!(explicit_null.context.deadline_ms, Some(4500));
    }
}
