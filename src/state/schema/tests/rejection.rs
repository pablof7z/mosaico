use super::super::{resolve_incompatible_schema, SchemaMismatch};
use super::*;

fn stamped_db(version: u32) -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.db");
    let store = Store::open(&path).unwrap();
    drop(store);
    let conn = Connection::open(&path).unwrap();
    conn.pragma_update(None, "user_version", version).unwrap();
    (dir, path)
}

fn rejected(path: &std::path::Path, message: &str) -> anyhow::Error {
    match Store::open(path) {
        Ok(_) => panic!("{message}"),
        Err(error) => error,
    }
}

#[test]
fn older_schema_version_is_rejected_without_in_place_migration() {
    let (_dir, path) = stamped_db(27);
    let error = rejected(&path, "older schema must be rejected");
    let text = format!("{error:#}");
    assert!(text.contains("schema version 27 does not match"), "{text}");
}

#[test]
fn unstamped_existing_file_db_is_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.db");
    let conn = Connection::open(&path).unwrap();
    conn.execute("CREATE TABLE anything (id INTEGER)", [])
        .unwrap();
    drop(conn);
    let err = rejected(&path, "unstamped db must be rejected");
    let text = format!("{err:#}");
    assert!(text.contains("no schema version stamp"), "{text}");
}

#[test]
fn declining_reset_keeps_incompatible_db_and_aborts() {
    let (_dir, path) = stamped_db(27);
    let err = resolve_incompatible_schema(&path, |mismatch| {
        assert_eq!(
            mismatch,
            &SchemaMismatch::Older {
                found: 27,
                expected: 28
            }
        );
        Ok(false)
    })
    .unwrap_err();
    assert!(err.to_string().contains("aborted"), "{err:#}");
    assert!(path.exists(), "declining reset must leave state.db intact");
}

#[test]
fn confirming_reset_deletes_db_and_sidecars_so_fresh_open_succeeds() {
    let (_dir, path) = stamped_db(27);
    let wal = std::path::PathBuf::from(format!("{}-wal", path.display()));
    let shm = std::path::PathBuf::from(format!("{}-shm", path.display()));
    std::fs::write(&wal, b"stale-wal").unwrap();
    std::fs::write(&shm, b"stale-shm").unwrap();

    resolve_incompatible_schema(&path, |_| Ok(true)).unwrap();

    assert!(!path.exists(), "old state.db must be deleted");
    assert!(!wal.exists(), "old -wal must be deleted");
    assert!(!shm.exists(), "old -shm must be deleted");
    let fresh = Store::open(&path).expect("fresh open after wipe");
    drop(fresh);
}
