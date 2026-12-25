//! Versioned JSON preset store, CRUD operations, favorites, search, and A/B comparison.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tunes_common::constants::DEFAULT_SAMPLE_RATE;
use tunes_common::eq::EqConfig;
use tunes_common::error::{TunesError, TunesResult};

use crate::atomic::{atomic_write, read_bounded_string, MAX_CONFIG_FILE_BYTES};
use crate::factory::factory_presets;

pub const PRESET_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Preset {
    pub schema_version: u32,
    pub name: String,
    pub category: String,
    pub description: String,
    #[serde(default)]
    pub is_factory: bool,
    pub eq: EqConfig,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PresetSummary {
    pub name: String,
    pub category: String,
    pub description: String,
    pub is_factory: bool,
    pub is_favorite: bool,
}

impl Preset {
    pub fn custom(name: impl Into<String>, eq: EqConfig) -> Self {
        Self {
            schema_version: PRESET_SCHEMA_VERSION,
            name: name.into(),
            category: "Custom".to_string(),
            description: "User preset".to_string(),
            is_factory: false,
            eq,
        }
    }

    pub fn validate(&self, sample_rate_hz: u32) -> TunesResult<()> {
        let trimmed = self.name.trim();
        if trimmed.is_empty() || trimmed.len() > 80 {
            return Err(TunesError::InvalidParameter(
                "preset name must be 1 to 80 characters".to_string(),
            ));
        }
        if trimmed.contains('/') || trimmed.contains('\\') || trimmed.contains("..") {
            return Err(TunesError::InvalidParameter(
                "preset name must not contain path separators or '..'".to_string(),
            ));
        }
        self.eq.validate(sample_rate_hz)
    }
}

/// Manages built-in factory presets and user-persisted JSON presets under `~/.local/share/tunes-eq/presets/`.
#[derive(Debug)]
pub struct PresetStore {
    presets_dir: PathBuf,
    factory: BTreeMap<String, Preset>,
    custom: BTreeMap<String, Preset>,
}

impl PresetStore {
    pub fn load(presets_dir: impl Into<PathBuf>) -> Self {
        let presets_dir = presets_dir.into();
        let factory: BTreeMap<String, Preset> = factory_presets()
            .into_iter()
            .map(|p| (p.name.clone(), p))
            .collect();

        let mut store = Self {
            presets_dir,
            factory,
            custom: BTreeMap::new(),
        };
        store.reload_custom();
        store
    }

    pub fn reload_custom(&mut self) {
        self.custom.clear();
        let Ok(entries) = fs::read_dir(&self.presets_dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) != Some("json") {
                continue;
            }
            if let Ok(raw) = read_bounded_string(&path, MAX_CONFIG_FILE_BYTES) {
                if let Ok(mut preset) = serde_json::from_str::<Preset>(&raw) {
                    preset.is_factory = false;
                    if preset.validate(DEFAULT_SAMPLE_RATE).is_ok() {
                        self.custom.insert(preset.name.clone(), preset);
                    }
                }
            }
        }
    }

    pub fn get(&self, name: &str) -> Option<&Preset> {
        self.custom.get(name).or_else(|| self.factory.get(name))
    }

    pub fn list_summaries(
        &self,
        favorites: &BTreeSet<String>,
        query: Option<&str>,
    ) -> Vec<PresetSummary> {
        let q = query.map(|s| s.trim().to_ascii_lowercase());
        let mut combined: BTreeMap<String, &Preset> = BTreeMap::new();
        for (name, p) in &self.factory {
            combined.insert(name.clone(), p);
        }
        for (name, p) in &self.custom {
            combined.insert(name.clone(), p);
        }

        let mut list: Vec<PresetSummary> = combined
            .into_values()
            .filter(|p| match &q {
                Some(needle) if !needle.is_empty() => {
                    p.name.to_ascii_lowercase().contains(needle)
                        || p.category.to_ascii_lowercase().contains(needle)
                        || p.description.to_ascii_lowercase().contains(needle)
                }
                _ => true,
            })
            .map(|p| PresetSummary {
                name: p.name.clone(),
                category: p.category.clone(),
                description: p.description.clone(),
                is_factory: p.is_factory,
                is_favorite: favorites.contains(&p.name),
            })
            .collect();

        // Sort: Flat first, then favorites, then alphabetical.
        list.sort_by(|a, b| {
            (a.name != "Flat")
                .cmp(&(b.name != "Flat"))
                .then_with(|| b.is_favorite.cmp(&a.is_favorite))
                .then_with(|| {
                    a.name
                        .to_ascii_lowercase()
                        .cmp(&b.name.to_ascii_lowercase())
                })
        });
        list
    }

    pub fn save_custom(&mut self, mut preset: Preset, sample_rate_hz: u32) -> TunesResult<()> {
        preset.name = preset.name.trim().to_string();
        preset.is_factory = false;
        preset.schema_version = PRESET_SCHEMA_VERSION;
        preset.validate(sample_rate_hz)?;

        let path = self.file_path_for(&preset.name)?;
        let bytes = serde_json::to_vec_pretty(&preset)?;
        atomic_write(&path, &bytes)?;
        self.custom.insert(preset.name.clone(), preset);
        Ok(())
    }

    pub fn rename_custom(
        &mut self,
        old_name: &str,
        new_name: &str,
        sample_rate_hz: u32,
    ) -> TunesResult<()> {
        let Some(mut preset) = self.custom.get(old_name).cloned() else {
            return Err(TunesError::InvalidParameter(format!(
                "custom preset '{old_name}' not found (factory presets cannot be renamed)"
            )));
        };
        preset.name = new_name.trim().to_string();
        preset.validate(sample_rate_hz)?;

        let old_path = self.file_path_for(old_name)?;
        self.save_custom(preset, sample_rate_hz)?;
        if old_name != new_name.trim() {
            self.custom.remove(old_name);
            let _ = fs::remove_file(old_path);
        }
        Ok(())
    }

    pub fn duplicate(
        &mut self,
        source_name: &str,
        new_name: &str,
        sample_rate_hz: u32,
    ) -> TunesResult<()> {
        let Some(mut copy) = self.get(source_name).cloned() else {
            return Err(TunesError::InvalidParameter(format!(
                "preset '{source_name}' not found"
            )));
        };
        copy.name = new_name.trim().to_string();
        copy.category = "Custom".to_string();
        copy.is_factory = false;
        self.save_custom(copy, sample_rate_hz)
    }

    pub fn delete_custom(&mut self, name: &str) -> TunesResult<()> {
        if !self.custom.contains_key(name) {
            return Err(TunesError::InvalidParameter(format!(
                "custom preset '{name}' not found (built-in factory presets cannot be deleted)"
            )));
        }
        let path = self.file_path_for(name)?;
        self.custom.remove(name);
        if path.exists() {
            fs::remove_file(path)?;
        }
        Ok(())
    }

    /// Restores a factory preset if the user saved a custom override with the same name.
    pub fn restore_factory(&mut self, name: &str) -> TunesResult<()> {
        if !self.factory.contains_key(name) {
            return Err(TunesError::InvalidParameter(format!(
                "'{name}' is not a factory preset"
            )));
        }
        if self.custom.contains_key(name) {
            self.delete_custom(name)?;
        }
        Ok(())
    }

    pub fn export_json(&self, name: &str, target: &Path) -> TunesResult<()> {
        let Some(preset) = self.get(name) else {
            return Err(TunesError::InvalidParameter(format!(
                "preset '{name}' not found"
            )));
        };
        let bytes = serde_json::to_vec_pretty(preset)?;
        atomic_write(target, &bytes)
    }

    pub fn import_native_json(
        &mut self,
        raw_json: &str,
        sample_rate_hz: u32,
    ) -> TunesResult<Preset> {
        let mut preset: Preset = serde_json::from_str(raw_json)?;
        preset.is_factory = false;
        preset.schema_version = PRESET_SCHEMA_VERSION;
        preset.validate(sample_rate_hz)?;
        self.save_custom(preset.clone(), sample_rate_hz)?;
        Ok(preset)
    }

    fn file_path_for(&self, name: &str) -> TunesResult<PathBuf> {
        let slug: String = name
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        if slug.is_empty() {
            return Err(TunesError::InvalidParameter(
                "invalid preset name".to_string(),
            ));
        }
        Ok(self.presets_dir.join(format!("{slug}.json")))
    }
}

