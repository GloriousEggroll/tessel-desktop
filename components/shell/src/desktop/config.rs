//! `~/.config/tessel/shell/wallpapers.json` (CONFIG_FILE) and
//! `~/.config/tessel/shell/desktop_view_order.json`
//! (ORDER_CONFIG). Byte format matches Python's `json.dump`: indent=2 for the
//! wallpapers file, default separators (`", "`, `": "`) for positions.

use super::icon_layout::{IconSize, Positions};
use super::icon_store::Store;
use serde_json::{Map, Value};
use std::path::PathBuf;
use tessel_core::pyfmt::{json_dumps, JsonStyle};

pub const MODES: [&str; 6] = ["Fill", "Fit", "Stretch", "Center", "Tile", "Color Only"];
pub const VIEW_PREFS: &str = "_view_prefs";

pub const INDENT2: JsonStyle = JsonStyle { indent: Some(2), ..JsonStyle::DEFAULT };

pub fn config_file() -> PathBuf {
    tessel_core::paths::component_config_dir("shell").join("wallpapers.json")
}

pub fn order_config() -> PathBuf {
    tessel_core::paths::component_config_dir("shell").join("desktop_view_order.json")
}

/// The folder shown on the desktop: the XDG desktop folder
/// (`XDG_DESKTOP_DIR` in `~/.config/user-dirs.dirs`, which has a translated
/// name in many languages), or `~/Desktop` when there is none.
pub fn desktop_dir() -> PathBuf {
    let home = tessel_core::paths::home();
    std::fs::read_to_string(tessel_core::paths::config_home().join("user-dirs.dirs")).ok()
        .and_then(|text| xdg_desktop_dir(&text, &home))
        .unwrap_or_else(|| home.join("Desktop"))
}

/// `XDG_DESKTOP_DIR` from the text of `user-dirs.dirs`. The last assignment
/// wins. A relative path, and the home folder itself (how xdg-user-dirs
/// writes "no desktop folder"), give `None`.
pub fn xdg_desktop_dir(text: &str, home: &std::path::Path) -> Option<PathBuf> {
    let value = text.lines().rev().find_map(|line| {
        let value = line.trim().strip_prefix("XDG_DESKTOP_DIR")?.trim_start().strip_prefix('=')?.trim();
        value.strip_prefix('"')?.strip_suffix('"')
    })?;
    // The shell escapes xdg-user-dirs writes: a backslash before the next character.
    let mut unescaped = String::new();
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        unescaped.push(if c == '\\' { chars.next()? } else { c });
    }
    let path = match unescaped.strip_prefix("$HOME") {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => home.join(rest.trim_start_matches('/')),
        _ => PathBuf::from(&unescaped),
    };
    let path: PathBuf = path.components().collect();
    (path.is_absolute() && path != home).then_some(path)
}

/// Make the desktop folder when it is missing (a new account before
/// xdg-user-dirs has run, or a folder the user removed).
pub fn ensure_desktop_dir() -> PathBuf {
    let path = desktop_dir();
    if let Err(error) = std::fs::create_dir_all(&path) {
        eprintln!("could not create {}: {error}", path.display());
    }
    path
}

/// `_read_cfg`: `{}` when missing or unreadable.
pub fn read_cfg() -> Map<String, Value> {
    let path = config_file();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    match std::fs::read(&path) {
        Ok(bytes) => match serde_json::from_slice::<Value>(&bytes) {
            Ok(Value::Object(map)) => map,
            Ok(_) => Map::new(),
            Err(error) => {
                eprintln!("read_cfg failed: {error}");
                Map::new()
            }
        },
        Err(_) => Map::new(),
    }
}

/// Non-atomic rewrite, exactly like `json.dump(data, f, indent=2)`.
pub fn write_cfg(data: &Map<String, Value>) -> std::io::Result<()> {
    let path = config_file();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&path, json_dumps(&Value::Object(data.clone()), &INDENT2))
}

/// One monitor's entry as written by Python.
pub fn wallpaper_entry(file_path: Option<&str>, mode: &str, color: &str) -> Value {
    let mut entry = Map::new();
    entry.insert("file_path".into(), file_path.map(|p| Value::String(p.into())).unwrap_or(Value::Null));
    entry.insert("mode".into(), Value::String(mode.into()));
    entry.insert("color".into(), Value::String(color.into()));
    Value::Object(entry)
}

