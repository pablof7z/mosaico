//! Owned ACP/RPC child registry and exit reaper.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use tokio::sync::mpsc;

use super::super::acp_runtime::AcpRuntime;
use crate::rpc_harness::{RpcHandle, SessionUpdate};
use crate::session_host::transport::TransportKind;

/// A live ACP/app-server child plus its native session token.
pub(super) struct AcpChild {
    pub(super) generation: u64,
    pub(super) handle: RpcHandle,
    /// ACP `sessionId` or app-server `threadId`.
    pub(super) native_id: String,
    /// Captured transcript + running-turn state, fed by the update-drain task.
    pub(super) runtime: Arc<Mutex<AcpRuntime>>,
}

/// Owned registry of live stdio RPC children (ACP, AppServer, PiRpc) scoped to
/// one daemon instance. Cloning shares the underlying handle so transports and
/// exit reapers mutate the same owner-bound table without process-global state.
#[derive(Clone)]
pub struct AcpRegistry {
    children: Arc<Mutex<HashMap<String, AcpChild>>>,
    next_generation: Arc<AtomicU64>,
}

impl Default for AcpRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl AcpRegistry {
    pub fn new() -> Self {
        Self {
            children: Arc::new(Mutex::new(HashMap::new())),
            next_generation: Arc::new(AtomicU64::new(1)),
        }
    }

    pub(super) fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, AcpChild>> {
        self.children.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Commit registry removal only after the transport has confirmed process
    /// exit. Keeping this as one reducer makes it impossible for a failed kill
    /// to orphan a still-owned child merely because teardown was requested.
    pub(super) fn remove_after_exit_confirmation(
        &self,
        endpoint_id: &str,
        expected_generation: Option<u64>,
        confirmation: std::io::Result<()>,
    ) -> std::io::Result<()> {
        confirmation?;
        let mut reg = self.lock();
        let matches = expected_generation
            .is_none_or(|gen| reg.get(endpoint_id).is_some_and(|c| c.generation == gen));
        if matches {
            reg.remove(endpoint_id);
        }
        Ok(())
    }

    /// Register a freshly-opened child, drain its updates into shared runtime
    /// state, and reap both the registry entry and zombie when it exits.
    pub(super) fn register_child(
        &self,
        endpoint_id: &str,
        handle: RpcHandle,
        native_id: String,
        _cwd: std::path::PathBuf,
        mut updates: mpsc::UnboundedReceiver<SessionUpdate>,
    ) {
        let generation = self.next_generation.fetch_add(1, Ordering::Relaxed);
        let runtime = Arc::new(Mutex::new(AcpRuntime::default()));
        let rt_updates = runtime.clone();
        tokio::spawn(async move {
            while let Some(update) = updates.recv().await {
                if let Ok(mut runtime) = rt_updates.lock() {
                    runtime.note_update(&update.method, &update.params);
                }
            }
        });

        let reaper_handle = handle.clone();
        let reaper_id = endpoint_id.to_string();
        let reaper_children = self.children.clone();
        self.lock().insert(
            endpoint_id.to_string(),
            AcpChild {
                generation,
                handle,
                native_id,
                runtime,
            },
        );
        tokio::spawn(async move {
            reaper_handle.wait_exit().await;
            let mut reg = reaper_children.lock().unwrap_or_else(|e| e.into_inner());
            if reg
                .get(&reaper_id)
                .is_some_and(|c| c.generation == generation)
            {
                reg.remove(&reaper_id);
                tracing::debug!(endpoint = %reaper_id, "acp child exited; registry entry reaped");
            }
        });
    }

    /// Explicitly terminate every RPC process group before the daemon releases
    /// its in-memory registry. Stdio RPC sessions cannot be re-adopted by a
    /// replacement daemon, so orderly shutdown must never abandon them as
    /// unowned processes.
    pub(crate) async fn shutdown_all(&self) -> Vec<(TransportKind, String, std::io::Result<()>)> {
        let owned = self
            .lock()
            .iter()
            .map(|(endpoint, child)| {
                let kind = match child.handle.dialect {
                    crate::rpc_harness::Dialect::Acp => TransportKind::Acp,
                    crate::rpc_harness::Dialect::AppServer => TransportKind::AppServer,
                    crate::rpc_harness::Dialect::PiRpc => TransportKind::PiRpc,
                };
                (
                    kind,
                    endpoint.clone(),
                    child.handle.clone(),
                    child.generation,
                )
            })
            .collect::<Vec<_>>();
        let mut kills = tokio::task::JoinSet::new();
        for (kind, endpoint, handle, generation) in owned {
            kills.spawn(async move { (kind, endpoint, generation, handle.kill().await) });
        }
        let mut results = Vec::with_capacity(kills.len());
        while let Some(joined) = kills.join_next().await {
            let (kind, endpoint, generation, confirmation) = match joined {
                Ok(result) => result,
                Err(error) => {
                    tracing::error!(%error, "RPC shutdown task failed");
                    continue;
                }
            };
            if confirmation.is_ok() {
                let mut reg = self.lock();
                if reg
                    .get(&endpoint)
                    .is_some_and(|c| c.generation == generation)
                {
                    reg.remove(&endpoint);
                }
            }
            results.push((kind, endpoint, confirmation));
        }
        results
    }
}