/// Manages A/B equalizer configuration comparison slots.
#[derive(Debug, Clone)]
pub struct AbComparator {
    active_is_b: bool,
    slot_a: EqConfig,
    slot_b: EqConfig,
}

impl Default for AbComparator {
    fn default() -> Self {
        Self::new(EqConfig::flat_12_band())
    }
}

impl AbComparator {
    pub fn new(initial: EqConfig) -> Self {
        Self {
            active_is_b: false,
            slot_a: initial.clone(),
            slot_b: initial,
        }
    }

    pub fn active_slot_label(&self) -> &'static str {
        if self.active_is_b {
            "B"
        } else {
            "A"
        }
    }

    pub fn update_active(&mut self, eq: EqConfig) {
        if self.active_is_b {
            self.slot_b = eq;
        } else {
            self.slot_a = eq;
        }
    }

    pub fn copy_active_to_other(&mut self) {
        if self.active_is_b {
            self.slot_a = self.slot_b.clone();
        } else {
            self.slot_b = self.slot_a.clone();
        }
    }

    pub fn toggle(&mut self) -> EqConfig {
        self.active_is_b = !self.active_is_b;
        if self.active_is_b {
            self.slot_b.clone()
        } else {
            self.slot_a.clone()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_preset_crud_and_factory_protection() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = PresetStore::load(dir.path());

        // Factory preset cannot be deleted.
        assert!(store.delete_custom("Jazz").is_err());

        // Duplicate, rename, reload, and delete custom preset.
        store.duplicate("Jazz", "Late Night Jazz", 48_000).unwrap();
        assert!(store.get("Late Night Jazz").is_some());

        store
            .rename_custom("Late Night Jazz", "My Jazz", 48_000)
            .unwrap();
        assert!(store.get("Late Night Jazz").is_none());
        assert!(store.get("My Jazz").is_some());

        // Path traversal rejected.
        let bad = Preset::custom("../escape", EqConfig::flat_12_band());
        assert!(store.save_custom(bad, 48_000).is_err());

        let reloaded = PresetStore::load(dir.path());
        assert!(reloaded.get("My Jazz").is_some());

        store.delete_custom("My Jazz").unwrap();
        assert!(store.get("My Jazz").is_none());
    }

    #[test]
    fn ab_comparator_switches_independently() {
        let mut a = EqConfig::flat_12_band();
        a.bands_left[0].gain_db = 4.0;
        let mut ab = AbComparator::new(a);
        assert_eq!(ab.active_slot_label(), "A");

        let mut b = ab.toggle();
        assert_eq!(ab.active_slot_label(), "B");
        b.bands_left[0].gain_db = -3.0;
        ab.update_active(b);

        let back_to_a = ab.toggle();
        assert_eq!(ab.active_slot_label(), "A");
        assert_eq!(back_to_a.bands_left[0].gain_db, 4.0);
    }
}
