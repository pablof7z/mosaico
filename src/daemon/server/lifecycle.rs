use super::*;
use crate::daemon::telemetry_types::RpcOutcome;
use crate::reconcile::StatusReconciler;
pub(super) mod backend_identity;
mod host_profile_bootstrap;
pub(super) mod nostr_open;
mod reconcile;
mod shutdown;

pub async fn run() -> Result<()> {
    let storage = crate::daemon::storage_paths::StoragePaths::current();
    config::ensure_dir(&storage.mosaico_home)?;
    let Some(lock) = StartupLock::try_acquire()? else {
        return Ok(());
    };
    crate::logging::init_daemon_logging(&storage.daemon_log_path)?;
    let result = run_with_lock(storage, lock).await;
    if let Err(ref error) = result {
        // Detached stderr may still point at a rotated daemon.log.1 inode;
        // emit the fatal error through tracing so it lands in active daemon.log.
        tracing::error!("mosaico: {error:#}");
    }
    result
}

async fn run_with_lock(
    storage: crate::daemon::storage_paths::StoragePaths,
    lock: StartupLock,
) -> Result<()> {
    let listener = bind_socket()?;
    tracing::info!(
        mosaico_home = %storage.mosaico_home.display(),
        config = %storage.config_path.display(),
        socket = %storage.socket_path.display(),
        state_db = %storage.state_db_path.display(),
        daemon_log = %storage.daemon_log_path.display(),
        lock = %storage.lock_path.display(),
        mosaico_home_set = storage.mosaico_home_set,
        mosaico_home_is_default = storage.mosaico_home_is_default,
        "daemon storage paths"
    );
    tracing::info!(socket = %socket_path().display(), "daemon listening");
    let (cfg, backend_keys) = backend_identity::load_backend()?;
    let db_path = store_path();
    let store = Store::open(&db_path)?;
    reconcile::leftover_startup_state(&store)?;
    let nostr = Arc::new(nostr_open::open(&cfg)?);
    let view = Arc::new(crate::fabric::nip29::view::Nip29ViewStore::default());
    let telemetry = telemetry::TelemetryState::spawn(storage.incidents_dir.clone());
    store.set_lock_observer(telemetry.clone());
    let provider = Arc::new(Nip29Provider::new(
        nostr.clone(),
        view.clone(),
        store.clone(),
        backend_keys.public_key(),
        cfg.user_nsec().cloned(),
        cfg.whitelisted_pubkeys.clone(),
    ));
    let provider = Arc::new(std::sync::RwLock::new(provider));
    let nostr = Arc::new(std::sync::RwLock::new(nostr));
    let presence_publisher = crate::presence_publisher::PresencePublisher::spawn(provider.clone());
    let state = Arc::new(DaemonState {
        store,
        telemetry,
        provider,
        nostr,
        nip29_view: Arc::new(std::sync::RwLock::new(view)),
        backend_keys: std::sync::RwLock::new(backend_keys),
        cfg: std::sync::RwLock::new(cfg),
        config_reload: tokio::sync::Mutex::new(()),
        agent_config: AgentConfigState::new(),
        catalog: CatalogState::new(),
        profile_refresh: ProfileRefreshState::new(),
        runtime: SessionRuntimeState::new(),
        subscriptions: SubscriptionState::new(),
        reconcilers: ReconcilerState::new(
            StatusReconciler::for_ttl(presence_lease_ttl()),
            presence_publisher,
        ),
        connections: ConnectionState::new(),
        dedup: DedupState::new(),
        standing_sync: tokio::sync::Mutex::new(()),
        leaving: std::sync::Mutex::new(std::collections::BTreeMap::new()),
        mcp_actor_sync: tokio::sync::Mutex::new(()),
    });
    state.nostr().start().await?;
    state.provider().spawn_view_rebuilder();
    // These tolerate a not-yet-connected relay, so they start now.
    spawn_demux(state.clone());
    spawn_pruner(state.clone());
    super::managed_lifecycle::spawn(state.clone());
    let _config_watcher = super::config_reload::watch(state.clone(), storage.clone())?;
    // Freeze restart-recovery ownership before accepting RPCs. Relay warmup is
    // intentionally asynchronous, but a session admitted through the accept
    // loop after this point belongs to this daemon incarnation and must never be
    // mistaken for an orphan left by the previous process.
    let startup_sessions = state.with_store(|store| store.list_running_sessions())?;

    let accept_state = state.clone();
    let accept = tokio::spawn(async move {
        loop {
            match listener.accept().await {
                Ok((stream, _)) => {
                    let st = accept_state.clone();
                    tokio::spawn(async move {
                        if let Err(e) = serve_connection(st, stream).await {
                            tracing::debug!(error = %e, "connection error");
                        }
                    });
                }
                Err(e) if is_transient_accept_error(&e) => {
                    tracing::error!(error = %e, "transient accept loop error; backing off");
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                Err(e) => {
                    tracing::error!(error = %e, "accept loop error");
                    break;
                }
            }
        }
    });

    // Relay startup runs off the accept path, so store-only RPCs respond immediately.
    let relay_state = state.clone();
    tokio::spawn(async move {
        tracing::info!("opening Nostr subscriptions");
        super::agent_discovery::start_monitor(relay_state.clone());

        host_profile_bootstrap::publish_startup_profile(&relay_state).await;

        // Seed daemon-lifetime discovery plus refcounted #h / #p / group-state
        // observations. Kind:0 stays narrow: exact management/admin authors are
        // observed live, while other referenced identities use on-demand fetches.
        if let Err(e) = sync_subscriptions(&relay_state).await {
            tracing::warn!(error = %e, "initial subscription sync failed");
        }
        super::config_reload::reconcile_managed_admins(&relay_state);
        // Revive sessions a previous daemon left behind and reconcile their Nostr
        // observations.
        reconcile_sessions(&relay_state, startup_sessions).await;
        // Re-adopted sessions may already have inbox rows from before the daemon
        // restart. Session start rings these rows, but reconciliation does not;
        // ring once here so a restart cannot leave messages pending until an
        // unrelated later relay event arrives.
        crate::daemon::server::session_ops::ring_doorbells(relay_state.clone());
    });

    shutdown::wait_for_termination(&state).await;
    tracing::info!("daemon shutting down");
    accept.abort();
    shutdown::rpc_sessions(&state).await;
    shutdown::pty_supervisors_if_requested();
    // Mosaico owns the group-records observation, so Mosaico withdraws it —
    // before the engine goes down under it.
    super::group_records::shutdown(&state).await;
    state.nostr().shutdown().await;
    // Flush RAM-only heartbeats and all queued persistence ops BEFORE unlinking
    // daemon.sock so restart callers observe durable state as soon as the socket disappears.
    if let Err(error) = state.store.flush() {
        tracing::error!(%error, "failed to flush state.db during daemon shutdown");
    }
    cleanup();
    drop(lock);
    Ok(())
}

pub(in crate::daemon::server) fn bind_socket() -> Result<UnixListener> {
    let sock = socket_path();
    if sock.exists() {
        let _ = std::fs::remove_file(&sock);
    }
    UnixListener::bind(&sock).with_context(|| format!("binding {}", sock.display()))
}

pub(in crate::daemon::server) fn cleanup() {
    let _ = std::fs::remove_file(socket_path());
    // Do NOT remove the lock file here — deleting it while the flock is still
    // held lets a racing spawner open a *new* file (different inode) and acquire
    // an independent lock, causing two daemons to overlap and fight over state.db.
    // The lock is implicitly released when the process exits and the fd is closed.
}

pub(in crate::daemon::server) async fn serve_connection(
    state: Arc<DaemonState>,
    stream: UnixStream,
) -> Result<()> {
    let (rh, wh) = stream.into_split();
    let mut reader = BufReader::new(rh);
    let mut writer = wh;

    let mut first = String::new();
    if reader.read_line(&mut first).await? == 0 {
        return Ok(());
    }
    let hello: Hello = serde_json::from_str(first.trim_end()).context("parsing hello")?;
    write_json(
        &mut writer,
        &Welcome {
            protocol: protocol_version(),
            daemon_version: env!("CARGO_PKG_VERSION").to_string(),
        },
    )
    .await?;

    if hello.protocol > protocol_version() {
        let mut line = String::new();
        if reader.read_line(&mut line).await? > 0
            && serde_json::from_str::<PleaseExit>(line.trim_end()).is_ok()
        {
            tracing::info!(
                client_protocol = hello.protocol,
                "newer client; restarting daemon for re-exec"
            );
            state.connections.shutdown.notify_waiters();
        }
        let _ = write_json(
            &mut writer,
            &Response::err(0, ERR_PROTOCOL_SKEW, "daemon exiting for re-exec"),
        )
        .await;
        return Ok(());
    }

    if hello.protocol < protocol_version() {
        tracing::debug!(
            client_protocol = hello.protocol,
            daemon_protocol = protocol_version(),
            client_version = %hello.client_version,
            "rejecting older client with protocol skew"
        );
        let _ = write_json(
            &mut writer,
            &Response::err(
                0,
                ERR_PROTOCOL_SKEW,
                crate::daemon::protocol::daemon_too_new_message(protocol_version(), hello.protocol),
            ),
        )
        .await;
        return Ok(());
    }

    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).await? == 0 {
            break;
        }
        let line = line.trim_end();
        if line.is_empty() {
            continue;
        }
        let req: Request = match serde_json::from_str(line) {
            Ok(r) => r,
            Err(e) => {
                write_json(&mut writer, &Response::err(0, "bad_request", e.to_string())).await?;
                continue;
            }
        };
        match req.method.as_str() {
            "tail" => {
                if let Err(e) = handle_tail(&state, req.id, &req.params, &mut writer).await {
                    let _ = write_json(
                        &mut writer,
                        &Response::err(req.id, "tail_failed", format!("{e:#}")),
                    )
                    .await;
                }
                break; // tail owns the connection until the client disconnects
            }
            "channel_read" => {
                if let Err(e) = handle_channel_read(&state, req.id, &req.params, &mut writer).await
                {
                    write_json(
                        &mut writer,
                        &Response::err(req.id, "channel_read_failed", format!("{e:#}")),
                    )
                    .await?;
                }
                break;
            }
            "session_start" => {
                execute_observed_rpc(&state, &req, &mut writer).await?;
            }
            _ => {
                execute_observed_rpc(&state, &req, &mut writer).await?;
            }
        }
    }
    Ok(())
}

