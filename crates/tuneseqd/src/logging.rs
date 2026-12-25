//! Bounded size-rotating log file writer for `tuneseqd` (non-RT control plane only).

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use tunes_common::ipc::sanitize_diagnostic_line;

pub const MAX_LOG_FILE_BYTES: u64 = 2 * 1024 * 1024;
pub const MAX_ROTATED_FILES: usize = 3;

#[derive(Clone)]
pub struct RotatingLogMakeWriter {
    inner: Arc<Mutex<RotatingFileState>>,
}

struct RotatingFileState {
    path: PathBuf,
    max_bytes: u64,
    max_backups: usize,
    current_size: u64,
    file: Option<File>,
}

impl RotatingLogMakeWriter {
    pub fn open(path: PathBuf, max_bytes: u64, max_backups: usize) -> io::Result<Self> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
            let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
        }

        let current_size = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        let file = open_private_append(&path)?;

        Ok(Self {
            inner: Arc::new(Mutex::new(RotatingFileState {
                path,
                max_bytes: max_bytes.max(1024),
                max_backups,
                current_size,
                file: Some(file),
            })),
        })
    }
}

pub struct RotatingLogGuard {
    inner: Arc<Mutex<RotatingFileState>>,
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for RotatingLogMakeWriter {
    type Writer = RotatingLogGuard;

    fn make_writer(&'a self) -> Self::Writer {
        RotatingLogGuard {
            inner: Arc::clone(&self.inner),
        }
    }
}

impl Write for RotatingLogGuard {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let Ok(mut state) = self.inner.lock() else {
            return Ok(buf.len());
        };
        if state.current_size.saturating_add(buf.len() as u64) > state.max_bytes {
            let _ = state.rotate();
        }
        if let Some(ref mut f) = state.file {
            let n = f.write(buf)?;
            state.current_size = state.current_size.saturating_add(n as u64);
            Ok(n)
        } else {
            Ok(buf.len())
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        if let Ok(mut state) = self.inner.lock() {
            if let Some(ref mut f) = state.file {
                f.flush()?;
            }
        }
        Ok(())
    }
}

impl RotatingFileState {
    fn rotate(&mut self) -> io::Result<()> {
        // Close active file handle before renaming.
        self.file.take();

        if self.max_backups == 0 {
            let _ = fs::remove_file(&self.path);
        } else {
            let oldest = rotated_path(&self.path, self.max_backups);
            if oldest.exists() {
                let _ = fs::remove_file(&oldest);
            }
            for idx in (1..self.max_backups).rev() {
                let src = rotated_path(&self.path, idx);
                let dst = rotated_path(&self.path, idx + 1);
                if src.exists() {
                    let _ = fs::rename(&src, &dst);
                }
            }
            if self.path.exists() {
                let _ = fs::rename(&self.path, rotated_path(&self.path, 1));
            }
        }

        let new_file = open_private_append(&self.path)?;
        self.file = Some(new_file);
        self.current_size = 0;
        Ok(())
    }
}

fn open_private_append(path: &Path) -> io::Result<File> {
    let file = OpenOptions::new().create(true).append(true).open(path)?;
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
    Ok(file)
}

fn rotated_path(base: &Path, index: usize) -> PathBuf {
    let mut name = base.as_os_str().to_os_string();
    name.push(format!(".{index}"));
    PathBuf::from(name)
}

/// Reads the last `max_lines` from the daemon log file and redacts local user paths/IPs.
pub fn read_recent_sanitized_logs(log_path: &Path, max_lines: usize) -> Vec<String> {
    let Ok(raw) = fs::read_to_string(log_path) else {
        return Vec::new();
    };
    let home = std::env::var("HOME").ok();
    let user = std::env::var("USER").ok();
    let lines: Vec<&str> = raw.lines().collect();
    let start = lines.len().saturating_sub(max_lines);
    lines[start..]
        .iter()
        .map(|line| sanitize_diagnostic_line(line, home.as_deref(), user.as_deref()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tracing_subscriber::fmt::MakeWriter;

    #[test]
    fn rotates_log_files_when_max_bytes_exceeded() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("logs/tuneseqd.log");
        let writer = RotatingLogMakeWriter::open(path.clone(), 1024, 2).unwrap();

        let payload = vec![b'a'; 600];
        for _ in 0..4 {
            let mut guard = writer.make_writer();
            guard.write_all(&payload).unwrap();
            guard.write_all(b"\n").unwrap();
            guard.flush().unwrap();
        }

        assert!(path.exists());
        assert!(rotated_path(&path, 1).exists());
        assert!(!rotated_path(&path, 3).exists());
    }
}
