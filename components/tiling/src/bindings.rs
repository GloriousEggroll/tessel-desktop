//! Omarchy window-management shortcuts (bindings.py): the BINDINGS table,
//! the managed rc.xml keyboard/mouse blocks and the display-only extras.
//!
//! Global Settings reads this table to list tiling shortcuts and detect
//! conflicts; [`bindings_json`] is the machine-readable export.

use crate::compat::{html_escape, shlex_join};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::LazyLock;

/// `(key, label, description [i18n source], command)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Binding {
    pub key: String,
    pub label: String,
    pub description: String,
    pub command: String,
}

fn b(key: &str, label: &str, description: &str, command: &str) -> Binding {
    Binding { key: key.into(), label: label.into(), description: description.into(), command: command.into() }
}

pub static BINDINGS: LazyLock<Vec<Binding>> = LazyLock::new(|| {
    let mut list = vec![
        b("W-C-A-Tab", "Super + Ctrl + Alt + Tab", "Focus next monitor", "monitor next"),
        b("W-C-A-S-Tab", "Super + Ctrl + Alt + Shift + Tab", "Focus previous monitor", "monitor previous"),
        b("W-A-Home", "Super + Alt + Home", "Save the current window width", "width-save"),
        b("W-Home", "Super + Home", "Restore the saved window width", "width-restore"),
        b("W-w", "Super + W", "Park window (keep the application running)", "park"),
        b("W-z", "Super + Z", "Restore the most recently parked window", "restore-parked"),
        b("W-A-w", "Super + Alt + W", "Close window", "close"),
        b("W-q", "Super + Q", "Close window", "close"),
        b("W-j", "Super + J", "Toggle horizontal / vertical window positioning", "split"),
        b("W-t", "Super + T", "Toggle this window between tiled and floating", "float"),
        b("W-p", "Super + P", "Toggle natural-size window inside its tile", "pseudo"),
        b("W-f", "Super + F", "Toggle fullscreen", "fullscreen"),
        b("W-A-f", "Super + Alt + F", "Toggle maximized window (keep the panel)", "maximize"),
        b("W-C-f", "Super + Ctrl + F", "Toggle tiled fullscreen within the work area", "tiled-fullscreen"),
        b("W-o", "Super + O", "Float and show this window on every workspace", "pop"),
        b("W-A-l", "Super + Alt + L", "Switch dwindle / scrolling layout on this monitor and workspace", "layout"),
        b("W-s", "Super + S", "Show or hide scratchpad windows", "scratch-show"),
        b("W-A-s", "Super + Alt + S", "Put this window in the scratchpad", "scratch-send"),
        b("W-grave", "Super + `", "Show or hide scratchpad windows", "scratch-show"),
        b("W-S-grave", "Super + Shift + `", "Put this window in the scratchpad", "scratch-send"),
        b("W-Tab", "Super + Tab", "Next workspace", "workspace right"),
        b("W-S-Tab", "Super + Shift + Tab", "Previous workspace", "workspace left"),
        b("W-C-Tab", "Super + Ctrl + Tab", "Previous used workspace", "workspace previous"),
        b("W-g", "Super + G", "Start or dissolve a window group", "group"),
        b("W-A-g", "Super + Alt + G", "Remove this window from its group", "ungroup"),
        b("W-A-Tab", "Super + Alt + Tab", "Next window in group", "group-next"),
        b("W-A-S-Tab", "Super + Alt + Shift + Tab", "Previous window in group", "group-prev"),
        b("W-C-Left", "Super + Ctrl + Left", "Previous window in group", "group-prev"),
        b("W-C-Right", "Super + Ctrl + Right", "Next window in group", "group-next"),
    ];
    for (key, direction) in [("Left", "l"), ("Right", "r"), ("Up", "u"), ("Down", "d")] {
        let lower = key.to_lowercase();
        list.push(b(&format!("W-S-A-{key}"), &format!("Super + Shift + Alt + {key}"),
                    &format!("Move workspace windows to monitor {lower}"), &format!("workspace-monitor {direction}")));
        list.push(b(&format!("W-{key}"), &format!("Super + {key}"), &format!("Focus window {lower}"),
                    &format!("focus {direction}")));
        list.push(b(&format!("W-S-{key}"), &format!("Super + Shift + {key}"), &format!("Swap window {lower}"),
                    &format!("swap {direction}")));
        list.push(b(&format!("W-A-{key}"), &format!("Super + Alt + {key}"), &format!("Join window group {lower}"),
                    &format!("group-move {direction}")));
    }
    for number in 1..=10 {
        let key = number % 10;
        list.push(b(&format!("W-{key}"), &format!("Super + {key}"), &format!("Switch to workspace {number}"),
                    &format!("workspace {number}")));
        list.push(b(&format!("W-S-{key}"), &format!("Super + Shift + {key}"),
                    &format!("Move window to workspace {number} and follow"), &format!("send {number}")));
        list.push(b(&format!("W-S-A-{key}"), &format!("Super + Shift + Alt + {key}"),
                    &format!("Move window to workspace {number} without following"), &format!("send-silent {number}")));
        if number <= 5 {
            list.push(b(&format!("W-A-{key}"), &format!("Super + Alt + {key}"), &format!("Select window {number} in group"),
                        &format!("group-index {number}")));
        }
    }
    for (modifier, label, step) in [("", "", 100), ("A-", "Alt + ", 25), ("C-", "Ctrl + ", 300)] {
        for (key, sign) in [("minus", -1i32), ("equal", 1)] {
            let symbol = if sign < 0 { "−" } else { "=" };
            list.push(b(&format!("W-{modifier}{key}"), &format!("Super + {label}{symbol}"),
                        &format!("Change tile width by {} px", sign * step), &format!("resize x {}", sign * step)));
            list.push(b(&format!("W-{modifier}S-{key}"), &format!("Super + {label}Shift + {symbol}"),
                        &format!("Change tile height by {} px", sign * step), &format!("resize y {}", sign * step)));
        }
    }
    list
});

