use anyhow::{bail, Context, Result};
use portable_pty::{native_pty_system, CommandBuilder, PtySize};
use std::collections::VecDeque;
use std::ffi::OsString;
use std::io::{ErrorKind, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[path = "supervisor/clients.rs"]
mod clients;
#[path = "supervisor/input_floor.rs"]
pub(super) mod input_floor;
#[path = "supervisor/session_exit.rs"]
mod session_exit;
#[path = "supervisor/termination.rs"]
mod termination;
#[path = "supervisor/wake.rs"]
mod wake;
#[path = "supervisor/watchers.rs"]
mod watchers;

use clients::{attach_client, fanout, kill_if_headless, register_watcher, snapshot, Clients};
use input_floor::PtyInput;
use wake::WakePipe;
use watchers::Watchers;

const BACKLOG_LIMIT: usize = 256 * 1024;
const MAX_INJECT_BYTES: usize = 16 * 1024 * 1024;
const MAX_COMMAND_LINE_BYTES: usize = 4096;
const CLIENT_COMMAND_READ_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone)]
pub struct SupervisorArgs {
    pub id: String,
    pub instance_token: String,
    pub socket: PathBuf,
    pub cwd: PathBuf,
    pub agent: String,
    pub channel: Option<String>,
    pub session_name: Option<String>,
    pub ephemeral: bool,
    pub command: Vec<String>,
}

pub fn run_supervisor(args: SupervisorArgs) -> Result<()> {
    if args.command.is_empty() {
        bail!("pty supervisor command must not be empty");
    }
    let wake_pipe = WakePipe::new()?;
    let _sigchld = wake::register_sigchld(wake_pipe.clone())?;
    let watchers = Watchers::new(wake_pipe.clone());
    let clients = clients::new(watchers.clone());
    let backlog = Arc::new(Mutex::new(VecDeque::with_capacity(BACKLOG_LIMIT)));
    let mut session_exit_guard = session_exit::SessionExitGuard::new(
        args.id.clone(),
        clients.clone(),
        watchers.clone(),
        args.command.clone(),
        backlog.clone(),
    );

    prepare_socket_dir(&args.socket)?;
    let pair = native_pty_system().openpty(PtySize {
        rows: 24,
        cols: 80,
        pixel_width: 0,
        pixel_height: 0,
    })?;
    let cmd = build_child_command(&args);
    let mut child = pair.slave.spawn_command(cmd)?;
    drop(pair.slave);
    if let Err(error) =
        super::meta::record_child_pid(&args.id, &args.instance_token, child.process_id())
    {
        eprintln!("[mosaico pty supervisor] could not persist child identity: {error:#}");
    }
    let pty_input = PtyInput::new(pair.master.take_writer()?);
    let mut output_pump = Some(spawn_output_pump(
        pair.master.try_clone_reader()?,
        clients.clone(),
        backlog.clone(),
        wake_pipe.clone(),
    ));

    // Binding is the public readiness boundary. Do it only after the harness
    // child exists and the output pump is installed; otherwise launchers can
    // attach to a socket whose supervisor is already failing startup.
    let listener = bind_supervisor_socket(&args.socket)?;
    run_accept_loop(
        &args.agent,
        &listener,
        &wake_pipe,
        &watchers,
        pair.master.as_ref(),
        &pty_input,
        child.as_mut(),
        &clients,
        &backlog,
        &mut output_pump,
        &mut session_exit_guard,
    )?;

    cleanup_supervisor_files(&args.socket, &args.id);
    Ok(())
}

fn prepare_socket_dir(socket: &std::path::Path) -> Result<()> {
    if let Some(parent) = socket.parent() {
        std::fs::create_dir_all(parent)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700))?;
        }
    }
    Ok(())
}

