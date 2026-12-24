//! Single dedicated OS writer thread owning the SQLite [`Connection`].
//!
//! Drains queued [`PersistOp`] batches and commits them in grouped
//! `BEGIN IMMEDIATE ... COMMIT` transactions. If a grouped transaction fails
//! (e.g. an unexpected constraint violation), falls back to per-batch replay
//! so one bad batch cannot roll back unrelated sibling batches.

use super::ops::PersistOp;
use super::sqlite_apply::apply_op;
use anyhow::{anyhow, Context, Result};
use rusqlite::{Connection, TransactionBehavior};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender};
use std::sync::Mutex;
use std::thread::JoinHandle;

const MAX_DRAINED_MESSAGES_PER_COMMIT: usize = 512;

type QueuedBatch = (Vec<PersistOp>, Option<SyncSender<Result<()>>>);

enum WriterMsg {
    Ops(Vec<PersistOp>),
    OpsWithAck(Vec<PersistOp>, SyncSender<Result<()>>),
    Flush(SyncSender<Result<()>>),
    IntegrityCheck(SyncSender<Result<String>>),
    Shutdown(SyncSender<()>),
}

pub(in crate::state) struct SqliteWriter {
    tx: Sender<WriterMsg>,
    sync_commit_all: bool,
    join: Mutex<Option<JoinHandle<()>>>,
}

impl SqliteWriter {
    pub(super) fn spawn(conn: Connection) -> Result<Self> {
        let (tx, rx) = mpsc::channel();
        let sync_commit_all = std::env::var("MOSAICO_STATE_SYNC_COMMIT")
            .ok()
            .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
        let handle = std::thread::Builder::new()
            .name("mosaico-sqlite-writer".to_string())
            .spawn(move || run_writer_loop(conn, rx))
            .context("spawning mosaico-sqlite-writer thread")?;
        Ok(Self {
            tx,
            sync_commit_all,
            join: Mutex::new(Some(handle)),
        })
    }

    pub(super) fn enqueue(&self, ops: Vec<PersistOp>) -> Result<Option<Receiver<Result<()>>>> {
        if self.sync_commit_all {
            return Ok(Some(self.enqueue_sync(ops)?));
        }
        self.tx
            .send(WriterMsg::Ops(ops))
            .map_err(|_| anyhow!("sqlite persistence writer thread is not running"))?;
        Ok(None)
    }

    pub(super) fn enqueue_sync(&self, ops: Vec<PersistOp>) -> Result<Receiver<Result<()>>> {
        let (ack_tx, ack_rx) = mpsc::sync_channel(1);
        self.tx
            .send(WriterMsg::OpsWithAck(ops, ack_tx))
            .map_err(|_| anyhow!("sqlite persistence writer thread is not running"))?;
        Ok(ack_rx)
    }

    pub(super) fn flush(&self) -> Result<()> {
        let (ack_tx, ack_rx) = mpsc::sync_channel(1);
        self.tx
            .send(WriterMsg::Flush(ack_tx))
            .map_err(|_| anyhow!("sqlite persistence writer thread is not running"))?;
        ack_rx
            .recv()
            .map_err(|_| anyhow!("sqlite persistence writer exited during flush"))?
    }

    pub(super) fn integrity_check(&self) -> Result<String> {
        let (ack_tx, ack_rx) = mpsc::sync_channel(1);
        self.tx
            .send(WriterMsg::IntegrityCheck(ack_tx))
            .map_err(|_| anyhow!("sqlite persistence writer thread is not running"))?;
        ack_rx
            .recv()
            .map_err(|_| anyhow!("sqlite persistence writer exited during integrity_check"))?
    }

    pub(super) fn shutdown(&self) {
        let handle = self.join.lock().ok().and_then(|mut guard| guard.take());
        let Some(handle) = handle else {
            return;
        };
        let (ack_tx, ack_rx) = mpsc::sync_channel(1);
        if self.tx.send(WriterMsg::Shutdown(ack_tx)).is_ok() {
            let _ = ack_rx.recv();
        }
        let _ = handle.join();
    }
}