/// `_apply_wallpaper_to_keys`' persistence: read (any error → {}), update
/// the keys, rewrite. `color` is `Gdk.RGBA.to_string()`.
pub fn merge_wallpapers(keys: &[String], file_path: Option<&str>, mode: &str, color: &str) -> std::io::Result<()> {
    let mut data = match std::fs::read(config_file()).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()) {
        Some(Value::Object(map)) => map,
        _ => Map::new(),
    };
    let persist = if mode == "Color Only" { None } else { file_path };
    for key in keys {
        let mut entry = wallpaper_entry(persist, mode, color);
        // The monitor saved with the entry stays with it (issue #109).
        if let Some(display) = data.get(key).and_then(|old| old.get(DISPLAY)).filter(|d| d.is_string()) {
            entry[DISPLAY] = display.clone();
        }
        data.insert(key.clone(), entry);
    }
    write_cfg(&data)
}

/// The key inside a monitor's entry with that monitor's identity (make,
/// model and serial from its output description), so the entry follows it
/// when its connector name changes. Readers that look up entries by
/// connector name need not know it.
pub const DISPLAY: &str = "display";

/// Issue #109: move every monitor's entry to the connector it is on now,
/// by the shared rules of `tessel_core::display_identity`, and stamp entries
/// of connected monitors with their identity. `screens` = (connector,
/// identity) of every connected monitor. True when `data` changed.
pub fn follow_monitors(data: &mut Map<String, Value>, screens: &[(String, Option<String>)]) -> bool {
    use tessel_core::display_identity::{plan, Change, Saved, Screen};
    let keys: Vec<String> = data.iter().filter(|(key, value)| !key.starts_with('_') && value.is_object()).map(|(key, _)| key.clone()).collect();
    let identities: Vec<Option<String>> = keys.iter().map(|key| data[key].get(DISPLAY).and_then(Value::as_str).map(str::to_owned)).collect();
    let saved: Vec<Saved> = keys.iter().zip(&identities).map(|(key, identity)| Saved { key, identity: identity.as_deref() }).collect();
    let screens: Vec<Screen> = screens.iter().map(|(connector, identity)| Screen { connector, identity: identity.as_deref() }).collect();
    let changes = plan(&saved, &screens);
    if changes.is_empty() {
        return false;
    }
    let mut moved: Map<String, Value> = Map::new();
    let mut replaced: Map<String, Value> = Map::new();
    for (index, change) in &changes {
        let Some(mut entry) = data.remove(&keys[*index]) else { continue };
        if let Change::Set { key, identity } = change {
            if let Some(identity) = identity {
                entry[DISPLAY] = Value::String(identity.clone());
            }
            moved.insert(key.clone(), entry);
        }
    }
    // Keep the file's order: entries in place where their key was, new keys at the end.
    for (key, value) in std::mem::take(data) {
        replaced.insert(key, value);
    }
    replaced.extend(moved);
    *data = replaced;
    true
}

/// [`follow_monitors`] on the file: written only when something moved.
pub fn follow_monitors_in_file(screens: &[(String, Option<String>)]) -> std::io::Result<bool> {
    let mut data = match std::fs::read(config_file()) {
        Ok(bytes) => match serde_json::from_slice::<Value>(&bytes) {
            Ok(Value::Object(map)) => map,
            // A file nobody can read is left for its user to see.
            _ => return Ok(false),
        },
        Err(_) => return Ok(false),
    };
    if !follow_monitors(&mut data, screens) {
        return Ok(false);
    }
    write_cfg(&data).map(|()| true)
}

/// (hide_icons, show_hidden) from `_view_prefs` (Python `bool()` of values).
pub fn load_view_prefs() -> (bool, bool) {
    let data = read_cfg();
    let prefs = data.get(VIEW_PREFS).cloned().unwrap_or(Value::Object(Map::new()));
    let flag = |key: &str| prefs.get(key).map(tessel_core::pyjson::truthy).unwrap_or(false);
    (flag("hide_icons"), flag("show_hidden"))
}

/// `_save_view_prefs`: merge into the file, keeping every other key.
pub fn save_view_prefs(hide_icons: bool, show_hidden: bool) -> std::io::Result<()> {
    let mut data = read_cfg();
    let prefs = data.entry(VIEW_PREFS.to_owned()).or_insert_with(|| Value::Object(Map::new()));
    if !prefs.is_object() {
        // Python would raise here (item assignment on a non-dict); keep the file.
        return Ok(());
    }
    let prefs = prefs.as_object_mut().unwrap();
    prefs.insert("hide_icons".into(), Value::Bool(hide_icons));
    prefs.insert("show_hidden".into(), Value::Bool(show_hidden));
    write_cfg(&data)
}

