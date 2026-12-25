//! Command-line arguments and one-shot CLI control operations for `tuneseq`.

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use clap::builder::styling::{Ansi256Color, AnsiColor, Effects, RgbColor, Style, Styles};
use clap::{CommandFactory, FromArgMatches, Parser, ValueEnum};
use tunes_common::banner::{render_cli_banner, ColorMode};
use tunes_common::ipc::{
    sanitize_diagnostic_line, DiagnosticReport, IpcRequest, IpcResponse, IPC_PROTOCOL_VERSION,
};
use tunes_common::paths::AppPaths;
use tunes_config::atomic::atomic_write;
use tunes_config::is_autostart_enabled;

use crate::ipc_client::IpcClient;

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum CliTheme {
    System,
    Light,
    Dark,
}

#[derive(Debug, Parser)]
#[command(
    name = "tuneseq",
    version,
    about = "tunesEQ native Linux desktop music equalizer",
    help_template = "{before-help}{usage-heading} {usage}\n\n{all-args}{after-help}"
)]
pub struct CliArgs {
    /// Print current audio engine status and exit.
    #[arg(long)]
    pub status: bool,

    /// Output CLI responses as JSON when supported.
    #[arg(long)]
    pub json: bool,

    /// Enable equalizer processing (disable bypass) and exit.
    #[arg(long)]
    pub enable: bool,

    /// Disable equalizer processing (enable bypass) and exit.
    #[arg(long)]
    pub disable: bool,

    /// Toggle equalizer bypass state and exit.
    #[arg(long)]
    pub toggle: bool,

    /// List discovered PipeWire output devices and exit.
    #[arg(long)]
    pub list_devices: bool,

    /// List available factory and custom presets and exit.
    #[arg(long)]
    pub list_presets: bool,

    /// Load a named preset and exit.
    #[arg(long, value_name = "NAME")]
    pub preset: Option<String>,

    /// Reset equalizer to flat neutral settings and exit.
    #[arg(long)]
    pub reset: bool,

    /// Restore safe default configuration and flat equalizer settings, then exit.
    #[arg(long)]
    pub restore_defaults: bool,

    /// Trigger PipeWire engine recovery/reconnection and exit.
    #[arg(long)]
    pub recover: bool,

    /// Print a sanitized diagnostic report (no audio content or secrets) and exit.
    #[arg(long)]
    pub diagnostics: bool,

    /// Write a sanitized JSON diagnostic report to FILE and exit.
    #[arg(long, value_name = "FILE")]
    pub diagnostics_output: Option<PathBuf>,

    /// Stop the running background audio engine (`tuneseqd`) and exit.
    #[arg(long)]
    pub quit: bool,

    /// Start background engine in safe mode if auto-started.
    #[arg(long)]
    pub safe_mode: bool,

    /// Override runtime directory for `engine.sock`.
    #[arg(long)]
    pub runtime_dir: Option<PathBuf>,

    /// Initial UI color scheme override (`system`, `light`, or `dark`).
    #[arg(long, value_enum, default_value_t = CliTheme::System)]
    pub theme: CliTheme,

    /// Render the live GTK4 window to a PNG screenshot file and exit (for visual verification).
    #[arg(long, value_name = "PNG_PATH")]
    pub screenshot: Option<PathBuf>,

    /// Initial window width in logical pixels.
    #[arg(long, default_value_t = 1180)]
    pub width: i32,

    /// Initial window height in logical pixels.
    #[arg(long, default_value_t = 720)]
    pub height: i32,

    /// Initial view to display (`equalizer`, `presets`, or `devices`).
    #[arg(long, default_value = "equalizer")]
    pub view: String,

    /// Start with Advanced Parametric Mode active (hidden by default).
    #[arg(long)]
    pub advanced: bool,
}

impl CliArgs {
    pub fn has_one_shot_command(&self) -> bool {
        self.status
            || self.enable
            || self.disable
            || self.toggle
            || self.list_devices
            || self.list_presets
            || self.preset.is_some()
            || self.reset
            || self.restore_defaults
            || self.recover
            || self.diagnostics
            || self.diagnostics_output.is_some()
            || self.quit
    }
}

