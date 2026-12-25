//! User-private Unix domain socket IPC server and client helper.

use std::fs;
use std::io::ErrorKind;
use std::os::fd::AsRawFd;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use tracing::{debug, info, warn};
use tunes_common::error::TunesResult;
use tunes_common::ipc::{read_frame, write_frame, IpcRequest, IpcResponse};

use crate::daemon::EngineController;

/// Event-driven `poll(2)` timeout: instant wakeup on incoming IPC, periodic maintenance every 150 ms.
const POLL_TIMEOUT_MS: libc::c_int = 150;
const IO_TIMEOUT: Duration = Duration::from_secs(2);

pub struct IpcServer {
    listener: UnixListener,
    socket_path: PathBuf,
}

impl IpcServer {
    pub fn bind(socket_path: &Path) -> TunesResult<Self> {
        if let Some(parent) = socket_path.parent() {
            fs::create_dir_all(parent)?;
            let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
        }
        if socket_path.exists() {
            let _ = fs::remove_file(socket_path);
        }

        let listener = UnixListener::bind(socket_path)?;
        fs::set_permissions(socket_path, fs::Permissions::from_mode(0o600))?;
        listener.set_nonblocking(true)?;

        info!("IPC server listening on {}", socket_path.display());
        Ok(Self {
            listener,
            socket_path: socket_path.to_path_buf(),
        })
    }

    pub fn run_loop(
        &self,
        controller: &mut EngineController,
        shutdown_flag: &Arc<AtomicBool>,
    ) -> TunesResult<()> {
        let fd = self.listener.as_raw_fd();
        while !shutdown_flag.load(Ordering::Acquire) {
            controller.poll_background_tasks();

            let mut pfd = libc::pollfd {
                fd,
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: `pfd` points to a valid stack-allocated `pollfd` struct of length 1.
            let ready = unsafe { libc::poll(&mut pfd as *mut libc::pollfd, 1, POLL_TIMEOUT_MS) };
            if ready <= 0 {
                continue;
            }

            // Drain all immediately queued client connections without sleeping.
            while !shutdown_flag.load(Ordering::Acquire) {
                match self.listener.accept() {
                    Ok((mut stream, _addr)) => {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
                        let _ = stream.set_write_timeout(Some(IO_TIMEOUT));

                        match read_frame::<_, IpcRequest>(&mut stream) {
                            Ok(req) => {
                                debug!("IPC request: {req:?}");
                                let resp = controller.handle_request(req);
                                if let Err(err) = write_frame(&mut stream, &resp) {
                                    warn!("failed to send IPC response: {err}");
                                }
                            }
                            Err(err) => {
                                warn!("malformed IPC request: {err}");
                                let _ = write_frame(
                                    &mut stream,
                                    &IpcResponse::Error {
                                        code: "bad_request".to_string(),
                                        message: err.to_string(),
                                    },
                                );
                            }
                        }
                    }
                    Err(err) if err.kind() == ErrorKind::WouldBlock => break,
                    Err(err) => {
                        warn!("IPC accept error: {err}");
                        break;
                    }
                }
            }
        }
        Ok(())
    }
}

impl Drop for IpcServer {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.socket_path);
    }
}

/// Sends a single framed IPC request to a running `tuneseqd` socket and reads the response.
pub fn send_request(socket_path: &Path, request: &IpcRequest) -> TunesResult<IpcResponse> {
    let mut stream = UnixStream::connect(socket_path)?;
    stream.set_read_timeout(Some(IO_TIMEOUT))?;
    stream.set_write_timeout(Some(IO_TIMEOUT))?;
    write_frame(&mut stream, request)?;
    read_frame(&mut stream)
}
