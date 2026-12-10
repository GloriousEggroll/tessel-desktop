//! The login screen's display layout: `/etc/tessel/login/displays.json`.
//!
//! Global Settings → Login Screen → "Use my display layout" copies the user's
//! Displays settings (the tessel-displays `cfg.yaml` keys that only arrange
//! screens) and their primary output into this file through
//! `tessel-login-helper`. The greeter's compositor applies it with
//! `tessel-displays --login-screen FILE`; the greeter starts its sign-in form
//! on `PRIMARY`. Without the file the login screen behaves as before.
//!
//! The file is JSON, which is also YAML, so the displays daemon reads it with
//! its own parser (unknown keys such as `PRIMARY` are ignored there).
//!
//! Only plain std + serde_json: the root helper compiles this file directly
//! (`#[path]`), without linking GTK.
use std::io::Read;
use std::path::Path;

use serde_json::{Map, Value};

/// Written only by `tessel-login-helper`; read by the greeter and its compositor.
pub const DISPLAYS: &str = "/etc/tessel/login/displays.json";
/// Largest layout file (and helper request) accepted.
pub const MAX_BYTES: u64 = 32768;
const MAX_OUTPUTS: usize = 32;
const MAX_NAME: usize = 256;
const MAX_CONDITIONS: usize = 8;

/// The cfg.yaml keys that arrange screens. Never CALLBACK_CMD (a shell command),
/// VRR_OFF / VRR_ALWAYS / VRR_AUTO (they rewrite the compositor's rc.xml) or LOG_THRESHOLD.
pub const KEYS: [&str; 16] = ["PRIMARY", "ARRANGE", "ALIGN", "ORDER", "SCALING", "SCALE_ROUND_TO", "SCALE_ROUND_STRATEGY",
                              "AUTO_SCALE", "AUTO_SCALE_DPI", "AUTO_SCALE_MIN", "AUTO_SCALE_MAX", "SCALE", "MODE", "TRANSFORM",
                              "LAPTOP_LID_MONITOR", "DISABLED"];
const TRANSFORMS: [&str; 8] = ["NORMAL", "90", "180", "270", "FLIPPED", "FLIPPED-90", "FLIPPED-180", "FLIPPED-270"];

/// A monitor name, description or `!regex` as cfg.yaml uses them.
pub fn valid_name(name: &str) -> bool {
    !name.is_empty() && name.chars().count() <= MAX_NAME && !name.chars().any(char::is_control)
}

/// A connector name such as `DP-1` or `HDMI-A-1`.
pub fn valid_connector(name: &str) -> bool {
    !name.is_empty() && name.len() <= 64 && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

fn names(value: &Value) -> bool {
    value.as_array().is_some_and(|items| items.len() <= MAX_OUTPUTS && items.iter().all(|item| item.as_str().is_some_and(valid_name)))
}

/// `null` or an object of at most MAX_OUTPUTS valid names whose values pass `check`.
fn per_output(value: &Value, check: impl Fn(&Value) -> bool) -> bool {
    match value {
        Value::Null => true,
        Value::Object(map) => map.len() <= MAX_OUTPUTS && map.iter().all(|(name, value)| valid_name(name) && check(value)),
        _ => false,
    }
}

fn number_in(value: &Value, low: f64, high: f64) -> bool {
    value.as_f64().is_some_and(|n| n.is_finite() && (low..=high).contains(&n)) && !value.is_boolean()
}

fn integer_in(value: &Value, low: i64, high: i64) -> bool {
    value.as_i64().is_some_and(|n| (low..=high).contains(&n))
}

fn one_of(value: &Value, choices: &[&str]) -> bool {
    value.as_str().is_some_and(|text| choices.contains(&text))
}

fn mode(value: &Value) -> bool {
    let Some(map) = value.as_object() else { return false };
    let only = |key: &str| map.len() == 1 && map.get(key) == Some(&Value::Bool(true));
    if only("MAX") || only("MAX_PREFERRED_REFRESH") {
        return true;
    }
    let size = |key: &str| map.get(key).is_some_and(|v| integer_in(v, 1, 16384));
    let hz = map.get("HZ").is_none_or(|v| number_in(v, 1.0, 1000.0));
    size("WIDTH") && size("HEIGHT") && hz && map.keys().all(|key| matches!(key.as_str(), "WIDTH" | "HEIGHT" | "HZ"))
}

fn disabled(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::Object(map) => {
            let Some(list) = map.get("IF").and_then(Value::as_array).filter(|_| map.len() == 1) else { return false };
            list.len() <= MAX_CONDITIONS && list.iter().all(|condition| {
                condition.as_object().is_some_and(|c| c.iter().all(|(key, value)| match key.as_str() {
                    "PLUGGED" | "UNPLUGGED" => names(value),
                    "LID" => one_of(value, &["CLOSED", "OPEN", "NOT_PRESENT"]),
                    _ => false,
                }))
            })
        }
        _ => false,
    }
}

