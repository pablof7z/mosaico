//! A synchronous (blocking) thin client for CLI verbs that are NOT `async`.
//!
//! The async [`super::client::Client`] can't be `block_on`'d from inside the
//! tokio runtime the CLI already runs on (that panics). Sync verbs instead use
//! this plain `std::os::unix::net::UnixStream` client: spawn-if-absent via the
//! same `connect_or_spawn` mechanics is async, so for the blocking path we do a
//! minimal connect-or-spawn against the socket directly. Blocking I/O on a
//! one-shot CLI invocation is fine.

use super::protocol::{
    client_hello, daemon_too_new_message, handshake_decision, please_exit, HandshakeDecision,
    Request, Response, ResponsePayload, Welcome, DAEMON_HANDSHAKE_IO_TIMEOUT, DAEMON_RESPAWN_GRACE,
};
use super::socket_path;
use anyhow::{anyhow, bail, Context, Result};
use std::fmt;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;

const DEFAULT_RESPONSE_IO_TIMEOUT: Duration = Duration::from_secs(2);
const SLOW_RESPONSE_IO_TIMEOUT: Duration = Duration::from_secs(25);

/// Connect to the daemon (spawning if absent), do the handshake, send one
/// request, and return the `ok` payload. Mirrors the async client's behavior
/// including the version-skew exit+respawn, but synchronously.
pub fn call(method: &str, params: serde_json::Value) -> Result<serde_json::Value> {
    call_with_attempt(
        method,
        &params,
        |m, p| try_call(m, p, true),
        super::startup::ensure_daemon_running,
    )
}

fn call_with_attempt<F, S>(
    method: &str,
    params: &serde_json::Value,
    mut attempt: F,
    mut spawn: S,
) -> Result<serde_json::Value>
where
    F: FnMut(&str, &serde_json::Value) -> std::result::Result<Outcome, TryCallFailure>,
    S: FnMut() -> Result<()>,
{
    for _ in 0..5 {
        match attempt(method, params) {
            Ok(Outcome::Ok(v)) => return Ok(v),
            Ok(Outcome::Err(_code, msg)) => bail!("{msg}"),
            Ok(Outcome::DaemonTooNew(msg)) => bail!("{msg}"),
            Ok(Outcome::SkewExit) => {
                std::thread::sleep(DAEMON_RESPAWN_GRACE);
                spawn()?;
            }
            Err(e) => {
                if e.phase == FailurePhase::RequestMayHaveBeenDelivered
                    && !method_policy(method).retry_after_delivery
                {
                    bail!(
                        "daemon call {method} may have been processed, but no response was \
                         received ({e}). Not retrying automatically because the method is not \
                         declared idempotent."
                    );
                }
                spawn()?;
            }
        }
    }
    bail!("could not complete daemon call {method}")
}

/// One-shot call that NEVER spawns the daemon. For high-frequency fail-open
/// surfaces that must render nothing when no daemon is running rather than
/// booting one just to draw a line.
pub fn call_no_spawn(method: &str, params: serde_json::Value) -> Result<serde_json::Value> {
    call_no_spawn_with_attempt(method, &params, |m, p| try_call(m, p, false))
}

/// Ask a running daemon to exit without spawning one. Unlike [`call_no_spawn`],
/// this also sends `please_exit` to an older-protocol daemon so `daemon stop`,
/// `restart`, and `reset-state` can cleanly stop an older running binary.
pub fn request_shutdown_if_running() -> Result<bool> {
    match try_call("shutdown", &serde_json::json!({}), true) {
        Ok(Outcome::Ok(_) | Outcome::SkewExit) => Ok(true),
        Ok(Outcome::Err(_, msg) | Outcome::DaemonTooNew(msg)) => bail!("{msg}"),
        Err(_) => Ok(false),
    }
}

fn call_no_spawn_with_attempt<F>(
    method: &str,
    params: &serde_json::Value,
    mut attempt: F,
) -> Result<serde_json::Value>
where
    F: FnMut(&str, &serde_json::Value) -> std::result::Result<Outcome, TryCallFailure>,
{
    match attempt(method, params).map_err(TryCallFailure::into_error)? {
        Outcome::Ok(v) => Ok(v),
        Outcome::Err(_code, msg) => bail!("{msg}"),
        Outcome::DaemonTooNew(msg) => bail!("{msg}"),
        Outcome::SkewExit => bail!("daemon protocol skew; awaiting respawn"),
    }
}

enum Outcome {
    Ok(serde_json::Value),
    Err(String, String),
    SkewExit,
    DaemonTooNew(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FailurePhase {
    BeforeRequest,
    RequestMayHaveBeenDelivered,
}

#[derive(Debug)]
struct TryCallFailure {
    phase: FailurePhase,
    error: anyhow::Error,
}

impl TryCallFailure {
    fn before(error: anyhow::Error) -> Self {
        Self {
            phase: FailurePhase::BeforeRequest,
            error,
        }
    }

    fn after_request(error: anyhow::Error) -> Self {
        Self {
            phase: FailurePhase::RequestMayHaveBeenDelivered,
            error,
        }
    }

    fn into_error(self) -> anyhow::Error {
        self.error
    }
}

impl fmt::Display for TryCallFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.error.fmt(f)
    }
}

