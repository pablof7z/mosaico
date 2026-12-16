use super::*;
use std::os::unix::fs::PermissionsExt;

fn stamped_db(version: i32) -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.db");
    let store = Store::open(&path).unwrap();
    drop(store);
    let conn = Connection::open(&path).unwrap();
    conn.execute("CREATE TABLE legacy_marker (id INTEGER)", [])
        .unwrap();
    conn.pragma_update(None, "user_version", version).unwrap();
    (dir, path)
}

fn user_version(path: &std::path::Path) -> i32 {
    let conn = Connection::open(path).unwrap();
    conn.pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap()
}

fn assert_clean_v1(store: &Store, path: &std::path::Path) {
    assert_eq!(store.integrity_check().unwrap(), "ok");
    assert_eq!(user_version(path), 1);
    let conn = Connection::open(path).unwrap();
    assert!(table_exists(&conn, "sessions"));
    assert!(!table_exists(&conn, "legacy_marker"));
    assert!(!table_exists(&conn, "relay_channels"));
}

#[test]
fn legacy_schema_version_is_deleted_and_recreated() {
    let (_dir, path) = stamped_db(28);
    let wal = std::path::PathBuf::from(format!("{}-wal", path.display()));
    let shm = std::path::PathBuf::from(format!("{}-shm", path.display()));
    std::fs::write(&wal, b"stale-wal").unwrap();
    std::fs::write(&shm, b"stale-shm").unwrap();

    let fresh = Store::open(&path).expect("legacy schema must auto-reset");
    assert_clean_v1(&fresh, &path);
}

#[test]
fn newer_and_negative_schema_versions_are_deleted_and_recreated() {
    for bad_version in [999, -1, i32::MIN] {
        let (_dir, path) = stamped_db(bad_version);
        let fresh = Store::open(&path).expect("unexpected schema version must auto-reset");
        assert_clean_v1(&fresh, &path);
    }
}

#[test]
fn unstamped_existing_table_or_view_is_deleted_and_recreated() {
    for ddl in [
        "CREATE TABLE legacy_state (id INTEGER)",
        "CREATE VIEW sessions AS SELECT 1 AS id",
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.db");
        let conn = Connection::open(&path).unwrap();
        conn.execute(ddl, []).unwrap();
        drop(conn);

        let fresh = Store::open(&path).expect("unstamped db must auto-reset");
        assert_clean_v1(&fresh, &path);
        let conn = Connection::open(&path).unwrap();
        assert!(!table_exists(&conn, "legacy_state"));
    }
}

#[test]
fn drifted_v1_schema_or_forbidden_relay_table_is_deleted_and_recreated() {
    for setup_sql in [
        "CREATE TABLE sessions (id INTEGER PRIMARY KEY); PRAGMA user_version = 1;",
        "CREATE TABLE relay_channels (id TEXT); PRAGMA user_version = 1;",
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.db");
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(setup_sql).unwrap();
        drop(conn);

        let fresh = Store::open(&path).expect("drifted v1 schema must auto-reset");
        assert_clean_v1(&fresh, &path);
    }
}

#[test]
fn corrupted_db_and_sidecars_are_deleted_and_recreated() {
    // Non-SQLite garbage bytes.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.db");
    std::fs::write(&path, b"not a sqlite database at all").unwrap();
    let fresh = Store::open(&path).expect("garbage state.db must auto-reset");
    assert_clean_v1(&fresh, &path);

    // Truncated SQLite header.
    drop(fresh);
    let raw = std::fs::read(&path).unwrap();
    std::fs::write(&path, &raw[..48]).unwrap();
    let fresh = Store::open(&path).expect("truncated state.db must auto-reset");
    assert_clean_v1(&fresh, &path);

    // Valid v28 DB with corrupted hot rollback journal.
    let (_dir2, path2) = stamped_db(28);
    let journal = std::path::PathBuf::from(format!("{}-journal", path2.display()));
    let mut hdr = vec![0xd9, 0xd5, 0x05, 0xf9, 0x20, 0xa1, 0x63, 0xd7];
    for val in [1u32, 1, 1, 512, 4096] {
        hdr.extend_from_slice(&val.to_be_bytes());
    }
    hdr.resize(512, 0);
    let mut body = 1u32.to_be_bytes().to_vec();
    body.extend(std::iter::repeat_n(0xffu8, 4096));
    body.extend_from_slice(&0xdead_beefu32.to_be_bytes());
    hdr.extend_from_slice(&body);
    std::fs::write(&journal, hdr).unwrap();
    let fresh = Store::open(&path2).expect("corrupt hot journal must auto-reset");
    assert_clean_v1(&fresh, &path2);
}

