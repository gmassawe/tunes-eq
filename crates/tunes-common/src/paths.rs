use std::env;
use std::path::PathBuf;

use crate::constants::APP_SLUG;

/// XDG Base Directory paths for tunesEQ configuration, data, state, cache, and runtime IPC.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppPaths {
    pub config_dir: PathBuf,
    pub data_dir: PathBuf,
    pub state_dir: PathBuf,
    pub cache_dir: PathBuf,
    pub runtime_dir: PathBuf,
}

impl AppPaths {
    pub fn discover() -> Self {
        let home = env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/tmp"));

        let config_base = env::var_os("XDG_CONFIG_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".config"));

        let data_base = env::var_os("XDG_DATA_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".local/share"));

        let state_base = env::var_os("XDG_STATE_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".local/state"));

        let cache_base = env::var_os("XDG_CACHE_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".cache"));

        let runtime_base = env::var_os("XDG_RUNTIME_DIR")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                let user = env::var("USER").unwrap_or_else(|_| "user".to_string());
                PathBuf::from("/tmp").join(format!("{APP_SLUG}-runtime-{user}"))
            });

        Self {
            config_dir: config_base.join(APP_SLUG),
            data_dir: data_base.join(APP_SLUG),
            state_dir: state_base.join(APP_SLUG),
            cache_dir: cache_base.join(APP_SLUG),
            runtime_dir: runtime_base.join(APP_SLUG),
        }
    }

    pub fn socket_path(&self) -> PathBuf {
        self.runtime_dir.join("engine.sock")
    }

    pub fn lock_path(&self) -> PathBuf {
        self.runtime_dir.join("engine.lock")
    }

    pub fn config_file(&self) -> PathBuf {
        self.config_dir.join("config.json")
    }

    pub fn presets_dir(&self) -> PathBuf {
        self.data_dir.join("presets")
    }

    pub fn logs_dir(&self) -> PathBuf {
        self.state_dir.join("logs")
    }

    pub fn daemon_log_file(&self) -> PathBuf {
        self.logs_dir().join("tuneseqd.log")
    }

    pub fn autostart_desktop_file(&self) -> PathBuf {
        self.config_dir
            .parent()
            .unwrap_or(&self.config_dir)
            .join("autostart")
            .join(format!("{}.desktop", crate::constants::APP_ID))
    }
}
