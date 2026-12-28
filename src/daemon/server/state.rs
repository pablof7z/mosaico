use super::{HostedAgent, MonitoredSession, PeerTracked, StatusTailKey, StatusTailSnapshot};
use crate::daemon::tail_event::TailEvent;
use crate::reconcile::{StatusReconciler, SubscriptionReconciler};
use crate::session::Harness;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::Notify;

/// Serializes durable agent-record mutations owned by this daemon instance.
pub(super) struct AgentConfigState {
    mutation: Mutex<()>,
}

impl AgentConfigState {
    pub(super) fn new() -> Self {
        Self {
            mutation: Mutex::new(()),
        }
    }

    pub(super) fn mutate<R>(&self, operation: impl FnOnce() -> R) -> R {
        let _guard = self.mutation.lock().expect("agent config mutex poisoned");
        operation()
    }
}

/// Atomic snapshot of discovered native agents and installed harnesses.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct CatalogSnapshot {
    pub(crate) agents: crate::agent_catalog::AgentCatalog,
    pub(crate) harnesses: Vec<Harness>,
}

/// Native-agent and harness discovery owned by the catalog monitor.
pub(super) struct CatalogState {
    snapshot: std::sync::RwLock<Arc<CatalogSnapshot>>,
}

impl CatalogState {
    pub(super) fn new() -> Self {
        Self {
            snapshot: std::sync::RwLock::new(Arc::new(CatalogSnapshot::default())),
        }
    }

    pub(super) fn snapshot(&self) -> Arc<CatalogSnapshot> {
        Arc::clone(
            &self
                .snapshot
                .read()
                .unwrap_or_else(|poison| poison.into_inner()),
        )
    }

    pub(super) fn update_if_changed(
        &self,
        agents: crate::agent_catalog::AgentCatalog,
        harnesses: Vec<Harness>,
    ) -> bool {
        let mut guard = self
            .snapshot
            .write()
            .unwrap_or_else(|poison| poison.into_inner());
        if guard.agents == agents && guard.harnesses == harnesses {
            return false;
        }
        *guard = Arc::new(CatalogSnapshot { agents, harnesses });
        true
    }

    #[cfg(test)]
    pub(super) fn set_harnesses_for_test(&self, harnesses: Vec<Harness>) {
        let mut guard = self
            .snapshot
            .write()
            .unwrap_or_else(|poison| poison.into_inner());
        let agents = guard.agents.clone();
        *guard = Arc::new(CatalogSnapshot { agents, harnesses });
    }
}

/// Coalesces backend-profile refresh triggers without retaining signed events.
pub(super) struct ProfileRefreshState {
    dirty: AtomicBool,
    running: AtomicBool,
}

impl ProfileRefreshState {
    pub(super) fn new() -> Self {
        Self {
            dirty: AtomicBool::new(false),
            running: AtomicBool::new(false),
        }
    }

    /// Record a newer desired profile and claim the sole worker when idle.
    pub(super) fn request(&self) -> bool {
        self.dirty.store(true, Ordering::Release);
        self.running
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }

    pub(super) fn take_dirty(&self) -> bool {
        self.dirty.swap(false, Ordering::AcqRel)
    }

    pub(super) fn is_dirty(&self) -> bool {
        self.dirty.load(Ordering::Acquire)
    }

    /// Release ownership, reclaiming it if a request raced with release.
    pub(super) fn release_or_reclaim(&self) -> bool {
        self.running.store(false, Ordering::Release);
        self.is_dirty()
            && self
                .running
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
    }
}

/// In-process engines and identities for admitted local sessions.
pub(super) struct SessionRuntimeState {
    pub(super) hosted: Mutex<HashMap<String, HostedAgent>>,
    pub(super) engines: Mutex<HashMap<String, MonitoredSession>>,
    pub(super) monitor_notify: Arc<Notify>,
    pub(super) monitor_started: AtomicBool,
    pub(super) hook_contexts: crate::turn_context::HookContextStates,
    pub(super) channel_nudges: Mutex<crate::channel_nudge::ChannelNudgeState>,
    pub(super) active_waits: Arc<Mutex<super::channel_wait::ActiveWaitRegistry>>,
    pub(super) extension_delivery:
        Arc<Mutex<super::session_delivery::ActiveExtensionDeliveryRegistry>>,
    pub(super) pty_watchers: super::managed_lifecycle::PtyWatchRegistry,
    pub(super) rpc_registry: crate::session_host::transport::AcpRegistry,
    pub(super) supervisor_reaper: crate::pty::SupervisorReaper,
    delivery_debounce: Mutex<HashMap<String, u64>>,
    /// Per-pubkey lock serializing `session_start` reservation and engine spawn.
    start_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
}

impl SessionRuntimeState {
    pub(super) fn new() -> Self {
        Self {
            hosted: Mutex::new(HashMap::new()),
            engines: Mutex::new(HashMap::new()),
            monitor_notify: Arc::new(Notify::new()),
            monitor_started: AtomicBool::new(false),
            hook_contexts: Mutex::new(HashMap::new()),
            channel_nudges: Mutex::new(crate::channel_nudge::ChannelNudgeState::default()),
            active_waits: Arc::new(Mutex::new(
                super::channel_wait::ActiveWaitRegistry::default(),
            )),
            extension_delivery: Arc::new(Mutex::new(
                super::session_delivery::ActiveExtensionDeliveryRegistry::default(),
            )),
            pty_watchers: super::managed_lifecycle::PtyWatchRegistry::new(),
            rpc_registry: crate::session_host::transport::AcpRegistry::new(),
            supervisor_reaper: crate::pty::SupervisorReaper::new(),
            delivery_debounce: Mutex::new(HashMap::new()),
            start_locks: Mutex::new(HashMap::new()),
        }
    }