/// Build clap help styles matching the tunesEQ Studio Blue and Studio Orange palette.
fn build_cli_styles(mode: ColorMode) -> Styles {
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
            .placeholder(Style::new().fg_color(Some(RgbColor(245, 176, 65).into())))
            .valid(Style::new().fg_color(Some(RgbColor(56, 189, 248).into())))
            .invalid(
                Style::new()
                    .bold()
                    .fg_color(Some(RgbColor(248, 113, 113).into())),
            )
            .error(
                Style::new()
                    .bold()
                    .fg_color(Some(RgbColor(248, 113, 113).into())),
            ),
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
            .placeholder(Style::new().fg_color(Some(Ansi256Color(214).into())))
            .valid(Style::new().fg_color(Some(Ansi256Color(39).into())))
            .invalid(Style::new().bold().fg_color(Some(Ansi256Color(203).into())))
            .error(Style::new().bold().fg_color(Some(Ansi256Color(203).into()))),
        ColorMode::Ansi16 => Styles::styled()
            .header(AnsiColor::Yellow.on_default() | Effects::BOLD | Effects::UNDERLINE)
            .usage(AnsiColor::Yellow.on_default() | Effects::BOLD | Effects::UNDERLINE)
            .literal(AnsiColor::BrightBlue.on_default() | Effects::BOLD)
            .placeholder(AnsiColor::Yellow.on_default())
            .valid(AnsiColor::BrightCyan.on_default())
            .invalid(AnsiColor::Red.on_default() | Effects::BOLD)
            .error(AnsiColor::Red.on_default() | Effects::BOLD),
    }
}

/// Parse CLI arguments with the styled `tunesEQ` help banner attached.
pub fn parse_cli_args() -> CliArgs {
    let mode = ColorMode::detect_stdout();
    let banner = render_cli_banner(
        "Native Linux desktop music equalizer",
        env!("CARGO_PKG_VERSION"),
    );
    let mut cmd = CliArgs::command()
        .before_help(banner)
        .styles(build_cli_styles(mode));
    cmd = if mode == ColorMode::Plain {
        cmd.color(clap::ColorChoice::Never)
    } else {
        cmd.color(clap::ColorChoice::Always)
    };
    let matches = cmd.get_matches();
    match CliArgs::from_arg_matches(&matches) {
        Ok(parsed) => parsed,
        Err(err) => err.exit(),
    }
}

