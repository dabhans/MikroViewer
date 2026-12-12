// App settings (theme, how long logs are kept and how much space they may take) in settings.json
// next to the router profiles, plus the small UI conveniences (last tab, last query) in ui.json.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::types::{Settings, Theme};

pub const RETENTION_CHOICES: [u32; 4] = [1, 7, 30, 90];
/// MB; 0 is no limit.
pub const SIZE_CHOICES: [u32; 7] = [100, 250, 500, 1024, 2048, 5120, 0];

pub struct SettingsStore {
    file: PathBuf,
    data: Settings,
}

fn validate(s: Settings) -> Settings {
    let d = Settings::default();
    Settings {
        theme: s.theme,
        log_retention_days: if RETENTION_CHOICES.contains(&s.log_retention_days) { s.log_retention_days } else { d.log_retention_days },
        log_max_mb: if SIZE_CHOICES.contains(&s.log_max_mb) { s.log_max_mb } else { d.log_max_mb },
    }
}

/// Writes through a temporary file so a crash can't leave half a file.
pub fn write_atomic(file: &Path, text: &str) -> std::io::Result<()> {
    if let Some(dir) = file.parent() {
        fs::create_dir_all(dir)?;
    }
    let tmp = file.with_extension("json.tmp");
    fs::write(&tmp, text)?;
    fs::rename(&tmp, file)
}

impl SettingsStore {
    pub fn new(file: PathBuf) -> Self {
        let data = match fs::read_to_string(&file) {
            Ok(text) => match serde_json::from_str::<serde_json::Value>(&text) {
                Ok(v) => {
                    let d = Settings::default();
                    validate(Settings {
                        theme: if v.get("theme").and_then(|t| t.as_str()) == Some("dark") { Theme::Dark } else { Theme::Light },
                        log_retention_days: v.get("logRetentionDays").and_then(|x| x.as_u64()).map(|x| x as u32).unwrap_or(d.log_retention_days),
                        log_max_mb: v.get("logMaxMB").and_then(|x| x.as_u64()).map(|x| x as u32).unwrap_or(d.log_max_mb),
                    })
                }
                Err(e) => {
                    eprintln!("Could not read settings: {e}");
                    Settings::default()
                }
            },
            Err(_) => Settings::default(),
        };
        SettingsStore { file, data }
    }

    pub fn get(&self) -> Settings {
        self.data.clone()
    }

    pub fn set(&mut self, s: Settings) -> Settings {
        self.data = validate(s);
        if let Err(e) = write_atomic(&self.file, &serde_json::to_string_pretty(&self.data).unwrap_or_default()) {
            eprintln!("Could not save settings: {e}");
        }
        self.get()
    }
}

/// Small UI conveniences, never critical (the Electron version kept them in localStorage).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UiPrefs {
    pub tab: Option<String>,
    pub selected: Option<String>,
    pub logs_query: String,
    pub logs_range: Option<String>,
    pub logs_details: Option<f32>,
    pub syslog_original: bool,
}

impl UiPrefs {
    pub fn load(file: &Path) -> Self {
        fs::read_to_string(file).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
    }

    pub fn save(&self, file: &Path) {
        let _ = write_atomic(file, &serde_json::to_string_pretty(self).unwrap_or_default());
    }
}
