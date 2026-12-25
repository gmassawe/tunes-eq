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

use std::process::ExitCode;

use tracing_subscriber::EnvFilter;
use tunes_common::paths::AppPaths;

use crate::cli::{parse_cli_args, run_cli_command};
use crate::ipc_client::IpcClient;

fn main() -> ExitCode {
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