pub fn run_cli_command(args: &CliArgs, client: &IpcClient, paths: &AppPaths) -> ExitCode {
    if args.enable {
        return handle_simple(client, &IpcRequest::SetBypass(false), "Equalizer enabled");
    }
    if args.disable {
        return handle_simple(client, &IpcRequest::SetBypass(true), "Equalizer bypassed");
    }
    if args.toggle {
        return handle_simple(
            client,
            &IpcRequest::ToggleBypass,
            "Equalizer bypass toggled",
        );
    }
    if args.reset {
        return handle_simple(client, &IpcRequest::ResetFlat, "Equalizer reset to Flat");
    }
    if args.restore_defaults {
        return handle_simple(
            client,
            &IpcRequest::RestoreDefaults,
            "Restored safe default configuration and Flat equalizer",
        );
    }
    if args.recover {
        return handle_simple(
            client,
            &IpcRequest::TriggerRecovery,
            "PipeWire recovery requested",
        );
    }
    if args.diagnostics || args.diagnostics_output.is_some() {
        return run_diagnostics_command(args, client, paths);
    }
    if args.quit {
        return handle_simple(
            client,
            &IpcRequest::Shutdown,
            "Shutdown requested for tuneseqd",
        );
    }
    if let Some(ref name) = args.preset {
        match client.send(&IpcRequest::LoadPreset(name.clone())) {
            Ok(IpcResponse::Status(st)) => {
                if args.json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&st).unwrap_or_else(|_| "{}".to_string())
                    );
                } else {
                    println!(
                        "Loaded preset '{}' (preamp {:+.1} dB, recommended headroom {:+.1} dB)",
                        st.active_preset.as_deref().unwrap_or(name),
                        st.eq.preamp_db,
                        st.recommended_headroom_db
                    );
                }
                return ExitCode::SUCCESS;
            }
            Ok(IpcResponse::Error { message, .. }) => {
                eprintln!("Error: {message}");
                return ExitCode::FAILURE;
            }
            Ok(other) => {
                eprintln!("Unexpected response: {other:?}");
                return ExitCode::FAILURE;
            }
            Err(err) => {
                eprintln!("Could not connect to tuneseqd: {err}");
                return ExitCode::FAILURE;
            }
        }
    }
    if args.list_devices {
        match client.send(&IpcRequest::ListDevices) {
            Ok(IpcResponse::Devices(devices)) => {
                if args.json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&devices).unwrap_or_else(|_| "[]".to_string())
                    );
                } else if devices.is_empty() {
                    println!("No eligible output audio devices discovered.");
                } else {
                    for d in devices {
                        let def = if d.is_default { " [default]" } else { "" };
                        println!("{} ({}){}", d.description, d.node_name, def);
                    }
                }
                return ExitCode::SUCCESS;
            }
            Ok(IpcResponse::Error { message, .. }) => {
                eprintln!("Error: {message}");
                return ExitCode::FAILURE;
            }
            Ok(_) | Err(_) => {
                eprintln!("Could not query devices from tuneseqd.");
                return ExitCode::FAILURE;
            }
        }
    }
    if args.list_presets {
        match client.send(&IpcRequest::ListPresets { query: None }) {
            Ok(IpcResponse::Presets(presets)) => {
                if args.json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&presets).unwrap_or_else(|_| "[]".to_string())
                    );
                } else {
                    use std::io::Write;
                    let mut out = std::io::stdout().lock();
                    for p in presets {
                        let tag = if p.is_factory { "factory" } else { "custom" };
                        let fav = if p.is_favorite { "*" } else { " " };
                        if let Err(err) =
                            writeln!(out, "{fav} {} [{} - {}]", p.name, p.category, tag)
                        {
                            if err.kind() == std::io::ErrorKind::BrokenPipe {
                                break;
                            }
                            return ExitCode::FAILURE;
                        }
                    }
                }
                return ExitCode::SUCCESS;
            }
            Ok(IpcResponse::Error { message, .. }) => {
                eprintln!("Error: {message}");
                return ExitCode::FAILURE;
            }
            Ok(_) | Err(_) => {
                eprintln!("Could not query presets from tuneseqd.");
                return ExitCode::FAILURE;
            }
        }
    }
    if args.status {
        match client.send(&IpcRequest::GetStatus) {
            Ok(IpcResponse::Status(st)) => {
                if args.json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&st).unwrap_or_else(|_| "{}".to_string())
                    );
                } else {
                    println!("tunesEQ v{}", st.app_version);
                    println!("  State:      {:?}", st.state);
                    println!(
                        "  PipeWire:   {}",
                        st.pipewire_version.as_deref().unwrap_or("unknown")
                    );
                    println!(
                        "  Rate:       {:.1} kHz",
                        f64::from(st.sample_rate_hz) / 1000.0
                    );
                    println!("  Bypass:     {}", if st.bypass { "on" } else { "off" });
                    println!(
                        "  Output:     {}",
                        st.active_output_device.as_deref().unwrap_or("none")
                    );
                    println!(
                        "  Preset:     {} (slot {})",
                        st.active_preset.as_deref().unwrap_or("Custom"),
                        st.ab_slot
                    );
                    println!(
                        "  Preamp:     {:+.1} dB (recommended headroom {:+.1} dB)",
                        st.eq.preamp_db, st.recommended_headroom_db
                    );
                }
                return ExitCode::SUCCESS;
            }
            Ok(IpcResponse::Error { message, .. }) => {
                eprintln!("Error: {message}");
                return ExitCode::FAILURE;
            }
            Ok(other) => {
                eprintln!("Unexpected response from tuneseqd: {other:?}");
                return ExitCode::FAILURE;
            }
            Err(err) => {
                eprintln!("Could not query status from tuneseqd ({err}).");
                return ExitCode::FAILURE;
            }
        }
    }

    ExitCode::SUCCESS
}

fn run_diagnostics_command(args: &CliArgs, client: &IpcClient, paths: &AppPaths) -> ExitCode {
    let report = match client.send(&IpcRequest::GetDiagnostics) {
        Ok(IpcResponse::Diagnostics(rep)) => *rep,
        _ => build_offline_diagnostics(paths),
    };

    if let Some(ref out_path) = args.diagnostics_output {
        let json = match serde_json::to_vec_pretty(&report) {
            Ok(bytes) => bytes,
            Err(err) => {
                eprintln!("Failed to serialize diagnostics report: {err}");
                return ExitCode::FAILURE;
            }
        };
        if let Err(err) = atomic_write(out_path, &json) {
            eprintln!(
                "Failed to write diagnostics to {}: {err}",
                out_path.display()
            );
            return ExitCode::FAILURE;
        }
        println!(
            "Sanitized diagnostic report written to {}",
            out_path.display()
        );
        return ExitCode::SUCCESS;
    }

    if args.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&report).unwrap_or_else(|_| "{}".to_string())
        );
    } else {
        println!("tunesEQ Diagnostics Report (v{})", report.app_version);
        println!("  OS:             {}", report.os_release);
        println!(
            "  Session:        {} ({})",
            report.desktop_session, report.session_type
        );
        println!(
            "  Daemon:         {}",
            if report.daemon_reachable {
                "reachable"
            } else {
                "offline"
            }
        );
        println!(
            "  Engine State:   {}",
            report
                .engine_state
                .map(|s| format!("{s:?}"))
                .unwrap_or_else(|| "offline".to_string())
        );
        println!(
            "  PipeWire:       {}",
            report.pipewire_version.as_deref().unwrap_or("unknown")
        );
        println!(
            "  Safe Mode:      {} | Background: {} | Autostart: {}",
            report.safe_mode, report.background_mode, report.autostart_enabled
        );
        println!(
            "  Reconnects:     {} | Sleep/Resume recoveries: {}",
            report.reconnect_count, report.sleep_resume_count
        );
        println!(
            "  Active Output:  {} (follow default: {})",
            report.active_output_device.as_deref().unwrap_or("none"),
            report.follow_default_output
        );
        println!(
            "  Preset/EQ:      {} ({} bands, preamp {:+.1} dB, bypass {})",
            report.active_preset.as_deref().unwrap_or("unknown"),
            report.band_count,
            report.preamp_db,
            report.bypass
        );
        println!(
            "  Counters:       xruns={}, clipped_samples={}, links={}, routed_streams={}",
            report.xrun_count,
            report.clipped_samples,
            report.active_link_count,
            report.routed_stream_count
        );
        println!(
            "  Privacy:        audio_content_included={}, telemetry_enabled={}",
            report.audio_content_included, report.telemetry_enabled
        );
        if let Some(ref err) = report.last_error {
            println!("  Last Error:     {err}");
        }
        if !report.config_warnings.is_empty() {
            println!("  Config Warnings:");
            for w in &report.config_warnings {
                println!("    - {w}");
            }
        }
        if !report.recent_log_lines.is_empty() {
            println!("  Recent Log Lines ({}):", report.recent_log_lines.len());
            for line in &report.recent_log_lines {
                println!("    {line}");
            }
        }
    }
    ExitCode::SUCCESS
}