/// Strict check of a layout: only [`KEYS`], each with a value tessel-displays
/// understands. Returns the layout unchanged.
pub fn validate(value: &Value) -> Result<Map<String, Value>, String> {
    let Some(map) = value.as_object() else { return Err("Invalid display layout".into()) };
    if let Some(key) = map.keys().find(|key| !KEYS.contains(&key.as_str())) {
        return Err(format!("Unknown display setting: {}", key.chars().filter(|c| !c.is_control()).take(64).collect::<String>()));
    }
    for (key, value) in map {
        let ok = match key.as_str() {
            "PRIMARY" => value.as_str().is_some_and(valid_connector),
            "ARRANGE" => one_of(value, &["ROW", "COLUMN"]),
            "ALIGN" => one_of(value, &["TOP", "MIDDLE", "BOTTOM", "LEFT", "RIGHT"]),
            "ORDER" => value.is_null() || names(value),
            "SCALING" | "AUTO_SCALE" | "LAPTOP_LID_MONITOR" => value.is_boolean(),
            "SCALE_ROUND_TO" => value.as_f64().is_some_and(|n| [0.125, 0.25, 0.5, 1.0].contains(&n)) && !value.is_boolean(),
            "SCALE_ROUND_STRATEGY" => one_of(value, &["NEAREST", "UP", "DOWN"]),
            "AUTO_SCALE_DPI" => integer_in(value, 9, 1000),
            "AUTO_SCALE_MIN" | "AUTO_SCALE_MAX" => number_in(value, -1.0, 10.0),
            "SCALE" => per_output(value, |v| number_in(v, 0.1, 10.0)),
            "MODE" => per_output(value, mode),
            "TRANSFORM" => per_output(value, |v| one_of(v, &TRANSFORMS)),
            "DISABLED" => per_output(value, disabled),
            _ => false,
        };
        if !ok {
            return Err(format!("Invalid {key}"));
        }
    }
    Ok(map.clone())
}

/// The file's bytes for a validated layout.
pub fn file_text(layout: &Map<String, Value>) -> String {
    serde_json::to_string_pretty(&Value::Object(layout.clone())).unwrap_or_else(|_| "{}".into()) + "\n"
}

/// The saved layout, or `None` when the file is missing, too large or not valid.
pub fn load(path: &Path) -> Option<Map<String, Value>> {
    let mut raw = Vec::new();
    std::fs::File::open(path).ok()?.take(MAX_BYTES + 1).read_to_end(&mut raw).ok()?;
    if raw.len() as u64 > MAX_BYTES {
        return None;
    }
    validate(&serde_json::from_slice(&raw).ok()?).ok()
}

/// The saved layout's primary output (a connector name).
pub fn primary(path: &Path) -> Option<String> {
    load(path)?.get("PRIMARY").and_then(Value::as_str).map(str::to_owned)
}

const ENVIRONMENT_BEGIN: [&str; 2] = ["# tessel-displays primary output environment begin",
                                      "# way-displays-gui primary output environment begin"];
const ENVIRONMENT_END: [&str; 2] = ["# tessel-displays primary output environment end",
                                    "# way-displays-gui primary output environment end"];
/// The variables tessel-displays writes in that block, in its order of preference.
const ENVIRONMENT_VARS: [&str; 3] = ["SDL_VIDEO_DISPLAY_PRIORITY", "WAYLANDDRV_PRIMARY_MONITOR", "PROTON_WAYLAND_MONITOR"];

/// The primary output Displays stored in the managed block of a tessel-wc
/// `environment` file (`tessel_displays::primary::parse_labwc_primary_environment`).
pub fn primary_from_environment(text: &str) -> Option<String> {
    let mut lines = text.lines().map(|line| line.trim_end_matches('\r'));
    lines.by_ref().find(|line| ENVIRONMENT_BEGIN.contains(line))?;
    let mut values: Vec<(&str, &str)> = Vec::new();
    for line in lines {
        if ENVIRONMENT_END.contains(&line.trim_end_matches([' ', '\t'])) {
            return ENVIRONMENT_VARS.iter()
                .find_map(|name| values.iter().rev().find(|(n, v)| n == name && !v.is_empty()).map(|(_, v)| (*v).to_owned()))
                .filter(|name| valid_connector(name));
        }
        if let Some((name, value)) = line.split_once('=') {
            values.push((name.trim(), value.trim()));
        }
    }
    None
}

