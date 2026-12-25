//! Single-instance advisory file lock (`flock`) protecting `$XDG_RUNTIME_DIR/tunes-eq/engine.lock`.

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};

use tunes_common::error::{TunesError, TunesResult};

pub struct SingleInstanceLock {
    _file: File,
    path: PathBuf,
}

impl SingleInstanceLock {
    pub fn acquire(lock_path: &Path) -> TunesResult<Self> {
        if let Some(parent) = lock_path.parent() {
            fs::create_dir_all(parent)?;
            let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
        }

        let mut file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(lock_path)?;

        // SAFETY: `file.as_raw_fd()` is a valid open file descriptor owned by `file`.
        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if rc != 0 {
            return Err(TunesError::Ipc(format!(
                "another tuneseqd instance already holds {}",
                lock_path.display()
            )));
        }

        let _ = file.set_len(0);
        let _ = writeln!(file, "{}", std::process::id());
        let _ = file.flush();

        Ok(Self {
            _file: file,
            path: lock_path.to_path_buf(),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prevents_duplicate_daemon_instances() {
        let dir = tempfile::tempdir().unwrap();
        let lock_file = dir.path().join("engine.lock");

        let first = SingleInstanceLock::acquire(&lock_file).unwrap();
        let second = SingleInstanceLock::acquire(&lock_file);
        assert!(second.is_err());

        drop(first);
        let third = SingleInstanceLock::acquire(&lock_file);
        assert!(third.is_ok());
    }
}
