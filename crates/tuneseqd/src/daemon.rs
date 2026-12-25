//! Application controller mediating IPC requests, config persistence, presets,
//! device autoloading, A/B comparison, and the PipeWire audio engine.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use tracing::{info, warn};
use tunes_common::constants::DEFAULT_SAMPLE_RATE;
use tunes_common::eq::{EqConfig, MAX_PREAMP_DB, MIN_PREAMP_DB};
use tunes_common::error::TunesResult;
use tunes_common::ipc::{
    DeviceBindingInfo, DiagnosticDeviceInfo, DiagnosticReport, EngineStatus, IpcRequest,
    IpcResponse, LiveTelemetry, PresetMeta, IPC_PROTOCOL_VERSION,
};
use tunes_common::paths::AppPaths;
use tunes_config::{
    import_equalizer_apo, import_pipewire_eq_json, is_autostart_enabled, set_autostart_enabled,
    AbComparator, AppConfig, DeviceProfile, Preset, PresetStore,
};
use tunes_dsp::{
    recommended_headroom_db, DspParams, RtTelemetry, SpectrumAnalyzer, SpectrumTap,
    SPECTRUM_DEFAULT_FFT_SIZE,
};
use tunes_pipewire::backend::PipeWireBackend;

use crate::logging::read_recent_sanitized_logs;
use crate::sleep::{SleepEvent, SleepMonitor};

/// Debounce window for writing configuration changes to disk (prevents disk thrash during slider drags).
const CONFIG_SAVE_DEBOUNCE: Duration = Duration::from_millis(500);

pub struct EngineController {
    backend: PipeWireBackend,
    sleep_monitor: SleepMonitor,
    spectrum_analyzer: SpectrumAnalyzer,
    config_path: PathBuf,
    autostart_file: PathBuf,
    log_file: PathBuf,
    config_warnings: Vec<String>,
    config: AppConfig,
    presets: PresetStore,
    ab: AbComparator,
    safe_mode: bool,
    last_observed_device_key: Option<String>,
    active_volume_comp_db: f64,
    cached_recommended_headroom_db: f64,
    cached_headroom_rate: u32,
    dirty_since: Option<Instant>,
    shutdown_flag: Arc<AtomicBool>,
}

impl EngineController {
    pub fn start(
        paths: &AppPaths,
        remote_name: Option<String>,
        safe_mode: bool,
        shutdown_flag: Arc<AtomicBool>,
    ) -> TunesResult<Self> {
        let config_path = paths.config_file();
        let (config, config_warnings) = if safe_mode {
            info!("starting tuneseqd in safe mode (flat EQ, default routing, ignoring persisted config)");
            (
                AppConfig::default(),
                vec!["started in safe mode".to_string()],
            )
        } else {
            let report = AppConfig::load_with_recovery(&config_path);
            for w in &report.warnings {
                warn!("config load: {w}");
            }
            (report.config, report.warnings)
        };

        let presets = PresetStore::load(paths.presets_dir());
        let ab = AbComparator::new(config.eq.clone());
        let initial_params = DspParams::from_eq_config(&config.eq, DEFAULT_SAMPLE_RATE);
        let telemetry = Arc::new(RtTelemetry::new(DEFAULT_SAMPLE_RATE));
        let spectrum_tap = Arc::new(SpectrumTap::new());

        let backend = PipeWireBackend::start(initial_params, telemetry, spectrum_tap, remote_name)?;
        if !safe_mode && !config.follow_default_output {
            if let Some(ref preferred) = config.preferred_output_device {
                let _ = backend.select_output_device(Some(preferred.clone()));
            }
        }
        let sleep_monitor = SleepMonitor::start();
        let cached_recommended_headroom_db =
            recommended_headroom_db(&config.eq, DEFAULT_SAMPLE_RATE);

        Ok(Self {
            backend,
            sleep_monitor,
            spectrum_analyzer: SpectrumAnalyzer::new(SPECTRUM_DEFAULT_FFT_SIZE),
            config_path,
            autostart_file: paths.autostart_desktop_file(),
            log_file: paths.daemon_log_file(),
            config_warnings,
            config,
            presets,
            ab,
            safe_mode,
            last_observed_device_key: None,
            active_volume_comp_db: 0.0,
            cached_recommended_headroom_db,
            cached_headroom_rate: DEFAULT_SAMPLE_RATE,
            dirty_since: None,
            shutdown_flag,
        })
    }

