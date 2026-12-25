//! Client helper for communicating with `tuneseqd` over `$XDG_RUNTIME_DIR/tunes-eq/engine.sock`.

use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use tunes_common::error::{TunesError, TunesResult};
use tunes_common::ipc::{read_frame, write_frame, IpcRequest, IpcResponse};

const IO_TIMEOUT: Duration = Duration::from_millis(1200);

#[derive(Debug, Clone)]
pub struct IpcClient {
    socket_path: PathBuf,
}

impl IpcClient {
    pub fn new(socket_path: PathBuf) -> Self {
        Self { socket_path }
    }

    pub fn send(&self, request: &IpcRequest) -> TunesResult<IpcResponse> {
        let mut stream = UnixStream::connect(&self.socket_path)?;
        stream.set_read_timeout(Some(IO_TIMEOUT))?;
        stream.set_write_timeout(Some(IO_TIMEOUT))?;
        write_frame(&mut stream, request)?;
        read_frame(&mut stream)
    }

    pub fn is_daemon_reachable(&self) -> bool {
        matches!(self.send(&IpcRequest::Ping), Ok(IpcResponse::Pong { .. }))
    }

    /// Attempts to start a sibling `tuneseqd` process if none is currently listening.
    pub fn try_spawn_daemon(&self, runtime_dir: &Path, safe_mode: bool) -> TunesResult<()> {
        if self.is_daemon_reachable() {
            return Ok(());
        }

        let daemon_bin = find_daemon_binary();
        let mut cmd = Command::new(&daemon_bin);
        cmd.arg("--runtime-dir").arg(runtime_dir);
        if safe_mode {
            cmd.arg("--safe-mode");
        }
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());

        cmd.spawn().map_err(|e| {
            TunesError::Ipc(format!(
                "failed to launch {} ({e}); start tuneseqd manually or check PATH",
                daemon_bin.display()
            ))
        })?;

        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            if self.is_daemon_reachable() {
                return Ok(());
            }
            thread::sleep(Duration::from_millis(40));
        }

        Err(TunesError::Ipc(
            "tuneseqd did not become ready within 3 seconds".to_string(),
        ))
    }
}

fn find_daemon_binary() -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let sibling = dir.join("tuneseqd");
            if sibling.exists() {
                return sibling;
            }
        }
    }
    PathBuf::from("tuneseqd")
}
