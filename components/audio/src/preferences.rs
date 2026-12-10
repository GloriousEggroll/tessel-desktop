//! Audio preferences that are not device state: currently the volume-key step.
//!
//! Stored in `~/.config/tessel/audio/settings.json` (`{"volume_step": 5}`).
//! Readers never cache it: the running tessel-audio primary reads it again at
//! every volume-key burst, so a change from Audio Settings or Global Settings
//! applies to the next key press without restarting anything. Writers merge
//! the one key and replace the file atomically.

use serde_json::{Map, Value};
use std::path::{Path, PathBuf};

pub const VOLUME_STEP_KEY: &str = "volume_step";
/// Percent of full volume per key press.
pub const DEFAULT_VOLUME_STEP: u32 = 5;
pub const MIN_VOLUME_STEP: u32 = 1;
pub const MAX_VOLUME_STEP: u32 = 25;

pub fn config_path() -> PathBuf {
    tessel_core::paths::component_config_dir("audio").join("settings.json")
}

fn resolve(path: Option<&Path>) -> PathBuf {
    path.map(Path::to_path_buf).unwrap_or_else(config_path)
}

fn read(path: &Path) -> Map<String, Value> {
    // A settings file is tiny; refuse to parse anything absurd.
    let data = match std::fs::metadata(path) {
        Ok(meta) if meta.len() <= 64 * 1024 => std::fs::read(path).ok(),
        _ => None,
    };
    match data.and_then(|data| serde_json::from_slice::<Value>(&data).ok()) {
        Some(Value::Object(map)) => map,
        _ => Map::new(),
    }
}

/// A stored step: whole numbers (or numbers with a fraction, rounded) are
/// clamped to 1–25; anything else (missing, text, booleans, not finite) is the
/// default 5.
pub fn parse_volume_step(value: Option<&Value>) -> u32 {
    let Some(Value::Number(number)) = value else { return DEFAULT_VOLUME_STEP };
    let Some(number) = number.as_f64().filter(|n| n.is_finite()) else { return DEFAULT_VOLUME_STEP };
    clamp_volume_step(number.round())
}

pub fn clamp_volume_step(percent: f64) -> u32 {
    if !percent.is_finite() {
        return DEFAULT_VOLUME_STEP;
    }
    percent.round().clamp(MIN_VOLUME_STEP as f64, MAX_VOLUME_STEP as f64) as u32
}

/// The configured step in percent (re-read from disk on every call).
pub fn volume_step(path: Option<&Path>) -> u32 {
    parse_volume_step(read(&resolve(path)).get(VOLUME_STEP_KEY))
}

/// The configured step as a fraction of full volume (0.05 for 5 %).
pub fn volume_step_fraction(path: Option<&Path>) -> f64 {
    volume_step(path) as f64 / 100.0
}

/// Store a step (clamped to 1–25), keeping the file's other keys.
pub fn set_volume_step(percent: u32, path: Option<&Path>) -> Result<u32, String> {
    let step = clamp_volume_step(percent as f64);
    let path = resolve(path);
    let mut data = read(&path);
    if data.get(VOLUME_STEP_KEY).and_then(Value::as_u64) == Some(step as u64) {
        return Ok(step);
    }
    data.insert(VOLUME_STEP_KEY.into(), Value::from(step));
    let text = serde_json::to_string_pretty(&Value::Object(data)).unwrap_or_default() + "\n";
    tessel_core::clock::atomic_write(&path, text.as_bytes(), ".settings-")
        .map_err(|error| tessel_core::pyerr::os_error_text(&error))?;
    Ok(step)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn dir(tag: &str) -> PathBuf {
        // Beside the build output, never in TMPDIR or the user's config.
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/test-scratch")
            .join(format!("audio-prefs-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn parsing_falls_back_to_five_and_clamps_numbers() {
        assert_eq!(parse_volume_step(None), 5);
        for invalid in [json!("10"), json!(true), json!(null), json!([10]), json!({"v": 10})] {
            assert_eq!(parse_volume_step(Some(&invalid)), 5, "{invalid}");
        }
        assert_eq!(parse_volume_step(Some(&json!(10))), 10);
        assert_eq!(parse_volume_step(Some(&json!(1))), 1);
        assert_eq!(parse_volume_step(Some(&json!(25))), 25);
        assert_eq!(parse_volume_step(Some(&json!(0))), 1);
        assert_eq!(parse_volume_step(Some(&json!(-4))), 1);
        assert_eq!(parse_volume_step(Some(&json!(26))), 25);
        assert_eq!(parse_volume_step(Some(&json!(1e300))), 25);
        assert_eq!(parse_volume_step(Some(&json!(2.6))), 3);
        assert_eq!(clamp_volume_step(f64::NAN), 5);
    }

    #[test]
    fn missing_malformed_and_stored_files() {
        let dir = dir("files");
        let path = dir.join("audio").join("settings.json");
        assert_eq!(volume_step(Some(&path)), 5);
        assert_eq!(volume_step_fraction(Some(&path)), 0.05);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "{not json").unwrap();
        assert_eq!(volume_step(Some(&path)), 5);
        std::fs::write(&path, r#"{"volume_step": "ten", "other": 1}"#).unwrap();
        assert_eq!(volume_step(Some(&path)), 5);
        assert_eq!(set_volume_step(10, Some(&path)).unwrap(), 10);
        assert_eq!(volume_step(Some(&path)), 10);
        assert_eq!(volume_step_fraction(Some(&path)), 0.1);
        let stored: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(stored, json!({"volume_step": 10, "other": 1}), "other keys are kept");
        assert_eq!(set_volume_step(99, Some(&path)).unwrap(), 25);
        assert_eq!(volume_step(Some(&path)), 25);
        assert_eq!(set_volume_step(0, Some(&path)).unwrap(), 1);
        assert_eq!(volume_step(Some(&path)), 1);
        // A fresh directory is created on first write.
        let fresh = dir.join("new").join("settings.json");
        assert_eq!(set_volume_step(7, Some(&fresh)).unwrap(), 7);
        assert_eq!(volume_step(Some(&fresh)), 7);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
