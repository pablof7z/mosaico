//! Outer-layer SQLite persistence adapter for [`crate::state::Store`].

pub(super) mod ops;
pub(super) mod sqlite_apply;
pub(super) mod sqlite_loader;
pub(super) mod sqlite_writer;

use anyhow::Result;
use ops::PersistOp;
use rusqlite::Connection;
use sqlite_writer::SqliteWriter;

pub(super) enum PersistenceSink {
    MemoryOnly,
    Sqlite(SqliteWriter),
}

impl PersistenceSink {
    pub(super) fn sqlite(conn: Connection) -> Result<Self> {
        Ok(Self::Sqlite(SqliteWriter::spawn(conn)?))
    }

    /// Enqueue ops asynchronously (or synchronously when `MOSAICO_STATE_SYNC_COMMIT=1`
    /// is enabled by integration tests). Must be called BEFORE releasing the
    /// `MemoryState` write lock so WAL order matches RAM mutation order; the
    /// returned optional ack receiver must be awaited AFTER releasing the lock.
    pub(super) fn enqueue(
        &self,
        ops: Vec<PersistOp>,
    ) -> Result<Option<std::sync::mpsc::Receiver<Result<()>>>> {
        if ops.is_empty() {
            return Ok(None);
        }
        match self {
            Self::MemoryOnly => Ok(None),
            Self::Sqlite(writer) => writer.enqueue(ops),
        }
    }

    /// Enqueue ops with a guaranteed commit-ack barrier (e.g. signer key minting).
    /// Call BEFORE releasing the `MemoryState` write lock, then await the returned
    /// receiver AFTER releasing the write lock.
    pub(super) fn enqueue_sync(
        &self,
        ops: Vec<PersistOp>,
    ) -> Result<Option<std::sync::mpsc::Receiver<Result<()>>>> {
        if ops.is_empty() {
            return Ok(None);
        }
        match self {
            Self::MemoryOnly => Ok(None),
            Self::Sqlite(writer) => Ok(Some(writer.enqueue_sync(ops)?)),
        }
    }

    /// Wait for all previously enqueued ops to be committed to SQLite.
    pub(super) fn flush(&self) -> Result<()> {
        match self {
            Self::MemoryOnly => Ok(()),
            Self::Sqlite(writer) => writer.flush(),
        }
    }

    /// Run a diagnostic read on the SQLite connection after flushing prior ops.
    pub(super) fn integrity_check(&self) -> Result<String> {
        match self {
            Self::MemoryOnly => Ok("ok".to_string()),
            Self::Sqlite(writer) => writer.integrity_check(),
        }
    }

    /// Gracefully flush and stop the writer thread.
    pub(super) fn shutdown(&self) {
        if let Self::Sqlite(writer) = self {
            writer.shutdown();
        }
    }
}

pub(super) fn wait_ack(ack: Option<std::sync::mpsc::Receiver<Result<()>>>) -> Result<()> {
    if let Some(rx) = ack {
        rx.recv()
            .map_err(|_| anyhow::anyhow!("sqlite persistence writer exited before committing"))??;
    }
    Ok(())
}