/// Show Trash from a `_view_prefs` value: on unless the key says otherwise
/// (new users and users from before the Trash icon both get it).
pub fn show_trash_from(prefs: Option<&Value>) -> bool {
    match prefs.and_then(|p| p.get("show_trash")) {
        Some(value) => tessel_core::pyjson::truthy(value),
        None => true,
    }
}

/// `_view_prefs.show_trash`: the Trash icon on the desktop (default on).
pub fn load_show_trash() -> bool {
    show_trash_from(read_cfg().get(VIEW_PREFS))
}

/// Save Show Trash, keeping every other key (Hide Icons and Show Hidden too).
pub fn set_show_trash(show: bool) -> std::io::Result<()> {
    let mut data = read_cfg();
    let prefs = data.entry(VIEW_PREFS.to_owned()).or_insert_with(|| Value::Object(Map::new()));
    let Some(prefs) = prefs.as_object_mut() else {
        // Not an object: leave the file as it is (like save_view_prefs).
        return Ok(());
    };
    if prefs.get("show_trash") == Some(&Value::Bool(show)) {
        return Ok(());
    }
    prefs.insert("show_trash".into(), Value::Bool(show));
    write_cfg(&data)
}

/// Save only the Hide Icons choice (Show Hidden stays as saved).
pub fn set_icons_shown(show: bool) -> std::io::Result<()> {
    let (hidden, show_hidden) = load_view_prefs();
    if hidden != show && read_cfg().contains_key(VIEW_PREFS) {
        return Ok(());
    }
    save_view_prefs(!show, show_hidden)
}

/// Icon Size from a `_view_prefs` value: Medium unless a known size is saved.
pub fn icon_size_from(prefs: Option<&Value>) -> IconSize {
    IconSize::from_value(prefs.and_then(|p| p.get("icon_size")))
}

/// `_view_prefs.icon_size`: the desktop's Icon Size (default Medium).
pub fn load_icon_size() -> IconSize {
    icon_size_from(read_cfg().get(VIEW_PREFS))
}

/// Put Icon Size into the file's data, keeping every other key. False when
/// there is nothing to write (already saved, or `_view_prefs` is not an object).
pub fn merge_icon_size(data: &mut Map<String, Value>, size: IconSize) -> bool {
    let prefs = data.entry(VIEW_PREFS.to_owned()).or_insert_with(|| Value::Object(Map::new()));
    let Some(prefs) = prefs.as_object_mut() else {
        // Not an object: leave the file as it is (like save_view_prefs).
        return false;
    };
    if prefs.get("icon_size").and_then(Value::as_str) == Some(size.key()) {
        return false;
    }
    prefs.insert("icon_size".into(), Value::String(size.key().into()));
    true
}

/// Save Icon Size, keeping every other key (and the file, when it already says so).
pub fn set_icon_size(size: IconSize) -> std::io::Result<()> {
    let mut data = read_cfg();
    if !merge_icon_size(&mut data, size) {
        return Ok(());
    }
    write_cfg(&data)
}

// ---------------------------------------------------------------- positions

/// Icon positions per monitor (`icon_store`). Replaces `desktop_view_order.json`,
/// which is read once to migrate and then left as it was (an older shell
/// still finds its own layout there).
pub fn icon_store_file() -> PathBuf {
    tessel_core::paths::component_config_dir("shell").join("desktop_icons.json")
}

/// The saved per-monitor layout; `None` when there is none yet (migrate the
/// old file). An unreadable file counts as empty, like the old one did.
pub fn load_store() -> Option<Store> {
    let bytes = std::fs::read(icon_store_file()).ok()?;
    Some(serde_json::from_slice::<Value>(&bytes).map(|v| Store::from_value(&v)).unwrap_or_default())
}

/// Write the layout unless the file already says the same (file monitors
/// must not wake for unchanged snapshots). True when written.
/// The points are on the cell the desktop uses now (Icon Size); the file says
/// so, and the next load moves them when the size changed meanwhile.
pub fn save_store(store: &Store) -> bool {
    let mut store = store.clone();
    store.set_grid(super::icon_layout::cell());
    let value = store.to_value();
    let path = icon_store_file();
    if let Some(current) = std::fs::read(&path).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()) {
        if current == value {
            return false;
        }
    }
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    // Write and rename: a reader never sees half a file.
    let temporary = path.with_extension("json.tmp");
    std::fs::write(&temporary, json_dumps(&value, &JsonStyle::DEFAULT)).and_then(|_| std::fs::rename(&temporary, &path)).is_ok()
}

