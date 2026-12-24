use super::*;

fn allocate(store: &Store, pubkey: &str, now: u64) -> HandleAllocation {
    store.allocate_handle(pubkey, "codex", now).unwrap()
}

#[test]
fn first_allocation_uses_one_word_tier_and_resume_keeps_it() {
    let store = Store::open_memory().unwrap();
    let first = allocate(&store, "pk-one", 10);
    assert_eq!(first.handle.split('-').count(), 2);
    store
        .write_mem(|mem, ops| {
            if let Some(handle) = mem.handle_by_pubkey.get("pk-one").cloned() {
                if let Some(lease) = mem.handle_leases.get_mut(&handle) {
                    lease.live = false;
                    ops.push(PersistOp::UpsertHandleLease(lease.clone()));
                }
            }
            Ok(())
        })
        .unwrap();
    assert_eq!(
        allocate(&store, "pk-one", 10 + HANDLE_LEASE_GRACE_SECS + 1).handle,
        first.handle,
        "resume before actual reclamation keeps the expired lease"
    );
}

#[test]
fn dead_custom_handle_is_available_and_atomically_reclaimed() {
    let store = Store::open_memory().unwrap();
    store
        .allocate_custom_handle("old", "codex", "quill", 10)
        .unwrap();
    let generation = store
        .reserve_hook_session_for_test(&crate::state::RegisterSession {
            pubkey: "old".into(),
            observed_harness: "codex".into(),
            agent_slug: "codex".into(),
            launch_channel_h: "root".into(),
            work_root: "root".into(),
            child_pid: None,
            now: 10,
        })
        .unwrap();
    store
        .ensure_custom_handle_available("codex", "quill")
        .expect_err("live session retains its lease");

    assert!(store
        .mark_runtime_stopped_if_generation("old", generation, StopReason::Unknown, 11)
        .unwrap());
    store
        .ensure_custom_handle_available("codex", "quill")
        .expect("dead session releases custom-name authority");
    let allocation = store
        .allocate_custom_handle("new", "codex", "quill", 20)
        .unwrap();
    assert_eq!(allocation.reclaimed_pubkey.as_deref(), Some("old"));
    assert_eq!(
        store.pubkey_for_handle("quill-codex").unwrap().as_deref(),
        Some("new")
    );
}

#[test]
fn exhausts_every_one_word_candidate_before_tier_two() {
    let store = Store::open_memory().unwrap();
    for i in 0..64 {
        let allocated = allocate(&store, &format!("occupied-{i}"), 10);
        assert_eq!(allocated.handle.split('-').count(), 2);
    }
    let tier_two = allocate(&store, "next", 10);
    assert_eq!(tier_two.handle.split('-').count(), 3);
}

#[test]
fn seven_day_boundary_is_lazy_and_atomic() {
    let store = Store::open_memory().unwrap();
    let old = allocate(&store, "old", 100);
    store
        .write_mem(|mem, ops| {
            if let Some(handle) = mem.handle_by_pubkey.get("old").cloned() {
                if let Some(lease) = mem.handle_leases.get_mut(&handle) {
                    lease.live = false;
                    ops.push(PersistOp::UpsertHandleLease(lease.clone()));
                }
            }
            Ok(())
        })
        .unwrap();
    for i in 0..63 {
        let occupied = allocate(&store, &format!("occupied-{i}"), 100);
        assert_ne!(occupied.handle, old.handle);
    }
    let before = allocate(&store, "before", 100 + HANDLE_LEASE_GRACE_SECS - 1);
    assert_ne!(before.handle, old.handle);
    assert_eq!(before.handle.split('-').count(), 3);

    let at_boundary = allocate(&store, "boundary", 100 + HANDLE_LEASE_GRACE_SECS);
    assert_eq!(at_boundary.handle, old.handle);
    assert_eq!(at_boundary.reclaimed_pubkey.as_deref(), Some("old"));
    assert_eq!(
        store.pubkey_for_handle(&old.handle).unwrap().as_deref(),
        Some("boundary")
    );
    assert!(store.handle_for_pubkey("old").unwrap().is_none());

    let resumed_old = allocate(&store, "old", 100 + HANDLE_LEASE_GRACE_SECS + 1);
    assert_ne!(resumed_old.handle, old.handle);
    assert_eq!(
        store
            .pubkey_for_handle(&resumed_old.handle)
            .unwrap()
            .as_deref(),
        Some("old")
    );
}