pub(in crate::daemon::server) async fn write_json<T: serde::Serialize, W: AsyncWriteExt + Unpin>(
    w: &mut W,
    v: &T,
) -> Result<()> {
    let mut line = serde_json::to_string(v)?;
    line.push('\n');
    w.write_all(line.as_bytes()).await?;
    w.flush().await?;
    Ok(())
}

#[derive(Clone)]
pub(in crate::daemon::server) struct InitProgress {
    started: Instant,
    tx: tokio::sync::mpsc::UnboundedSender<serde_json::Value>,
}

impl InitProgress {
    fn new(tx: tokio::sync::mpsc::UnboundedSender<serde_json::Value>) -> Self {
        Self {
            started: Instant::now(),
            tx,
        }
    }

    pub(in crate::daemon::server) fn emit(&self, phase: &str, message: impl Into<String>) {
        let _ = self.tx.send(serde_json::json!({
            "kind": "init_progress",
            "phase": phase,
            "message": message.into(),
            "elapsed_ms": self.started.elapsed().as_millis() as u64,
        }));
    }
}

pub(in crate::daemon::server) async fn handle_session_start<W: AsyncWriteExt + Unpin>(
    state: &Arc<DaemonState>,
    id: u64,
    params: &serde_json::Value,
    writer: &mut W,
) -> Result<Option<String>> {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let progress = InitProgress::new(tx);
    let fut = rpc_session_start(state, params, Some(progress));
    tokio::pin!(fut);

    let result = loop {
        tokio::select! {
            Some(item) = rx.recv() => {
                write_json(writer, &Response::item(id, item)).await?;
            }
            result = &mut fut => break result,
        }
    };

    while let Ok(item) = rx.try_recv() {
        write_json(writer, &Response::item(id, item)).await?;
    }

    let (resp, err_msg) = match result {
        Ok(v) => (Response::ok(id, v), None),
        Err(e) => {
            let msg = format!("{e:#}");
            (Response::err(id, "rpc_error", msg.clone()), Some(msg))
        }
    };
    write_json(writer, &resp).await?;
    Ok(err_msg)
}