/// The old global layout (`desktop_view_order.json`), read only to migrate:
/// `{}` on any error (or non-object content).
pub fn load_legacy_positions() -> Positions {
    match std::fs::read(order_config()).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()) {
        Some(Value::Object(map)) => map,
        _ => Positions::new(),
    }
}

#[cfg(test)]
mod tests {
    /// Issue #109: wallpapers follow their monitor to another connector name.
    #[test]
    fn wallpapers_follow_the_monitor_to_a_new_connector() {
        let mut data = match serde_json::json!({
            "DP-2": {"file_path": "/a.png", "mode": "Fill", "color": "rgb(0,0,0)"},
            "HDMI-A-2": {"file_path": "/b.png", "mode": "Fit", "color": "rgb(0,0,0)", "display": "DENON AVR"},
            "_view_prefs": {"show_trash": true},
        }) { serde_json::Value::Object(map) => map, _ => unreachable!() };
        // Seen on its old connector first: stamped.
        assert!(super::follow_monitors(&mut data, &[("DP-2".into(), Some("iiyama 1144".into()))]));
        assert_eq!(data["DP-2"]["display"], "iiyama 1144");
        let screens = [("DP-1".to_owned(), Some("iiyama 1144".to_owned())), ("HDMI-A-1".to_owned(), Some("DENON AVR".to_owned()))];
        assert!(super::follow_monitors(&mut data, &screens));
        assert_eq!(data["DP-1"]["file_path"], "/a.png");
        assert_eq!(data["HDMI-A-1"]["file_path"], "/b.png");
        assert!(!data.contains_key("DP-2") && !data.contains_key("HDMI-A-2"));
        assert_eq!(data["_view_prefs"]["show_trash"], true);
        assert!(!super::follow_monitors(&mut data, &screens), "nothing left to do");
        // No identity known: nothing changes.
        assert!(!super::follow_monitors(&mut data, &[("DP-1".into(), None)]));
    }

    #[test]
    fn desktop_folder_follows_user_dirs() {
        let home = std::path::Path::new("/home/u");
        let dir = |text: &str| super::xdg_desktop_dir(text, home);
        assert_eq!(dir("XDG_DESKTOP_DIR=\"$HOME/Desktop\"\n"), Some("/home/u/Desktop".into()));
        assert_eq!(dir("# comment\nXDG_DOWNLOAD_DIR=\"$HOME/DL\"\n  XDG_DESKTOP_DIR = \"$HOME/デスクトップ\"\n"), Some("/home/u/デスクトップ".into()));
        assert_eq!(dir("XDG_DESKTOP_DIR=\"/mnt/data/My Desk\"\n"), Some("/mnt/data/My Desk".into()));
        assert_eq!(dir("XDG_DESKTOP_DIR=\"$HOME/a\\\"b\"\n"), Some("/home/u/a\"b".into()));
        // The last assignment wins.
        assert_eq!(dir("XDG_DESKTOP_DIR=\"$HOME/A\"\nXDG_DESKTOP_DIR=\"$HOME/B\"\n"), Some("/home/u/B".into()));
        // Disabled (the home folder), relative, unquoted or missing: no XDG desktop folder.
        assert_eq!(dir("XDG_DESKTOP_DIR=\"$HOME/\"\n"), None);
        assert_eq!(dir("XDG_DESKTOP_DIR=\"$HOME\"\n"), None);
        assert_eq!(dir("XDG_DESKTOP_DIR=\"Desktop\"\n"), None);
        assert_eq!(dir("XDG_DESKTOP_DIR=$HOME/Desktop\n"), None);
        assert_eq!(dir("XDG_DESKTOP_DIRS=\"$HOME/x\"\nXDG_MUSIC_DIR=\"$HOME/Music\"\n"), None);
        assert_eq!(dir("XDG_DESKTOP_DIR=\"$HOMEdir/x\"\n"), None);
    }

    use super::*;
    use serde_json::json;

