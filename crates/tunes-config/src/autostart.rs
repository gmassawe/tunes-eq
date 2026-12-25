//! XDG login autostart management (`~/.config/autostart/io.github.tuneseq.desktop`).

use std::fs;
use std::path::Path;

use tunes_common::constants::{APP_ID, APP_NAME};
use tunes_common::error::TunesResult;

use crate::atomic::atomic_write;

/// Returns true if the tunesEQ XDG autostart entry is installed and enabled.
pub fn is_autostart_enabled(desktop_file: &Path) -> bool {
    let Ok(content) = fs::read_to_string(desktop_file) else {
        return false;
    };
    !content.lines().any(|line| {
        line.trim()
            .eq_ignore_ascii_case("X-GNOME-Autostart-enabled=false")
    }) && !content
        .lines()
        .any(|line| line.trim().eq_ignore_ascii_case("Hidden=true"))
}

/// Enables or disables login autostart for the background audio engine (`tuneseqd`).
pub fn set_autostart_enabled(
    desktop_file: &Path,
    enabled: bool,
    exec_command: &str,
) -> TunesResult<()> {
    if !enabled {
        if desktop_file.exists() {
            fs::remove_file(desktop_file)?;
        }
        return Ok(());
    }

    let safe_exec = exec_command.trim();
    let exec = if safe_exec.is_empty() {
        "tuneseqd"
    } else {
        safe_exec
    };

    let content = format!(
        "[Desktop Entry]\n\
Type=Application\n\
Version=1.0\n\
Name={APP_NAME} Audio Engine\n\
Comment=Background PipeWire equalizer engine for {APP_NAME}\n\
Exec={exec}\n\
Icon={APP_ID}\n\
Terminal=false\n\
Categories=AudioVideo;Audio;\n\
OnlyShowIn=GNOME;Ubuntu;XFCE;KDE;Cinnamon;MATE;\n\
X-GNOME-Autostart-enabled=true\n\
NoDisplay=true\n"
    );

    atomic_write(desktop_file, content.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn autostart_toggle_creates_and_removes_desktop_entry() {
        let dir = tempfile::tempdir().unwrap();
        let entry = dir.path().join("autostart/io.github.tuneseq.desktop");

        assert!(!is_autostart_enabled(&entry));
        set_autostart_enabled(&entry, true, "/usr/bin/tuneseqd").unwrap();
        assert!(is_autostart_enabled(&entry));
        let text = fs::read_to_string(&entry).unwrap();
        assert!(text.contains("Exec=/usr/bin/tuneseqd"));
        assert!(text.contains("X-GNOME-Autostart-enabled=true"));

        set_autostart_enabled(&entry, false, "/usr/bin/tuneseqd").unwrap();
        assert!(!is_autostart_enabled(&entry));
        assert!(!entry.exists());
    }
}
