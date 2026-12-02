//! Persisted user settings (JSON in the OS config dir).

use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Mutex;

/// Idle threshold bounds for limited mode: 1 minute .. 365 days (in minutes).
pub const IDLE_MIN: u32 = 1;
pub const IDLE_MAX: u32 = 525_600;
const fn default_idle_minutes() -> u32 {
    60
}

/// ZCode process polling interval bounds (seconds).
pub const POLL_MIN: u32 = 1;
pub const POLL_MAX: u32 = 60;
const fn default_poll_seconds() -> u32 {
    4
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    /// Absolute path of the ZCode data directory (the `.zcode` folder).
    /// None = auto-detect from the user home.
    pub zcode_dir: Option<String>,
    /// "zh" | "en"
    pub language: String,
    /// "light" | "dark" | "hc"
    pub theme: String,
    /// Limited-mode idle threshold, stored canonically in minutes.
    #[serde(default = "default_idle_minutes")]
    pub idle_minutes: u32,
    /// UI polling interval for the ZCode process probe, in seconds.
    #[serde(default = "default_poll_seconds")]
    pub poll_seconds: u32,
    /// User-configured backup directory; None = default `<zcode>/zsm-backups`.
    #[serde(default)]
    pub backups_dir: Option<String>,
    /// Whether to display a warning banner listing session rows that failed to parse.
    #[serde(default)]
    pub show_skipped_rows: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            zcode_dir: None,
            language: String::new(), // empty = follow system locale
            theme: String::new(),    // empty = follow system preference
            idle_minutes: default_idle_minutes(),
            poll_seconds: default_poll_seconds(),
            backups_dir: None,
            show_skipped_rows: false,
        }
    }
}

impl Settings {
    pub fn idle_minutes_clamped(&self) -> i64 {
        self.idle_minutes.clamp(IDLE_MIN, IDLE_MAX) as i64
    }

    pub fn poll_seconds_clamped(&self) -> u32 {
        self.poll_seconds.clamp(POLL_MIN, POLL_MAX)
    }
}

pub struct SettingsStore {
    path: PathBuf,
    lock: Mutex<Settings>,
}

impl SettingsStore {
    pub fn new() -> Self {
        let dir = dirs::config_dir()
            .unwrap_or_else(std::env::temp_dir)
            .join("zsm");
        let _ = std::fs::create_dir_all(&dir);
        Self::load_from(dir.join("settings.json"))
    }

    /// Opens the store at `path` (`new()` picks the OS config dir). A file that
    /// does not parse is moved aside as `<name>.corrupt` instead of being
    /// silently replaced by the defaults: a custom data or backup directory
    /// that is lost that way is not something the user would notice.
    pub fn load_from(path: PathBuf) -> Self {
        let settings = match std::fs::read_to_string(&path) {
            Ok(text) => match serde_json::from_str(&text) {
                Ok(s) => s,
                Err(_) => {
                    let mut aside = path.clone().into_os_string();
                    aside.push(".corrupt");
                    let _ = std::fs::rename(&path, aside);
                    Settings::default()
                }
            },
            Err(_) => Settings::default(),
        };
        Self {
            path,
            lock: Mutex::new(settings),
        }
    }

    pub fn load(&self) -> Settings {
        self.lock.lock().unwrap().clone()
    }

    /// Applies `f` and persists the result. The file is written to a
    /// temporary name and renamed over the old one, so a crash or a full disk
    /// never leaves a truncated settings file; a failed write is reported
    /// instead of leaving the UI saying "Saved" over a change that is gone.
    pub fn update(&self, f: impl FnOnce(&mut Settings)) -> std::io::Result<()> {
        let mut guard = self.lock.lock().unwrap();
        f(&mut guard);
        let text = serde_json::to_string_pretty(&*guard).unwrap_or_else(|_| "{}".into());
        let tmp = self.path.with_extension("json.tmp");
        std::fs::write(&tmp, text)?;
        std::fs::rename(&tmp, &self.path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_store(tag: &str) -> (PathBuf, SettingsStore) {
        let dir = std::env::temp_dir().join(format!(
            "zsm-settings-test-{}-{}",
            std::process::id(),
            tag
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        let store = SettingsStore::load_from(path.clone());
        (path, store)
    }

    #[test]
    fn update_is_written_atomically_and_survives_a_reload() {
        let (path, store) = temp_store("atomic");
        store
            .update(|s| {
                s.theme = "dark".into();
                s.backups_dir = Some("D:\\backups".into());
            })
            .unwrap();
        assert!(path.is_file());
        assert!(!path.with_extension("json.tmp").exists(), "temporary file left behind");
        let reopened = SettingsStore::load_from(path.clone());
        assert_eq!(reopened.load().theme, "dark");
        assert_eq!(reopened.load().backups_dir.as_deref(), Some("D:\\backups"));
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn an_unreadable_file_is_kept_aside_not_overwritten() {
        let (path, _) = temp_store("corrupt");
        std::fs::write(&path, "{ not json").unwrap();
        let store = SettingsStore::load_from(path.clone());
        assert_eq!(store.load().theme, "", "defaults are used");
        let mut aside = path.clone().into_os_string();
        aside.push(".corrupt");
        let aside = PathBuf::from(aside);
        assert_eq!(std::fs::read_to_string(&aside).unwrap(), "{ not json");
        store.update(|s| s.theme = "dark".into()).unwrap();
        assert_eq!(std::fs::read_to_string(&aside).unwrap(), "{ not json", "the kept copy is not touched by later saves");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn a_failed_write_is_reported() {
        // the directory was never created, so the file cannot be written
        let path = std::env::temp_dir()
            .join(format!("zsm-settings-test-{}-missing", std::process::id()))
            .join("settings.json");
        let store = SettingsStore::load_from(path);
        assert!(store.update(|s| s.theme = "dark".into()).is_err());
    }
}
