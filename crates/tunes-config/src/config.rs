//! Versioned application configuration with migrations, backups, and last-known-good recovery.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tunes_common::constants::DEFAULT_SAMPLE_RATE;
use tunes_common::eq::EqConfig;
use tunes_common::error::TunesResult;

use crate::atomic::{atomic_write, backup_file, read_bounded_string, MAX_CONFIG_FILE_BYTES};

pub const CONFIG_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ThemePreference {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeviceProfile {
    pub device_description: String,
    pub preset_name: String,
    pub volume_compensation_db: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AppConfig {
    pub schema_version: u32,
    pub theme: ThemePreference,
    pub show_visualization: bool,
    pub background_mode: bool,
    pub start_minimized: bool,
    pub follow_default_output: bool,
    pub preferred_output_device: Option<String>,
    pub active_preset: String,
    pub eq: EqConfig,
    pub device_profiles: BTreeMap<String, DeviceProfile>,
    pub favorites: BTreeSet<String>,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            schema_version: CONFIG_SCHEMA_VERSION,
            theme: ThemePreference::System,
            show_visualization: true,
            background_mode: true,
            start_minimized: false,
            follow_default_output: true,
            preferred_output_device: None,
            active_preset: "Flat".to_string(),
            eq: EqConfig::flat_12_band(),
            device_profiles: BTreeMap::new(),
            favorites: BTreeSet::new(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct ConfigLoadReport {
    pub config: AppConfig,
    pub recovered_from_lkg: bool,
    pub reset_to_defaults: bool,
    pub warnings: Vec<String>,
}

impl AppConfig {
    pub fn validate(&self, sample_rate_hz: u32) -> TunesResult<()> {
        self.eq.validate(sample_rate_hz)?;
        for profile in self.device_profiles.values() {
            if !profile.volume_compensation_db.is_finite()
                || profile.volume_compensation_db.abs() > 24.0
            {
                return Err(tunes_common::error::TunesError::InvalidParameter(format!(
                    "device volume compensation {:.2} dB out of range [-24.0, 24.0]",
                    profile.volume_compensation_db
                )));
            }
        }
        Ok(())
    }

    /// Loads config from `path`, falling back to last-known-good (`config.lkg.json`)
    /// or safe defaults if malformed. Never crashes on corrupt config files.
    pub fn load_with_recovery(path: &Path) -> ConfigLoadReport {
        let mut warnings = Vec::new();
        let lkg_path = lkg_path_for(path);

        if path.exists() {
            match Self::try_load_file(path) {
                Ok((cfg, mut file_warnings)) => {
                    warnings.append(&mut file_warnings);
                    return ConfigLoadReport {
                        config: cfg,
                        recovered_from_lkg: false,
                        reset_to_defaults: false,
                        warnings,
                    };
                }
                Err(err) => {
                    warnings.push(format!("primary config malformed ({err}); backing up"));
                    let _ = backup_file(path, "corrupt");
                }
            }
        }

        if lkg_path.exists() {
            if let Ok((cfg, mut lkg_warnings)) = Self::try_load_file(&lkg_path) {
                warnings.append(&mut lkg_warnings);
                warnings.push("recovered configuration from last-known-good backup".to_string());
                return ConfigLoadReport {
                    config: cfg,
                    recovered_from_lkg: true,
                    reset_to_defaults: false,
                    warnings,
                };
            }
        }

        if path.exists() {
            warnings.push("using safe default configuration".to_string());
        }
        ConfigLoadReport {
            config: Self::default(),
            recovered_from_lkg: false,
            reset_to_defaults: path.exists(),
            warnings,
        }
    }

    fn try_load_file(path: &Path) -> TunesResult<(Self, Vec<String>)> {
        let raw = read_bounded_string(path, MAX_CONFIG_FILE_BYTES)?;
        let mut val: serde_json::Value = serde_json::from_str(&raw)?;
        let mut warnings = Vec::new();

        let version = val
            .get("schema_version")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0) as u32;

        if version == 0 {
            let _ = backup_file(path, "pre-migration");
            if let Some(obj) = val.as_object_mut() {
                obj.insert(
                    "schema_version".to_string(),
                    serde_json::Value::from(CONFIG_SCHEMA_VERSION),
                );
            }
            warnings.push("migrated unversioned config to schema version 1".to_string());
        } else if version > CONFIG_SCHEMA_VERSION {
            warnings.push(format!(
                "config schema version {version} is newer than supported {CONFIG_SCHEMA_VERSION}; attempting compatible load"
            ));
        }

        let mut cfg: AppConfig = serde_json::from_value(val)?;
        cfg.schema_version = CONFIG_SCHEMA_VERSION;
        cfg.validate(DEFAULT_SAMPLE_RATE)?;
        Ok((cfg, warnings))
    }

    /// Validates and atomically writes both primary config and last-known-good snapshot.
    pub fn save_atomic(&self, path: &Path) -> TunesResult<()> {
        self.validate(DEFAULT_SAMPLE_RATE)?;
        let bytes = serde_json::to_vec_pretty(self)?;
        atomic_write(path, &bytes)?;
        let lkg = lkg_path_for(path);
        let _ = atomic_write(&lkg, &bytes);
        Ok(())
    }
}

fn lkg_path_for(path: &Path) -> PathBuf {
    path.with_file_name("config.lkg.json")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atomic_save_and_corrupt_primary_recovers_from_lkg() {
        let dir = tempfile::tempdir().unwrap();
        let cfg_path = dir.path().join("config.json");

        let mut cfg = AppConfig {
            active_preset: "Jazz".to_string(),
            ..AppConfig::default()
        };
        cfg.eq.bands_left[2].gain_db = 3.5;
        cfg.save_atomic(&cfg_path).unwrap();

        // Corrupt the primary file.
        std::fs::write(&cfg_path, "{ not valid json").unwrap();

        let report = AppConfig::load_with_recovery(&cfg_path);
        assert!(report.recovered_from_lkg);
        assert_eq!(report.config.active_preset, "Jazz");
        assert_eq!(report.config.eq.bands_left[2].gain_db, 3.5);
    }

    #[test]
    fn totally_corrupt_without_lkg_falls_back_to_safe_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let cfg_path = dir.path().join("config.json");
        std::fs::write(&cfg_path, "garbage").unwrap();

        let report = AppConfig::load_with_recovery(&cfg_path);
        assert!(!report.recovered_from_lkg);
        assert!(report.reset_to_defaults);
        assert_eq!(report.config, AppConfig::default());
    }
}
