use super::*;

impl DaemonState {
    pub(crate) async fn new_for_test() -> Arc<DaemonState> {
        Self::new_for_test_with(Vec::new(), "wss://relay.invalid".to_string()).await
    }

    pub(crate) fn set_blacklisted_agents_for_test(
        &self,
        slugs: impl IntoIterator<Item = impl Into<String>>,
    ) {
        self.cfg
            .write()
            .unwrap_or_else(|poison| poison.into_inner())
            .blacklisted_agents = slugs.into_iter().map(Into::into).collect();
    }

    pub(crate) async fn new_for_test_with_whitelisted(
        whitelisted_pubkeys: Vec<String>,
    ) -> Arc<DaemonState> {
        Self::new_for_test_with(whitelisted_pubkeys, "wss://relay.invalid".to_string()).await
    }

    async fn new_for_test_with(
        whitelisted_pubkeys: Vec<String>,
        relay: String,
    ) -> Arc<DaemonState> {
        let backend_keys = Keys::generate();
        let backend_key = backend_keys.secret_key().to_secret_hex();
        let attachment_receive_directory = std::env::temp_dir().join(format!(
            "mosaico-test-attachments-{}",
            backend_keys.public_key().to_hex()
        ));
        let installed_harnesses = Vec::new();
        let cfg = Config {
            whitelisted_pubkeys: whitelisted_pubkeys.clone(),
            relay: relay.clone(),
            host: "test-host".into(),
            user_nsec: None,
            mosaico_private_key: Some(backend_key.clone()),
            per_session_rooms: false,
            harness_order: Vec::new(),
            cross_project_boundary: crate::config::CrossProjectBoundary::default(),
            blacklisted_agents: std::collections::BTreeSet::new(),
            attachment_receive_directory,
        };
        let nostr = Arc::new(crate::nostr_runtime::NostrRuntime::new(&relay).unwrap());
        let view = Arc::new(crate::fabric::nip29::view::Nip29ViewStore::default());
        let store = Store::open_memory().expect("in-memory store");
        let telemetry = telemetry::TelemetryState::for_tests();
        let store = Arc::new(StoreLock::with_observer(store, telemetry.clone()));
        let provider = Arc::new(Nip29Provider::new(
            nostr.clone(),
            view.clone(),
            store.clone(),
            backend_keys.public_key(),
            None,
            whitelisted_pubkeys,
        ));
        let provider = Arc::new(std::sync::RwLock::new(provider));
        let nostr = Arc::new(std::sync::RwLock::new(nostr));
        let nip29_view = Arc::new(std::sync::RwLock::new(view));
        let presence_publisher =
            crate::presence_publisher::PresencePublisher::spawn(provider.clone());
        let catalog = CatalogState::new();
        catalog.set_harnesses_for_test(installed_harnesses);
        Arc::new(DaemonState {
            store,
            telemetry,
            provider,
            nostr,
            nip29_view,
            backend_keys: std::sync::RwLock::new(backend_keys),
            cfg: std::sync::RwLock::new(cfg),
            config_reload: tokio::sync::Mutex::new(()),
            agent_config: AgentConfigState::new(),
            catalog,
            profile_refresh: ProfileRefreshState::new(),
            runtime: SessionRuntimeState::new(),
            subscriptions: SubscriptionState::new(),
            reconcilers: ReconcilerState::new(
                crate::reconcile::StatusReconciler::for_ttl(presence_lease_ttl()),
                presence_publisher,
            ),
            connections: ConnectionState::new(),
            dedup: DedupState::new(),
            standing_sync: tokio::sync::Mutex::new(()),
            leaving: std::sync::Mutex::new(std::collections::BTreeMap::new()),
            mcp_actor_sync: tokio::sync::Mutex::new(()),
        })
    }

    pub(crate) fn install_test_group_delivery(
        &self,
        delivery: crate::fabric::nip29::view::TestGroupDelivery,
    ) {
        self.nip29_view().install_test_group_delivery(delivery);
    }

    pub(crate) fn install_test_relay_delivery(
        &self,
        delivery: crate::fabric::nip29::view::TestRelayDelivery,
    ) {
        self.with_store(|store| {
            for event_id in delivery.event_ids() {
                store
                    .record_event_arrival(event_id)
                    .expect("recording test event arrival");
            }
        });
        self.nip29_view().install_test_relay_delivery(delivery);
    }
}
