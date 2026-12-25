use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use clap::builder::styling::{Ansi256Color, AnsiColor, Effects, RgbColor, Style, Styles};
use clap::{CommandFactory, FromArgMatches, Parser};
use tracing::{error, info, warn};
use tracing_subscriber::fmt::writer::MakeWriterExt;
use tracing_subscriber::EnvFilter;
use tunes_common::banner::{render_cli_banner, ColorMode};
use tunes_common::paths::AppPaths;
use tuneseqd::daemon::EngineController;
use tuneseqd::ipc_server::IpcServer;
use tuneseqd::lock::SingleInstanceLock;
use tuneseqd::logging::{RotatingLogMakeWriter, MAX_LOG_FILE_BYTES, MAX_ROTATED_FILES};

static SIGNAL_SHUTDOWN: AtomicBool = AtomicBool::new(false);

extern "C" fn handle_termination_signal(_sig: libc::c_int) {
    SIGNAL_SHUTDOWN.store(true, Ordering::SeqCst);
}

#[derive(Debug, Parser)]
#[command(
    name = "tuneseqd",
    version,
    about = "tunesEQ background PipeWire audio engine",
    help_template = "{before-help}{usage-heading} {usage}\n\n{all-args}{after-help}"
)]
struct Args {
    /// Optional PipeWire remote socket name (defaults to system PipeWire or PIPEWIRE_REMOTE).
    #[arg(long)]
    pipewire_remote: Option<String>,

    /// Optional runtime directory override for engine.sock and engine.lock.
    #[arg(long)]
    runtime_dir: Option<PathBuf>,

    /// Start in safe mode (flat EQ, default routing, ignores persisted state).
    #[arg(long)]
    safe_mode: bool,

    /// Log level filter (error, warn, info, debug, trace).
    #[arg(long, default_value = "info")]
    log_level: String,
}

fn install_signal_handlers() {
    // SAFETY: `handle_termination_signal` is async-signal-safe (only performs an atomic store).
    unsafe {
        libc::signal(
            libc::SIGINT,
            handle_termination_signal as *const () as libc::sighandler_t,
        );
        libc::signal(
            libc::SIGTERM,
            handle_termination_signal as *const () as libc::sighandler_t,
        );
    }
}

fn build_daemon_cli_styles(mode: ColorMode) -> Styles {
    match mode {
        ColorMode::Plain => Styles::plain(),
        ColorMode::TrueColor => Styles::styled()
            .header(
                Style::new()
                    .bold()
                    .underline()
                    .fg_color(Some(RgbColor(251, 146, 60).into())),
            )
            .usage(
                Style::new()
                    .bold()
                    .underline()
                    .fg_color(Some(RgbColor(251, 146, 60).into())),
            )
            .literal(
                Style::new()
                    .bold()
                    .fg_color(Some(RgbColor(96, 165, 250).into())),
            )
            .placeholder(Style::new().fg_color(Some(RgbColor(245, 176, 65).into()))),
        ColorMode::Ansi256 => Styles::styled()
            .header(
                Style::new()
                    .bold()
                    .underline()
                    .fg_color(Some(Ansi256Color(208).into())),
            )
            .usage(
                Style::new()
                    .bold()
                    .underline()
                    .fg_color(Some(Ansi256Color(208).into())),
            )
            .literal(Style::new().bold().fg_color(Some(Ansi256Color(75).into())))
            .placeholder(Style::new().fg_color(Some(Ansi256Color(214).into()))),
        ColorMode::Ansi16 => Styles::styled()
            .header(AnsiColor::Yellow.on_default() | Effects::BOLD | Effects::UNDERLINE)
            .usage(AnsiColor::Yellow.on_default() | Effects::BOLD | Effects::UNDERLINE)
            .literal(AnsiColor::BrightBlue.on_default() | Effects::BOLD)
            .placeholder(AnsiColor::Yellow.on_default()),
    }
}

fn parse_args() -> Args {
    let mode = ColorMode::detect_stdout();
    let banner = render_cli_banner(
        "Background PipeWire audio engine",
        env!("CARGO_PKG_VERSION"),
    );
    let mut cmd = Args::command()
        .before_help(banner)
        .styles(build_daemon_cli_styles(mode));
    cmd = if mode == ColorMode::Plain {
        cmd.color(clap::ColorChoice::Never)
    } else {
        cmd.color(clap::ColorChoice::Always)
    };
    let matches = cmd.get_matches();
    match Args::from_arg_matches(&matches) {
        Ok(parsed) => parsed,
        Err(err) => err.exit(),
    }
}

fn main() -> ExitCode {
    let args = parse_args();

    let mut paths = AppPaths::discover();
    if let Some(dir) = args.runtime_dir {
        paths.runtime_dir = dir;
    }

    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new(args.log_level.as_str()));
    match RotatingLogMakeWriter::open(
        paths.daemon_log_file(),
        MAX_LOG_FILE_BYTES,
        MAX_ROTATED_FILES,
    ) {
        Ok(file_writer) => {
            tracing_subscriber::fmt()
                .with_env_filter(filter)
                .with_target(false)
                .with_ansi(false)
                .with_writer(std::io::stderr.and(file_writer))
                .init();
        }
        Err(err) => {
            tracing_subscriber::fmt()
                .with_env_filter(filter)
                .with_target(false)
                .init();
            warn!("rotating file logger unavailable ({err}); logging to stderr only");
        }
    }

    install_signal_handlers();

    let _lock = match SingleInstanceLock::acquire(&paths.lock_path()) {
        Ok(lock) => lock,
        Err(err) => {
            error!("{err}");
            return ExitCode::FAILURE;
        }
    };

    let ipc_shutdown = Arc::new(AtomicBool::new(false));
    let mut controller = match EngineController::start(
        &paths,
        args.pipewire_remote,
        args.safe_mode,
        Arc::clone(&ipc_shutdown),
    ) {
        Ok(ctrl) => ctrl,
        Err(err) => {
            error!("failed to start PipeWire audio engine: {err}");
            return ExitCode::FAILURE;
        }
    };

    let server = match IpcServer::bind(&paths.socket_path()) {
        Ok(srv) => srv,
        Err(err) => {
            error!("failed to bind IPC server: {err}");
            controller.shutdown();
            return ExitCode::FAILURE;
        }
    };

    // Bridge async-signal flag into controller shutdown flag on a lightweight watcher thread.
    let signal_bridge_flag = Arc::clone(&ipc_shutdown);
    let _watcher = std::thread::Builder::new()
        .name("tunes-sig-watch".to_string())
        .spawn(move || {
            while !signal_bridge_flag.load(Ordering::Acquire) {
                if SIGNAL_SHUTDOWN.load(Ordering::Acquire) {
                    signal_bridge_flag.store(true, Ordering::SeqCst);
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
        });

    info!("tuneseqd ready");
    if let Err(err) = server.run_loop(&mut controller, &ipc_shutdown) {
        error!("IPC loop error: {err}");
    }

    info!("tuneseqd shutting down cleanly");
    controller.shutdown();
    ExitCode::SUCCESS
}
