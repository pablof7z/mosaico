use anyhow::{bail, Context, Result};
use portable_pty::{native_pty_system, CommandBuilder, PtySize};
use std::collections::VecDeque;
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read, Write};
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

use clients::{attach_client, fanout, kill_if_headless, snapshot, Clients};
use input_floor::PtyInput;

const BACKLOG_LIMIT: usize = 256 * 1024;

pub(crate) type PresentationCallback =
    Arc<dyn Fn(String, crate::pty::PresentationSnapshot) + Send + Sync>;
pub(crate) type ExitReportCallback = Arc<dyn Fn(crate::pty::SupervisorExitReport) + Send + Sync>;

#[derive(Clone)]
pub struct SupervisorEventSink {
    pub(crate) on_presentation_changed: PresentationCallback,
    pub(crate) on_exit: ExitReportCallback,
}

impl Default for SupervisorEventSink {
    fn default() -> Self {
        Self {
            on_presentation_changed: Arc::new(|_, _| {}),
            on_exit: Arc::new(|_| {}),
        }
    }
}

impl std::fmt::Debug for SupervisorEventSink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SupervisorEventSink(..)")
    }
}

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
    pub events: SupervisorEventSink,
}

pub fn run_supervisor(args: SupervisorArgs) -> Result<()> {
    if args.command.is_empty() {
        bail!("pty supervisor command must not be empty");
    }
    let clients = clients::new(args.id.clone(), args.events.on_presentation_changed.clone());
    let backlog = Arc::new(Mutex::new(VecDeque::with_capacity(BACKLOG_LIMIT)));
    let mut session_exit_guard = session_exit::SessionExitGuard::new(
        args.id.clone(),
        clients.clone(),
        args.command.clone(),
        backlog.clone(),
        args.events.on_exit.clone(),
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
    ));

    // Binding is the public readiness boundary. Do it only after the harness
    // child exists and the output pump is installed; otherwise launchers can
    // attach to a socket whose supervisor is already failing startup.
    let listener = bind_supervisor_socket(&args.socket)?;
    run_accept_loop(
        &args.agent,
        &listener,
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
    })
}

fn bind_supervisor_socket(socket: &std::path::Path) -> Result<UnixListener> {
    if let Err(err) = std::fs::remove_file(socket) {
        if err.kind() != std::io::ErrorKind::NotFound {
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

#[allow(clippy::too_many_arguments)]
fn run_accept_loop(
    agent: &str,
    listener: &UnixListener,
    master: &(dyn portable_pty::MasterPty + Send),
    pty_input: &Arc<PtyInput>,
    child: &mut (dyn portable_pty::Child + Send + Sync),
    clients: &Clients,
    backlog: &Arc<Mutex<VecDeque<u8>>>,
    output_pump: &mut Option<std::thread::JoinHandle<()>>,
    session_exit_guard: &mut session_exit::SessionExitGuard,
) -> Result<()> {
    loop {
        if let Some(status) = child.try_wait()? {
            session_exit_guard.record_child_exit(agent, &status, output_pump);
            return Ok(());
        }
        match listener.accept() {
            Ok((stream, _)) => {
                stream
                    .set_nonblocking(false)
                    .context("setting accepted pty client socket blocking")?;
                match handle_client(stream, master, pty_input, child, clients, backlog) {
                    Ok(Some((status, _presentation))) => {
                        session_exit_guard.record_child_exit(agent, &status, output_pump);
                        return Ok(());
                    }
                    Ok(None) => {}
                    Err(e) => eprintln!("[mosaico pty supervisor] client error: {e:#}"),
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(e) => return Err(e).context("accepting pty client"),
        }
    }
}

fn cleanup_supervisor_files(socket: &std::path::Path, pty_id: &str) {
    if let Err(err) = std::fs::remove_file(socket) {
        if err.kind() != std::io::ErrorKind::NotFound {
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

const MAX_INJECT_BYTES: usize = 16 * 1024 * 1024;
const CLIENT_COMMAND_READ_TIMEOUT: Duration = Duration::from_secs(5);

fn handle_client(
    stream: UnixStream,
    master: &(dyn portable_pty::MasterPty + Send),
    pty_input: &Arc<PtyInput>,
    child: &mut (dyn portable_pty::Child + Send + Sync),
    clients: &Clients,
    backlog: &Arc<Mutex<VecDeque<u8>>>,
) -> Result<Option<(portable_pty::ExitStatus, crate::pty::PresentationSnapshot)>> {
    let _ = stream.set_read_timeout(Some(CLIENT_COMMAND_READ_TIMEOUT));
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line)?;
    let parts = line.split_whitespace().collect::<Vec<_>>();
    match parts.as_slice() {
        ["ATTACH", rows, cols] => {
            let _ = reader.get_ref().set_read_timeout(None);
            if let (Ok(rows), Ok(cols)) = (rows.parse::<u16>(), cols.parse::<u16>()) {
                let _ = master.resize(PtySize {
                    rows,
                    cols,
                    pixel_width: 0,
                    pixel_height: 0,
                });
            }
            attach_client(reader, pty_input.clone(), clients, backlog)?;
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
            let mut payload = vec![0_u8; len];
            reader.read_exact(&mut payload)?;
            trace_bytes("supervisor inject", &payload);
            let mut stream = reader.into_inner();
            let pty_input = pty_input.clone();
            std::thread::spawn(move || {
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
            reader.get_mut().write_all(b"READY\n")?;
            reader.get_mut().flush()?;
            Ok(None)
        }
        ["PRESENTATION"] => {
            let presentation = snapshot(clients);
            serde_json::to_writer(reader.get_mut(), &presentation)?;
            reader.get_mut().write_all(b"\n")?;
            reader.get_mut().flush()?;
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
            serde_json::to_writer(reader.get_mut(), &outcome)?;
            reader.get_mut().write_all(b"\n")?;
            reader.get_mut().flush()?;
            Ok(confirmed_status.map(|status| (status, snapshot(clients))))
        }
        _ => bail!("unknown pty supervisor command: {}", line.trim()),
    }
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