/// The signed-in user's primary output from `$XDG_CONFIG_HOME/tessel-wc/environment`.
pub fn session_primary_output() -> Option<String> {
    let path = tessel_core::paths::config_home().join("tessel-wc").join("environment");
    let mut text = String::new();
    std::fs::File::open(path).ok()?.take(1 << 20).read_to_string(&mut text).ok()?;
    primary_from_environment(&text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn layout() -> Value {
        json!({
            "PRIMARY": "DP-2", "ARRANGE": "ROW", "ALIGN": "MIDDLE", "ORDER": ["Dell Inc. AW3225QF 2Q49YZ3 (DP-2)", "HDMI-A-1"],
            "SCALING": true, "SCALE_ROUND_TO": 0.125, "SCALE_ROUND_STRATEGY": "NEAREST", "AUTO_SCALE": false, "AUTO_SCALE_DPI": 96,
            "AUTO_SCALE_MIN": 1.0, "AUTO_SCALE_MAX": -1.0, "SCALE": {"DP-2": 1.25},
            "MODE": {"DP-2": {"WIDTH": 3840, "HEIGHT": 2160, "HZ": 239.99}, "!^HDMI": {"MAX": true}},
            "TRANSFORM": {"HDMI-A-1": "90"}, "LAPTOP_LID_MONITOR": true,
            "DISABLED": {"!^eDP-[0-9]": {"IF": [{"LID": "CLOSED"}]}, "DP-3": null},
        })
    }

    #[test]
    fn a_layout_from_displays_passes_unchanged() {
        let value = layout();
        assert_eq!(Value::Object(validate(&value).unwrap()), value);
        let empty = json!({"ORDER": [], "SCALE": null, "MODE": null, "TRANSFORM": null, "DISABLED": null});
        assert_eq!(Value::Object(validate(&empty).unwrap()), empty);
        assert!(validate(&json!({})).unwrap().is_empty());
    }

    #[test]
    fn commands_and_rc_xml_settings_are_refused() {
        for key in ["CALLBACK_CMD", "VRR_OFF", "VRR_ALWAYS", "VRR_AUTO", "LOG_THRESHOLD", "primary", "X"] {
            let mut value = layout();
            value[key] = json!("touch /tmp/x");
            assert!(validate(&value).unwrap_err().starts_with("Unknown display setting: "), "{key}");
        }
        assert_eq!(validate(&json!({"A\nB": 1})).unwrap_err(), "Unknown display setting: AB");
        for value in [json!([]), json!(null), json!("x"), json!(1)] {
            assert_eq!(validate(&value).unwrap_err(), "Invalid display layout");
        }
    }

    #[test]
    fn values_are_checked() {
        for (key, bad) in [
            ("PRIMARY", json!("DP 1")), ("PRIMARY", json!("../x")), ("PRIMARY", json!("")), ("PRIMARY", json!(1)),
            ("PRIMARY", json!("A".repeat(65))), ("ARRANGE", json!("DIAGONAL")), ("ALIGN", json!(null)),
            ("ORDER", json!(["ok", "bad\nname"])), ("ORDER", json!([""])), ("ORDER", json!(vec!["x"; 33])), ("ORDER", json!("DP-1")),
            ("SCALING", json!("TRUE")), ("SCALE_ROUND_TO", json!(0.3)), ("SCALE_ROUND_TO", json!(true)),
            ("SCALE_ROUND_STRATEGY", json!("SIDEWAYS")), ("AUTO_SCALE_DPI", json!(8)), ("AUTO_SCALE_DPI", json!(96.5)),
            ("AUTO_SCALE_MIN", json!(11)), ("AUTO_SCALE_MAX", json!("1")), ("SCALE", json!({"DP-1": 0})),
            ("SCALE", json!({"DP-1": 11})), ("SCALE", json!({"DP-1": "1"})), ("SCALE", json!({"": 1})), ("SCALE", json!([1])),
            ("MODE", json!({"DP-1": {"MAX": false}})), ("MODE", json!({"DP-1": {"MAX": true, "WIDTH": 1}})),
            ("MODE", json!({"DP-1": {"WIDTH": 0, "HEIGHT": 1}})), ("MODE", json!({"DP-1": {"WIDTH": 1920}})),
            ("MODE", json!({"DP-1": {"WIDTH": 1920, "HEIGHT": 1080, "HZ": 0}})),
            ("MODE", json!({"DP-1": {"WIDTH": 1920, "HEIGHT": 1080, "CMD": "x"}})),
            ("TRANSFORM", json!({"DP-1": "45"})), ("TRANSFORM", json!({"DP-1": 90})),
            ("LAPTOP_LID_MONITOR", json!(1)), ("DISABLED", json!({"DP-1": true})), ("DISABLED", json!({"DP-1": {"IF": [{"LID": "AJAR"}]}})),
            ("DISABLED", json!({"DP-1": {"IF": [{"RUN": "x"}]}})), ("DISABLED", json!({"DP-1": {"IF": [], "X": 1}})),
            ("DISABLED", json!({"DP-1": {"IF": vec![json!({}); 9]}})),
        ] {
            let mut value = layout();
            value[key] = bad.clone();
            assert_eq!(validate(&value).unwrap_err(), format!("Invalid {key}"), "{key} {bad}");
        }
        let many: Map<String, Value> = (0..33).map(|i| (format!("DP-{i}"), json!(1))).collect();
        assert_eq!(validate(&json!({"SCALE": many})).unwrap_err(), "Invalid SCALE");
        assert!(validate(&json!({"SCALE": {"x".repeat(256): 1}})).is_ok());
        assert_eq!(validate(&json!({"SCALE": {"x".repeat(257): 1}})).unwrap_err(), "Invalid SCALE");
    }

    #[test]
    fn connector_names() {
        for name in ["DP-1", "HDMI-A-1", "eDP-1", "DVI-I-1", "Virtual-1", "HEADLESS-1", "WL-1", "X11_1.2"] {
            assert!(valid_connector(name), "{name}");
        }
        for name in ["", "DP 1", "DP-1\n", "/dev/x", "DP-1;rm", "é"] {
            assert!(!valid_connector(name), "{name}");
        }
    }

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("tessel-login-displays-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn the_file_round_trips_and_bad_files_are_ignored() {
        let dir = scratch("load");
        let path = dir.join("displays.json");
        assert_eq!(load(&path), None, "missing");
        let saved = validate(&layout()).unwrap();
        std::fs::write(&path, file_text(&saved)).unwrap();
        assert_eq!(load(&path), Some(saved));
        assert_eq!(primary(&path).as_deref(), Some("DP-2"));
        std::fs::write(&path, "{\"ARRANGE\": \"ROW\"}").unwrap();
        assert_eq!(primary(&path), None, "a layout without a primary output");
        for bad in ["{", "[]", "{\"CALLBACK_CMD\": \"x\"}", "{\"PRIMARY\": \"DP 1\"}"] {
            std::fs::write(&path, bad).unwrap();
            assert_eq!(load(&path), None, "{bad}");
        }
        let mut big = file_text(&validate(&json!({"PRIMARY": "DP-1"})).unwrap()).into_bytes();
        big.pop();
        big.resize(MAX_BYTES as usize + 1, b' ');
        std::fs::write(&path, &big).unwrap();
        assert_eq!(load(&path), None, "too large");
        big.truncate(MAX_BYTES as usize);
        std::fs::write(&path, &big).unwrap();
        assert_eq!(primary(&path).as_deref(), Some("DP-1"), "exactly the limit");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_session_primary_output_comes_from_the_managed_environment_block() {
        let block = "XKB_DEFAULT_LAYOUT=de\n\n# tessel-displays primary output environment begin\nSDL_VIDEO_DISPLAY_PRIORITY=DP-2\n\
                     WAYLANDDRV_PRIMARY_MONITOR=DP-2\nPROTON_WAYLAND_MONITOR=DP-2\n# tessel-displays primary output environment end\n";
        assert_eq!(primary_from_environment(block).as_deref(), Some("DP-2"));
        let legacy = "# way-displays-gui primary output environment begin\r\nWAYLANDDRV_PRIMARY_MONITOR = HDMI-A-1\r\n\
                      # way-displays-gui primary output environment end  \r\n";
        assert_eq!(primary_from_environment(legacy).as_deref(), Some("HDMI-A-1"));
        assert_eq!(primary_from_environment("SDL_VIDEO_DISPLAY_PRIORITY=DP-1\n"), None, "outside the block");
        assert_eq!(primary_from_environment("# tessel-displays primary output environment begin\nSDL_VIDEO_DISPLAY_PRIORITY=DP-1\n"),
                   None, "an unterminated block");
        let empty_first = "# tessel-displays primary output environment begin\nSDL_VIDEO_DISPLAY_PRIORITY=\nPROTON_WAYLAND_MONITOR=DP-3\n\
                           # tessel-displays primary output environment end\n";
        assert_eq!(primary_from_environment(empty_first).as_deref(), Some("DP-3"));
        let unsafe_name = "# tessel-displays primary output environment begin\nSDL_VIDEO_DISPLAY_PRIORITY=$(reboot)\n\
                           # tessel-displays primary output environment end\n";
        assert_eq!(primary_from_environment(unsafe_name), None);
    }
}
