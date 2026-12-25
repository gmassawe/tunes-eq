//! Importers for Equalizer APO / AutoEQ text files and third-party PipeWire EQ JSON presets.
//!
//! Only accurately representable parameters are imported; unsupported directives or
//! filters emit structured warnings without failing valid bands or crashing the engine.

use tunes_common::constants::MAX_EQ_BANDS;
use tunes_common::eq::{EqBand, EqConfig, FilterType, MAX_PREAMP_DB, MIN_PREAMP_DB};
use tunes_common::error::{TunesError, TunesResult};

use crate::preset::{Preset, PRESET_SCHEMA_VERSION};

#[derive(Debug, Clone)]
pub struct ImportResult {
    pub preset: Preset,
    pub warnings: Vec<String>,
}

/// Imports an Equalizer APO / AutoEQ text preset into a validated `Preset`.
pub fn import_equalizer_apo(
    name: &str,
    content: &str,
    sample_rate_hz: u32,
) -> TunesResult<ImportResult> {
    let mut preamp_db = 0.0_f64;
    let mut bands = Vec::new();
    let mut warnings = Vec::new();

    for (line_no, raw_line) in content.lines().enumerate() {
        let line = raw_line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }

        let lower = line.to_ascii_lowercase();
        if lower.starts_with("preamp:") {
            let rest = line[7..].trim();
            if let Some(val) = parse_leading_number(rest) {
                preamp_db = val.clamp(MIN_PREAMP_DB, MAX_PREAMP_DB);
            } else {
                warnings.push(format!(
                    "line {}: could not parse Preamp directive",
                    line_no + 1
                ));
            }
            continue;
        }

        if lower.starts_with("filter") {
            let Some((_, spec)) = line.split_once(':') else {
                warnings.push(format!("line {}: malformed Filter directive", line_no + 1));
                continue;
            };
            if bands.len() >= MAX_EQ_BANDS {
                warnings.push(format!(
                    "line {}: skipped filter beyond maximum {MAX_EQ_BANDS} bands",
                    line_no + 1
                ));
                continue;
            }
            match parse_apo_filter_spec(spec) {
                Ok(Some(band)) => bands.push(band),
                Ok(None) => {}
                Err(msg) => warnings.push(format!("line {}: {msg}", line_no + 1)),
            }
            continue;
        }

        if lower.starts_with("graphic")
            || lower.starts_with("channel")
            || lower.starts_with("include")
        {
            warnings.push(format!(
                "line {}: unsupported Equalizer APO directive ignored ({})",
                line_no + 1,
                line.split_whitespace().next().unwrap_or("directive")
            ));
        }
    }

    if bands.is_empty() {
        return Err(TunesError::InvalidParameter(
            "no supported equalizer filters found in Equalizer APO text".to_string(),
        ));
    }

    let max_abs_gain = bands
        .iter()
        .map(|b| b.gain_db.abs())
        .fold(0.0_f64, f64::max);

    let eq = EqConfig {
        bypass: false,
        preamp_db,
        auto_headroom: false,
        limiter_enabled: false,
        limiter_ceiling_db: -0.3,
        extended_gain_range: max_abs_gain > 12.0,
        channel_linked: true,
        bands_left: bands.clone(),
        bands_right: bands,
    };

    let preset = Preset {
        schema_version: PRESET_SCHEMA_VERSION,
        name: name.trim().to_string(),
        category: "Imported".to_string(),
        description: "Imported from Equalizer APO / AutoEQ".to_string(),
        is_factory: false,
        eq,
    };
    preset.validate(sample_rate_hz)?;

    Ok(ImportResult { preset, warnings })
}

