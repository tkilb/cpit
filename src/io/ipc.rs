//! Single-instance `flock` lock and Unix domain socket IPC in `$XDG_RUNTIME_DIR`.

#![allow(unsafe_code)]

use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io;
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::protocol::{read_frame, write_frame, IpcRequest, IpcResponse};

/// Resolves the runtime directory (`$XDG_RUNTIME_DIR`, falling back to a
/// per-UID `/tmp/cpit-<uid>` directory created with `0700` permissions).
pub fn runtime_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("XDG_RUNTIME_DIR") {
        if !dir.is_empty() {
            return PathBuf::from(dir);
        }
    }
    // SAFETY: `geteuid()` is always safe and returns the effective user ID.
    let uid = unsafe { libc::geteuid() };
    std::env::temp_dir().join(format!("cpit-{uid}"))
}

fn ensure_runtime_parent_dir(path: &Path) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.exists() {
            DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(parent)?;
        }
    }
    Ok(())
}

/// Default Unix socket path (`$XDG_RUNTIME_DIR/cpit.sock`).
pub fn default_socket_path() -> PathBuf {
    runtime_dir().join("cpit.sock")
}

/// Default single-instance lockfile path (`$XDG_RUNTIME_DIR/cpit.lock`).
pub fn default_lock_path() -> PathBuf {
    runtime_dir().join("cpit.lock")
}

/// Default state telemetry JSON path (`$XDG_RUNTIME_DIR/cpit/state.json`).
pub fn default_state_path() -> PathBuf {
    runtime_dir().join("cpit").join("state.json")
}

/// Exclusive non-blocking `flock` guard enforcing a single running daemon instance.
///
/// The kernel automatically releases the lock if the guard is dropped or the process exits.
#[derive(Debug)]
pub struct InstanceLock {
    _file: File,
    path: PathBuf,
}

impl InstanceLock {
    /// Attempts to acquire an exclusive non-blocking `flock` on `path`.
    ///
    /// Returns `ErrorKind::WouldBlock` if another CPit daemon already holds the lock.
    pub fn acquire(path: impl AsRef<Path>) -> io::Result<Self> {
        let path = path.as_ref().to_path_buf();
        ensure_runtime_parent_dir(&path)?;
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(&path)?;

        // SAFETY: `file.as_raw_fd()` is a valid open file descriptor for the duration of `flock`.
        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if rc != 0 {
            let err = io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::EWOULDBLOCK)
                || err.raw_os_error() == Some(libc::EAGAIN)
            {
                return Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    format!("another cpit daemon holds lock '{}'", path.display()),
                ));
            }
            return Err(err);
        }

        Ok(Self { _file: file, path })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// Non-blocking Unix domain socket IPC server owned by the daemon's `epoll` loop.
#[derive(Debug)]
pub struct IpcServer {
    listener: UnixListener,
    socket_path: PathBuf,
}

impl IpcServer {
    /// Binds a non-blocking Unix domain socket at `socket_path`.
    ///
    /// Callers must hold `InstanceLock` first so removing a stale socket file
    /// from a previous crashed run is race-free.
    pub fn bind(socket_path: impl AsRef<Path>) -> io::Result<Self> {
        let socket_path = socket_path.as_ref().to_path_buf();
        ensure_runtime_parent_dir(&socket_path)?;
        if socket_path.exists() {
            let _ = fs::remove_file(&socket_path);
        }
        let listener = UnixListener::bind(&socket_path)?;
        listener.set_nonblocking(true)?;
        Ok(Self {
            listener,
            socket_path,
        })
    }

    pub fn raw_fd(&self) -> RawFd {
        self.listener.as_raw_fd()
    }

    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }

    /// Accepts one pending client connection, reads its request, and returns
    /// `(stream, request)` so the daemon can reply via `reply()`.
    ///
    /// Per-client read/timeout/malformed-frame errors are logged and skipped so
    /// a buggy or abruptly disconnected client can never crash the daemon.
    /// Returns `Ok(None)` if no valid client request is waiting (`WouldBlock`).
    pub fn accept_request(&self) -> io::Result<Option<(UnixStream, IpcRequest)>> {
        loop {
            match self.listener.accept() {
                Ok((mut stream, _addr)) => {
                    // Use a short blocking read/write timeout per short-lived CLI request
                    // so a stalled peer can never block the daemon's event loop.
                    if let Err(e) = stream
                        .set_nonblocking(false)
                        .and_then(|()| stream.set_read_timeout(Some(Duration::from_millis(250))))
                        .and_then(|()| stream.set_write_timeout(Some(Duration::from_millis(250))))
                    {
                        eprintln!("[cpit] IPC client socket setup failed: {e}");
                        continue;
                    }
                    match read_frame(&mut stream) {
                        Ok(req) => return Ok(Some((stream, req))),
                        Err(e) => {
                            eprintln!("[cpit] ignoring malformed or stalled IPC client: {e}");
                            continue;
                        }
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(None),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
        }
    }

    /// Sends a response frame back to a connected client stream.
    pub fn reply(stream: &mut UnixStream, response: &IpcResponse) -> io::Result<()> {
        write_frame(stream, response)
    }
}

impl Drop for IpcServer {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.socket_path);
    }
}

/// Blocking Unix domain socket client used by CLI subcommands.
pub struct IpcClient;

impl IpcClient {
    /// Connects to `socket_path`, sends `request`, and returns the daemon's `IpcResponse`.
    pub fn send(socket_path: impl AsRef<Path>, request: &IpcRequest) -> io::Result<IpcResponse> {
        let mut stream = UnixStream::connect(socket_path)?;
        stream.set_read_timeout(Some(Duration::from_secs(5)))?;
        stream.set_write_timeout(Some(Duration::from_secs(5)))?;
        write_frame(&mut stream, request)?;
        read_frame(&mut stream)
    }

    /// Connects to `socket_path`, sends `IpcRequest::Watch`, and returns the
    /// streaming `UnixStream` for reading `TelemetrySnapshot` frames.
    pub fn connect_watch(socket_path: impl AsRef<Path>) -> io::Result<UnixStream> {
        let mut stream = UnixStream::connect(socket_path)?;
        stream.set_write_timeout(Some(Duration::from_secs(5)))?;
        write_frame(&mut stream, &IpcRequest::Watch)?;
        stream.set_read_timeout(None)?;
        Ok(stream)
    }
}