impl std::error::Error for TryCallFailure {}

fn try_call(
    method: &str,
    params: &serde_json::Value,
    request_skew_exit: bool,
) -> std::result::Result<Outcome, TryCallFailure> {
    let stream = UnixStream::connect(socket_path())
        .context("connecting to daemon socket")
        .map_err(TryCallFailure::before)?;
    stream
        .set_read_timeout(Some(DAEMON_HANDSHAKE_IO_TIMEOUT))
        .map_err(|e| TryCallFailure::before(e.into()))?;
    stream
        .set_write_timeout(Some(DAEMON_HANDSHAKE_IO_TIMEOUT))
        .map_err(|e| TryCallFailure::before(e.into()))?;
    let mut w = stream
        .try_clone()
        .map_err(|e| TryCallFailure::before(e.into()))?;
    let mut r = BufReader::new(stream);

    // hello → welcome.
    let hello =
        serde_json::to_string(&client_hello()).map_err(|e| TryCallFailure::before(e.into()))?;
    writeln!(w, "{hello}").map_err(|e| TryCallFailure::before(e.into()))?;
    let mut welcome_line = String::new();
    if r.read_line(&mut welcome_line)
        .map_err(|e| TryCallFailure::before(e.into()))?
        == 0
    {
        return Err(TryCallFailure::before(anyhow!(
            "daemon closed before welcome"
        )));
    }
    let welcome: Welcome =
        serde_json::from_str(welcome_line.trim()).map_err(|e| TryCallFailure::before(e.into()))?;
    match handshake_decision(welcome.protocol) {
        HandshakeDecision::Ready => {}
        HandshakeDecision::AskOlderDaemonToExit => {
            if !request_skew_exit {
                return Ok(Outcome::SkewExit);
            }
            // Older daemon under a newer binary: ask it to exit, then respawn.
            let exit_frame = serde_json::to_string(&please_exit())
                .map_err(|e| TryCallFailure::before(e.into()))?;
            writeln!(w, "{exit_frame}").map_err(|e| TryCallFailure::before(e.into()))?;
            let _ = w.flush();
            return Ok(Outcome::SkewExit);
        }
        HandshakeDecision::DaemonTooNew {
            daemon_protocol,
            client_protocol,
        } => {
            return Ok(Outcome::DaemonTooNew(daemon_too_new_message(
                daemon_protocol,
                client_protocol,
            )));
        }
    }

    // request → response (skipping any streaming `item` progress frames).
    let req = Request {
        id: 1,
        method: method.to_string(),
        params: params.clone(),
    };
    let request = serde_json::to_string(&req).map_err(|e| TryCallFailure::before(e.into()))?;
    writeln!(w, "{request}").map_err(|e| TryCallFailure::after_request(e.into()))?;
    r.get_ref()
        .set_read_timeout(Some(method_policy(method).response_timeout))
        .map_err(|e| TryCallFailure::after_request(e.into()))?;
    loop {
        let mut resp_line = String::new();
        if r.read_line(&mut resp_line)
            .map_err(|e| TryCallFailure::after_request(e.into()))?
            == 0
        {
            return Err(TryCallFailure::after_request(anyhow!(
                "daemon closed the connection"
            )));
        }
        let resp: Response = serde_json::from_str(resp_line.trim())
            .map_err(|e| TryCallFailure::after_request(e.into()))?;
        if resp.id != req.id {
            return Err(TryCallFailure::after_request(anyhow!(
                "response id mismatch: got {}, want {}",
                resp.id,
                req.id
            )));
        }
        match resp.payload {
            ResponsePayload::Item(_) => continue,
            ResponsePayload::Error(err) => return Ok(Outcome::Err(err.code, err.message)),
            ResponsePayload::Ok(val) => return Ok(Outcome::Ok(val)),
            ResponsePayload::End(_) => {
                return Err(TryCallFailure::after_request(anyhow!(
                    "daemon ended stream instead of returning ok"
                )));
            }
        }
    }
}

#[derive(Clone, Copy)]
struct MethodPolicy {
    response_timeout: Duration,
    retry_after_delivery: bool,
}

fn method_policy(method: &str) -> MethodPolicy {
    MethodPolicy {
        response_timeout: match method {
            "pty_spawn" | "channel_members" => SLOW_RESPONSE_IO_TIMEOUT,
            _ => DEFAULT_RESPONSE_IO_TIMEOUT,
        },
        retry_after_delivery: matches!(
            method,
            "ping" | "who" | "my_session" | "pty_status" | "pty_resumable" | "channel_members"
        ),
    }
}

#[cfg(test)]
mod tests;
