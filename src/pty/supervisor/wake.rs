//! Event-driven wakeup pipe and process-wide `SIGCHLD` self-pipe multiplexer.

use anyhow::{Context, Result};
use std::os::fd::RawFd;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

pub(super) struct WakePipe {
    read_fd: RawFd,
    write_fd: RawFd,
}

impl WakePipe {
    pub(super) fn new() -> Result<Arc<Self>> {
        let (read_fd, write_fd) = create_nonblocking_pipe()?;
        Ok(Arc::new(Self { read_fd, write_fd }))
    }

    pub(super) fn read_fd(&self) -> RawFd {
        self.read_fd
    }

    pub(super) fn wake(&self) {
        let byte = 1_u8;
        loop {
            let written = unsafe {
                libc::write(
                    self.write_fd,
                    (&byte as *const u8).cast::<libc::c_void>(),
                    1,
                )
            };
            if written >= 0 {
                return;
            }
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            // `WouldBlock` means a wakeup byte is already queued in the pipe.
            return;
        }
    }

    pub(super) fn drain(&self) {
        let mut buf = [0_u8; 64];
        loop {
            let read = unsafe {
                libc::read(
                    self.read_fd,
                    buf.as_mut_ptr().cast::<libc::c_void>(),
                    buf.len(),
                )
            };
            if read > 0 {
                continue;
            }
            if read == 0 {
                return;
            }
            let err = std::io::Error::last_os_error();
            if err.kind() != std::io::ErrorKind::Interrupted {
                return;
            }
        }
    }
}

impl Drop for WakePipe {
    fn drop(&mut self) {
        unsafe {
            libc::close(self.read_fd);
            libc::close(self.write_fd);
        }
    }
}

pub(super) struct SigchldGuard {
    pipe: Arc<WakePipe>,
    registry: Arc<Mutex<Vec<Arc<WakePipe>>>>,
}

impl Drop for SigchldGuard {
    fn drop(&mut self) {
        let mut pipes = self
            .registry
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        pipes.retain(|entry| !Arc::ptr_eq(entry, &self.pipe));
    }
}

static SIGCHLD_WRITE_FD: AtomicI32 = AtomicI32::new(-1);
static SIGCHLD_REGISTRY: OnceLock<Arc<Mutex<Vec<Arc<WakePipe>>>>> = OnceLock::new();

extern "C" fn handle_sigchld(_signal: libc::c_int) {
    let fd = SIGCHLD_WRITE_FD.load(Ordering::Relaxed);
    if fd >= 0 {
        let byte = 1_u8;
        unsafe {
            let _ = libc::write(fd, (&byte as *const u8).cast::<libc::c_void>(), 1);
        }
    }
}

/// Register `pipe` to receive a wakeup byte whenever any child process in this
/// process exits (`SIGCHLD`). Safe across concurrent in-process supervisors.
pub(super) fn register_sigchld(pipe: Arc<WakePipe>) -> Result<SigchldGuard> {
    let registry = sigchld_registry()?;
    {
        let mut pipes = registry.lock().unwrap_or_else(|poison| poison.into_inner());
        pipes.push(pipe.clone());
    }
    Ok(SigchldGuard { pipe, registry })
}

fn sigchld_registry() -> Result<Arc<Mutex<Vec<Arc<WakePipe>>>>> {
    if let Some(existing) = SIGCHLD_REGISTRY.get() {
        return Ok(existing.clone());
    }
    let (read_fd, write_fd) = create_nonblocking_pipe()?;
    let registry = Arc::new(Mutex::new(Vec::<Arc<WakePipe>>::new()));
    if SIGCHLD_REGISTRY.set(registry.clone()).is_err() {
        unsafe {
            libc::close(read_fd);
            libc::close(write_fd);
        }
        return Ok(SIGCHLD_REGISTRY
            .get()
            .expect("SIGCHLD registry initialized")
            .clone());
    }

    SIGCHLD_WRITE_FD.store(write_fd, Ordering::Release);
    install_sigchld_handler()?;

    let forward_registry = registry.clone();
    std::thread::Builder::new()
        .name("pty-sigchld-dispatch".into())
        .spawn(move || {
            let mut buf = [0_u8; 64];
            loop {
                let mut fds = [libc::pollfd {
                    fd: read_fd,
                    events: libc::POLLIN,
                    revents: 0,
                }];
                let rc = unsafe { libc::poll(fds.as_mut_ptr(), 1, -1) };
                if rc < 0 {
                    let err = std::io::Error::last_os_error();
                    if err.kind() == std::io::ErrorKind::Interrupted {
                        continue;
                    }
                    break;
                }
                loop {
                    let n = unsafe {
                        libc::read(read_fd, buf.as_mut_ptr().cast::<libc::c_void>(), buf.len())
                    };
                    if n <= 0 {
                        break;
                    }
                }
                let targets: Vec<Arc<WakePipe>> = forward_registry
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner())
                    .clone();
                for target in targets {
                    target.wake();
                }
            }
        })
        .context("spawning SIGCHLD dispatch thread")?;

    Ok(registry)
}

fn install_sigchld_handler() -> Result<()> {
    unsafe {
        let mut action: libc::sigaction = std::mem::zeroed();
        action.sa_sigaction = handle_sigchld as *const () as usize;
        action.sa_flags = libc::SA_RESTART | libc::SA_NOCLDSTOP;
        libc::sigemptyset(&mut action.sa_mask);
        if libc::sigaction(libc::SIGCHLD, &action, std::ptr::null_mut()) != 0 {
            return Err(std::io::Error::last_os_error()).context("installing SIGCHLD handler");
        }
    }
    Ok(())
}

fn create_nonblocking_pipe() -> Result<(RawFd, RawFd)> {
    let mut fds = [0_i32; 2];
    if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error()).context("creating wakeup pipe");
    }
    for fd in fds {
        if let Err(err) = set_nonblocking_cloexec(fd) {
            unsafe {
                libc::close(fds[0]);
                libc::close(fds[1]);
            }
            return Err(err);
        }
    }
    Ok((fds[0], fds[1]))
}

fn set_nonblocking_cloexec(fd: RawFd) -> Result<()> {
    unsafe {
        let fd_flags = libc::fcntl(fd, libc::F_GETFD);
        if fd_flags < 0 || libc::fcntl(fd, libc::F_SETFD, fd_flags | libc::FD_CLOEXEC) < 0 {
            return Err(std::io::Error::last_os_error()).context("setting FD_CLOEXEC on pipe");
        }
        let status_flags = libc::fcntl(fd, libc::F_GETFL);
        if status_flags < 0 || libc::fcntl(fd, libc::F_SETFL, status_flags | libc::O_NONBLOCK) < 0 {
            return Err(std::io::Error::last_os_error()).context("setting O_NONBLOCK on pipe");
        }
    }
    Ok(())
}