/// Display-only rows of the shortcut list (`EXTRA_SHORTCUTS`).
pub const EXTRA_SHORTCUTS: [(&str, &str); 8] = [
    ("Super + left drag", "Rearrange tiles or move a floating window"),
    ("Super + right drag", "Resize tiles or a floating window"),
    ("Left drag between tiles", "Resize the tiles on both sides of the gap"),
    ("Super + scroll", "Change workspace"),
    ("Super + Alt + scroll", "Change window in group"),
    ("Alt + Tab / Alt + Shift + Tab", "Tessel Shell activities / reverse activities"),
    ("Super + L / Super + Ctrl + L", "Lock screen"),
    ("Super + K", "Show this shortcut list"),
];

/// Keys chosen in Global Settings for tiling shortcuts: shipped key → chosen
/// key. Kept in the tiling preferences (`config.json` "keys"), so they survive
/// turning tiling off and on, updates and reinstalls (issue #53).
pub type KeyMap = BTreeMap<String, String>;

/// The preference that holds the [`KeyMap`].
pub const KEYS_PREFERENCE: &str = "keys";

/// A key string tessel-wc can read from an attribute (what Settings writes).
pub fn valid_key(key: &str) -> bool {
    !key.trim().is_empty() && !key.contains(['<', '>', '&', '"', '\'', '\n', '\r', '\0']) && key.chars().count() <= 128
}

/// The chosen keys in the tiling preferences; invalid entries are skipped.
pub fn key_map(preferences: &serde_json::Map<String, serde_json::Value>) -> KeyMap {
    let Some(serde_json::Value::Object(keys)) = preferences.get(KEYS_PREFERENCE) else { return KeyMap::new() };
    keys.iter()
        .filter_map(|(shipped, chosen)| Some((shipped.clone(), chosen.as_str()?.to_owned())))
        .filter(|(shipped, chosen)| valid_key(shipped) && valid_key(chosen) && shipped != chosen)
        .collect()
}

/// Every keybind of the managed `<keyboard>` block, in block order, as
/// `(shipped key, action name, attribute name, attribute value)`.
pub fn keyboard_rows(launcher: &Path) -> Vec<(String, &'static str, &'static str, String)> {
    let mut rows: Vec<_> = BINDINGS.iter().map(|b| (b.key.clone(), "Tiling", "command", b.command.clone())).collect();
    let launcher = launcher.to_string_lossy().into_owned();
    let lock = tessel_core::paths::program("tessel-shell-lock").to_string_lossy().into_owned();
    for (key, command) in [("W-k", vec![launcher.as_str(), "--settings"]), ("W-C-l", vec![lock.as_str()])] {
        rows.push((key.to_owned(), "Execute", "command", shlex_join(&command)));
    }
    rows
}

/// The `<keyboard>` block content (4-space indented rows), with the shipped keys.
pub fn keyboard_xml(launcher: &Path) -> String { keyboard_xml_with(launcher, &KeyMap::new()) }

/// The `<keyboard>` block content with the keys chosen in Global Settings.
pub fn keyboard_xml_with(launcher: &Path, keys: &KeyMap) -> String {
    keyboard_rows(launcher).into_iter().map(|(key, name, attribute, value)| {
        let key = keys.get(&key).filter(|k| valid_key(k)).map(|k| html_escape(k)).unwrap_or(key);
        let value = if name == "Tiling" { value } else { html_escape(&value) };
        format!("    <keybind key=\"{key}\"><action name=\"{name}\" {attribute}=\"{value}\"/></keybind>")
    }).collect::<Vec<_>>().join("\n")
}

/// "Super + Shift + Left" for "W-S-Left", as the tiling labels spell keys.
pub fn key_label(key: &str) -> String {
    let parts: Vec<&str> = if key.ends_with("--") || key == "-" {
        let mut p: Vec<&str> = key[..key.len() - 1].split('-').filter(|p| !p.is_empty()).collect();
        p.push("-");
        p
    } else {
        key.split('-').collect()
    };
    let (symbol, modifiers) = parts.split_last().map(|(s, m)| (*s, m)).unwrap_or((key, &[]));
    let mut names: Vec<String> = modifiers.iter().map(|m| match m.to_ascii_uppercase().as_str() {
        "W" => "Super".to_owned(), "C" => "Ctrl".to_owned(), "A" => "Alt".to_owned(), "S" => "Shift".to_owned(),
        "H" => "Hyper".to_owned(), "M" => "Meta".to_owned(), other => other.to_owned(),
    }).collect();
    let symbol = match symbol {
        "grave" => "`".to_owned(), "minus" | "-" => "−".to_owned(), "equal" => "=".to_owned(), "Return" => "Enter".to_owned(),
        "space" => "Space".to_owned(), "slash" => "/".to_owned(),
        other if other.chars().count() == 1 => other.to_uppercase(),
        other => other.to_owned(),
    };
    names.push(symbol);
    names.join(" + ")
}

