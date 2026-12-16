//! The stamped local persistence schema.
//!
//! NIP-29 group metadata and rosters live in the Nostr runtime (`Nip29View`),
//! not SQLite. Local tables hold only host-local continuity: runtime bindings,
//! locators, inbox, event claims, channel reservations, and workspace roots.
//!
//! Mosaico maintains a single canonical schema version (`SCHEMA_VERSION = 1`)
//! with no backwards compatibility or incremental migrations. When an existing
//! `state.db` does not match the canonical v1 schema (or is unreadable or
//! corrupted), `Store::open` deletes it along with its SQLite sidecars and
//! recreates a fresh database.

use anyhow::{Context, Result};
use rusqlite::{Connection, TransactionBehavior};
use std::io;
use std::path::{Path, PathBuf};

mod ddl;
mod version;

pub(super) use version::SchemaMismatch;

pub(super) fn inspect_mismatch(conn: &Connection) -> Result<Option<SchemaMismatch>> {
    version::inspect(conn)
}

pub(super) fn initialize(conn: &mut Connection) -> Result<()> {
    if version::read(conn)? == version::SCHEMA_VERSION && version::inspect(conn)?.is_none() {
        return Ok(());
    }
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .context("starting schema initialization transaction")?;
    create_schema(&tx)?;
    version::stamp(&tx)?;
    tx.commit()
        .context("committing schema initialization transaction")
}

pub(super) fn wipe_db_files(path: &Path) -> Result<()> {
    for candidate in db_and_sidecar_paths(path) {
        match std::fs::remove_file(&candidate) {
            Ok(()) => {}
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => {
                return Err(err).with_context(|| format!("deleting {}", candidate.display()));
            }
        }
    }
    Ok(())
}

fn db_and_sidecar_paths(path: &Path) -> [PathBuf; 4] {
    let mut wal = path.as_os_str().to_os_string();
    wal.push("-wal");
    let mut shm = path.as_os_str().to_os_string();
    shm.push("-shm");
    let mut journal = path.as_os_str().to_os_string();
    journal.push("-journal");
    [
        path.to_path_buf(),
        PathBuf::from(wal),
        PathBuf::from(shm),
        PathBuf::from(journal),
    ]
}

fn create_schema(conn: &Connection) -> Result<()> {
    for part in ddl::SCHEMA_PARTS {
        conn.execute_batch(part).context("creating schema")?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