    #[test]
    fn show_trash_defaults_on_and_follows_the_saved_choice() {
        // New users (no file) and existing users (prefs from before the Trash icon).
        assert!(show_trash_from(None));
        assert!(show_trash_from(Some(&json!({"hide_icons": true, "show_hidden": false}))));
        assert!(!show_trash_from(Some(&json!({"show_trash": false}))));
        assert!(show_trash_from(Some(&json!({"show_trash": true}))));
        // Python truthiness, like the other view prefs.
        assert!(!show_trash_from(Some(&json!({"show_trash": 0}))));
        assert!(!show_trash_from(Some(&json!({"show_trash": null}))));
        assert!(show_trash_from(Some(&json!({"show_trash": "yes"}))));
        assert!(show_trash_from(Some(&json!("not an object"))));
    }

    #[test]
    fn icon_size_defaults_to_medium_and_follows_the_saved_choice() {
        assert_eq!(icon_size_from(None), IconSize::Medium);
        assert_eq!(icon_size_from(Some(&json!({"hide_icons": true, "show_hidden": false, "show_trash": true}))), IconSize::Medium, "a file from before the choice");
        assert_eq!(icon_size_from(Some(&json!({"icon_size": "large"}))), IconSize::Large);
        assert_eq!(icon_size_from(Some(&json!({"icon_size": "small"}))), IconSize::Small);
        assert_eq!(icon_size_from(Some(&json!({"icon_size": "medium"}))), IconSize::Medium);
        assert_eq!(icon_size_from(Some(&json!({"icon_size": "gigantic"}))), IconSize::Medium);
        assert_eq!(icon_size_from(Some(&json!({"icon_size": 3}))), IconSize::Medium);
        assert_eq!(icon_size_from(Some(&json!("not an object"))), IconSize::Medium);
    }

    #[test]
    fn saving_icon_size_keeps_every_other_key() {
        let mut data = json!({"HDMI-A-1": {"file_path": null, "mode": "Fill", "color": "black"}, "_view_prefs": {"hide_icons": true, "show_hidden": false, "show_trash": false, "future": 1}}).as_object().unwrap().clone();
        assert!(merge_icon_size(&mut data, IconSize::Large));
        assert_eq!(Value::Object(data.clone()), json!({"HDMI-A-1": {"file_path": null, "mode": "Fill", "color": "black"}, "_view_prefs": {"hide_icons": true, "show_hidden": false, "show_trash": false, "future": 1, "icon_size": "large"}}));
        assert_eq!(icon_size_from(data.get(VIEW_PREFS)), IconSize::Large);
        assert!(!merge_icon_size(&mut data, IconSize::Large), "already saved: no write");
        assert!(merge_icon_size(&mut data, IconSize::Medium));
        assert_eq!(data[VIEW_PREFS]["icon_size"], json!("medium"));
        assert_eq!(data[VIEW_PREFS]["hide_icons"], json!(true));
        // A new file gets just the choice; a broken one is left alone.
        let mut empty = Map::new();
        assert!(merge_icon_size(&mut empty, IconSize::Small));
        assert_eq!(Value::Object(empty), json!({"_view_prefs": {"icon_size": "small"}}));
        let mut odd = json!({"_view_prefs": [1]}).as_object().unwrap().clone();
        assert!(!merge_icon_size(&mut odd, IconSize::Small));
        assert_eq!(Value::Object(odd), json!({"_view_prefs": [1]}));
    }

    #[test]
    fn byte_formats_match_python_json_dump() {
        let data = json!({"HDMI-A-1": {"file_path": null, "mode": "Color Only", "color": "rgb(0,0,0)"}, "_view_prefs": {"hide_icons": false, "show_hidden": true}, "x": "é"});
        // python3 -c 'import json;print(json.dumps(d, indent=2), end="")'
        assert_eq!(json_dumps(&data, &INDENT2), "{\n  \"HDMI-A-1\": {\n    \"file_path\": null,\n    \"mode\": \"Color Only\",\n    \"color\": \"rgb(0,0,0)\"\n  },\n  \"_view_prefs\": {\n    \"hide_icons\": false,\n    \"show_hidden\": true\n  },\n  \"x\": \"\\u00e9\"\n}");
        let positions = json!({"computer.desktop": [12, 22], "user-home.desktop": [12, 150]});
        assert_eq!(json_dumps(&positions, &JsonStyle::DEFAULT), "{\"computer.desktop\": [12, 22], \"user-home.desktop\": [12, 150]}");
    }
}