fn run_writer_loop(mut conn: Connection, rx: Receiver<WriterMsg>) {
    while let Ok(first) = rx.recv() {
        let mut messages = Vec::with_capacity(16);
        messages.push(first);
        while messages.len() < MAX_DRAINED_MESSAGES_PER_COMMIT {
            match rx.try_recv() {
                Ok(msg) => {
                    let is_shutdown = matches!(msg, WriterMsg::Shutdown(_));
                    messages.push(msg);
                    if is_shutdown {
                        break;
                    }
                }
                Err(_) => break,
            }
        }

        let mut batches: Vec<QueuedBatch> = Vec::new();
        let mut flushes: Vec<SyncSender<Result<()>>> = Vec::new();
        let mut integrity_checks: Vec<SyncSender<Result<String>>> = Vec::new();
        let mut shutdown_ack: Option<SyncSender<()>> = None;

        for msg in messages {
            match msg {
                WriterMsg::Ops(ops) => batches.push((ops, None)),
                WriterMsg::OpsWithAck(ops, ack) => batches.push((ops, Some(ack))),
                WriterMsg::Flush(ack) => flushes.push(ack),
                WriterMsg::IntegrityCheck(ack) => integrity_checks.push(ack),
                WriterMsg::Shutdown(ack) => shutdown_ack = Some(ack),
            }
        }

        let commit_err = commit_grouped(&mut conn, &mut batches);

        for ack in flushes {
            let res = match &commit_err {
                Ok(()) => Ok(()),
                Err(msg) => Err(anyhow!("{msg}")),
            };
            let _ = ack.send(res);
        }

        for ack in integrity_checks {
            let res = conn
                .query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))
                .map_err(anyhow::Error::from);
            let _ = ack.send(res);
        }

        if let Some(ack) = shutdown_ack {
            let _ = ack.send(());
            break;
        }
    }
}

/// Commit all drained batches in a single `BEGIN IMMEDIATE ... COMMIT`.
/// If the grouped transaction fails, fall back to committing each batch
/// individually so one bad batch cannot roll back unrelated sibling batches.
fn commit_grouped(
    conn: &mut Connection,
    batches: &mut Vec<QueuedBatch>,
) -> std::result::Result<(), String> {
    if batches.is_empty() {
        return Ok(());
    }

    let grouped_res: Result<()> = (|| {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        for (ops, _) in batches.iter() {
            for op in ops {
                apply_op(&tx, op)?;
            }
        }
        tx.commit()?;
        Ok(())
    })();

    match grouped_res {
        Ok(()) => {
            for (_, ack) in batches.drain(..) {
                if let Some(tx) = ack {
                    let _ = tx.send(Ok(()));
                }
            }
            Ok(())
        }
        Err(group_err) => {
            tracing::error!(
                error = %format!("{group_err:#}"),
                batch_count = batches.len(),
                "sqlite grouped commit failed; replaying batches individually"
            );
            let mut first_err: Option<String> = None;
            for (ops, ack) in batches.drain(..) {
                let single_res: Result<()> = (|| {
                    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
                    for op in &ops {
                        apply_op(&tx, op)?;
                    }
                    tx.commit()?;
                    Ok(())
                })();
                match single_res {
                    Ok(()) => {
                        if let Some(tx) = ack {
                            let _ = tx.send(Ok(()));
                        }
                    }
                    Err(err) => {
                        let msg = format!("{err:#}");
                        tracing::error!(error = %msg, "sqlite individual batch commit failed");
                        if first_err.is_none() {
                            first_err = Some(msg.clone());
                        }
                        if let Some(tx) = ack {
                            let _ = tx.send(Err(anyhow!("{msg}")));
                        }
                    }
                }
            }
            match first_err {
                Some(msg) => Err(msg),
                None => Ok(()),
            }
        }
    }
}
