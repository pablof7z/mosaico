use super::*;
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
    crate::state::confirm_reset_if_incompatible(&db_path)?;
    let mut store = Store::open(&db_path)?;
    reconcile::leftover_startup_state(&store)?;
    let nostr = Arc::new(nostr_open::open(&cfg)?);
    let view = Arc::new(crate::fabric::nip29::view::Nip29ViewStore::default());
    store.bind_nip29_view(view.clone());
    let store = Arc::new(Mutex::new(store));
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
        crate::session_host::ring_doorbells(relay_state.clone());
    });

    shutdown::wait_for_termination(&state).await;
    tracing::info!("daemon shutting down");
    accept.abort();
    shutdown::rpc_sessions(&state).await;
    shutdown::pty_supervisors_if_requested();
    cleanup();
    // Mosaico owns the group-records observation, so Mosaico withdraws it —
    // before the engine goes down under it.
    super::group_records::shutdown(&state).await;
    state.nostr().shutdown().await;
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

    {
        *state.connections.open_clients.lock().unwrap() += 1;
    }
    let _guard = ClientGuard(state.clone());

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
                handle_tail(&state, req.id, &req.params, &mut writer).await?;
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
                handle_session_start(&state, req.id, &req.params, &mut writer).await?;
            }
            _ => {
                let resp = dispatch(&state, &req).await;
                write_json(&mut writer, &resp).await?;
            }
        }
    }
    Ok(())
}

pub(in crate::daemon::server) struct ClientGuard(pub(in crate::daemon::server) Arc<DaemonState>);
impl Drop for ClientGuard {
    fn drop(&mut self) {
        let mut n = self.0.connections.open_clients.lock().unwrap();
        *n = n.saturating_sub(1);
    }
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
) -> Result<()> {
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

    let resp = match result {
        Ok(v) => Response::ok(id, v),
        Err(e) => Response::err(id, "rpc_error", format!("{e:#}")),
    };
    write_json(writer, &resp).await
}
