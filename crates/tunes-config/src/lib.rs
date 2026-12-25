#![forbid(unsafe_code)]

pub mod atomic;
pub mod autostart;
pub mod config;
pub mod factory;
pub mod import;
pub mod preset;

pub use autostart::{is_autostart_enabled, set_autostart_enabled};
pub use config::{AppConfig, DeviceProfile, ThemePreference, CONFIG_SCHEMA_VERSION};
pub use factory::factory_presets;
pub use import::{import_equalizer_apo, import_pipewire_eq_json, ImportResult};
pub use preset::{AbComparator, Preset, PresetStore, PresetSummary, PRESET_SCHEMA_VERSION};