#[test]
fn corrupted_btree_data_page_with_intact_header_is_deleted_and_recreated() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.db");
    {
        let store = Store::open(&path).unwrap();
        for i in 0..200 {
            store
                .upsert_workspace(&format!("chan-{i:03}"), &format!("/tmp/work/{i:03}"), 100)
                .unwrap();
        }
    }
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE); PRAGMA journal_mode=DELETE;")
        .unwrap();
    drop(conn);

    let mut bytes = std::fs::read(&path).unwrap();
    assert!(bytes.len() >= 8192, "expected multi-page db");
    let last_page_start = bytes.len() - 4096;
    bytes[last_page_start..last_page_start + 64].fill(0xff);
    std::fs::write(&path, &bytes).unwrap();

    let fresh = Store::open(&path).expect("corrupted B-tree page must auto-reset");
    assert_clean_v1(&fresh, &path);
    assert_eq!(fresh.workspace_path("chan-000").unwrap(), None);
}

#[test]
fn readonly_or_unreadable_db_and_sidecars_in_writable_dir_are_reset() {
    for mode in [0o444, 0o000] {
        let (_dir, path) = stamped_db(28);
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
        let fresh = Store::open(&path).expect("readonly/unreadable db must auto-reset");
        assert_clean_v1(&fresh, &path);
    }

    let (_dir, path) = stamped_db(28);
    let wal = std::path::PathBuf::from(format!("{}-wal", path.display()));
    let shm = std::path::PathBuf::from(format!("{}-shm", path.display()));
    std::fs::write(&wal, b"stale").unwrap();
    std::fs::write(&shm, b"stale").unwrap();
    std::fs::set_permissions(&wal, std::fs::Permissions::from_mode(0o000)).unwrap();
    std::fs::set_permissions(&shm, std::fs::Permissions::from_mode(0o000)).unwrap();
    let fresh = Store::open(&path).expect("unreadable sidecars must auto-reset");
    assert_clean_v1(&fresh, &path);
}

#[test]
fn concurrent_open_on_fresh_or_mismatched_db_is_race_safe() {
    for seed_mismatch in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.db");
        if seed_mismatch {
            let conn = Connection::open(&path).unwrap();
            conn.execute("CREATE TABLE legacy_marker (id INTEGER)", [])
                .unwrap();
            conn.pragma_update(None, "user_version", 28i32).unwrap();
        }
        let handles: Vec<_> = (0..6)
            .map(|i| {
                let p = path.clone();
                std::thread::spawn(move || {
                    let store = Store::open(&p).expect("concurrent Store::open must succeed");
                    store
                        .upsert_workspace(&format!("chan-{i}"), &format!("/tmp/{i}"), 100)
                        .expect("write after concurrent open must succeed");
                })
            })
            .collect();
        for h in handles {
            h.join().expect("worker thread must not panic");
        }
        let final_store = Store::open(&path).unwrap();
        assert_clean_v1(&final_store, &path);
    }
}

#[test]
fn matching_schema_version_preserves_existing_data() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.db");
    {
        let store = Store::open(&path).unwrap();
        store.upsert_workspace("chan-1", "/tmp/work", 100).unwrap();
    }

    let reopened = Store::open(&path).expect("matching schema opens in place");
    assert_eq!(
        reopened.workspace_path("chan-1").unwrap(),
        Some("/tmp/work".to_string())
    );
    assert_eq!(user_version(&path), 1);
}