    /// Periodic maintenance called by the IPC server loop:
    /// - Handles `login1` suspend/resume events.
    /// - Autoloads device-specific presets when the active output device changes.
    /// - Flushes debounced configuration writes atomically.
    pub fn poll_background_tasks(&mut self) {
        while let Some(evt) = self.sleep_monitor.try_recv() {
            match evt {
                SleepEvent::Suspending => self.backend.notify_suspend_prepare(),
                SleepEvent::Resumed => self.backend.notify_resume_recover(),
            }
        }

        self.check_device_autoload();

        if !self.safe_mode {
            if let Some(since) = self.dirty_since {
                if since.elapsed() >= CONFIG_SAVE_DEBOUNCE {
                    self.flush_config_now();
                }
            }
        }
    }

    fn check_device_autoload(&mut self) {
        let snap = self.backend.snapshot();
        let active_key = snap.active_output_device.as_ref().and_then(|node_name| {
            snap.devices
                .iter()
                .find(|d| &d.node_name == node_name)
                .map(|d| d.stable_key())
                .or_else(|| Some(node_name.clone()))
        });

        if active_key == self.last_observed_device_key {
            return;
        }
        self.last_observed_device_key = active_key.clone();

        if self.safe_mode {
            return;
        }

        let Some(key) = active_key else {
            return;
        };

        // Match exact device+route key first, then node_name fallback.
        let profile = self.config.device_profiles.get(&key).cloned().or_else(|| {
            snap.active_output_device
                .as_ref()
                .and_then(|n| self.config.device_profiles.get(n).cloned())
        });

        if let Some(profile) = profile {
            if let Some(preset) = self.presets.get(&profile.preset_name).cloned() {
                info!(
                    "autoloading preset '{}' (vol comp {:+.1} dB) for device '{}'",
                    preset.name, profile.volume_compensation_db, key
                );
                self.active_volume_comp_db = profile.volume_compensation_db;
                let mut next_eq = preset.eq;
                next_eq.bypass = self.config.eq.bypass;
                if self.push_eq_to_dsp(&next_eq).is_ok() {
                    self.config.eq = next_eq.clone();
                    self.config.active_preset = preset.name;
                    self.ab.update_active(next_eq);
                }
            }
        } else if self.active_volume_comp_db != 0.0 {
            self.active_volume_comp_db = 0.0;
            let eq = self.config.eq.clone();
            let _ = self.push_eq_to_dsp(&eq);
        }
    }

