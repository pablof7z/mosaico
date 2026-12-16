use super::*;

fn stamped_db(version: u32) -> (tempfile::TempDir, std::path::PathBuf) {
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

fn user_version(path: &std::path::Path) -> u32 {
    let conn = Connection::open(path).unwrap();
    conn.pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap()
}

#[test]
fn legacy_schema_version_is_deleted_and_recreated() {
    let (_dir, path) = stamped_db(28);
    let wal = std::path::PathBuf::from(format!("{}-wal", path.display()));
    let shm = std::path::PathBuf::from(format!("{}-shm", path.display()));
    std::fs::write(&wal, b"stale-wal").unwrap();
    std::fs::write(&shm, b"stale-shm").unwrap();

    let fresh = Store::open(&path).expect("legacy schema must auto-reset");
    drop(fresh);

    assert_eq!(user_version(&path), 1);
    let conn = Connection::open(&path).unwrap();
    assert!(!table_exists(&conn, "legacy_marker"));
    assert!(table_exists(&conn, "sessions"));
}

#[test]
fn newer_schema_version_is_deleted_and_recreated() {
    let (_dir, path) = stamped_db(999);

    let fresh = Store::open(&path).expect("newer schema must auto-reset");
    drop(fresh);

    assert_eq!(user_version(&path), 1);
    let conn = Connection::open(&path).unwrap();
    assert!(!table_exists(&conn, "legacy_marker"));
    assert!(table_exists(&conn, "sessions"));
}

#[test]
fn unstamped_existing_file_db_is_deleted_and_recreated() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.db");
    let conn = Connection::open(&path).unwrap();
    conn.execute("CREATE TABLE legacy_state (id INTEGER)", [])
        .unwrap();
    drop(conn);

    let fresh = Store::open(&path).expect("unstamped db must auto-reset");
    drop(fresh);

    assert_eq!(user_version(&path), 1);
    let conn = Connection::open(&path).unwrap();
    assert!(!table_exists(&conn, "legacy_state"));
    assert!(table_exists(&conn, "sessions"));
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
