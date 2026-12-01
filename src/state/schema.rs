//! The stamped local persistence schema.
//!
//! NIP-29 group metadata and rosters live in the Nostr runtime (`Nip29View`),
//! not SQLite. Local tables hold only host-local continuity: runtime bindings,
//! locators, inbox, event claims, channel reservations, and workspace roots.
//!
//! No backwards compatibility or in-place migrations are maintained. When an
//! existing `state.db` does not match `SCHEMA_VERSION`, `Store::open` refuses
//! to open it; interactive startup prompts the user to confirm deleting the
//! previous state and starting fresh (quitting untouched if declined).

use anyhow::{bail, Context, Result};
use dialoguer::Confirm;
use rusqlite::{Connection, OpenFlags};
use std::io::{self, IsTerminal as _};
use std::path::{Path, PathBuf};

mod ddl;
mod version;

pub(crate) use version::SchemaMismatch;

pub(super) fn initialize_file(conn: &mut Connection, path: &Path) -> Result<()> {
    if let Some(mismatch) = version::inspect(conn)? {
        bail!("refusing to open {}: {mismatch}", path.display());
    }
    create_schema(conn)?;
    version::stamp(conn)
}

pub(super) fn initialize_memory(conn: &Connection) -> Result<()> {
    create_schema(conn)?;
    version::stamp(conn)
}

pub(crate) fn check_file_schema(path: &Path) -> Result<Option<SchemaMismatch>> {
    if !path.exists() {
        return Ok(None);
    }
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .with_context(|| format!("inspecting schema of {}", path.display()))?;
    version::inspect(&conn)
}

/// If `path` exists with an incompatible schema version, prompt the interactive
/// user to confirm deleting the previous local state database. If the user
/// declines — or stdin/stderr is not a terminal — return an error without
/// modifying `path`.
pub(crate) fn confirm_reset_if_incompatible(path: &Path) -> Result<()> {
    let interactive = io::stdin().is_terminal() && io::stderr().is_terminal();
    resolve_incompatible_schema(path, |mismatch| {
        if !interactive {
            bail!(
                "refusing to open {}: {mismatch}; re-run interactively to confirm wiping \
                 previous local state or run `mosaico daemon reset-state --yes-i-know-this-wipes-local-state`",
                path.display()
            );
        }
        let confirmed = Confirm::new()
            .with_prompt(format!(
                "Local state database at {} is incompatible ({mismatch}). Delete previous state and start fresh?",
                path.display()
            ))
            .default(false)
            .interact()
            .context("reading schema-reset confirmation")?;
        Ok(confirmed)
    })
}

fn resolve_incompatible_schema<F>(path: &Path, confirm: F) -> Result<()>
where
    F: FnOnce(&SchemaMismatch) -> Result<bool>,
{
    let Some(mismatch) = check_file_schema(path)? else {
        return Ok(());
    };
    if confirm(&mismatch)? {
        wipe_db_files(path)?;
        eprintln!(
            "[mosaico] deleted incompatible state database at {} ({mismatch})",
            path.display()
        );
        Ok(())
    } else {
        bail!(
            "aborted: kept existing state database at {} ({mismatch})",
            path.display()
        );
    }
}

fn wipe_db_files(path: &Path) -> Result<()> {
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