async fn execute_observed_rpc<W: AsyncWriteExt + Unpin>(
    state: &Arc<DaemonState>,
    req: &Request,
    writer: &mut W,
) -> Result<()> {
    use crate::daemon::protocol::ERR_DEADLINE_EXCEEDED;
    use crate::daemon::telemetry_types::{RpcOutcome, RpcRecord};

    let started = Instant::now();
    state.telemetry.rpc_started();
    let acc = Arc::new(telemetry::RpcSpanAccumulator::default());

    let deadline_ms = req.context.deadline_ms;
    let exec_result: Result<Option<String>> = if deadline_ms == Some(0) {
        let msg = format!("request deadline already expired for {}", req.method);
        let resp = Response::err(req.id, ERR_DEADLINE_EXCEEDED, msg.clone());
        match write_json(writer, &resp).await {
            Ok(()) => Ok(Some(msg)),
            Err(err) => Err(err),
        }
    } else if req.method == "health" {
        let snapshot = state.telemetry.health_snapshot();
        let resp = match serde_json::to_value(&snapshot) {
            Ok(val) => Response::ok(req.id, val),
            Err(err) => Response::err(req.id, "rpc_error", format!("{err:#}")),
        };
        match write_json(writer, &resp).await {
            Ok(()) => Ok(None),
            Err(err) => Err(err),
        }
    } else {
        telemetry::ACTIVE_RPC_SPAN
            .scope(acc.clone(), async {
                if req.method == "session_start" {
                    handle_session_start(state, req.id, &req.params, writer).await
                } else {
                    let resp = dispatch(state, req).await;
                    let err_msg = match &resp.payload {
                        crate::daemon::protocol::ResponsePayload::Error(err) => {
                            Some(err.message.clone())
                        }
                        _ => None,
                    };
                    write_json(writer, &resp).await?;
                    Ok(err_msg)
                }
            })
            .await
    };

    state.telemetry.rpc_finished();
    let elapsed_ms = started.elapsed().as_millis() as u64;
    let (store_wait_ms, store_hold_ms) = acc.snapshot();
    let (outcome, error) = match &exec_result {
        Err(io_err) if is_caller_disconnect(io_err) => {
            (RpcOutcome::CallerDisconnected, Some(format!("{io_err:#}")))
        }
        Err(io_err) => (RpcOutcome::Error, Some(format!("{io_err:#}"))),
        Ok(application_error) => {
            classify_completed_rpc(application_error.as_deref(), deadline_ms, elapsed_ms)
        }
    };

    state.telemetry.record_rpc(RpcRecord {
        ts_ms: telemetry::now_millis(),
        method: req.method.clone(),
        caller: req.context.caller,
        trace_id: req.context.trace_id.clone(),
        elapsed_ms,
        deadline_ms,
        store_wait_ms,
        store_hold_ms,
        outcome,
        error,
    });

    exec_result.map(|_| ())
}

