use super::{trace, trace_bytes};
use crate::pty::{ConditionalKillOutcome, PresentationSnapshot};
use anyhow::Result;
use std::collections::{HashMap, VecDeque};
use std::io::{BufReader, Read, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::sync::mpsc::{self, SyncSender, TrySendError};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

const CLIENT_CHANNEL_CAPACITY: usize = 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct ClientId(u64);

struct ClientEntry {
    tx: SyncSender<Arc<[u8]>>,
}

type ChangeCallback = Arc<dyn Fn(PresentationSnapshot) + Send + Sync>;

pub(super) struct ClientSet {
    next_id: u64,
    entries: HashMap<ClientId, ClientEntry>,
    active_writers: usize,
    attachment_epoch: u64,
    changed_at: u64,
    on_change: ChangeCallback,
}

pub(super) struct ClientsInner {
    state: Mutex<ClientSet>,
    writers_drained: Condvar,
}

pub(super) type Clients = Arc<ClientsInner>;

pub(super) fn new(pty_id: String, on_presentation: super::PresentationCallback) -> Clients {
    new_with_callback(Arc::new(move |presentation| {
        on_presentation(pty_id.clone(), presentation);
    }))
}

pub(super) fn snapshot(clients: &Clients) -> PresentationSnapshot {
    snapshot_locked(&lock_state(clients))
}

pub(super) fn kill_if_headless(
    clients: &Clients,
    expected_epoch: u64,
    terminate_confirmed: impl FnOnce(PresentationSnapshot) -> Result<()>,
) -> Result<ConditionalKillOutcome> {
    let state = lock_state(clients);
    let presentation = snapshot_locked(&state);
    if presentation.is_headless() && presentation.attachment_epoch == expected_epoch {
        // Hold the attachment lock through the kill request. A concurrent ATTACH
        // cannot register between the predicate and termination.
        terminate_confirmed(presentation)?;
        return Ok(ConditionalKillOutcome::Killed { presentation });
    }
    Ok(ConditionalKillOutcome::PresentationChanged { presentation })
}

pub(super) fn attach_client(
    mut reader: BufReader<UnixStream>,
    writer: Arc<Mutex<Box<dyn Write + Send>>>,
    clients: &Clients,
    backlog: &Arc<Mutex<VecDeque<u8>>>,
) -> Result<()> {
    let output = reader.get_ref().try_clone()?;
    let remembered = backlog
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .iter()
        .copied()
        .collect::<Vec<_>>();
    let (tx, rx) = mpsc::sync_channel::<Arc<[u8]>>(CLIENT_CHANNEL_CAPACITY);
    let (client_id, on_change, presentation) = {
        let mut state = lock_state(clients);
        let id = ClientId(state.next_id);
        state.next_id = state
            .next_id
            .checked_add(1)
            .expect("PTY client id exhausted");
        state.entries.insert(id, ClientEntry { tx });
        state.active_writers += 1;
        advance_epoch(&mut state, 1);
        (id, state.on_change.clone(), snapshot_locked(&state))
    };
    on_change(presentation);

    let clients_for_writer = clients.clone();
    std::thread::spawn(move || {
        run_client_writer(clients_for_writer, client_id, output, remembered, rx);
    });

    let clients_for_reader = clients.clone();
    std::thread::spawn(move || {
        let mut buf = [0_u8; 4096];
        loop {
            match reader.read(&mut buf) {
                Ok(0) => {
                    trace("supervisor attach eof");
                    break;
                }
                Ok(n) => {
                    trace_bytes("supervisor attach", &buf[..n]);
                    let mut writer = writer.lock().unwrap_or_else(|poison| poison.into_inner());
                    let result = writer.write_all(&buf[..n]).and_then(|_| writer.flush());
                    if result.is_err() {
                        trace("supervisor attach write error");
                        break;
                    }
                }
                Err(_) => {
                    trace("supervisor attach read error");
                    break;
                }
            }
        }
        detach_client(&clients_for_reader, client_id);
    });
    Ok(())
}

pub(super) fn fanout(clients: &Clients, bytes: &[u8]) {
    if bytes.is_empty() {
        return;
    }
    let chunk: Arc<[u8]> = Arc::from(bytes);
    let (dropped_entries, changed) = {
        let mut state = lock_state(clients);
        let failed: Vec<ClientId> = state
            .entries
            .iter()
            .filter_map(|(&id, entry)| match entry.tx.try_send(chunk.clone()) {
                Ok(()) => None,
                Err(TrySendError::Full(_) | TrySendError::Disconnected(_)) => Some(id),
            })
            .collect();
        let mut dropped = Vec::with_capacity(failed.len());
        for id in failed {
            if let Some(entry) = state.entries.remove(&id) {
                dropped.push(entry);
            }
        }
        let removed = dropped.len();
        let changed = if removed > 0 {
            advance_epoch(&mut state, removed);
            Some((state.on_change.clone(), snapshot_locked(&state)))
        } else {
            None
        };
        (dropped, changed)
    };
    drop(dropped_entries);
    if let Some((on_change, presentation)) = changed {
        on_change(presentation);
    }
}

/// Closes all client output channels without mutating the recorded presentation
/// snapshot, then waits up to `timeout` for writer threads to flush queued bytes
/// (such as trailing child output and failure footers) before process exit.
pub(super) fn close_and_drain(clients: &Clients, timeout: Duration) {
    let drained_entries: Vec<ClientEntry> = {
        let mut state = lock_state(clients);
        state.entries.drain().map(|(_, entry)| entry).collect()
    };
    // Dropping senders signals every writer thread to flush remaining queued
    // chunks and exit.
    drop(drained_entries);

    let deadline = Instant::now() + timeout;
    let mut state = lock_state(clients);
    while state.active_writers > 0 {
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            break;
        };
        if remaining.is_zero() {
            break;
        }
        let (guard, result) = clients
            .writers_drained
            .wait_timeout(state, remaining)
            .unwrap_or_else(|poison| poison.into_inner());
        state = guard;
        if result.timed_out() {
            break;
        }
    }
}