#[test]
fn candidate_space_finishes_tier_two_before_tier_three() {
    let generated = candidates("seed").take(64 + 64_000 + 1).collect::<Vec<_>>();
    assert!(generated[..64]
        .iter()
        .all(|name| name.split('-').count() == 1));
    assert!(generated[64..64 + 64_000]
        .iter()
        .all(|name| name.split('-').count() == 2));
    assert_eq!(generated.last().unwrap().split('-').count(), 3);
}

#[test]
fn concurrent_connections_never_allocate_the_same_handle() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.db");
    Store::open(&path).unwrap();
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(8));
    let threads = (0..8)
        .map(|i| {
            let path = path.clone();
            let barrier = barrier.clone();
            std::thread::spawn(move || {
                let store = Store::open(&path).unwrap();
                barrier.wait();
                allocate(&store, &format!("concurrent-{i}"), 10).handle
            })
        })
        .collect::<Vec<_>>();
    let mut handles = threads
        .into_iter()
        .map(|thread| thread.join().unwrap())
        .collect::<Vec<_>>();
    handles.sort();
    handles.dedup();
    assert_eq!(handles.len(), 8);
}

#[test]
fn custom_name_becomes_the_public_handle_prefix() {
    let store = Store::open_memory().unwrap();
    let allocation = store
        .allocate_custom_handle("pk", "codex", "forensic-researcher", 10)
        .unwrap();

    assert_eq!(allocation.handle, "forensic-researcher-codex");
}

#[test]
fn custom_name_rejects_an_existing_handle() {
    let store = Store::open_memory().unwrap();
    store
        .allocate_custom_handle("first", "codex", "forensic-researcher", 10)
        .unwrap();
    let error = store
        .allocate_custom_handle("second", "codex", "forensic-researcher", 11)
        .unwrap_err();

    assert!(
        error.to_string().contains("forensic-researcher-codex"),
        "unexpected error: {error:#}"
    );
}

fn remote_profile(name: &str) -> crate::state::Profile {
    crate::state::Profile {
        pubkey: "remote-pubkey".into(),
        name: name.into(),
        slug: name.into(),
        agent_slug: "codex".into(),
        host: "remote-backend".into(),
        kind: crate::domain::ProfileKind::Agent,
        agents: Vec::new(),
        workspaces: Vec::new(),
        updated_at: 10,
    }
}

#[test]
fn relay_profile_projection_never_blocks_local_allocation() {
    let store = Store::open_memory().unwrap();
    let view_store = crate::fabric::nip29::view::Nip29ViewStore::default();
    let wanted_codename = candidates("local-new").next().unwrap();
    let wanted_handle = crate::idref::session_handle("codex", &wanted_codename);
    view_store.install_test_relay_delivery(
        crate::fabric::nip29::view::TestRelayDelivery::new()
            .profiles([remote_profile(&wanted_handle)]),
    );

    let allocated = allocate(&store, "local-new", 20);
    assert_eq!(allocated.handle, wanted_handle);
}

#[test]
fn relay_profile_projection_never_blocks_custom_name() {
    let store = Store::open_memory().unwrap();
    let view_store = crate::fabric::nip29::view::Nip29ViewStore::default();
    view_store.install_test_relay_delivery(
        crate::fabric::nip29::view::TestRelayDelivery::new()
            .profiles([remote_profile("quill-codex")]),
    );

    store
        .ensure_custom_handle_available("codex", "quill")
        .expect("the relay projection is never handle authority");
}