fn classify_completed_rpc(
    application_error: Option<&str>,
    deadline_ms: Option<u64>,
    elapsed_ms: u64,
) -> (RpcOutcome, Option<String>) {
    if deadline_ms == Some(0) {
        return (
            RpcOutcome::DeadlineExceeded,
            Some("request deadline already expired".to_string()),
        );
    }
    if deadline_ms.is_some_and(|deadline| elapsed_ms > deadline) {
        let semantic = application_error
            .map(|error| format!("; application error: {error}"))
            .unwrap_or_default();
        return (
            RpcOutcome::DeadlineExceeded,
            Some(format!(
                "elapsed {elapsed_ms}ms exceeded deadline {deadline_ms:?}ms{semantic}"
            )),
        );
    }
    match application_error {
        Some(error) => (RpcOutcome::Error, Some(error.to_string())),
        None => (RpcOutcome::Ok, None),
    }
}

fn is_caller_disconnect(err: &anyhow::Error) -> bool {
    err.chain().any(|cause| {
        cause.downcast_ref::<std::io::Error>().is_some_and(|io| {
            matches!(
                io.kind(),
                std::io::ErrorKind::BrokenPipe | std::io::ErrorKind::ConnectionReset
            )
        })
    })
}

fn is_transient_accept_error(err: &std::io::Error) -> bool {
    matches!(
        err.kind(),
        std::io::ErrorKind::ConnectionAborted
            | std::io::ErrorKind::ConnectionReset
            | std::io::ErrorKind::Interrupted
            | std::io::ErrorKind::WouldBlock
    ) || matches!(
        err.raw_os_error(),
        Some(libc::EMFILE | libc::ENFILE | libc::ENOBUFS | libc::ENOMEM)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt};

    #[test]
    fn semantic_error_after_deadline_is_latency_degradation() {
        let (outcome, error) = classify_completed_rpc(Some("identity mismatch"), Some(100), 101);
        assert_eq!(outcome, RpcOutcome::DeadlineExceeded);
        assert!(error.is_some_and(|error| error.contains("identity mismatch")));
    }

    #[test]
    fn fast_semantic_error_remains_application_error() {
        let (outcome, error) = classify_completed_rpc(Some("identity mismatch"), Some(100), 22);
        assert_eq!(outcome, RpcOutcome::Error);
        assert_eq!(error.as_deref(), Some("identity mismatch"));
    }

    #[test]
    fn transient_accept_errors_include_fd_exhaustion_and_exclude_fatal_errors() {
        assert!(is_transient_accept_error(
            &std::io::Error::from_raw_os_error(libc::EMFILE)
        ));
        assert!(is_transient_accept_error(
            &std::io::Error::from_raw_os_error(libc::ENFILE)
        ));
        assert!(is_transient_accept_error(&std::io::Error::new(
            std::io::ErrorKind::ConnectionAborted,
            "aborted"
        )));
        assert!(!is_transient_accept_error(
            &std::io::Error::from_raw_os_error(libc::EBADF)
        ));
        assert!(!is_transient_accept_error(
            &std::io::Error::from_raw_os_error(libc::EINVAL)
        ));
    }

    #[tokio::test]
    async fn older_client_protocol_skew_closes_server_connection_immediately() {
        let state = DaemonState::new_for_test().await;
        let (server_stream, client_stream) = UnixStream::pair().expect("unix stream pair");
        let server_task = tokio::spawn(serve_connection(state, server_stream));

        let (client_read, mut client_write) = client_stream.into_split();
        let older_protocol = protocol_version().saturating_sub(1);
        let hello = serde_json::json!({
            "protocol": older_protocol,
            "client_version": "stale-pi",
        });
        client_write
            .write_all(format!("{hello}\n").as_bytes())
            .await
            .expect("write hello");
        client_write.flush().await.expect("flush hello");

        // Deliberately keep `client_write` open to prove the server closes its
        // end without waiting for the stale client to disconnect.
        let mut reader = BufReader::new(client_read);
        let mut welcome_line = String::new();
        reader
            .read_line(&mut welcome_line)
            .await
            .expect("read welcome");
        let welcome: Welcome =
            serde_json::from_str(welcome_line.trim_end()).expect("parse welcome");
        assert_eq!(welcome.protocol, protocol_version());

        let mut err_line = String::new();
        reader
            .read_line(&mut err_line)
            .await
            .expect("read skew error");
        let err_frame: serde_json::Value =
            serde_json::from_str(err_line.trim_end()).expect("parse skew error");
        assert_eq!(err_frame["error"]["code"], ERR_PROTOCOL_SKEW);

        let mut eof_line = String::new();
        let eof = tokio::time::timeout(Duration::from_secs(2), reader.read_line(&mut eof_line))
            .await
            .expect("server must close skewed connection promptly")
            .expect("read eof");
        assert_eq!(eof, 0, "expected EOF after protocol skew rejection");

        server_task
            .await
            .expect("server task join")
            .expect("serve_connection ok");
        drop(client_write);
    }
}
