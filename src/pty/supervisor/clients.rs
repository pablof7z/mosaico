use super::input_floor::PtyInput;
use super::watchers::Watchers;
use super::{trace, trace_bytes};
use crate::pty::{ConditionalKillOutcome, PresentationSnapshot};
use anyhow::Result;
use std::collections::{HashMap, VecDeque};
use std::io::{Read, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// Maximum queued unread bytes per attached client before it is treated as
/// stalled and evicted. Bounded in bytes (not chunk count) so bursts of tiny
/// PTY reads or initial 256 KiB backlog flushes never evict a healthy client.
const CLIENT_BUFFER_LIMIT_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct ClientId(u64);

struct ClientQueueState {
    buf: Vec<u8>,
    closed: bool,
}

struct ClientQueue {
    state: Mutex<ClientQueueState>,
    ready: Condvar,
}

impl ClientQueue {
    fn new(initial: Vec<u8>) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(ClientQueueState {
                buf: initial,
                closed: false,
            }),
            ready: Condvar::new(),
        })
    }

    fn try_push(&self, bytes: &[u8]) -> bool {
        let mut q = self
            .state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if q.closed || q.buf.len().saturating_add(bytes.len()) > CLIENT_BUFFER_LIMIT_BYTES {
            return false;
        }
        q.buf.extend_from_slice(bytes);
        self.ready.notify_one();
        true
    }

    fn close(&self) {
        let mut q = self
            .state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        q.closed = true;
        self.ready.notify_one();
    }

    fn pop_chunk(&self) -> Option<Vec<u8>> {
        let mut q = self
            .state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        while q.buf.is_empty() && !q.closed {
            q = self
                .ready
                .wait(q)
                .unwrap_or_else(|poison| poison.into_inner());
        }
        if q.buf.is_empty() {
            None
        } else {
            Some(std::mem::take(&mut q.buf))
        }
    }
}

struct ClientEntry {
    queue: Arc<ClientQueue>,
    shutdown_handle: UnixStream,
}

pub(super) struct ClientSet {
    next_id: u64,
    entries: HashMap<ClientId, ClientEntry>,
    active_writers: usize,
    attachment_epoch: u64,
    changed_at: u64,
    watchers: Arc<Watchers>,
}

pub(super) struct ClientsInner {
    state: Mutex<ClientSet>,
    writers_drained: Condvar,
}

pub(super) type Clients = Arc<ClientsInner>;

pub(super) fn new(watchers: Arc<Watchers>) -> Clients {
    Arc::new(ClientsInner {
        state: Mutex::new(ClientSet {
            next_id: 1,
            entries: HashMap::new(),
            active_writers: 0,
            attachment_epoch: 0,
            changed_at: crate::util::now_secs(),
            watchers,
        }),
        writers_drained: Condvar::new(),
    })
}

pub(super) fn register_watcher(clients: &Clients, stream: UnixStream) {
    // Hold `clients.state` while registering so the initial snapshot and all
    // subsequent attach/detach publications are strictly linearized by epoch.
    let state = lock_state(clients);
    state.watchers.add(stream, snapshot_locked(&state));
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
    mut stream: UnixStream,
    initial_input: Vec<u8>,
    pty_input: Arc<PtyInput>,
    clients: &Clients,
    backlog: &Arc<Mutex<VecDeque<u8>>>,
) -> Result<()> {
    let output = stream.try_clone()?;
    let shutdown_handle = output.try_clone()?;
    let remembered = backlog
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .iter()
        .copied()
        .collect::<Vec<_>>();
    let queue = ClientQueue::new(remembered);
    let client_id = {
        let mut state = lock_state(clients);
        let id = ClientId(state.next_id);
        state.next_id = state
            .next_id
            .checked_add(1)
            .expect("PTY client id exhausted");
        state.entries.insert(
            id,
            ClientEntry {
                queue: queue.clone(),
                shutdown_handle,
            },
        );
        state.active_writers += 1;
        advance_epoch(&mut state, 1);
        let presentation = snapshot_locked(&state);
        state.watchers.publish_presentation(presentation);
        id
    };

    let clients_for_writer = clients.clone();
    std::thread::spawn(move || {
        run_client_writer(clients_for_writer, client_id, output, queue);
    });

    let clients_for_reader = clients.clone();
    std::thread::spawn(move || {
        if !initial_input.is_empty() {
            trace_bytes("supervisor attach", &initial_input);
            if pty_input
                .write_client_bytes(&initial_input, Instant::now())
                .is_err()
            {
                trace("supervisor attach write error");
                detach_client(&clients_for_reader, client_id);
                return;
            }
        }
        let mut buf = [0_u8; 4096];
        loop {
            match stream.read(&mut buf) {
                Ok(0) => {
                    trace("supervisor attach eof");
                    break;
                }
                Ok(n) => {
                    trace_bytes("supervisor attach", &buf[..n]);
                    if pty_input
                        .write_client_bytes(&buf[..n], Instant::now())
                        .is_err()
                    {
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
    let evicted = {
        let mut state = lock_state(clients);
        let failed: Vec<ClientId> = state
            .entries
            .iter()
            .filter_map(|(&id, entry)| (!entry.queue.try_push(bytes)).then_some(id))
            .collect();
        let mut evicted = Vec::with_capacity(failed.len());
        for id in failed {
            if let Some(entry) = state.entries.remove(&id) {
                evicted.push(entry);
            }
        }
        let removed = evicted.len();
        if removed > 0 {
            advance_epoch(&mut state, removed);
            let presentation = snapshot_locked(&state);
            state.watchers.publish_presentation(presentation);
        }
        evicted
    };
    // Immediately close both queue and socket for evicted clients so any
    // writer blocked in write(2) AND its companion reader thread unblock now.
    for entry in evicted {
        entry.queue.close();
        let _ = entry.shutdown_handle.shutdown(Shutdown::Both);
    }
}

/// Closes all client output queues without mutating the recorded presentation
/// snapshot, then waits up to `timeout` for writer threads to flush queued bytes
/// (such as trailing child output and failure footers) before process exit.
pub(super) fn close_and_drain(clients: &Clients, timeout: Duration) {
    let drained_entries: Vec<ClientEntry> = {
        let mut state = lock_state(clients);
        state.entries.drain().map(|(_, entry)| entry).collect()
    };
    // Closing the queue without shutting down the socket lets every writer
    // flush all remaining queued bytes before closing its own socket.
    for entry in &drained_entries {
        entry.queue.close();
    }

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
    drop(state);
    drop(drained_entries);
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
    queue: Arc<ClientQueue>,
) {
    let _writer_guard = ActiveWriterGuard {
        clients: clients.clone(),
    };
    let mut write_failed = false;
    while let Some(chunk) = queue.pop_chunk() {
        if output
            .write_all(&chunk)
            .and_then(|_| output.flush())
            .is_err()
        {
            write_failed = true;
            break;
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
    let dropped_entry = {
        let mut state = lock_state(clients);
        let entry = state.entries.remove(&client_id);
        if entry.is_some() {
            advance_epoch(&mut state, 1);
            let presentation = snapshot_locked(&state);
            state.watchers.publish_presentation(presentation);
        }
        entry
    };
    if let Some(entry) = dropped_entry {
        entry.queue.close();
        let _ = entry.shutdown_handle.shutdown(Shutdown::Both);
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

#[cfg(test)]
#[path = "clients/tests.rs"]
mod tests;
