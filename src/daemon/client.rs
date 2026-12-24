//! Thin client: connect to the selected daemon, spawning it if absent.
//!
//! Mechanics (docs/daemon-design.md §4):
//!   - try to connect to the UDS; if it answers, handshake and use it.
//!   - else acquire the startup `flock`, re-check (a racer may have just bound),
//!     reclaim a stale socket if present, spawn a detached daemon, release the
//!     lock, and poll-connect.
//!   - handshake carries a protocol version; a newer client that finds an older
//!     daemon asks it to exit, then respawns the new binary's daemon.

use super::protocol::{
    client_hello, daemon_too_new_message, handshake_decision, please_exit, CallContext, CallerKind,
    HandshakeDecision, Request, Response, ResponsePayload, Welcome, DAEMON_HANDSHAKE_IO_TIMEOUT,
    DAEMON_RESPAWN_GRACE,
};
use super::socket_path;
use anyhow::{bail, Context, Result};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{
    unix::{OwnedReadHalf, OwnedWriteHalf},
    UnixStream,
};

async fn spawn_daemon_if_absent() -> Result<()> {
    tokio::task::spawn_blocking(super::startup::ensure_daemon_running)
        .await
        .context("daemon startup task panicked")?
}

/// A live connection to the daemon, post-handshake.
pub struct Client {
    reader: BufReader<OwnedReadHalf>,
    writer: OwnedWriteHalf,
    next_id: u64,
    caller: CallerKind,
}

impl Client {
    /// Connect to the running daemon, spawning one (and re-execing on version
    /// skew) as needed. Defaults to [`CallerKind::Cli`].
    pub async fn connect_or_spawn() -> Result<Client> {
        Self::connect_or_spawn_as(CallerKind::Cli).await
    }

    /// Connect to the running daemon with an explicit [`CallerKind`], spawning
    /// one (and re-execing on version skew) as needed.
    pub async fn connect_or_spawn_as(caller: CallerKind) -> Result<Client> {
        let mut last_err: Option<anyhow::Error> = None;
        for _ in 0..5 {
            match Self::try_connect_handshake(true, caller).await {
                Ok(ConnectOutcome::Ready(c)) => return Ok(c),
                Ok(ConnectOutcome::SkewExitRequested) => {
                    // The old daemon is exiting; let it release the socket, then
                    // (re)spawn the new binary's daemon.
                    tokio::time::sleep(DAEMON_RESPAWN_GRACE).await;
                    spawn_daemon_if_absent().await?;
                }
                Ok(ConnectOutcome::DaemonTooNew(message)) => bail!("{message}"),
                Err(e) => {
                    last_err = Some(e);
                    spawn_daemon_if_absent().await?;
                }
            }
        }
        Err(last_err.unwrap_or_else(|| anyhow::anyhow!("could not establish a daemon connection")))
    }

    /// Connect only to an already-running compatible daemon with an explicit
    /// [`CallerKind`]. Hook, probe, and supervisor paths use this so they never
    /// become the daemon startup or version-skew recovery path.
    pub async fn connect_running_as(caller: CallerKind) -> Result<Client> {
        match Self::try_connect_handshake(false, caller).await? {
            ConnectOutcome::Ready(c) => Ok(c),
            ConnectOutcome::SkewExitRequested => {
                bail!("daemon protocol skew; non-spawning path will not respawn daemon")
            }
            ConnectOutcome::DaemonTooNew(message) => bail!("{message}"),
        }
    }

    /// Connect only to an already-running compatible daemon as [`CallerKind::Cli`].
    pub async fn connect_running() -> Result<Client> {
        Self::connect_running_as(CallerKind::Cli).await
    }

    /// One-shot request → single `ok` result (errors map to `Err`).
    /// Silently drops any `item` progress frames emitted before the terminal frame.
    pub async fn call(
        &mut self,
        method: &str,
        params: serde_json::Value,
    ) -> Result<serde_json::Value> {
        let ctx = CallContext::new(self.caller);
        self.call_with_context(method, params, ctx).await
    }

    pub async fn call_with_context(
        &mut self,
        method: &str,
        params: serde_json::Value,
        context: CallContext,
    ) -> Result<serde_json::Value> {
        let id = self.send(method, params, context).await?;
        loop {
            let resp = self
                .read_frame()
                .await?
                .context("daemon closed the connection")?;
            if resp.id != id {
                bail!("response id mismatch: got {}, want {id}", resp.id);
            }
            match resp.payload {
                ResponsePayload::Item(_) => continue,
                ResponsePayload::Error(err) => bail!("{}", err.message),
                ResponsePayload::Ok(val) => return Ok(val),
                ResponsePayload::End(_) => bail!("daemon ended stream instead of returning ok"),
            }
        }
    }

