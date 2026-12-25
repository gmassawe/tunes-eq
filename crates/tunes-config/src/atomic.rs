//! Atomic file persistence and backup helpers.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use tunes_common::error::{TunesError, TunesResult};

/// Maximum file size accepted when loading configuration or imported presets (1 MiB).
pub const MAX_CONFIG_FILE_BYTES: u64 = 1024 * 1024;

/// Atomically writes `bytes` to `target_path` by writing to a sibling temporary file,
/// calling `sync_all`, and renaming into place.
pub fn atomic_write(target_path: &Path, bytes: &[u8]) -> TunesResult<()> {
    let parent = target_path.parent().ok_or_else(|| {
        TunesError::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "target path has no parent directory",
        ))
    })?;
    fs::create_dir_all(parent)?;

    let file_name = target_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("file");
    let pid = std::process::id();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp_path = parent.join(format!(".{file_name}.tmp.{pid}.{nanos}"));

    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&tmp_path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);

    fs::rename(&tmp_path, target_path)?;
    Ok(())
}

/// Copies an existing file to a timestamped backup sibling before migration or recovery.
pub fn backup_file(path: &Path, suffix: &str) -> TunesResult<Option<PathBuf>> {
    if !path.exists() {
        return Ok(None);
    }
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let file_name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("config");
    let backup = path.with_file_name(format!("{file_name}.{suffix}.{ts}"));
    fs::copy(path, &backup)?;
    Ok(Some(backup))
}

/// Reads a UTF-8 file with a strict upper bound on file size to guard against oversized/malicious inputs.
pub fn read_bounded_string(path: &Path, max_bytes: u64) -> TunesResult<String> {
    let meta = fs::metadata(path)?;
    if meta.len() > max_bytes {
        return Err(TunesError::InvalidParameter(format!(
            "file {} exceeds maximum allowed size ({} > {max_bytes} bytes)",
            path.display(),
            meta.len()
        )));
    }
    Ok(fs::read_to_string(path)?)
}
