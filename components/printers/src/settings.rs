//! `~/.config/tessel/printers/settings.json`:
//! `{"tray_icon": "auto"|"always"|"never", "notify_finished": bool, "notify_problems": bool}`.
//! Missing or invalid keys fall back to their defaults one by one; unknown
//! keys are kept when saving.

use serde_json::{Map, Value};
use std::path::{Path, PathBuf};
use tessel_core::pyfmt::{json_dumps, JsonStyle};

const MAX_FILE: u64 = 65536;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TrayIcon {
    /// Visible while there are active jobs or a printer needs attention.
    #[default]
    Auto,
    Always,
    Never,
}

impl TrayIcon {
    pub const ALL: [TrayIcon; 3] = [TrayIcon::Auto, TrayIcon::Always, TrayIcon::Never];

    pub fn keyword(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Always => "always",
            Self::Never => "never",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|t| t.keyword() == text)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settings {
    pub tray_icon: TrayIcon,
    pub notify_finished: bool,
    pub notify_problems: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self { tray_icon: TrayIcon::Auto, notify_finished: true, notify_problems: true }
    }
}

impl Settings {
    pub fn from_value(value: &Value) -> Self {
        let defaults = Self::default();
        let Some(map) = value.as_object() else { return defaults };
        Self {
            tray_icon: map.get("tray_icon").and_then(Value::as_str).and_then(TrayIcon::parse).unwrap_or(defaults.tray_icon),
            notify_finished: map.get("notify_finished").and_then(Value::as_bool).unwrap_or(defaults.notify_finished),
            notify_problems: map.get("notify_problems").and_then(Value::as_bool).unwrap_or(defaults.notify_problems),
        }
    }

    pub fn to_value(&self) -> Value {
        let mut map = Map::new();
        map.insert("tray_icon".into(), self.tray_icon.keyword().into());
        map.insert("notify_finished".into(), self.notify_finished.into());
        map.insert("notify_problems".into(), self.notify_problems.into());
        Value::Object(map)
    }
}

/// `~/.config/tessel/printers`.
pub fn config_dir() -> PathBuf { tessel_core::paths::component_config_dir("printers") }

pub fn settings_path() -> PathBuf { config_dir().join("settings.json") }

fn read_object(path: &Path) -> Option<Map<String, Value>> {
    let metadata = std::fs::metadata(path).ok()?;
    if !metadata.is_file() || metadata.len() > MAX_FILE {
        return None;
    }
    match serde_json::from_slice(&std::fs::read(path).ok()?).ok()? {
        Value::Object(map) => Some(map),
        _ => None,
    }
}

pub fn load() -> Settings { load_from(&settings_path()) }

/// Defaults when the file is missing, unreadable, too large or not a JSON object.
pub fn load_from(path: &Path) -> Settings {
    read_object(path).map(|map| Settings::from_value(&Value::Object(map))).unwrap_or_default()
}

pub fn save(settings: &Settings) -> Result<(), String> { save_to(&settings_path(), settings) }

/// Atomic, private (0600 file in a 0700 directory) write; keeps unknown keys.
pub fn save_to(path: &Path, settings: &Settings) -> Result<(), String> {
    let mut map = read_object(path).unwrap_or_default();
    if let Value::Object(values) = settings.to_value() {
        for (key, value) in values {
            map.insert(key, value);
        }
    }
    let directory = path.parent().ok_or_else(|| "settings path has no directory".to_string())?;
    let name = path.file_name().and_then(|n| n.to_str()).ok_or_else(|| "invalid settings file name".to_string())?;
    let mut text = json_dumps(&Value::Object(map), &JsonStyle { indent: Some(2), ..JsonStyle::DEFAULT });
    text.push('\n');
    tessel_core::fsutil::write_private(directory, name, ".settings-", text.as_bytes())
}

/// Modification time + length, to notice when the file changed.
pub fn stamp(path: &Path) -> Option<(std::time::SystemTime, u64)> {
    let metadata = std::fs::metadata(path).ok()?;
    Some((metadata.modified().ok()?, metadata.len()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let base = std::env::temp_dir().join(format!("tessel-printers-settings-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        base
    }

    #[test]
    fn defaults_and_partial_files() {
        let base = temp("partial");
        let path = base.join("printers/settings.json");
        assert_eq!(load_from(&path), Settings::default());
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, r#"{"tray_icon": "never", "notify_finished": "yes", "extra": 1}"#).unwrap();
        assert_eq!(load_from(&path), Settings { tray_icon: TrayIcon::Never, notify_finished: true, notify_problems: true });
        std::fs::write(&path, r#"{"tray_icon": "sometimes", "notify_problems": false}"#).unwrap();
        assert_eq!(load_from(&path), Settings { tray_icon: TrayIcon::Auto, notify_finished: true, notify_problems: false });
        std::fs::write(&path, "[1, 2]").unwrap();
        assert_eq!(load_from(&path), Settings::default());
        std::fs::write(&path, "not json").unwrap();
        assert_eq!(load_from(&path), Settings::default());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn save_round_trips_privately_and_keeps_unknown_keys() {
        use std::os::unix::fs::PermissionsExt;
        let base = temp("save");
        let path = base.join("printers/settings.json");
        let settings = Settings { tray_icon: TrayIcon::Always, notify_finished: false, notify_problems: true };
        save_to(&path, &settings).unwrap();
        assert_eq!(load_from(&path), settings);
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        std::fs::write(&path, r#"{"future": [1], "tray_icon": "never"}"#).unwrap();
        let before = stamp(&path);
        save_to(&path, &Settings::default()).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let value: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["future"], serde_json::json!([1]));
        assert_eq!(value["tray_icon"], "auto");
        assert!(text.ends_with('\n'));
        assert_ne!(stamp(&path), before);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn path_is_under_the_tessel_config_dir() {
        assert!(settings_path().ends_with("tessel/printers/settings.json"));
        assert_eq!(TrayIcon::parse("always"), Some(TrayIcon::Always));
        assert_eq!(TrayIcon::parse("x"), None);
    }
}
