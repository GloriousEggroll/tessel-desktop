//! The Alt+Tab switcher's options: `~/.config/tessel/shell/switcher.json`.
//! Global Settings (Desktop Behavior → Window Switcher) writes it; the shell
//! reads it each time Alt+Tab opens the switcher, so a change needs no restart.
//!
//! - `window_previews` (default off): pictures of the windows above their
//!   names, filled in while the switcher is open.

use std::path::{Path, PathBuf};

use serde_json::Value;

/// A hand-edited file larger than this is ignored (defaults apply).
const MAX_BYTES: u64 = 64 * 1024;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SwitcherConfig {
    pub window_previews: bool,
}

/// `~/.config/tessel/shell/switcher.json`.
pub fn config_path() -> PathBuf {
    tessel_core::paths::component_config_dir("shell").join("switcher.json")
}

impl SwitcherConfig {
    /// Read leniently: a missing or wrong value keeps its default.
    pub fn from_value(value: &Value) -> Self {
        let flag = |key: &str| value.get(key).and_then(Value::as_bool).unwrap_or(false);
        Self { window_previews: flag("window_previews") }
    }

    pub fn to_value(&self) -> Value {
        serde_json::json!({ "window_previews": self.window_previews })
    }
}

pub fn load(path: &Path) -> SwitcherConfig {
    let value = match std::fs::metadata(path) {
        Ok(info) if info.is_file() && info.len() <= MAX_BYTES => {
            std::fs::read(path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or(Value::Null)
        }
        _ => Value::Null,
    };
    SwitcherConfig::from_value(&value)
}

/// Write `config`, keeping keys of the file this version does not know.
pub fn save(path: &Path, config: &SwitcherConfig) -> std::io::Result<()> {
    let mut value = match std::fs::read(path).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()) {
        Some(Value::Object(map)) => Value::Object(map),
        _ => Value::Object(Default::default()),
    };
    if let (Value::Object(map), Value::Object(new)) = (&mut value, config.to_value()) {
        map.extend(new);
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let style = tessel_core::pyfmt::JsonStyle { indent: Some(2), ensure_ascii: false, ..tessel_core::pyfmt::JsonStyle::DEFAULT };
    tessel_core::clock::atomic_write(path, (tessel_core::pyfmt::json_dumps(&value, &style) + "\n").as_bytes(), ".switcher-")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("tessel-switcher-config-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn previews_are_off_unless_the_file_turns_them_on() {
        assert_eq!(SwitcherConfig::from_value(&Value::Null), SwitcherConfig::default());
        assert!(!SwitcherConfig::default().window_previews);
        for text in ["{}", "[]", "{\"window_previews\": \"yes\"}", "{\"window_previews\": 1}", "not json"] {
            let value = serde_json::from_str(text).unwrap_or(Value::Null);
            assert!(!SwitcherConfig::from_value(&value).window_previews, "{text}");
        }
        assert!(SwitcherConfig::from_value(&serde_json::json!({"window_previews": true})).window_previews);
    }

    #[test]
    fn saving_keeps_unknown_keys_and_reads_back() {
        let dir = scratch("save");
        let path = dir.join("shell/switcher.json");
        assert_eq!(load(&path), SwitcherConfig::default());
        save(&path, &SwitcherConfig { window_previews: true }).unwrap();
        assert!(load(&path).window_previews);
        std::fs::write(&path, "{\"later\": 3, \"window_previews\": true}").unwrap();
        save(&path, &SwitcherConfig { window_previews: false }).unwrap();
        let value: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(value, serde_json::json!({"later": 3, "window_previews": false}));
        // A huge or odd file is ignored, not trusted.
        std::fs::write(&path, format!("{{\"window_previews\": true, \"pad\": \"{}\"}}", "x".repeat(70 * 1024))).unwrap();
        assert!(!load(&path).window_previews);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
