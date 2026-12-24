//! Non-blocking `WATCH` stream registry driven by the supervisor `poll(2)` loop.

use super::wake::WakePipe;
use crate::pty::{PresentationSnapshot, SupervisorExitReport, SupervisorWatchEvent};
use std::collections::VecDeque;
use std::io::{ErrorKind, Read, Write};
use std::net::Shutdown;
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const WATCHER_BUFFER_LIMIT_BYTES: usize = 256 * 1024;

struct WatcherEntry {
    stream: UnixStream,
    pending: VecDeque<u8>,
}

pub(super) struct Watchers {
    entries: Mutex<Vec<WatcherEntry>>,
    wake: Arc<WakePipe>,
}

impl Watchers {
    pub(super) fn new(wake: Arc<WakePipe>) -> Arc<Self> {
        Arc::new(Self {
            entries: Mutex::new(Vec::new()),
            wake,
        })
    }

    pub(super) fn add(&self, stream: UnixStream, initial: PresentationSnapshot) {
        if stream.set_nonblocking(true).is_err() {
            return;
        }
        let frame = encode_event(&SupervisorWatchEvent::Presentation {
            presentation: initial,
        });
        let mut entry = WatcherEntry {
            stream,
            pending: VecDeque::new(),
        };
        if !write_or_queue(&mut entry, &frame) {
            return;
        }
        self.entries
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .push(entry);
        self.wake.wake();
    }

    pub(super) fn publish_presentation(&self, presentation: PresentationSnapshot) {
        let frame = encode_event(&SupervisorWatchEvent::Presentation { presentation });
        let mut needs_pollout = false;
        {
            let mut entries = self
                .entries
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            entries.retain_mut(|entry| {
                let alive = write_or_queue(entry, &frame);
                if alive && !entry.pending.is_empty() {
                    needs_pollout = true;
                }
                alive
            });
        }
        if needs_pollout {
            self.wake.wake();
        }
    }

    pub(super) fn publish_exit_and_flush(&self, report: &SupervisorExitReport, timeout: Duration) {
        let frame = encode_event(&SupervisorWatchEvent::Exit {
            report: report.clone(),
        });
        let mut entries = {
            let mut guard = self
                .entries
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            std::mem::take(&mut *guard)
        };
        entries.retain_mut(|entry| write_or_queue(entry, &frame));

        let deadline = Instant::now() + timeout;
        while entries.iter().any(|entry| !entry.pending.is_empty()) {
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                break;
            };
            let timeout_ms = i32::try_from(remaining.as_millis()).unwrap_or(i32::MAX);
            let mut pollfds: Vec<libc::pollfd> = entries
                .iter()
                .filter(|entry| !entry.pending.is_empty())
                .map(|entry| libc::pollfd {
                    fd: entry.stream.as_raw_fd(),
                    events: libc::POLLOUT,
                    revents: 0,
                })
                .collect();
            if pollfds.is_empty() {
                break;
            }
            let rc = unsafe {
                libc::poll(
                    pollfds.as_mut_ptr(),
                    pollfds.len() as libc::nfds_t,
                    timeout_ms.max(1),
                )
            };
            if rc < 0 {
                if std::io::Error::last_os_error().kind() == ErrorKind::Interrupted {
                    continue;
                }
                break;
            }
            if rc == 0 {
                break;
            }
            entries.retain_mut(|entry| {
                let fd = entry.stream.as_raw_fd();
                let Some(revents) = pollfds
                    .iter()
                    .find(|pfd| pfd.fd == fd)
                    .map(|pfd| pfd.revents)
                else {
                    return true;
                };
                if revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) != 0 {
                    return false;
                }
                if revents & libc::POLLOUT != 0 {
                    return flush_entry(entry);
                }
                true
            });
        }

        for entry in entries {
            let _ = entry.stream.shutdown(Shutdown::Both);
        }
    }

    pub(super) fn poll_entries(&self) -> Vec<(RawFd, i16)> {
        self.entries
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .iter()
            .map(|entry| {
                let mut events = libc::POLLIN;
                if !entry.pending.is_empty() {
                    events |= libc::POLLOUT;
                }
                (entry.stream.as_raw_fd(), events)
            })
            .collect()
    }

    pub(super) fn handle_poll_events(&self, ready: &[(RawFd, i16)]) {
        if ready.is_empty() {
            return;
        }
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        entries.retain_mut(|entry| {
            let fd = entry.stream.as_raw_fd();
            let Some(&(_, revents)) = ready.iter().find(|(ready_fd, _)| *ready_fd == fd) else {
                return true;
            };
            if revents == 0 {
                return true;
            }
            if revents & (libc::POLLERR | libc::POLLNVAL) != 0 {
                return false;
            }
            if revents & libc::POLLOUT != 0 && !flush_entry(entry) {
                return false;
            }
            if revents & (libc::POLLIN | libc::POLLHUP) != 0 {
                let mut discard = [0_u8; 64];
                loop {
                    match entry.stream.read(&mut discard) {
                        Ok(0) => return false,
                        Ok(_) => continue,
                        Err(err) if err.kind() == ErrorKind::Interrupted => continue,
                        Err(err) if err.kind() == ErrorKind::WouldBlock => {
                            if revents & libc::POLLHUP != 0 {
                                return false;
                            }
                            break;
                        }
                        Err(_) => return false,
                    }
                }
            }
            true
        });
    }

    #[cfg(test)]
    pub(super) fn count(&self) -> usize {
        self.entries
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .len()
    }
}

fn encode_event(event: &SupervisorWatchEvent) -> Vec<u8> {
    let mut bytes = serde_json::to_vec(event).expect("serializing SupervisorWatchEvent");
    bytes.push(b'\n');
    bytes
}

fn write_or_queue(entry: &mut WatcherEntry, bytes: &[u8]) -> bool {
    if entry.pending.is_empty() {
        let mut offset = 0;
        while offset < bytes.len() {
            match entry.stream.write(&bytes[offset..]) {
                Ok(0) => return false,
                Ok(n) => offset += n,
                Err(err) if err.kind() == ErrorKind::Interrupted => continue,
                Err(err) if err.kind() == ErrorKind::WouldBlock => break,
                Err(_) => return false,
            }
        }
        if offset == bytes.len() {
            return true;
        }
        let remaining = &bytes[offset..];
        if remaining.len() > WATCHER_BUFFER_LIMIT_BYTES {
            return false;
        }
        entry.pending.extend(remaining);
        true
    } else {
        if entry.pending.len().saturating_add(bytes.len()) > WATCHER_BUFFER_LIMIT_BYTES {
            return false;
        }
        entry.pending.extend(bytes);
        flush_entry(entry)
    }
}

fn flush_entry(entry: &mut WatcherEntry) -> bool {
    while !entry.pending.is_empty() {
        let (front, _) = entry.pending.as_slices();
        match entry.stream.write(front) {
            Ok(0) => return false,
            Ok(n) => {
                entry.pending.drain(..n);
            }
            Err(err) if err.kind() == ErrorKind::Interrupted => continue,
            Err(err) if err.kind() == ErrorKind::WouldBlock => return true,
            Err(_) => return false,
        }
    }
    true
}