fn build_child_command(args: &SupervisorArgs) -> CommandBuilder {
    let mut cmd = CommandBuilder::from_argv(args.command.iter().map(OsString::from).collect());
    cmd.cwd(&args.cwd);
    cmd.env("MOSAICO_SPAWNED", "1");
    cmd.env("MOSAICO_AGENT", &args.agent);
    cmd.env("MOSAICO_PTY_SESSION", &args.id);
    cmd.env("MOSAICO_PTY_SOCKET", args.socket.as_os_str());
    for key in ["MOSAICO_PUBKEY", "AGENT_NSEC"] {
        if let Ok(value) = std::env::var(key) {
            cmd.env(key, value);
        } else {
            cmd.env_remove(key);
        }
    }
    if args.ephemeral {
        cmd.env("MOSAICO_EPHEMERAL", "1");
    } else {
        cmd.env_remove("MOSAICO_EPHEMERAL");
    }
    let term = std::env::var("TERM")
        .ok()
        .filter(|term| !term.is_empty() && term != "dumb")
        .unwrap_or_else(|| "xterm-256color".to_string());
    cmd.env("TERM", term);
    cmd.env("COLORTERM", "truecolor");
    cmd.env("CLICOLOR", "1");
    cmd.env("CLICOLOR_FORCE", "1");
    cmd.env("FORCE_COLOR", "1");
    cmd.env_remove("NO_COLOR");
    cmd.env_remove("MOSAICO_CHANNEL");
    if let Some(session_name) = &args.session_name {
        cmd.env("MOSAICO_SESSION_NAME", session_name);
    } else {
        cmd.env_remove("MOSAICO_SESSION_NAME");
    }
    cmd.env_remove("CLAUDE_CODE_SESSION_ID");
    cmd.env_remove("CLAUDE_CODE_CHILD_SESSION");
    cmd
}

fn spawn_output_pump(
    mut reader: Box<dyn Read + Send>,
    clients: Clients,
    backlog: Arc<Mutex<VecDeque<u8>>>,
    wake: Arc<WakePipe>,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let mut buf = [0_u8; 8192];
        while let Ok(n) = reader.read(&mut buf) {
            if n == 0 {
                break;
            }
            remember(&backlog, &buf[..n]);
            fanout(&clients, &buf[..n]);
        }
        // Secondary child-exit nudge in case EOF arrives alongside SIGCHLD.
        wake.wake();
    })
}

fn bind_supervisor_socket(socket: &std::path::Path) -> Result<UnixListener> {
    if let Err(err) = std::fs::remove_file(socket) {
        if err.kind() != ErrorKind::NotFound {
            eprintln!(
                "[mosaico pty supervisor] could not remove stale socket {}: {err}",
                socket.display()
            );
        }
    }
    let listener =
        UnixListener::bind(socket).with_context(|| format!("binding {}", socket.display()))?;
    listener.set_nonblocking(true)?;
    Ok(listener)
}

struct PendingClient {
    stream: UnixStream,
    buf: Vec<u8>,
    deadline: Instant,
}

enum PendingRead {
    Waiting,
    Ready { line: String, trailing: Vec<u8> },
    Closed,
}

impl PendingClient {
    fn new(stream: UnixStream) -> Result<Self> {
        stream
            .set_nonblocking(true)
            .context("setting accepted pty client socket nonblocking")?;
        Ok(Self {
            stream,
            buf: Vec::with_capacity(128),
            deadline: Instant::now() + CLIENT_COMMAND_READ_TIMEOUT,
        })
    }

