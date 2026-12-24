use super::{memory, persist, schema, Store, StoreInner};
use anyhow::{Context, Result};
use rusqlite::{Connection, ErrorCode};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("creating parent dir for {}", path.display()))?;
        }
        let _open_lock = acquire_open_lock(path)?;

        let mut conn = match try_open_and_validate(path)? {
            Ok(conn) => conn,
            Err(reason) => {
                schema::wipe_db_files(path)?;
                tracing::warn!(
                    path = %path.display(),
                    reason = %reason,
                    "deleted incompatible state.db; recreating fresh schema"
                );
                open_configured_connection(path)?
            }
        };
        schema::initialize(&mut conn)?;
        let state = persist::sqlite_loader::load_all(&conn)?;
        let sink = persist::PersistenceSink::sqlite(conn)?;
        Ok(Self {
            inner: Arc::new(StoreInner {
                state: RwLock::new(state),
                sink,
                observer: std::sync::OnceLock::new(),
            }),
        })
    }

    pub fn open_memory() -> Result<Self> {
        Ok(Self {
            inner: Arc::new(StoreInner {
                state: RwLock::new(memory::MemoryState::new()),
                sink: persist::PersistenceSink::MemoryOnly,
                observer: std::sync::OnceLock::new(),
            }),
        })
    }

    /// `PRAGMA integrity_check` → "ok" on a healthy db, else the first problem
    /// line. Used by the concurrency/corruption test to assert no corruption.
    pub fn integrity_check(&self) -> Result<String> {
        self.inner.sink.integrity_check()
    }
}

fn acquire_open_lock(path: &Path) -> Result<nix::fcntl::Flock<std::fs::File>> {
    let mut lock_os = path.as_os_str().to_os_string();
    lock_os.push(".open.lock");
    let lock_path = PathBuf::from(lock_os);
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&lock_path)
        .with_context(|| format!("opening {}", lock_path.display()))?;
    loop {
        match nix::fcntl::Flock::lock(file, nix::fcntl::FlockArg::LockExclusive) {
            Ok(flock) => return Ok(flock),
            Err((returned, nix::errno::Errno::EINTR)) => file = returned,
            Err((_, err)) => {
                anyhow::bail!("locking {}: {err}", lock_path.display());
            }
        }
    }
}

fn try_open_and_validate(path: &Path) -> Result<std::result::Result<Connection, String>> {
    let conn = match open_configured_connection(path) {
        Ok(conn) => conn,
        Err(err) if is_resettable_sqlite_error(&err) => return Ok(Err(format!("{err:#}"))),
        Err(err) => return Err(err),
    };
    match quick_check(&conn) {
        Ok(ok) if ok.eq_ignore_ascii_case("ok") => {}
        Ok(problem) => return Ok(Err(format!("integrity check failed: {problem}"))),
        Err(err) if is_resettable_sqlite_error(&err) => return Ok(Err(format!("{err:#}"))),
        Err(err) => return Err(err),
    }
    match schema::inspect_mismatch(&conn) {
        Ok(None) => Ok(Ok(conn)),
        Ok(Some(mismatch)) => Ok(Err(mismatch.to_string())),
        Err(err) if is_resettable_sqlite_error(&err) => Ok(Err(format!("{err:#}"))),
        Err(err) => Err(err),
    }
}

fn quick_check(conn: &Connection) -> Result<String> {
    conn.query_row("PRAGMA quick_check(1)", [], |r| r.get::<_, String>(0))
        .context("running PRAGMA quick_check")
}

fn is_resettable_sqlite_error(err: &anyhow::Error) -> bool {
    err.chain().any(|cause| {
        cause
            .downcast_ref::<rusqlite::Error>()
            .and_then(|e| e.sqlite_error_code())
            .is_some_and(|code| {
                matches!(
                    code,
                    ErrorCode::NotADatabase
                        | ErrorCode::DatabaseCorrupt
                        | ErrorCode::ReadOnly
                        | ErrorCode::CannotOpen
                        | ErrorCode::SystemIoFailure
                        | ErrorCode::Unknown
                )
            })
            || cause
                .downcast_ref::<rusqlite::Error>()
                .and_then(|e| match e {
                    rusqlite::Error::SqliteFailure(ffi, _) => Some(ffi.extended_code & 0xff),
                    _ => None,
                })
                .is_some_and(|raw| raw == rusqlite::ffi::SQLITE_PROTOCOL)
    })
}

fn open_configured_connection(path: &Path) -> Result<Connection> {
    let conn = Connection::open(path).with_context(|| format!("opening {}", path.display()))?;
    let journal_mode: String = conn
        .query_row("PRAGMA journal_mode=WAL", [], |r| r.get(0))
        .context("setting journal_mode=WAL")?;
    if !journal_mode.eq_ignore_ascii_case("wal") {
        anyhow::bail!(
            "refusing to open {}: journal_mode is {journal_mode:?}, not WAL — \
             a rollback journal lets readers block the writer and reintroduces \
             the multi-writer corruption surface",
            path.display(),
        );
    }
    conn.pragma_update(None, "synchronous", "NORMAL")
        .context("setting synchronous=NORMAL")?;
    conn.busy_timeout(std::time::Duration::from_secs(5))
        .context("setting busy_timeout")?;
    Ok(conn)
}

#[cfg(test)]
mod tests;
