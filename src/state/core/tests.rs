use super::*;
use crate::state::{RegisterSession, StopReason};

fn reg(pubkey: &str, channel: &str, now: u64) -> RegisterSession {
    RegisterSession {
        pubkey: pubkey.into(),
        observed_harness: "codex".into(),
        agent_slug: "agent".into(),
        launch_channel_h: channel.into(),
        work_root: channel.into(),
        child_pid: None,
        now,
    }
}

#[test]
fn session_context_persists_host_workspace_without_fabricating_channel_metadata() {
    let store = Store::open_memory().unwrap();
    let mut registration = reg("pk", "pending-room", 100);
    registration.work_root = "workspace".into();
    store.reserve_hook_session_for_test(&registration).unwrap();
    store
        .set_session_readiness_parent("pk", "immediate-parent")
        .unwrap();

    let session = store.get_session("pk").unwrap().unwrap();
    assert_eq!(session.work_root, "workspace");
    assert_eq!(session.readiness_parent, "immediate-parent");
    assert_eq!(
        store
            .session_readiness_parent("pending-room")
            .unwrap()
            .as_deref(),
        Some("immediate-parent")
    );
}

#[test]
fn registered_work_root_cannot_change_on_relaunch() {
    let store = Store::open_memory().unwrap();
    let mut registration = reg("pk", "launch", 100);
    registration.work_root = "workspace".into();
    let generation = store.reserve_hook_session_for_test(&registration).unwrap();
    store
        .mark_runtime_stopped_if_generation("pk", generation, StopReason::Crash, 101)
        .unwrap();

    registration.work_root = "other-workspace".into();
    registration.now = 102;
    let error = store
        .reserve_hook_session_for_test(&registration)
        .unwrap_err();

    assert!(error.to_string().contains("immutable work root"));
    assert_eq!(
        store.get_session("pk").unwrap().unwrap().work_root,
        "workspace"
    );
}

#[test]
fn touch_session_stays_in_ram_until_flushed_and_survives_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.db");
    {
        let store = Store::open(&path).unwrap();
        store
            .reserve_hook_session_for_test(&reg("pk-touch", "room", 100))
            .unwrap();
        store.flush().unwrap();

        // Touch updates RAM immediately without enqueueing a SQLite write.
        store.touch_session("pk-touch", 250).unwrap();
        assert_eq!(
            store.get_session("pk-touch").unwrap().unwrap().last_seen,
            250
        );

        // Before flush, SQLite still holds the previous last_seen (100).
        let conn = rusqlite::Connection::open(&path).unwrap();
        let disk_before: u64 = conn
            .query_row(
                "SELECT last_seen FROM sessions WHERE pubkey='pk-touch'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(disk_before, 100);

        // Flushing dirty last_seen persists 250 in one batched transaction.
        store.flush().unwrap();
        let disk_after: u64 = conn
            .query_row(
                "SELECT last_seen FROM sessions WHERE pubkey='pk-touch'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(disk_after, 250);
        assert_eq!(store.integrity_check().unwrap(), "ok");
    }

    let reopened = Store::open(&path).unwrap();
    assert_eq!(
        reopened.get_session("pk-touch").unwrap().unwrap().last_seen,
        250
    );
}

#[test]
fn reserve_derived_identity_does_not_leak_signer_on_duplicate_custom_name() {
    let store = Store::open_memory().unwrap();
    store
        .allocate_custom_handle("pk-existing", "codex", "taken", 10)
        .unwrap();
    let err = store
        .reserve_derived_identity("codex", Some("taken"), None, 20, |_salt| {
            Ok(((), "pk-new".to_string()))
        })
        .unwrap_err();
    assert!(err.to_string().contains("already in use"));
    assert!(
        store.session_signer_salt("pk-new").unwrap().is_none(),
        "rejected custom handle must not leave an orphaned signer salt in RAM"
    );
}

#[test]
fn autoincrement_high_water_survives_prune_and_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.db");
    let first_seq;
    {
        let store = Store::open(&path).unwrap();
        first_seq = store.record_event_arrival("ev-1").unwrap();
        let second_seq = store.record_event_arrival("ev-2").unwrap();
        assert!(second_seq > first_seq);
        store.flush().unwrap();
    }
    let reopened = Store::open(&path).unwrap();
    let third_seq = reopened.record_event_arrival("ev-3").unwrap();
    assert!(
        third_seq > first_seq + 1,
        "reopened store must continue monotonic arrival sequence; got {third_seq}"
    );
}