    fn try_read_line(&mut self) -> PendingRead {
        let mut chunk = [0_u8; 1024];
        loop {
            match self.stream.read(&mut chunk) {
                Ok(0) => {
                    if self.buf.is_empty() {
                        return PendingRead::Closed;
                    }
                    let line = String::from_utf8_lossy(&self.buf).into_owned();
                    self.buf.clear();
                    return PendingRead::Ready {
                        line,
                        trailing: Vec::new(),
                    };
                }
                Ok(n) => {
                    self.buf.extend_from_slice(&chunk[..n]);
                    if let Some(pos) = self.buf.iter().position(|&b| b == b'\n') {
                        let trailing = self.buf.split_off(pos + 1);
                        let line = String::from_utf8_lossy(&self.buf).into_owned();
                        self.buf.clear();
                        return PendingRead::Ready { line, trailing };
                    }
                    if self.buf.len() > MAX_COMMAND_LINE_BYTES {
                        return PendingRead::Closed;
                    }
                }
                Err(err) if err.kind() == ErrorKind::Interrupted => continue,
                Err(err) if err.kind() == ErrorKind::WouldBlock => return PendingRead::Waiting,
                Err(_) => return PendingRead::Closed,
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn run_accept_loop(
    agent: &str,
    listener: &UnixListener,
    wake_pipe: &WakePipe,
    watchers: &Watchers,
    master: &(dyn portable_pty::MasterPty + Send),
    pty_input: &Arc<PtyInput>,
    child: &mut (dyn portable_pty::Child + Send + Sync),
    clients: &Clients,
    backlog: &Arc<Mutex<VecDeque<u8>>>,
    output_pump: &mut Option<std::thread::JoinHandle<()>>,
    session_exit_guard: &mut session_exit::SessionExitGuard,
) -> Result<()> {
    let mut pending_clients: Vec<PendingClient> = Vec::new();

    loop {
        if let Some(status) = child.try_wait()? {
            session_exit_guard.record_child_exit(agent, &status, output_pump);
            return Ok(());
        }

        let now = Instant::now();
        pending_clients.retain(|client| client.deadline > now);

        let watcher_fds = watchers.poll_entries();
        let mut pollfds = Vec::with_capacity(2 + pending_clients.len() + watcher_fds.len());
        pollfds.push(libc::pollfd {
            fd: listener.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        });
        pollfds.push(libc::pollfd {
            fd: wake_pipe.read_fd(),
            events: libc::POLLIN,
            revents: 0,
        });
        let pending_start = pollfds.len();
        for client in &pending_clients {
            pollfds.push(libc::pollfd {
                fd: client.stream.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            });
        }
        let watcher_start = pollfds.len();
        for &(fd, events) in &watcher_fds {
            pollfds.push(libc::pollfd {
                fd,
                events,
                revents: 0,
            });
        }

        let timeout_ms = pending_clients
            .iter()
            .map(|client| client.deadline.saturating_duration_since(now))
            .min()
            .map_or(-1_i32, |dur| {
                i32::try_from(dur.as_millis()).unwrap_or(i32::MAX).max(1)
            });

        let rc = unsafe {
            libc::poll(
                pollfds.as_mut_ptr(),
                pollfds.len() as libc::nfds_t,
                timeout_ms,
            )
        };
        if rc < 0 {
            let err = std::io::Error::last_os_error();
            if err.kind() == ErrorKind::Interrupted {
                continue;
            }
            return Err(err).context("polling pty supervisor sockets");
        }

        if pollfds[1].revents & libc::POLLIN != 0 {
            wake_pipe.drain();
        }

        let watcher_ready: Vec<(std::os::fd::RawFd, i16)> = pollfds[watcher_start..]
            .iter()
            .filter(|pfd| pfd.revents != 0)
            .map(|pfd| (pfd.fd, pfd.revents))
            .collect();
        if !watcher_ready.is_empty() {
            watchers.handle_poll_events(&watcher_ready);
        }

        // Advance pending control connections whose fds signaled readiness.
        let mut next_pending = Vec::with_capacity(pending_clients.len());
        for (mut client, pfd) in pending_clients
            .into_iter()
            .zip(&pollfds[pending_start..watcher_start])
        {
            let revents = pfd.revents;
            if revents == 0 {
                next_pending.push(client);
                continue;
            }
            if revents & (libc::POLLERR | libc::POLLNVAL) != 0 {
                continue;
            }
            match client.try_read_line() {
                PendingRead::Waiting => {
                    if revents & libc::POLLHUP == 0 {
                        next_pending.push(client);
                    }
                }
                PendingRead::Closed => {}
                PendingRead::Ready { line, trailing } => {
                    if let Some(status) = dispatch_client_command(
                        client.stream,
                        &line,
                        trailing,
                        master,
                        pty_input,
                        child,
                        clients,
                        backlog,
                    ) {
                        session_exit_guard.record_child_exit(agent, &status, output_pump);
                        return Ok(());
                    }
                }
            }
        }
        pending_clients = next_pending;

        // Accept new connections; attempt one immediate non-blocking read so
        // fast local RPCs (`PRESENTATION`, `WATCH`, `PING`) complete without an
        // extra `poll(2)` round-trip.
        if pollfds[0].revents & libc::POLLIN != 0 {
            loop {
                match listener.accept() {
                    Ok((stream, _)) => match PendingClient::new(stream) {
                        Ok(mut client) => match client.try_read_line() {
                            PendingRead::Waiting => pending_clients.push(client),
                            PendingRead::Closed => {}
                            PendingRead::Ready { line, trailing } => {
                                if let Some(status) = dispatch_client_command(
                                    client.stream,
                                    &line,
                                    trailing,
                                    master,
                                    pty_input,
                                    child,
                                    clients,
                                    backlog,
                                ) {
                                    session_exit_guard.record_child_exit(
                                        agent,
                                        &status,
                                        output_pump,
                                    );
                                    return Ok(());
                                }
                            }
                        },
                        Err(e) => eprintln!("[mosaico pty supervisor] client error: {e:#}"),
                    },
                    Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                    Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                    Err(e) => return Err(e).context("accepting pty client"),
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn dispatch_client_command(
    stream: UnixStream,
    line: &str,
    trailing: Vec<u8>,
    master: &(dyn portable_pty::MasterPty + Send),
    pty_input: &Arc<PtyInput>,
    child: &mut (dyn portable_pty::Child + Send + Sync),
    clients: &Clients,
    backlog: &Arc<Mutex<VecDeque<u8>>>,
) -> Option<portable_pty::ExitStatus> {
    match handle_command(
        stream, line, trailing, master, pty_input, child, clients, backlog,
    ) {
        Ok(Some((status, _presentation))) => Some(status),
        Ok(None) => None,
        Err(e) => {
            eprintln!("[mosaico pty supervisor] client error: {e:#}");
            None
        }
    }
}

fn cleanup_supervisor_files(socket: &std::path::Path, pty_id: &str) {
    if let Err(err) = std::fs::remove_file(socket) {
        if err.kind() != ErrorKind::NotFound {
            eprintln!(
                "[mosaico pty supervisor] could not remove socket {}: {err}",
                socket.display()
            );
        }
    }
    if let Err(err) = super::meta::remove_metadata(pty_id) {
        eprintln!("[mosaico pty supervisor] could not remove metadata for {pty_id}: {err:#}");
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_command(
    mut stream: UnixStream,
    line: &str,
    trailing: Vec<u8>,
    master: &(dyn portable_pty::MasterPty + Send),
    pty_input: &Arc<PtyInput>,
    child: &mut (dyn portable_pty::Child + Send + Sync),
    clients: &Clients,
    backlog: &Arc<Mutex<VecDeque<u8>>>,
) -> Result<Option<(portable_pty::ExitStatus, crate::pty::PresentationSnapshot)>> {
    let parts = line.split_whitespace().collect::<Vec<_>>();
    match parts.as_slice() {
        ["WATCH"] => {
            register_watcher(clients, stream);
            Ok(None)
        }
        ["ATTACH", rows, cols] => {
            stream
                .set_nonblocking(false)
                .context("setting attach socket blocking")?;
            let _ = stream.set_read_timeout(None);
            if let (Ok(rows), Ok(cols)) = (rows.parse::<u16>(), cols.parse::<u16>()) {
                let _ = master.resize(PtySize {
                    rows,
                    cols,
                    pixel_width: 0,
                    pixel_height: 0,
                });
            }
            attach_client(stream, trailing, pty_input.clone(), clients, backlog)?;
            Ok(None)
        }
        ["INJECT", submit_flag, len] => {
            let submit = match *submit_flag {
                "0" => false,
                "1" => true,
                other => anyhow::bail!("invalid INJECT submit flag: {other}"),
            };
            let len = len.parse::<usize>().context("invalid INJECT length")?;
            if len > MAX_INJECT_BYTES {
                anyhow::bail!("INJECT payload {len} bytes exceeds {MAX_INJECT_BYTES}-byte limit");
            }
            if trailing.len() > len {
                anyhow::bail!(
                    "INJECT trailing bytes {} exceed declared length {len}",
                    trailing.len()
                );
            }
            stream
                .set_nonblocking(false)
                .context("setting inject socket blocking")?;
            let _ = stream.set_read_timeout(Some(CLIENT_COMMAND_READ_TIMEOUT));
            let _ = stream.set_write_timeout(Some(CLIENT_COMMAND_READ_TIMEOUT));
            let pty_input = pty_input.clone();
            std::thread::spawn(move || {
                let mut payload = vec![0_u8; len];
                payload[..trailing.len()].copy_from_slice(&trailing);
                if trailing.len() < len
                    && stream.read_exact(&mut payload[trailing.len()..]).is_err()
                {
                    return;
                }
                trace_bytes("supervisor inject", &payload);
                let response = pty_input.try_inject(&payload, submit, Instant::now());
                let _ = serde_json::to_writer(&mut stream, &response)
                    .and_then(|_| stream.write_all(b"\n").map_err(serde_json::Error::io))
                    .and_then(|_| stream.flush().map_err(serde_json::Error::io));
            });
            Ok(None)
        }
        ["RESIZE", rows, cols] => {
            if let (Ok(rows), Ok(cols)) = (rows.parse::<u16>(), cols.parse::<u16>()) {
                master.resize(PtySize {
                    rows,
                    cols,
                    pixel_width: 0,
                    pixel_height: 0,
                })?;
            }
            Ok(None)
        }
        ["KILL"] => {
            let status = termination::terminate_child_confirmed(child)?;
            Ok(Some((status, snapshot(clients))))
        }
        ["PING"] => Ok(None),
        ["STARTED"] => {
            if let Some(status) = child.try_wait()? {
                return Ok(Some((status, snapshot(clients))));
            }
            prepare_sync_response(&stream)?;
            stream.write_all(b"READY\n")?;
            stream.flush()?;
            Ok(None)
        }
        ["PRESENTATION"] => {
            prepare_sync_response(&stream)?;
            let presentation = snapshot(clients);
            serde_json::to_writer(&mut stream, &presentation)?;
            stream.write_all(b"\n")?;
            stream.flush()?;
            Ok(None)
        }
        ["KILL_IF_HEADLESS", expected_epoch] => {
            let expected_epoch = expected_epoch
                .parse::<u64>()
                .context("invalid attachment epoch")?;
            let mut confirmed_status = None;
            let outcome = kill_if_headless(clients, expected_epoch, |_| {
                confirmed_status = Some(termination::terminate_child_confirmed(child)?);
                Ok(())
            })?;
            prepare_sync_response(&stream)?;
            serde_json::to_writer(&mut stream, &outcome)?;
            stream.write_all(b"\n")?;
            stream.flush()?;
            Ok(confirmed_status.map(|status| (status, snapshot(clients))))
        }
        _ => bail!("unknown pty supervisor command: {}", line.trim()),
    }
}

fn prepare_sync_response(stream: &UnixStream) -> Result<()> {
    stream
        .set_nonblocking(false)
        .context("setting pty control socket blocking for response")?;
    let _ = stream.set_write_timeout(Some(CLIENT_COMMAND_READ_TIMEOUT));
    Ok(())
}

fn remember(backlog: &Arc<Mutex<VecDeque<u8>>>, bytes: &[u8]) {
    let mut backlog = backlog.lock().unwrap();
    backlog.extend(bytes);
    while backlog.len() > BACKLOG_LIMIT {
        backlog.pop_front();
    }
}

pub(super) fn trace(message: &str) {
    let Ok(path) = std::env::var("MOSAICO_PTY_TRACE") else {
        return;
    };
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = writeln!(file, "{message}");
    }
}

pub(super) fn trace_bytes(label: &str, bytes: &[u8]) {
    let Ok(path) = std::env::var("MOSAICO_PTY_TRACE") else {
        return;
    };
    let hex = bytes
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<Vec<_>>()
        .join(" ");
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = writeln!(file, "{label}: {} bytes [{hex}]", bytes.len());
    }
}

#[cfg(test)]
#[path = "supervisor/tests.rs"]
mod tests;
