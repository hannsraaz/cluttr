//! Persistent configuration.
//!
//! Stored as JSON in the platform config directory. Writes are atomic
//! (write to `.tmp` in the same directory, then rename) so a crash or power
//! loss never leaves a half-written config.

use crate::error::{CoreError, CoreResult};
use crate::rules::{ConflictPolicy, Rule};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Top-level application configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    pub version: u32,
    pub monitored_directories: Vec<MonitoredDirectory>,
    pub rules: Vec<Rule>,
    pub general: GeneralSettings,
    pub monitoring: MonitoringSettings,
    pub conflict: ConflictSettings,
    pub appearance: AppearanceSettings,
}

/// Configuration schema version. Bumped when the config format changes.
const CONFIG_VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MonitoredDirectory {
    pub id: String,
    pub path: PathBuf,
    pub enabled: bool,
    pub recursive: bool,
    pub destination: Option<PathBuf>, // None = use rule destinations
    pub excluded_directories: Vec<PathBuf>,
    pub excluded_patterns: Vec<String>,
    pub manual_sort_only: bool, // true = don't auto-sort, manual only
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GeneralSettings {
    pub start_with_windows: bool,
    #[serde(default)]
    pub resume_monitoring: bool,
    pub start_minimized: bool,
    pub minimize_to_tray: bool,
    #[serde(default)]
    pub close_to_tray: bool,
    #[serde(default = "notifications_default")]
    pub notify_sorted: bool,
    #[serde(default = "notifications_default")]
    pub notify_errors: bool,
    pub language: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MonitoringSettings {
    pub debounce_ms: u64,
    pub stability_settle_ms: u64,
    pub stability_timeout_secs: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConflictSettings {
    pub default_policy: ConflictPolicy,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppearanceSettings {
    pub theme: Theme,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
pub enum Theme {
    Light,
    Dark,
    #[default]
    System,
}

fn notifications_default() -> bool { true }

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            version: CONFIG_VERSION,
            monitored_directories: Vec::new(),
            rules: Vec::new(),
            general: GeneralSettings {
                start_with_windows: false,
                resume_monitoring:false,
                start_minimized: false,
                minimize_to_tray: true,
                close_to_tray: false,
                notify_sorted: true,
                notify_errors: true,
                language: "en".into(),
            },
            monitoring: MonitoringSettings {
                debounce_ms: 300,
                stability_settle_ms: 2000,
                stability_timeout_secs: 60,
            },
            conflict: ConflictSettings {
                default_policy: ConflictPolicy::Rename,
            },
            appearance: AppearanceSettings {
                theme: Theme::default(),
            },
        }
    }
}

/// Load config from disk, or return defaults if not present.
pub fn load(path: &PathBuf) -> CoreResult<AppConfig> {
    if !path.exists() {
        return Ok(AppConfig::default());
    }
    let data = std::fs::read_to_string(path).map_err(CoreError::Io)?;
    let config: AppConfig = serde_json::from_str(&data)
        .map_err(|e| CoreError::Config(format!("invalid config: {e}")))?;
    Ok(config)
}

/// Save config atomically: write to `<path>.tmp` then rename.
pub fn save(config: &AppConfig, path: &PathBuf) -> CoreResult<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(CoreError::Io)?;
    }
    let tmp = path.with_extension("tmp");
    let json = serde_json::to_string_pretty(config)
        .map_err(|e| CoreError::Config(format!("serialize config: {e}")))?;
    {
        let mut file = std::fs::File::create(&tmp).map_err(CoreError::Io)?;
        use std::io::Write;
        file.write_all(json.as_bytes()).map_err(CoreError::Io)?;
        file.sync_all().map_err(CoreError::Io)?;
    }
    std::fs::rename(&tmp, path).map_err(CoreError::Io)?;
    Ok(())
}

impl MonitoredDirectory {
    pub fn new(id: String, path: PathBuf) -> Self {
        Self {
            id,
            path,
            enabled: true,
            recursive: true,
            destination: None,
            excluded_directories: Vec::new(),
            excluded_patterns: Vec::new(),
            manual_sort_only: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_and_load_roundtrip() {
        let tmp = std::env::temp_dir().join(format!("cluttr-test-{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        std::fs::create_dir_all(&tmp).unwrap();
        let path = tmp.join("config.json").to_path_buf();

        let mut config = AppConfig::default();
        config.general.start_with_windows = true;
        config.monitoring.debounce_ms = 500;

        save(&config, &path).unwrap();
        assert!(path.exists());

        let loaded = load(&path).unwrap();
        assert!(loaded.general.start_with_windows);
        assert_eq!(loaded.monitoring.debounce_ms, 500);
        assert_eq!(loaded.version, CONFIG_VERSION);
    }

    #[test]
    fn default_config_has_reasonable_values() {
        let config = AppConfig::default();
        assert_eq!(config.conflict.default_policy, ConflictPolicy::Rename);
        assert_eq!(config.appearance.theme, Theme::System);
        assert!(!config.general.start_with_windows);
    }
}