    pub fn handle_request(&mut self, request: IpcRequest) -> IpcResponse {
        match request {
            IpcRequest::Ping => IpcResponse::Pong {
                protocol_version: IPC_PROTOCOL_VERSION,
            },
            IpcRequest::GetStatus => IpcResponse::Status(Box::new(self.build_status())),
            IpcRequest::GetLiveTelemetry {
                include_spectrum,
                source,
                fft_size,
            } => IpcResponse::LiveTelemetry(Box::new(self.build_live_telemetry(
                include_spectrum,
                source,
                fft_size,
            ))),
            IpcRequest::SetSpectrumEnabled(enabled) => {
                self.backend.spectrum_tap().set_enabled(enabled);
                IpcResponse::Ack
            }
            IpcRequest::GetSpectrum { source, fft_size } => {
                let sr = self.active_sample_rate();
                let frame = self.spectrum_analyzer.analyze_from_tap(
                    self.backend.spectrum_tap(),
                    source,
                    sr,
                    fft_size,
                );
                IpcResponse::Spectrum(frame)
            }
            IpcRequest::SetBypass(bypass) => self.apply_bypass(bypass),
            IpcRequest::ToggleBypass => self.apply_bypass(!self.config.eq.bypass),
            IpcRequest::SetEq(new_eq) => self.apply_eq(new_eq, None),
            IpcRequest::ResetFlat => {
                let flat = EqConfig::flat_12_band();
                self.apply_eq(flat, Some("Flat".to_string()))
            }
            IpcRequest::ListDevices => IpcResponse::Devices(self.backend.snapshot().devices),
            IpcRequest::SelectOutputDevice { node_name } => {
                match self.backend.select_output_device(node_name.clone()) {
                    Ok(()) => {
                        self.config.follow_default_output = node_name.is_none();
                        self.config.preferred_output_device = node_name;
                        self.mark_dirty();
                        IpcResponse::Ack
                    }
                    Err(err) => IpcResponse::Error {
                        code: "device_select_failed".to_string(),
                        message: err.to_string(),
                    },
                }
            }
            IpcRequest::ListPresets { query } => {
                let list = self
                    .presets
                    .list_summaries(&self.config.favorites, query.as_deref())
                    .into_iter()
                    .map(|s| PresetMeta {
                        name: s.name,
                        category: s.category,
                        description: s.description,
                        is_factory: s.is_factory,
                        is_favorite: s.is_favorite,
                    })
                    .collect();
                IpcResponse::Presets(list)
            }
            IpcRequest::LoadPreset(name) => {
                let Some(preset) = self.presets.get(&name).cloned() else {
                    return IpcResponse::Error {
                        code: "preset_not_found".to_string(),
                        message: format!("preset '{name}' not found"),
                    };
                };
                let mut next_eq = preset.eq;
                next_eq.bypass = self.config.eq.bypass;
                match self.apply_eq(next_eq, Some(preset.name)) {
                    IpcResponse::Ack => IpcResponse::Status(Box::new(self.build_status())),
                    err => err,
                }
            }
            IpcRequest::SavePreset { name } => {
                let preset = Preset::custom(name.clone(), self.config.eq.clone());
                match self.presets.save_custom(preset, self.active_sample_rate()) {
                    Ok(()) => {
                        self.config.active_preset = name.trim().to_string();
                        self.mark_dirty();
                        IpcResponse::Ack
                    }
                    Err(err) => IpcResponse::Error {
                        code: "preset_save_failed".to_string(),
                        message: err.to_string(),
                    },
                }
            }
            IpcRequest::RenamePreset { old_name, new_name } => {
                match self
                    .presets
                    .rename_custom(&old_name, &new_name, self.active_sample_rate())
                {
                    Ok(()) => {
                        if self.config.active_preset == old_name {
                            self.config.active_preset = new_name.trim().to_string();
                        }
                        if self.config.favorites.remove(&old_name) {
                            self.config.favorites.insert(new_name.trim().to_string());
                        }
                        self.mark_dirty();
                        IpcResponse::Ack
                    }
                    Err(err) => IpcResponse::Error {
                        code: "preset_rename_failed".to_string(),
                        message: err.to_string(),
                    },
                }
            }
            IpcRequest::DuplicatePreset {
                source_name,
                new_name,
            } => match self
                .presets
                .duplicate(&source_name, &new_name, self.active_sample_rate())
            {
                Ok(()) => IpcResponse::Ack,
                Err(err) => IpcResponse::Error {
                    code: "preset_duplicate_failed".to_string(),
                    message: err.to_string(),
                },
            },
            IpcRequest::DeletePreset(name) => match self.presets.delete_custom(&name) {
                Ok(()) => {
                    self.config.favorites.remove(&name);
                    if self.config.active_preset == name {
                        self.config.active_preset = "Custom".to_string();
                    }
                    self.mark_dirty();
                    IpcResponse::Ack
                }
                Err(err) => IpcResponse::Error {
                    code: "preset_delete_failed".to_string(),
                    message: err.to_string(),
                },
            },
            IpcRequest::ToggleFavoritePreset(name) => {
                if !self.config.favorites.remove(&name) {
                    self.config.favorites.insert(name);
                }
                self.mark_dirty();
                IpcResponse::Ack
            }
            IpcRequest::RestoreFactoryPreset(name) => match self.presets.restore_factory(&name) {
                Ok(()) => IpcResponse::Ack,
                Err(err) => IpcResponse::Error {
                    code: "preset_restore_failed".to_string(),
                    message: err.to_string(),
                },
            },
            IpcRequest::ImportPreset {
                name,
                format,
                content,
            } => {
                let sr = self.active_sample_rate();
                let res = match format.to_ascii_lowercase().as_str() {
                    "native" | "json" => self
                        .presets
                        .import_native_json(&content, sr)
                        .map(|p| (p.name, Vec::new())),
                    "apo" | "autoeq" => import_equalizer_apo(&name, &content, sr).and_then(|r| {
                        let pname = r.preset.name.clone();
                        self.presets.save_custom(r.preset, sr)?;
                        Ok((pname, r.warnings))
                    }),
                    "pipewire_json" | "pw_json" => import_pipewire_eq_json(&name, &content, sr)
                        .and_then(|r| {
                            let pname = r.preset.name.clone();
                            self.presets.save_custom(r.preset, sr)?;
                            Ok((pname, r.warnings))
                        }),
                    other => {
                        return IpcResponse::Error {
                            code: "unsupported_format".to_string(),
                            message: format!("unsupported import format '{other}'"),
                        };
                    }
                };
                match res {
                    Ok((preset_name, warnings)) => IpcResponse::ImportOk {
                        preset_name,
                        warnings,
                    },
                    Err(err) => IpcResponse::Error {
                        code: "preset_import_failed".to_string(),
                        message: err.to_string(),
                    },
                }
            }
            IpcRequest::ToggleAb => {
                let next_eq = self.ab.toggle();
                match self.push_eq_to_dsp(&next_eq) {
                    Ok(()) => {
                        self.config.eq = next_eq;
                        IpcResponse::Status(Box::new(self.build_status()))
                    }
                    Err(err) => IpcResponse::Error {
                        code: "audio_engine_busy".to_string(),
                        message: err.to_string(),
                    },
                }
            }
            IpcRequest::CopyAbToOther => {
                self.ab.copy_active_to_other();
                IpcResponse::Ack
            }
            IpcRequest::GetDeviceBindings => {
                let list = self
                    .config
                    .device_profiles
                    .iter()
                    .map(|(k, v)| DeviceBindingInfo {
                        device_key: k.clone(),
                        device_description: v.device_description.clone(),
                        preset_name: v.preset_name.clone(),
                        volume_compensation_db: v.volume_compensation_db,
                    })
                    .collect();
                IpcResponse::DeviceBindings(list)
            }
            IpcRequest::BindDevicePreset {
                device_key,
                device_description,
                preset_name,
                volume_compensation_db,
            } => {
                if self.presets.get(&preset_name).is_none() {
                    return IpcResponse::Error {
                        code: "preset_not_found".to_string(),
                        message: format!("preset '{preset_name}' not found"),
                    };
                }
                if !volume_compensation_db.is_finite() || volume_compensation_db.abs() > 24.0 {
                    return IpcResponse::Error {
                        code: "invalid_parameter".to_string(),
                        message: "volume compensation must be within [-24.0, 24.0] dB".to_string(),
                    };
                }
                self.config.device_profiles.insert(
                    device_key,
                    DeviceProfile {
                        device_description,
                        preset_name,
                        volume_compensation_db,
                    },
                );
                self.mark_dirty();
                IpcResponse::Ack
            }
            IpcRequest::UnbindDevicePreset { device_key } => {
                self.config.device_profiles.remove(&device_key);
                self.mark_dirty();
                IpcResponse::Ack
            }
            IpcRequest::GetDiagnostics => {
                IpcResponse::Diagnostics(Box::new(self.build_diagnostics()))
            }
            IpcRequest::GetPreferences => IpcResponse::Preferences {
                background_mode: self.config.background_mode,
                autostart_enabled: is_autostart_enabled(&self.autostart_file),
            },
            IpcRequest::SetBackgroundMode(enabled) => {
                self.config.background_mode = enabled;
                self.mark_dirty();
                IpcResponse::Ack
            }
            IpcRequest::SetAutostart(enabled) => {
                let exec = std::env::current_exe()
                    .ok()
                    .and_then(|p| p.to_str().map(str::to_string))
                    .unwrap_or_else(|| "tuneseqd".to_string());
                match set_autostart_enabled(&self.autostart_file, enabled, &exec) {
                    Ok(()) => IpcResponse::Ack,
                    Err(err) => IpcResponse::Error {
                        code: "autostart_failed".to_string(),
                        message: err.to_string(),
                    },
                }
            }
            IpcRequest::TriggerRecovery => {
                self.backend.trigger_recovery();
                IpcResponse::Ack
            }
            IpcRequest::RestoreDefaults => {
                self.config = AppConfig::default();
                self.active_volume_comp_db = 0.0;
                self.ab = AbComparator::new(self.config.eq.clone());
                let _ = self.backend.select_output_device(None);
                let eq_copy = self.config.eq.clone();
                if let Err(err) = self.push_eq_to_dsp(&eq_copy) {
                    return IpcResponse::Error {
                        code: "audio_engine_busy".to_string(),
                        message: err.to_string(),
                    };
                }
                self.flush_config_now();
                IpcResponse::Status(Box::new(self.build_status()))
            }
            IpcRequest::Shutdown => {
                info!("received IPC shutdown request");
                self.shutdown_flag.store(true, Ordering::SeqCst);
                IpcResponse::Ack
            }
        }
    }