fn build_offline_diagnostics(paths: &AppPaths) -> DiagnosticReport {
    let generated_unix_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let home = std::env::var("HOME").ok();
    let user = std::env::var("USER").ok();
    let recent_log_lines = std::fs::read_to_string(paths.daemon_log_file())
        .ok()
        .map(|raw| {
            let lines: Vec<&str> = raw.lines().collect();
            let start = lines.len().saturating_sub(50);
            lines[start..]
                .iter()
                .map(|l| sanitize_diagnostic_line(l, home.as_deref(), user.as_deref()))
                .collect()
        })
        .unwrap_or_default();

    DiagnosticReport {
        app_version: env!("CARGO_PKG_VERSION").to_string(),
        protocol_version: IPC_PROTOCOL_VERSION,
        generated_unix_secs,
        audio_content_included: false,
        telemetry_enabled: false,
        os_release: read_os_pretty_name(),
        desktop_session: std::env::var("XDG_CURRENT_DESKTOP")
            .unwrap_or_else(|_| "unknown".to_string()),
        session_type: std::env::var("XDG_SESSION_TYPE").unwrap_or_else(|_| "unknown".to_string()),
        daemon_reachable: false,
        safe_mode: false,
        background_mode: true,
        autostart_enabled: is_autostart_enabled(&paths.autostart_desktop_file()),
        engine_state: None,
        pipewire_version: None,
        sample_rate_hz: None,
        quantum_frames: None,
        reconnect_count: 0,
        sleep_resume_count: 0,
        virtual_sink_id: None,
        filter_node_id: None,
        active_link_count: 0,
        routed_stream_count: 0,
        last_error: Some("tuneseqd is not currently running or reachable".to_string()),
        follow_default_output: true,
        active_output_device: None,
        devices: Vec::new(),
        active_preset: None,
        bypass: false,
        band_count: 0,
        preamp_db: 0.0,
        auto_headroom: false,
        limiter_enabled: false,
        recommended_headroom_db: 0.0,
        xrun_count: 0,
        clipped_samples: 0,
        config_warnings: Vec::new(),
        recent_log_lines,
    }
}

fn read_os_pretty_name() -> String {
    let Ok(raw) = std::fs::read_to_string("/etc/os-release") else {
        return "Linux (unknown)".to_string();
    };
    for line in raw.lines() {
        if let Some(val) = line.strip_prefix("PRETTY_NAME=") {
            return val.trim().trim_matches('"').to_string();
        }
    }
    "Linux".to_string()
}

fn handle_simple(client: &IpcClient, req: &IpcRequest, ok_msg: &str) -> ExitCode {
    match client.send(req) {
        Ok(IpcResponse::Ack) | Ok(IpcResponse::Status(_)) => {
            println!("{ok_msg}");
            ExitCode::SUCCESS
        }
        Ok(IpcResponse::Error { message, .. }) => {
            eprintln!("Error: {message}");
            ExitCode::FAILURE
        }
        Ok(other) => {
            eprintln!("Unexpected response: {other:?}");
            ExitCode::FAILURE
        }
        Err(err) => {
            eprintln!("Could not connect to tuneseqd: {err}");
            ExitCode::FAILURE
        }
    }
}