struct ActiveWriterGuard {
    clients: Clients,
}

impl Drop for ActiveWriterGuard {
    fn drop(&mut self) {
        let mut state = lock_state(&self.clients);
        state.active_writers = state.active_writers.saturating_sub(1);
        if state.active_writers == 0 {
            self.clients.writers_drained.notify_all();
        }
    }
}

fn run_client_writer(
    clients: Clients,
    client_id: ClientId,
    mut output: UnixStream,
    remembered: Vec<u8>,
    rx: mpsc::Receiver<Arc<[u8]>>,
) {
    let _writer_guard = ActiveWriterGuard {
        clients: clients.clone(),
    };
    let mut write_failed = false;
    if !remembered.is_empty()
        && output
            .write_all(&remembered)
            .and_then(|_| output.flush())
            .is_err()
    {
        write_failed = true;
    }
    if !write_failed {
        for chunk in rx {
            if output
                .write_all(&chunk)
                .and_then(|_| output.flush())
                .is_err()
            {
                write_failed = true;
                break;
            }
        }
    }
    // Shut down both halves so the companion reader thread unblocks immediately
    // instead of remaining half-open and able to inject keystrokes.
    let _ = output.shutdown(Shutdown::Both);
    if write_failed {
        detach_client(&clients, client_id);
    }
}

fn detach_client(clients: &Clients, client_id: ClientId) {
    let (dropped_entry, changed) = {
        let mut state = lock_state(clients);
        let entry = state.entries.remove(&client_id);
        let changed = entry.as_ref().map(|_| {
            advance_epoch(&mut state, 1);
            (state.on_change.clone(), snapshot_locked(&state))
        });
        (entry, changed)
    };
    drop(dropped_entry);
    if let Some((on_change, presentation)) = changed {
        on_change(presentation);
    }
}

fn lock_state(clients: &Clients) -> std::sync::MutexGuard<'_, ClientSet> {
    clients
        .state
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
}

fn snapshot_locked(state: &ClientSet) -> PresentationSnapshot {
    PresentationSnapshot {
        attached_clients: u64::try_from(state.entries.len()).expect("PTY client count overflow"),
        attachment_epoch: state.attachment_epoch,
        changed_at: state.changed_at,
    }
}

fn advance_epoch(state: &mut ClientSet, transitions: usize) {
    let transitions = u64::try_from(transitions).expect("PTY attachment transition overflow");
    state.attachment_epoch = state
        .attachment_epoch
        .checked_add(transitions)
        .expect("PTY attachment epoch exhausted");
    state.changed_at = crate::util::now_secs();
}

fn new_with_callback(on_change: ChangeCallback) -> Clients {
    Arc::new(ClientsInner {
        state: Mutex::new(ClientSet {
            next_id: 1,
            entries: HashMap::new(),
            active_writers: 0,
            attachment_epoch: 0,
            changed_at: crate::util::now_secs(),
            on_change,
        }),
        writers_drained: Condvar::new(),
    })
}

#[cfg(test)]
#[path = "clients/tests.rs"]
mod tests;