    fn apply_eq(&mut self, new_eq: EqConfig, preset_label: Option<String>) -> IpcResponse {
        let sample_rate = self.active_sample_rate();
        if let Err(err) = new_eq.validate(sample_rate) {
            return IpcResponse::Error {
                code: "invalid_parameter".to_string(),
                message: err.to_string(),
            };
        }
        match self.push_eq_to_dsp(&new_eq) {
            Ok(()) => {
                self.config.eq = new_eq.clone();
                self.ab.update_active(new_eq);
                if let Some(label) = preset_label {
                    self.config.active_preset = label;
                }
                self.mark_dirty();
                IpcResponse::Ack
            }
            Err(err) => IpcResponse::Error {
                code: "audio_engine_busy".to_string(),
                message: err.to_string(),
            },
        }
    }

    fn apply_bypass(&mut self, bypass: bool) -> IpcResponse {
        let mut next_eq = self.config.eq.clone();
        next_eq.bypass = bypass;
        match self.push_eq_to_dsp(&next_eq) {
            Ok(()) => {
                self.config.eq.bypass = bypass;
                self.ab.update_active(next_eq);
                self.mark_dirty();
                IpcResponse::Ack
            }
            Err(err) => {
                warn!("failed to push bypass state: {err}");
                IpcResponse::Error {
                    code: "audio_engine_busy".to_string(),
                    message: err.to_string(),
                }
            }
        }
    }