/// `(label, description)` of every BINDINGS row with the chosen keys.
pub fn labels_with(keys: &KeyMap) -> Vec<(String, String)> {
    BINDINGS.iter().map(|b| match keys.get(&b.key) {
        Some(chosen) => (key_label(chosen), b.description.clone()),
        None => (b.label.clone(), b.description.clone()),
    }).collect()
}

/// The `<mouse>` block content.
pub fn mouse_xml() -> &'static str {
    r#"    <context name="Frame">
      <mousebind button="W-Left" action="Press"><action name="Focus"/><action name="Raise"/></mousebind>
      <mousebind button="W-Left" action="Drag"><action name="Move"/></mousebind>
      <mousebind button="W-Right" action="Press"><action name="Focus"/><action name="Raise"/></mousebind>
      <mousebind button="W-Right" action="Drag"><action name="Resize"/></mousebind>
      <mousebind direction="W-Up" action="Scroll"><action name="Tiling" command="workspace left"/></mousebind>
      <mousebind direction="W-Down" action="Scroll"><action name="Tiling" command="workspace right"/></mousebind>
      <mousebind direction="W-A-Up" action="Scroll"><action name="Tiling" command="group-prev"/></mousebind>
      <mousebind direction="W-A-Down" action="Scroll"><action name="Tiling" command="group-next"/></mousebind>
    </context>"#
}

/// `json.dumps([[key, label, description, command], …])` of BINDINGS, the
/// machine-readable export for Global Settings' shortcut model.
pub fn bindings_json() -> String {
    let rows: Vec<serde_json::Value> = BINDINGS.iter()
        .map(|b| serde_json::json!([b.key, b.label, b.description, b.command]))
        .collect();
    tessel_core::pyfmt::json_dumps(&serde_json::Value::Array(rows), &tessel_core::pyfmt::JsonStyle::DEFAULT)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn block_never_binds_close_all_or_super_l() {
        let keys: HashSet<&str> = BINDINGS.iter().map(|b| b.key.as_str()).collect();
        assert!(!keys.contains("C-A-Delete"));
        assert!(!keys.contains("W-l"));
        assert!(!BINDINGS.iter().any(|b| b.command == "close-all"));
        assert_eq!(BINDINGS.iter().find(|b| b.key == "W-A-l").unwrap().command, "layout");
        assert_eq!(keys.len(), BINDINGS.len());
        let block = keyboard_xml(Path::new("/tmp/tessel-tiling"));
        assert!(!block.contains("key=\"W-l\""));
        assert!(!block.contains("C-A-Delete"));
        assert!(block.contains("tessel-shell-lock\"/>"));
        assert!(block.contains("command=\"/tmp/tessel-tiling --settings\""));
    }

    #[test]
    fn chosen_keys_replace_the_shipped_ones_and_nothing_else() {
        let launcher = Path::new("/tmp/tessel-tiling");
        let shipped = keyboard_xml(launcher);
        let mut keys = KeyMap::new();
        keys.insert("W-q".into(), "W-x".into());
        keys.insert("W-k".into(), "W-S-k".into());
        let chosen = keyboard_xml_with(launcher, &keys);
        let expected = shipped.replacen("<keybind key=\"W-q\">", "<keybind key=\"W-x\">", 1)
            .replacen("<keybind key=\"W-k\">", "<keybind key=\"W-S-k\">", 1);
        assert_eq!(chosen, expected);
        assert_eq!(keyboard_rows(launcher).len(), shipped.lines().count());
        // Preferences: invalid or unchanged entries are ignored.
        let preferences = serde_json::json!({"keys": {"W-q": "W-x", "W-t": "W-<", "W-f": 3, "W-o": "W-o"}, "enabled": true});
        let map = key_map(preferences.as_object().unwrap());
        assert_eq!(map.into_iter().collect::<Vec<_>>(), [("W-q".to_string(), "W-x".to_string())]);
        assert!(key_map(serde_json::json!({"keys": []}).as_object().unwrap()).is_empty());
        assert_eq!(key_label("W-S-grave"), "Super + Shift + `");
        assert_eq!(key_label("W-C-minus"), "Super + Ctrl + −");
        assert_eq!(key_label("W-x"), "Super + X");
        for b in BINDINGS.iter() {
            assert_eq!(key_label(&b.key), b.label, "{}", b.key);
        }
        let labels = labels_with(&keys);
        assert!(labels.contains(&("Super + X".to_string(), "Close window".to_string())));
    }
}