    /// One-shot request that may emit progress `item` frames before the terminal
    /// `ok`/`error`. Used by slow startup hooks so the caller can show where the
    /// daemon is spending time without corrupting stdout protocols.
    pub async fn call_with_items_and_context<F>(
        &mut self,
        method: &str,
        params: serde_json::Value,
        context: CallContext,
        mut on_item: F,
    ) -> Result<serde_json::Value>
    where
        F: FnMut(serde_json::Value),
    {
        let id = self.send(method, params, context).await?;
        loop {
            let resp = self
                .read_frame()
                .await?
                .context("daemon closed the connection")?;
            if resp.id != id {
                continue;
            }
            match resp.payload {
                ResponsePayload::Item(item) => {
                    on_item(item);
                }
                ResponsePayload::Error(err) => bail!("{}", err.message),
                ResponsePayload::Ok(val) => return Ok(val),
                ResponsePayload::End(_) => bail!("daemon ended stream instead of returning ok"),
            }
        }
    }

    /// Streaming request: returns each `item` to `on_item` until the daemon ends
    /// the stream or the connection drops. Used by `tail`.
    pub async fn stream<F: FnMut(serde_json::Value)>(
        &mut self,
        method: &str,
        params: serde_json::Value,
        mut on_item: F,
    ) -> Result<()> {
        let id = self
            .send(method, params, CallContext::new(self.caller))
            .await?;
        loop {
            let Some(frame) = self.read_frame().await? else {
                return Ok(()); // daemon closed
            };
            if frame.id != id {
                continue;
            }
            match frame.payload {
                ResponsePayload::Error(err) => bail!("{}", err.message),
                ResponsePayload::End(true) => return Ok(()),
                ResponsePayload::End(false) | ResponsePayload::Ok(_) => {}
                ResponsePayload::Item(item) => on_item(item),
            }
        }
    }

    async fn send(
        &mut self,
        method: &str,
        params: serde_json::Value,
        context: CallContext,
    ) -> Result<u64> {
        self.next_id += 1;
        let id = self.next_id;
        let req = Request {
            id,
            method: method.to_string(),
            params,
            context,
        };
        write_line(&mut self.writer, &req).await?;
        Ok(id)
    }

    async fn read_frame(&mut self) -> Result<Option<Response>> {
        read_line(&mut self.reader).await
    }

    // ── handshake / connect ──────────────────────────────────────────────

    async fn try_connect_handshake(
        request_skew_exit: bool,
        caller: CallerKind,
    ) -> Result<ConnectOutcome> {
        let stream = tokio::time::timeout(
            DAEMON_HANDSHAKE_IO_TIMEOUT,
            UnixStream::connect(socket_path()),
        )
        .await
        .context("timed out connecting to daemon socket")?
        .context("connecting to daemon socket")?;
        let (rh, wh) = stream.into_split();
        let mut reader = BufReader::new(rh);
        let mut writer = wh;

        // Send hello, read welcome.
        write_line(&mut writer, &client_hello()).await?;
        let welcome: Welcome =
            tokio::time::timeout(DAEMON_HANDSHAKE_IO_TIMEOUT, read_line(&mut reader))
                .await
                .context("timed out waiting for daemon welcome")??
                .context("daemon closed before welcome")?;

        match handshake_decision(welcome.protocol) {
            HandshakeDecision::Ready => Ok(ConnectOutcome::Ready(Client {
                reader,
                writer,
                next_id: 0,
                caller,
            })),
            HandshakeDecision::AskOlderDaemonToExit => {
                if !request_skew_exit {
                    bail!("daemon protocol skew; hook path will not ask daemon to exit");
                }
                // Older daemon under a newer binary (the human cutover): ask it
                // to exit so we can respawn the new binary's daemon.
                write_line(&mut writer, &please_exit()).await?;
                let _ = writer.flush().await;
                Ok(ConnectOutcome::SkewExitRequested)
            }
            HandshakeDecision::DaemonTooNew {
                daemon_protocol,
                client_protocol,
            } => Ok(ConnectOutcome::DaemonTooNew(daemon_too_new_message(
                daemon_protocol,
                client_protocol,
            ))),
        }
    }
}

enum ConnectOutcome {
    Ready(Client),
    SkewExitRequested,
    DaemonTooNew(String),
}

// ── framing helpers (newline-delimited JSON) ─────────────────────────────────

async fn write_line<T: serde::Serialize>(w: &mut OwnedWriteHalf, v: &T) -> Result<()> {
    let mut line = serde_json::to_string(v)?;
    line.push('\n');
    w.write_all(line.as_bytes()).await?;
    w.flush().await?;
    Ok(())
}

async fn read_line<T: serde::de::DeserializeOwned>(
    r: &mut BufReader<OwnedReadHalf>,
) -> Result<Option<T>> {
    let mut buf = String::new();
    let n = r.read_line(&mut buf).await?;
    if n == 0 {
        return Ok(None); // EOF
    }
    let v = serde_json::from_str(buf.trim_end()).context("parsing daemon frame")?;
    Ok(Some(v))
}