fn parse_apo_filter_spec(spec: &str) -> Result<Option<EqBand>, String> {
    let tokens: Vec<&str> = spec.split_whitespace().collect();
    if tokens.len() < 2 {
        return Err("incomplete filter specification".to_string());
    }

    let enabled = match tokens[0].to_ascii_uppercase().as_str() {
        "ON" => true,
        "OFF" => false,
        other => return Err(format!("unexpected filter state '{other}'")),
    };

    let filter_type = match tokens[1].to_ascii_uppercase().as_str() {
        "PK" | "PEQ" | "MODAL" => FilterType::Peaking,
        "LS" | "LSC" => FilterType::LowShelf,
        "HS" | "HSC" => FilterType::HighShelf,
        "LP" | "LPQ" => FilterType::LowPass,
        "HP" | "HPQ" => FilterType::HighPass,
        "BP" => FilterType::BandPass,
        "NO" => FilterType::Notch,
        "NONE" | "OFF" => return Ok(None),
        other => return Err(format!("unsupported filter type '{other}' skipped")),
    };

    let mut freq: Option<f64> = None;
    let mut gain = 0.0_f64;
    let mut q = std::f64::consts::FRAC_1_SQRT_2; // 0.7071 default if omitted

    let mut i = 2;
    while i < tokens.len() {
        match tokens[i].to_ascii_uppercase().as_str() {
            "FC" if i + 1 < tokens.len() => {
                freq = tokens[i + 1].parse::<f64>().ok();
                i += 2;
            }
            "GAIN" if i + 1 < tokens.len() => {
                if let Ok(g) = tokens[i + 1].parse::<f64>() {
                    gain = g;
                }
                i += 2;
            }
            "Q" if i + 1 < tokens.len() => {
                if let Ok(qv) = tokens[i + 1].parse::<f64>() {
                    q = qv;
                }
                i += 2;
            }
            "BW" if i + 2 < tokens.len() => {
                // Convert bandwidth in octaves to Q: Q = sqrt(2^N) / (2^N - 1)
                if let Ok(oct) = tokens[i + 2].parse::<f64>() {
                    if oct > 0.0 {
                        let two_n = 2.0_f64.powf(oct);
                        q = two_n.sqrt() / (two_n - 1.0);
                    }
                }
                i += 3;
            }
            _ => i += 1,
        }
    }

    let Some(frequency_hz) = freq else {
        return Err("missing Fc frequency value".to_string());
    };

    Ok(Some(EqBand {
        enabled,
        filter_type,
        frequency_hz,
        gain_db: gain,
        q: q.clamp(0.1, 30.0),
    }))
}

fn parse_leading_number(s: &str) -> Option<f64> {
    let token = s.split_whitespace().next()?;
    token
        .trim_end_matches("dB")
        .trim_end_matches("db")
        .parse::<f64>()
        .ok()
}

/// Imports a third-party PipeWire EQ JSON output preset (extracting its `equalizer#0` section).
pub fn import_pipewire_eq_json(
    name: &str,
    raw_json: &str,
    sample_rate_hz: u32,
) -> TunesResult<ImportResult> {
    let root: serde_json::Value = serde_json::from_str(raw_json)?;
    let mut warnings = Vec::new();

    let output = root
        .get("output")
        .and_then(serde_json::Value::as_object)
        .ok_or_else(|| {
            TunesError::InvalidParameter(
                "missing 'output' section in PipeWire EQ preset".to_string(),
            )
        })?;

    // Warn about non-equalizer plugins present in the imported preset.
    for key in output.keys() {
        if !key.starts_with("equalizer") && key != "plugins_order" && key != "blocklist" {
            warnings.push(format!("unsupported effect '{key}' was not imported"));
        }
    }

    let eq_obj = output
        .iter()
        .find(|(k, _)| k.starts_with("equalizer"))
        .and_then(|(_, v)| v.as_object())
        .ok_or_else(|| {
            TunesError::InvalidParameter(
                "no equalizer section found in PipeWire EQ preset".to_string(),
            )
        })?;

    let preamp_db = eq_obj
        .get("input-gain")
        .and_then(serde_json::Value::as_f64)
        .unwrap_or(0.0)
        .clamp(MIN_PREAMP_DB, MAX_PREAMP_DB);
    let split = eq_obj
        .get("split-channels")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);

    let bands_left = parse_pipewire_eq_channel(eq_obj.get("left"), &mut warnings);
    if bands_left.is_empty() {
        return Err(TunesError::InvalidParameter(
            "no valid equalizer bands found in PipeWire EQ preset".to_string(),
        ));
    }
    let bands_right = if split {
        let right = parse_pipewire_eq_channel(eq_obj.get("right"), &mut warnings);
        if right.is_empty() {
            bands_left.clone()
        } else {
            right
        }
    } else {
        bands_left.clone()
    };

    let max_abs_gain = bands_left
        .iter()
        .chain(bands_right.iter())
        .map(|b| b.gain_db.abs())
        .fold(0.0_f64, f64::max);

    let eq = EqConfig {
        bypass: false,
        preamp_db,
        auto_headroom: false,
        limiter_enabled: false,
        limiter_ceiling_db: -0.3,
        extended_gain_range: max_abs_gain > 12.0,
        channel_linked: !split,
        bands_left,
        bands_right,
    };

    let preset = Preset {
        schema_version: PRESET_SCHEMA_VERSION,
        name: name.trim().to_string(),
        category: "Imported".to_string(),
        description: "Imported from PipeWire EQ JSON preset".to_string(),
        is_factory: false,
        eq,
    };
    preset.validate(sample_rate_hz)?;

    Ok(ImportResult { preset, warnings })
}

