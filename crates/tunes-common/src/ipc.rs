use std::io::{Read, Write};

use serde::{Deserialize, Serialize};

use crate::device::AudioDeviceInfo;
use crate::eq::EqConfig;
use crate::error::{TunesError, TunesResult};
use crate::state::EngineState;

pub const IPC_PROTOCOL_VERSION: u32 = 1;
pub const MAX_IPC_FRAME_BYTES: usize = 256 * 1024;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AudioMetersSnapshot {
    pub input_peak_left: f32,
    pub input_peak_right: f32,
    pub output_peak_left: f32,
    pub output_peak_right: f32,
    pub input_clipping: bool,
    pub output_clipping: bool,
    pub clipped_samples: u64,
    pub xrun_count: u64,
}

impl Default for AudioMetersSnapshot {
    fn default() -> Self {
        Self {
            input_peak_left: 0.0,
            input_peak_right: 0.0,
            output_peak_left: 0.0,
            output_peak_right: 0.0,
            input_clipping: false,
            output_clipping: false,
            clipped_samples: 0,
            xrun_count: 0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PresetMeta {
    pub name: String,
    pub category: String,
    pub description: String,
    pub is_factory: bool,
    pub is_favorite: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeviceBindingInfo {
    pub device_key: String,
    pub device_description: String,
    pub preset_name: String,
    pub volume_compensation_db: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EngineStatus {
    pub protocol_version: u32,
    pub app_version: String,
    pub state: EngineState,
    pub pipewire_version: Option<String>,
    pub sample_rate_hz: u32,
    pub quantum_frames: u32,
    pub bypass: bool,
    pub active_output_device: Option<String>,
    pub follow_default_output: bool,
    pub active_preset: Option<String>,
    pub ab_slot: String,
    pub recommended_headroom_db: f64,
    #[serde(default)]
    pub safe_mode: bool,
    #[serde(default = "default_true")]
    pub background_mode: bool,
    #[serde(default)]
    pub reconnect_count: u64,
    pub eq: EqConfig,
    pub meters: AudioMetersSnapshot,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiagnosticDeviceInfo {
    pub node_name: String,
    pub description: String,
    pub is_default: bool,
    pub is_available: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DiagnosticReport {
    pub app_version: String,
    pub protocol_version: u32,
    pub generated_unix_secs: u64,
    pub audio_content_included: bool,
    pub telemetry_enabled: bool,
    pub os_release: String,
    pub desktop_session: String,
    pub session_type: String,
    pub daemon_reachable: bool,
    pub safe_mode: bool,
    pub background_mode: bool,
    pub autostart_enabled: bool,
    pub engine_state: Option<EngineState>,
    pub pipewire_version: Option<String>,
    pub sample_rate_hz: Option<u32>,
    pub quantum_frames: Option<u32>,
    pub reconnect_count: u64,
    pub sleep_resume_count: u64,
    pub virtual_sink_id: Option<u32>,
    pub filter_node_id: Option<u32>,
    pub active_link_count: usize,
    pub routed_stream_count: usize,
    pub last_error: Option<String>,
    pub follow_default_output: bool,
    pub active_output_device: Option<String>,
    pub devices: Vec<DiagnosticDeviceInfo>,
    pub active_preset: Option<String>,
    pub bypass: bool,
    pub band_count: usize,
    pub preamp_db: f64,
    pub auto_headroom: bool,
    pub limiter_enabled: bool,
    pub recommended_headroom_db: f64,
    pub xrun_count: u64,
    pub clipped_samples: u64,
    pub config_warnings: Vec<String>,
    pub recent_log_lines: Vec<String>,
}

/// Redacts local user home directory, username, and IPv4 literals from diagnostic text.
pub fn sanitize_diagnostic_line(
    line: &str,
    home_dir: Option<&str>,
    username: Option<&str>,
) -> String {
    let mut out = line.to_string();
    if let Some(home) = home_dir.filter(|h| h.len() > 1) {
        out = out.replace(home, "~");
    }
    if let Some(user) = username.filter(|u| u.len() > 1) {
        out = out.replace(&format!("/home/{user}"), "~");
        out = out.replace(&format!("user={user}"), "user=<redacted>");
    }
    redact_ipv4_literals(&out)
}

fn redact_ipv4_literals(input: &str) -> String {
    let mut result = String::with_capacity(input.len());
    let mut chars = input.char_indices().peekable();
    while let Some((start, ch)) = chars.peek().copied() {
        if ch.is_ascii_digit() {
            let mut end = start;
            while let Some((idx, c)) = chars.peek().copied() {
                if c.is_ascii_digit() || c == '.' {
                    end = idx + c.len_utf8();
                    chars.next();
                } else {
                    break;
                }
            }
            let token = &input[start..end];
            if is_ipv4_literal(token) {
                result.push_str("<ip>");
            } else {
                result.push_str(token);
            }
        } else {
            result.push(ch);
            chars.next();
        }
    }
    result
}

fn is_ipv4_literal(token: &str) -> bool {
    let mut count = 0usize;
    for part in token.split('.') {
        if part.is_empty() || part.len() > 3 || part.parse::<u8>().is_err() {
            return false;
        }
        count += 1;
    }
    count == 4
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SpectrumSource {
    Input,
    #[default]
    Output,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct SpectrumFrame {
    pub sample_rate_hz: u32,
    pub source: SpectrumSource,
    pub freqs_hz: Vec<f32>,
    pub magnitudes_db: Vec<f32>,
    pub peaks_db: Vec<f32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LiveTelemetry {
    pub state: EngineState,
    pub sample_rate_hz: u32,
    pub quantum_frames: u32,
    pub bypass: bool,
    pub active_output_device: Option<String>,
    pub follow_default_output: bool,
    pub active_preset: Option<String>,
    pub ab_slot: String,
    pub recommended_headroom_db: f64,
    pub meters: AudioMetersSnapshot,
    pub spectrum: Option<SpectrumFrame>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "cmd", content = "payload", rename_all = "snake_case")]
pub enum IpcRequest {
    Ping,
    GetStatus,
    GetLiveTelemetry {
        include_spectrum: bool,
        source: SpectrumSource,
        fft_size: usize,
    },
    SetSpectrumEnabled(bool),
    GetSpectrum {
        source: SpectrumSource,
        fft_size: usize,
    },
    SetBypass(bool),
    ToggleBypass,
    SetEq(EqConfig),
    ResetFlat,
    ListDevices,
    SelectOutputDevice {
        /// `None` enables following the system default output sink.
        node_name: Option<String>,
    },
    ListPresets {
        query: Option<String>,
    },
    LoadPreset(String),
    SavePreset {
        name: String,
    },
    RenamePreset {
        old_name: String,
        new_name: String,
    },
    DuplicatePreset {
        source_name: String,
        new_name: String,
    },
    DeletePreset(String),
    ToggleFavoritePreset(String),
    RestoreFactoryPreset(String),
    ImportPreset {
        name: String,
        /// `"native"`, `"apo"`, or `"pipewire_json"`.
        format: String,
        content: String,
    },
    ToggleAb,
    CopyAbToOther,
    GetDeviceBindings,
    BindDevicePreset {
        device_key: String,
        device_description: String,
        preset_name: String,
        volume_compensation_db: f64,
    },
    UnbindDevicePreset {
        device_key: String,
    },
    GetDiagnostics,
    GetPreferences,
    SetBackgroundMode(bool),
    SetAutostart(bool),
    TriggerRecovery,
    RestoreDefaults,
    Shutdown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum IpcResponse {
    Pong {
        protocol_version: u32,
    },
    Status(Box<EngineStatus>),
    LiveTelemetry(Box<LiveTelemetry>),
    Spectrum(SpectrumFrame),
    Devices(Vec<AudioDeviceInfo>),
    Presets(Vec<PresetMeta>),
    DeviceBindings(Vec<DeviceBindingInfo>),
    Diagnostics(Box<DiagnosticReport>),
    Preferences {
        background_mode: bool,
        autostart_enabled: bool,
    },
    ImportOk {
        preset_name: String,
        warnings: Vec<String>,
    },
    Ack,
    Error {
        code: String,
        message: String,
    },
}

pub fn write_frame<W: Write, T: Serialize>(writer: &mut W, msg: &T) -> TunesResult<()> {
    let payload = serde_json::to_vec(msg)?;
    if payload.len() > MAX_IPC_FRAME_BYTES {
        return Err(TunesError::Ipc(format!(
            "outbound frame exceeds limit ({} > {MAX_IPC_FRAME_BYTES} bytes)",
            payload.len()
        )));
    }
    let len = u32::try_from(payload.len())
        .map_err(|_| TunesError::Ipc("frame length overflow".to_string()))?;
    writer.write_all(&len.to_le_bytes())?;
    writer.write_all(&payload)?;
    writer.flush()?;
    Ok(())
}

pub fn read_frame<R: Read, T: for<'de> Deserialize<'de>>(reader: &mut R) -> TunesResult<T> {
    let mut len_buf = [0u8; 4];
    reader.read_exact(&mut len_buf)?;
    let len = u32::from_le_bytes(len_buf) as usize;
    if len == 0 || len > MAX_IPC_FRAME_BYTES {
        return Err(TunesError::Ipc(format!(
            "invalid incoming frame size: {len} bytes (max {MAX_IPC_FRAME_BYTES})"
        )));
    }
    let mut payload = vec![0u8; len];
    reader.read_exact(&mut payload)?;
    let decoded = serde_json::from_slice(&payload)?;
    Ok(decoded)
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    #[test]
    fn frame_roundtrip_succeeds() {
        let req = IpcRequest::SetBypass(true);
        let mut buf = Vec::new();
        write_frame(&mut buf, &req).unwrap();

        let mut cursor = Cursor::new(buf);
        let decoded: IpcRequest = read_frame(&mut cursor).unwrap();
        assert_eq!(decoded, req);
    }

    #[test]
    fn oversized_frame_is_rejected() {
        let oversized_len = (MAX_IPC_FRAME_BYTES as u32) + 1;
        let buf = oversized_len.to_le_bytes().to_vec();
        let mut cursor = Cursor::new(buf);
        let err = read_frame::<_, IpcRequest>(&mut cursor).unwrap_err();
        assert!(matches!(err, TunesError::Ipc(_)));
    }

    #[test]
    fn diagnostic_sanitizer_redacts_home_username_and_ipv4() {
        let raw = "config at /home/alice/.config/tunes-eq from 192.0.2.42 PipeWire 1.0.5";
        let sanitized = sanitize_diagnostic_line(raw, Some("/home/alice"), Some("alice"));
        assert!(!sanitized.contains("alice"));
        assert!(!sanitized.contains("192.0.2.42"));
        assert!(sanitized.contains("~/.config/tunes-eq"));
        assert!(sanitized.contains("<ip>"));
        assert!(sanitized.contains("1.0.5"));
    }
}
