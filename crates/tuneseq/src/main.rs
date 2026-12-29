mod cli;
mod curve;
mod dial;
mod ipc_client;
mod meters_view;
mod parametric;
mod settings_modal;
mod spectrum_view;
mod target_modal;
mod undo;
mod window;

use std::path::Path;
use std::process::ExitCode;

use tracing_subscriber::EnvFilter;
use tunes_common::paths::AppPaths;

use crate::cli::{parse_cli_args, run_cli_command};
use crate::ipc_client::IpcClient;

/// Ensures `/usr/share` (and `/usr/local/share`) remain present in `XDG_DATA_DIRS`
/// when `tuneseq` is launched outside Snap from an IDE or Flatpak shell that
/// overwrote `XDG_DATA_DIRS` without system paths (otherwise GTK4 misses icon
/// themes, SVG MIME types, and GSettings schemas).
fn normalize_xdg_data_dirs(
    current: Option<&str>,
    in_snap: bool,
    has_usr_local_share: bool,
    has_usr_share: bool,
) -> Option<String> {
    if in_snap {
        return None;
    }
    let val = current?.trim();
    if val.is_empty() {
        return None;
    }
    let has_entry = |needle: &str| val.split(':').any(|p| p.trim_end_matches('/') == needle);
    if has_entry("/usr/share") {
        return None;
    }
    let mut updated = val.to_string();
    if has_usr_local_share && !has_entry("/usr/local/share") {
        updated.push_str(":/usr/local/share");
    }
    if has_usr_share {
        updated.push_str(":/usr/share");
    }
    if updated == val {
        None
    } else {
        Some(updated)
    }
}

fn ensure_system_xdg_data_dirs() {
    let current = std::env::var("XDG_DATA_DIRS").ok();
    let in_snap = std::env::var_os("SNAP").is_some();
    if let Some(fixed) = normalize_xdg_data_dirs(
        current.as_deref(),
        in_snap,
        Path::new("/usr/local/share").is_dir(),
        Path::new("/usr/share").is_dir(),
    ) {
        std::env::set_var("XDG_DATA_DIRS", fixed);
    }
}

fn main() -> ExitCode {
    ensure_system_xdg_data_dirs();
    let args = parse_cli_args();

    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("warn"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .init();

    let mut paths = AppPaths::discover();
    if let Some(ref dir) = args.runtime_dir {
        paths.runtime_dir = dir.clone();
    }
    let client = IpcClient::new(paths.socket_path());

    if args.has_one_shot_command() {
        return run_cli_command(&args, &client, &paths);
    }

    let code = window::run_gui(
        client,
        paths,
        args.safe_mode,
        args.theme,
        args.width,
        args.height,
        args.view,
        args.advanced,
        args.screenshot,
    );
    if code == gtk4::glib::ExitCode::SUCCESS {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_xdg_data_dirs_appends_system_paths_when_missing() {
        assert_eq!(
            normalize_xdg_data_dirs(
                Some("/home/user/.local/share/flatpak/exports/share"),
                false,
                true,
                true,
            ),
            Some(
                "/home/user/.local/share/flatpak/exports/share:/usr/local/share:/usr/share"
                    .to_string()
            )
        );
        assert_eq!(
            normalize_xdg_data_dirs(Some("/usr/local/share:/usr/share"), false, true, true),
            None
        );
        assert_eq!(
            normalize_xdg_data_dirs(Some("/usr/share/"), false, true, true),
            None
        );
        assert_eq!(
            normalize_xdg_data_dirs(
                Some("/home/user/.local/share/flatpak/exports/share"),
                true,
                true,
                true,
            ),
            None
        );
        assert_eq!(normalize_xdg_data_dirs(None, false, true, true), None);
    }
}