    pub(crate) fn last_message_injection(&self, pubkey: &str) -> Option<u64> {
        self.delivery_debounce
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .get(pubkey)
            .copied()
    }

    pub(crate) fn record_message_injection(&self, pubkey: &str, at: u64) {
        self.delivery_debounce
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .insert(pubkey.to_string(), at);
    }

    pub(crate) fn prune_message_injection_debounce(
        &self,
        active_pubkeys: &std::collections::HashSet<String>,
        now: u64,
        scan_started_at: u64,
        window_secs: u64,
    ) {
        self.delivery_debounce
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .retain(|pubkey, last| {
                now.saturating_sub(*last) < window_secs
                    && (active_pubkeys.contains(pubkey) || *last >= scan_started_at)
            });
    }

    pub(super) fn start_lock_for(&self, pubkey: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut locks = self
            .start_locks
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        Arc::clone(
            locks
                .entry(pubkey.to_string())
                .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))),
        )
    }

    pub(super) fn evict_session(&self, pubkey: &str, generation: u64) {
        self.hook_contexts
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .remove(pubkey);
        self.channel_nudges
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .evict_session(pubkey);
        self.extension_delivery
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .evict_session(pubkey, generation);
        self.pty_watchers.evict_session(pubkey, generation);
        let mut start_locks = self
            .start_locks
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if start_locks
            .get(pubkey)
            .is_some_and(|lock| Arc::strong_count(lock) == 1)
        {
            start_locks.remove(pubkey);
        }
    }

    pub(super) fn prune_expired(&self, now: u64) {
        self.channel_nudges
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .prune_expired(now);
        self.extension_delivery
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .prune_expired(now);
        self.start_locks
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .retain(|_, lock| Arc::strong_count(lock) > 1);
    }
}

/// Subscription coverage policy and its serialized apply gate.
pub(super) struct SubscriptionState {
    pub(super) roots: Mutex<Vec<String>>,
    pub(super) reconciler: Mutex<SubscriptionReconciler>,
    pub(super) sync: tokio::sync::Mutex<()>,
    pub(super) profile_authors: Mutex<std::collections::BTreeSet<String>>,
    /// The one stable NIP-29 group-records demand. Product coverage owns its
    /// lifetime; the runtime only maps the stable id to an SDK subscription.
    pub(super) group_records: Mutex<super::group_records::GroupRecordsWatch>,
}

impl SubscriptionState {
    pub(super) fn new() -> Self {
        Self {
            roots: Mutex::new(Vec::new()),
            reconciler: Mutex::new(SubscriptionReconciler::new()),
            sync: tokio::sync::Mutex::new(()),
            profile_authors: Mutex::new(std::collections::BTreeSet::new()),
            group_records: Mutex::new(super::group_records::GroupRecordsWatch::default()),
        }
    }
}

/// Stateful reconcilers whose policy outlives any one RPC.
pub(super) struct ReconcilerState {
    pub(super) status: Arc<Mutex<StatusReconciler>>,
    pub(super) presence_publisher: crate::presence_publisher::PresencePublisher,
}

impl ReconcilerState {
    pub(super) fn new(
        status: StatusReconciler,
        presence_publisher: crate::presence_publisher::PresencePublisher,
    ) -> Self {
        Self {
            status: Arc::new(Mutex::new(status)),
            presence_publisher,
        }
    }
}

/// RPC connection tail fanout and daemon shutdown signaling.
pub(super) struct ConnectionState {
    pub(super) tail_tx: tokio::sync::broadcast::Sender<TailEvent>,
    pub(super) shutdown: Notify,
}

impl ConnectionState {
    pub(super) fn new() -> Self {
        Self {
            tail_tx: tokio::sync::broadcast::channel(512).0,
            shutdown: Notify::new(),
        }
    }
}

/// Bounded, rebuildable projection state for ephemeral tail events only.
pub(super) struct DedupState {
    pub(super) peer_sessions: Mutex<HashMap<(String, String), PeerTracked>>,
    pub(super) profiles: Mutex<HashSet<String>>,
    pub(super) last_status: Mutex<HashMap<StatusTailKey, StatusTailSnapshot>>,
    /// Wakes the demux loop to recompute its claim-retry timer after a
    /// handler records a failed attempt.
    pub(super) claim_retry_scheduled: tokio::sync::Notify,
    /// The running demux task; replaced (and the old one aborted) on respawn.
    pub(super) demux_task: Mutex<Option<tokio::task::AbortHandle>>,
    /// Single-flight attachment downloader with failure suppression and
    /// priority-separated concurrency pools.
    pub(super) attachments: Arc<super::demux::attachments::AttachmentMaterializer>,
}

impl DedupState {
    pub(super) fn new() -> Self {
        Self {
            peer_sessions: Mutex::new(HashMap::new()),
            profiles: Mutex::new(HashSet::new()),
            last_status: Mutex::new(HashMap::new()),
            claim_retry_scheduled: tokio::sync::Notify::new(),
            demux_task: Mutex::new(None),
            attachments: Arc::new(super::demux::attachments::AttachmentMaterializer::new()),
        }
    }
}