fn parse_pipewire_eq_channel(
    val: Option<&serde_json::Value>,
    warnings: &mut Vec<String>,
) -> Vec<EqBand> {
    let Some(obj) = val.and_then(serde_json::Value::as_object) else {
        return Vec::new();
    };
    let mut bands = Vec::new();
    for idx in 0..MAX_EQ_BANDS {
        let key = format!("band{idx}");
        let Some(band_obj) = obj.get(&key).and_then(serde_json::Value::as_object) else {
            continue;
        };
        let type_str = band_obj
            .get("type")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("Off");
        if type_str.eq_ignore_ascii_case("Off") {
            continue;
        }
        let filter_type = match type_str {
            "Bell" => FilterType::Peaking,
            "Lo-shelf" => FilterType::LowShelf,
            "Hi-shelf" => FilterType::HighShelf,
            "Lo-pass" => FilterType::LowPass,
            "Hi-pass" => FilterType::HighPass,
            "Bandpass" => FilterType::BandPass,
            "Notch" => FilterType::Notch,
            other => {
                warnings.push(format!("{key}: unsupported filter '{other}' skipped"));
                continue;
            }
        };
        let frequency_hz = band_obj
            .get("frequency")
            .and_then(serde_json::Value::as_f64)
            .unwrap_or(1_000.0);
        let gain_db = band_obj
            .get("gain")
            .and_then(serde_json::Value::as_f64)
            .unwrap_or(0.0);
        let q = band_obj
            .get("q")
            .and_then(serde_json::Value::as_f64)
            .unwrap_or(1.414)
            .clamp(0.1, 30.0);
        let mute = band_obj
            .get("mute")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);

        bands.push(EqBand {
            enabled: !mute,
            filter_type,
            frequency_hz,
            gain_db,
            q,
        });
    }
    bands
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn imports_autoeq_equalizer_apo_with_warnings_for_unsupported_lines() {
        let apo = r#"
# AutoEQ sample
Preamp: -4.2 dB
Filter 1: ON LSC Fc 105 Hz Gain 3.5 dB Q 0.70
Filter 2: ON PK Fc 1000 Hz Gain -2.1 dB Q 1.41
Filter 3: ON AP Fc 500 Hz Q 1.0
Filter 4: OFF HSC Fc 8000 Hz Gain 2.0 dB Q 0.71
"#;
        let res = import_equalizer_apo("AutoEQ HD600", apo, 48_000).unwrap();
        assert_eq!(res.preset.eq.preamp_db, -4.2);
        assert_eq!(res.preset.eq.bands_left.len(), 3);
        assert_eq!(
            res.preset.eq.bands_left[0].filter_type,
            FilterType::LowShelf
        );
        assert_eq!(res.preset.eq.bands_left[1].gain_db, -2.1);
        assert!(!res.preset.eq.bands_left[2].enabled);
        assert_eq!(res.warnings.len(), 1);
    }

    #[test]
    fn imports_pipewire_eq_json_and_warns_on_other_effects() {
        let pw_json = r#"{
            "output": {
                "compressor#0": {},
                "equalizer#0": {
                    "input-gain": -3.0,
                    "split-channels": false,
                    "left": {
                        "band0": { "type": "Bell", "frequency": 62.0, "gain": 4.0, "q": 1.4, "mute": false },
                        "band1": { "type": "Hi-shelf", "frequency": 8000.0, "gain": 2.5, "q": 0.7, "mute": false },
                        "band2": { "type": "Off", "frequency": 1000.0, "gain": 0.0, "q": 1.0 }
                    }
                }
            }
        }"#;
        let res = import_pipewire_eq_json("Imported PipeWire EQ", pw_json, 48_000).unwrap();
        assert_eq!(res.preset.eq.preamp_db, -3.0);
        assert_eq!(res.preset.eq.bands_left.len(), 2);
        assert_eq!(res.warnings.len(), 1);
        assert!(res.warnings[0].contains("compressor#0"));
    }
}