    fn push_eq_to_dsp(&mut self, eq: &EqConfig) -> TunesResult<()> {
        let mut effective = eq.clone();
        if self.active_volume_comp_db != 0.0 {
            effective.preamp_db = (effective.preamp_db + self.active_volume_comp_db)
                .clamp(MIN_PREAMP_DB, MAX_PREAMP_DB);
        }
        let sr = self.active_sample_rate();
        self.cached_recommended_headroom_db = recommended_headroom_db(eq, sr);
        self.cached_headroom_rate = sr;
        let params = DspParams::from_eq_config(&effective, sr);
        self.backend.push_dsp_params(params)
    }

    fn mark_dirty(&mut self) {
        if !self.safe_mode && self.dirty_since.is_none() {
            self.dirty_since = Some(Instant::now());
        }
    }

    fn flush_config_now(&mut self) {
        self.dirty_since = None;
        if let Err(err) = self.config.save_atomic(&self.config_path) {
            warn!(
                "failed to persist config to {}: {err}",
                self.config_path.display()
            );
        }
    }

    fn active_sample_rate(&self) -> u32 {
        let rate = self.backend.telemetry().sample_rate_hz();
        if rate == 0 {
            DEFAULT_SAMPLE_RATE
        } else {
            rate
        }
    }

    fn recommended_headroom_cached(&self, sample_rate_hz: u32) -> f64 {
        if sample_rate_hz == self.cached_headroom_rate {
            self.cached_recommended_headroom_db
        } else {
            recommended_headroom_db(&self.config.eq, sample_rate_hz)
        }
    }

    pub fn build_live_telemetry(
        &mut self,
        include_spectrum: bool,
        source: tunes_common::ipc::SpectrumSource,
        fft_size: usize,
    ) -> LiveTelemetry {
        let snap = self.backend.snapshot();
        let sr = self.active_sample_rate();
        if sr != self.cached_headroom_rate {
            self.cached_recommended_headroom_db = recommended_headroom_db(&self.config.eq, sr);
            self.cached_headroom_rate = sr;
        }
        let telemetry = self.backend.telemetry();
        let quantum_frames = telemetry.quantum_frames();
        let meters = telemetry.take_meters_snapshot();
        let spectrum = if include_spectrum {
            Some(self.spectrum_analyzer.analyze_from_tap(
                self.backend.spectrum_tap(),
                source,
                sr,
                fft_size,
            ))
        } else {
            None
        };
        LiveTelemetry {
            state: snap.state,
            sample_rate_hz: sr,
            quantum_frames,
            bypass: self.config.eq.bypass,
            active_output_device: snap.active_output_device,
            follow_default_output: snap.follow_default_output,
            active_preset: Some(self.config.active_preset.clone()),
            ab_slot: self.ab.active_slot_label().to_string(),
            recommended_headroom_db: self.cached_recommended_headroom_db,
            meters,
            spectrum,
        }
    }

    pub fn build_status(&self) -> EngineStatus {
        let snap = self.backend.snapshot();
        let sr = self.active_sample_rate();
        let telemetry = self.backend.telemetry();
        EngineStatus {
            protocol_version: IPC_PROTOCOL_VERSION,
            app_version: env!("CARGO_PKG_VERSION").to_string(),
            state: snap.state,
            pipewire_version: snap.pipewire_version,
            sample_rate_hz: sr,
            quantum_frames: telemetry.quantum_frames(),
            bypass: self.config.eq.bypass,
            active_output_device: snap.active_output_device,
            follow_default_output: snap.follow_default_output,
            active_preset: Some(self.config.active_preset.clone()),
            ab_slot: self.ab.active_slot_label().to_string(),
            recommended_headroom_db: self.recommended_headroom_cached(sr),
            safe_mode: self.safe_mode,
            background_mode: self.config.background_mode,
            reconnect_count: snap.reconnect_count,
            eq: self.config.eq.clone(),
            meters: telemetry.take_meters_snapshot(),
        }
    }

    pub fn build_diagnostics(&self) -> DiagnosticReport {
        let snap = self.backend.snapshot();
        let telemetry = self.backend.telemetry();
        let meters = telemetry.take_meters_snapshot();
        let sr = self.active_sample_rate();
        let generated_unix_secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);

        DiagnosticReport {
            app_version: env!("CARGO_PKG_VERSION").to_string(),
            protocol_version: IPC_PROTOCOL_VERSION,
            generated_unix_secs,
            audio_content_included: false,
            telemetry_enabled: false,
            os_release: read_os_pretty_name(),
            desktop_session: std::env::var("XDG_CURRENT_DESKTOP")
                .unwrap_or_else(|_| "unknown".to_string()),
            session_type: std::env::var("XDG_SESSION_TYPE")
                .unwrap_or_else(|_| "unknown".to_string()),
            daemon_reachable: true,
            safe_mode: self.safe_mode,
            background_mode: self.config.background_mode,
            autostart_enabled: is_autostart_enabled(&self.autostart_file),
            engine_state: Some(snap.state),
            pipewire_version: snap.pipewire_version,
            sample_rate_hz: Some(sr),
            quantum_frames: Some(telemetry.quantum_frames()),
            reconnect_count: snap.reconnect_count,
            sleep_resume_count: snap.sleep_resume_count,
            virtual_sink_id: snap.virtual_sink_id,
            filter_node_id: snap.filter_node_id,
            active_link_count: snap.active_link_count,
            routed_stream_count: snap.routed_stream_count,
            last_error: snap.last_error,
            follow_default_output: snap.follow_default_output,
            active_output_device: snap.active_output_device,
            devices: snap
                .devices
                .into_iter()
                .map(|d| DiagnosticDeviceInfo {
                    node_name: d.node_name,
                    description: d.description,
                    is_default: d.is_default,
                    is_available: true,
                })
                .collect(),
            active_preset: Some(self.config.active_preset.clone()),
            bypass: self.config.eq.bypass,
            band_count: self.config.eq.bands_left.len(),
            preamp_db: self.config.eq.preamp_db,
            auto_headroom: self.config.eq.auto_headroom,
            limiter_enabled: self.config.eq.limiter_enabled,
            recommended_headroom_db: recommended_headroom_db(&self.config.eq, sr),
            xrun_count: meters.xrun_count,
            clipped_samples: meters.clipped_samples,
            config_warnings: self.config_warnings.clone(),
            recent_log_lines: read_recent_sanitized_logs(&self.log_file, 50),
        }
    }

    pub fn shutdown(&mut self) {
        if !self.safe_mode && self.dirty_since.is_some() {
            self.flush_config_now();
        }
        self.sleep_monitor.shutdown();
        self.backend.shutdown();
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
