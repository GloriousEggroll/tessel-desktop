//! shortcuts_model.py: every keyboard shortcut the session knows — tessel-wc
//! defaults, rc.xml and tiling.
use std::cell::Cell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use gtk::gdk;
use gtk::gdk::prelude::DisplayExtManual;

use crate::compat::{casefold, Result};
use crate::labwc_settings::{self, Action, Done, KeyPlan, Keybind, KeyboardSection, Reconfigure};
use tessel_tiling::bindings::KeyMap;

pub const DEFAULTS_FILE: &str = "/usr/share/doc/tessel-wc/rc.xml.all";
pub const GROUPS: &[&str] = &["Windows", "Workspaces", "Tiling", "Launchers", "Media", "System", "Custom"];
pub const MODIFIERS: &[(&str, &str)] = &[("W", "Super"), ("A", "Alt"), ("C", "Ctrl"), ("S", "Shift"), ("H", "Hyper"), ("M", "Meta")];
pub const MODIFIER_ORDER: &str = "WCAS HM";
/// tessel-wc 0.20 built-in defaults (rc.xml.all), used when the documentation is not installed.
pub const FALLBACK_DEFAULTS: &[(&str, &str, &str)] = &[
    ("A-Tab", "NextWindow", ""), ("A-S-Tab", "PreviousWindow", ""),
    ("W-Return", "Execute", "tessel-wc-terminal"), ("A-F4", "Close", ""),
    ("W-a", "ToggleMaximize", ""), ("W-d", "ToggleShowDesktop", ""),
    ("W-Left", "SnapToEdge", "left"), ("W-Right", "SnapToEdge", "right"),
    ("W-Up", "SnapToEdge", "up"), ("W-Down", "SnapToEdge", "down"),
    ("W-C-S-Left", "MoveToOutput", "left"), ("W-C-S-Right", "MoveToOutput", "right"),
    ("W-C-S-Up", "MoveToOutput", "up"), ("W-C-S-Down", "MoveToOutput", "down"),
    ("XF86AudioLowerVolume", "Execute", "pactl set-sink-volume @DEFAULT_SINK@ -5%"),
    ("XF86AudioRaiseVolume", "Execute", "pactl set-sink-volume @DEFAULT_SINK@ +5%"),
    ("XF86AudioMute", "Execute", "pactl set-sink-mute @DEFAULT_SINK@ toggle"),
    ("XF86MonBrightnessUp", "Execute", "brightnessctl set +10%"),
    ("XF86MonBrightnessDown", "Execute", "brightnessctl set 10%-"),
];
pub const WINDOW_ACTIONS: &[(&str, &str)] = &[
    ("NextWindow", "Switch to the next window"), ("PreviousWindow", "Switch to the previous window"),
    ("Close", "Close window"), ("Kill", "Force a window to close"), ("ToggleMaximize", "Maximize or restore window"),
    ("Maximize", "Maximize window"), ("UnMaximize", "Restore window size"), ("Iconify", "Minimize window"),
    ("ToggleFullscreen", "Toggle fullscreen"), ("ToggleShowDesktop", "Show the desktop"),
    ("ToggleAlwaysOnTop", "Keep window on top"), ("Move", "Move window"), ("Resize", "Resize window"),
    ("Focus", "Focus window"), ("Raise", "Raise window"), ("ToggleDecorations", "Toggle window title bar"),
    ("SnapToRegion", "Snap window to a region"), ("MoveToEdge", "Move window to a screen edge"),
    ("GrowToEdge", "Grow window to a screen edge"), ("ShrinkToEdge", "Shrink window from a screen edge"),
    ("ToggleSnapToEdge", "Snap window to a screen edge"),
];
pub const SNAP: &[(&str, &str)] = &[("left", "Snap window to the left"), ("right", "Snap window to the right"),
                                     ("up", "Snap window to the top"), ("down", "Snap window to the bottom")];
/// "Move window to another monitor" (tessel-wc's MoveToOutput) by `direction`.
/// "next" and "previous" go through the monitors in the order of their
/// connector names (DP-1, DP-2, HDMI-A-1, …), wrapping around, wherever they
/// are placed (issue #115).
pub const MONITOR_DIRECTIONS: &[(&str, &str)] = &[
    ("left", "Move window to the monitor on the left"), ("right", "Move window to the monitor on the right"),
    ("up", "Move window to the monitor above"), ("down", "Move window to the monitor below"),
    ("next", "Move window to the next monitor"), ("previous", "Move window to the previous monitor"),
];
/// The MoveToOutput action the add dialog writes: to the next monitor in
/// `direction` (wrapping around, as the shipped keys do; "next" and
/// "previous" always wrap), or to the monitor named `output` (a connector
/// such as DP-1) when one is given.
pub fn move_to_output(direction: &str, output: &str) -> Action {
    if !output.is_empty() {
        Action::new("MoveToOutput", &[("output", output)])
    } else if direction == "next" || direction == "previous" {
        Action::new("MoveToOutput", &[("direction", direction)])
    } else {
        Action::new("MoveToOutput", &[("direction", direction), ("wrap", "yes")])
    }
}
pub const SYSTEM_ACTIONS: &[(&str, &str)] = &[
    ("Exit", "Sign out"), ("Reconfigure", "Reload the desktop configuration"), ("None", "Disabled"),
    ("Debug", "Print debugging information"), ("ToggleKeybinds", "Pause or resume shortcuts"),
    ("EnableTabletMouseEmulation", "Tablet mouse emulation"),
];
/// Suite helpers that rc.xml runs, matched on the command text.
pub const SUITE_ACTIONS: &[(&str, &str, &str)] = &[
    ("session-menu", "System", "Open the session menu"), ("terminal", "Launchers", "Open a terminal"),
    ("files", "Launchers", "Open the file manager"), ("settings", "Launchers", "Open Settings"),
    ("shortcuts", "System", "Show keyboard shortcuts"), ("power-button", "System", "Power button"),
    ("snap-editor", "Windows", "Open the snap layout editor"),
    ("lock", "System", "Lock screen"),
    ("play-pause", "Media", "Play or pause media"), ("pause", "Media", "Pause media"),
    ("next", "Media", "Next track"), ("previous", "Media", "Previous track"), ("stop", "Media", "Stop media"),
    ("volume-up", "Media", "Raise volume"), ("volume-down", "Media", "Lower volume"),
    ("fine-volume-up", "Media", "Raise volume by 1%"), ("fine-volume-down", "Media", "Lower volume by 1%"),
    ("toggle-mute", "Media", "Mute or unmute audio"),
    ("brightness-up", "Media", "Increase brightness"), ("brightness-down", "Media", "Decrease brightness"),
];
pub const COMMANDS: &[(&str, &str, &str)] = &[
    ("switch-window --reverse", "Windows", "Switch to the previous window"),
    ("switch-window", "Windows", "Switch windows"),
    ("show-activities", "Windows", "Show all open windows (Activities)"),
    ("--volume-up", "Media", "Raise volume"), ("--volume-down", "Media", "Lower volume"),
    ("--fine-volume-up", "Media", "Raise volume by 1%"), ("--fine-volume-down", "Media", "Lower volume by 1%"),
    ("--toggle-mute", "Media", "Mute or unmute audio"),
    ("set-sink-volume @DEFAULT_SINK@ +", "Media", "Raise volume"),
    ("set-sink-volume @DEFAULT_SINK@ -", "Media", "Lower volume"),
    ("set-sink-mute", "Media", "Mute or unmute audio"),
    ("--brightness-up", "Media", "Increase brightness"), ("--brightness-down", "Media", "Decrease brightness"),
    ("brightnessctl set +", "Media", "Increase brightness"), ("brightnessctl set ", "Media", "Decrease brightness"),
    ("playerctl play-pause", "Media", "Play or pause media"), ("playerctl next", "Media", "Next track"),
    ("playerctl previous", "Media", "Previous track"),
    ("--menu-hotkey", "Launchers", "Open the application menu"),
    ("tessel-shell-lock", "System", "Lock screen"),
    ("--toggle-recording", "System", "Start or stop screen recording"),
    ("--capture screen", "System", "Take a screenshot"), ("--capture area", "System", "Capture an area"),
    ("--capture window", "System", "Capture a window"), ("--capture workspace", "System", "Capture the workspace"),
    ("--shortcuts", "System", "Show keyboard shortcuts"),
    ("tessel-wc-terminal", "Launchers", "Open a terminal"),
    ("--settings", "Tiling", "Tiling settings"),
];
pub const WORKSPACE_TILING: &[&str] = &["workspace", "send", "send-silent", "workspace-monitor"];

/// `(key, label, description, command)` of tessel-tiling's BINDINGS.
pub type TilingBinding = (String, String, String, String);

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Shortcut {
    pub key: String,
    /// English; translate when shown.
    pub description: String,
    /// Format values for description, e.g. `[("value1", "3")]`.
    pub values: Vec<(String, String)>,
    pub group: String,
    /// "default", "user", "tiling" or "custom" (added on this page).
    pub source: String,
    /// The name a custom shortcut was given (shown as it is, untranslated).
    pub name: String,
    pub active: bool,
    /// Byte offset of a user keybind in rc.xml (-1 otherwise).
    pub start: i64,
    /// Description of a default this user binding replaces.
    pub overrides: String,
    /// The key Tessel ships for this binding ("" for none): tessel-configure-session's
    /// block, tessel-tiling's block, or the tessel-wc default itself.
    pub default_key: String,
    /// A tessel-wc default moved to another key on this page (issue #53).
    pub moved: bool,
    /// Off while tiling is on: a tiling shortcut uses its key then.
    pub shadowed: bool,
    /// The tessel-wc action it runs (its first), e.g. "MoveToOutput".
    pub action: String,
}

impl Shortcut {
    /// Every shortcut can get another key (issue #53): tessel-wc defaults move
    /// to the changed-defaults block, tiling keys are saved in the tiling
    /// preferences, and keybinds in rc.xml change in place.
    pub fn editable(&self) -> bool {
        match self.source.as_str() {
            "default" => !self.key.is_empty(),
            "tiling" => !self.default_key.is_empty(),
            _ => (self.source == "user" || self.custom()) && self.start >= 0,
        }
    }

    /// Added on this page: it can also be removed.
    pub fn custom(&self) -> bool { self.source == "custom" }

    /// A suite binding whose key is no longer the shipped one.
    pub fn changed(&self) -> bool {
        self.editable() && !self.default_key.is_empty() && normalize(&self.key) != normalize(&self.default_key)
    }

    /// `description.format(**values)` (English).
    pub fn formatted(&self) -> String {
        if !self.name.is_empty() {
            return self.name.clone();
        }
        let values: Vec<(&str, tessel_core::pyfmt::Arg)> = self.values.iter()
            .map(|(k, v)| (k.as_str(), tessel_core::pyfmt::Arg::from(v.as_str()))).collect();
        tessel_core::pyfmt::format(&self.description, &values).unwrap_or_else(|_| self.description.clone())
    }

    /// `tr(description, **values)`.
    pub fn translated(&self) -> String {
        if !self.name.is_empty() {
            return self.name.clone();
        }
        let values: Vec<(&str, tessel_core::pyfmt::Arg)> = self.values.iter()
            .map(|(k, v)| (k.as_str(), tessel_core::pyfmt::Arg::from(v.as_str()))).collect();
        tessel_core::i18n::translate_with(&self.description, &values)
    }
}

fn modifier(part: &str) -> Option<&'static str> {
    let upper = part.to_uppercase();
    MODIFIERS.iter().find(|(k, _)| *k == upper).map(|(_, v)| *v)
}

/// Canonical comparable form: modifiers in a fixed order, keysym casefolded.
pub fn normalize(key: &str) -> String {
    let mut parts: Vec<String> = crate::compat::strip(key).split('-').map(str::to_owned).collect();
    if parts.len() > 1 && parts.last().map(String::is_empty).unwrap_or(false) {
        parts.truncate(parts.len().saturating_sub(2));
        parts.push("-".into()); // a literal minus key
    }
    let (symbol, modifiers) = match parts.split_last() { Some((s, m)) => (s.clone(), m.to_vec()), None => (String::new(), vec![]) };
    let mut found: Vec<char> = modifiers.iter().map(|p| p.to_uppercase())
        .filter(|p| MODIFIERS.iter().any(|(k, _)| k == p))
        .filter_map(|p| p.chars().next()).collect();
    found.sort_by_key(|c| MODIFIER_ORDER.find(*c).unwrap_or(99));
    found.dedup();
    let mut out: Vec<String> = found.into_iter().map(String::from).collect();
    out.push(casefold(&symbol));
    out.join("-")
}

const PRETTY: &[(&str, &str)] = &[
    ("Super_L", "Left Super"), ("Super_R", "Right Super"), ("Control_L", "Left Ctrl"), ("Control_R", "Right Ctrl"),
    ("Alt_L", "Left Alt"), ("Alt_R", "Right Alt"), ("Shift_L", "Left Shift"), ("Shift_R", "Right Shift"), ("Return", "Enter"), ("grave", "`"), ("minus", "−"),
    ("equal", "="), ("slash", "/"), ("Print", "Print Screen"), ("space", "Space"), ("Space", "Space"),
    ("XF86AudioRaiseVolume", "Volume Up"), ("XF86AudioLowerVolume", "Volume Down"),
    ("XF86AudioMute", "Mute"), ("XF86MonBrightnessUp", "Brightness Up"),
    ("XF86MonBrightnessDown", "Brightness Down"), ("XF86AudioPlay", "Play"), ("XF86AudioNext", "Next Track"),
    ("XF86AudioPrev", "Previous Track"), ("XF86AudioPause", "Pause"), ("XF86AudioStop", "Stop"),
    ("XF86PowerOff", "Power"), ("ISO_Level3_Shift", "AltGr"), ("Caps_Lock", "Caps Lock"),
];
/// What is printed on the keypad keys whose names do not say it.
const KEYPAD_SIGNS: &[(&str, &str)] = &[("Add", "+"), ("Subtract", "−"), ("Multiply", "×"), ("Divide", "÷"), ("Decimal", "."), ("Separator", ",")];

/// `display_key(key)` (identity translation, the Python default).
pub fn display_key(key: &str) -> String { display_key_with(key, &|v| v.to_owned()) }

/// `display_key(key, translate)`.
pub fn display_key_with(key: &str, translate: &dyn Fn(&str) -> String) -> String {
    let parts: Vec<&str> = key.split('-').collect();
    let mut names: Vec<String> = parts[..parts.len() - 1].iter().map(|p| translate(modifier(p).unwrap_or(p))).collect();
    let symbol = parts.last().copied().unwrap_or(key);
    if let Some(name) = symbol.strip_prefix("KP_") {
        let sign = KEYPAD_SIGNS.iter().find(|(k, _)| *k == name).map_or(name, |(_, sign)| sign);
        names.push(format!("{} {sign}", translate("Numpad")));
        return names.join(" + ");
    }
    let pretty = PRETTY.iter().find(|(k, _)| *k == symbol).map(|(_, v)| *v);
    let translated = pretty.is_some_and(|p| p.chars().count() > 1);
    let mut symbol = pretty.unwrap_or(symbol).to_owned();
    if symbol.chars().count() == 1 {
        symbol = symbol.to_uppercase();
    }
    names.push(if translated { translate(&symbol) } else { symbol });
    names.join(" + ")
}

/// tessel-tiling's BINDINGS as `(key, label, description, command)`.
pub fn tiling_bindings() -> Vec<TilingBinding> {
    tessel_tiling::bindings::BINDINGS.iter()
        .map(|b| (b.key.clone(), b.label.clone(), b.description.clone(), b.command.clone())).collect()
}

/// Every row tessel-tiling writes into its block, in block order, by shipped
/// key: `tiling`'s Tiling commands, then its Execute rows (shortcut list, lock).
pub fn tiling_table(tiling: &[TilingBinding]) -> Keybinds {
    let launcher = tessel_core::paths::program("tessel-tiling");
    let mut rows: Keybinds = tiling.iter().map(|(key, _, _, command)| (key.clone(), vec![Action::new("Tiling", &[("command", command)])])).collect();
    for (key, name, attribute, value) in tessel_tiling::bindings::keyboard_rows(&launcher) {
        if name != "Tiling" {
            rows.push((key, vec![Action::new(name, &[(attribute, &value)])]));
        }
    }
    rows
}

fn group_for(command: &str) -> &'static str {
    if WORKSPACE_TILING.contains(&command.split(' ').next().unwrap_or("")) { "Workspaces" } else { "Tiling" }
}

fn file_name(path: &str) -> String { Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default() }

/// `(group, English description, values)` for a tessel-wc action.
pub fn describe(action: &str, attributes: &[(String, String)], tiling: &[TilingBinding]) -> (String, String, Vec<(String, String)>) {
    let mut get: HashMap<String, String> = HashMap::new();
    for (name, value) in attributes {
        get.insert(casefold(name), value.clone());
    }
    let get = |k: &str| get.get(k).cloned().unwrap_or_default();
    let plain = |g: &str, d: &str| (g.to_owned(), d.to_owned(), Vec::new());
    let lookup = |table: &[(&str, &str)], k: &str| table.iter().find(|(key, _)| *key == k).map(|(_, v)| v.to_string());
    match action {
        "Tiling" => {
            let command = get("command");
            for (_key, _label, description, tiling_command) in tiling {
                if *tiling_command == command {
                    return (group_for(&command).into(), description.clone(), Vec::new());
                }
            }
            ("Tiling".into(), "Tiling: {value1}".into(), vec![("value1".into(), command)])
        }
        "Execute" => {
            let command = get("command");
            let words = crate::compat::split_whitespace(&command);
            if words.len() >= 2 && file_name(words[0]) == "tessel-action" {
                for (name, group, description) in SUITE_ACTIONS {
                    if words[1] == *name {
                        return plain(group, description);
                    }
                }
            }
            for (needle, group, description) in COMMANDS {
                if command.contains(needle) {
                    return plain(group, description);
                }
            }
            let first = file_name(command.split(' ').next().unwrap_or(""));
            ("Launchers".into(), "Run {value1}".into(), vec![("value1".into(), if first.is_empty() { command } else { first })])
        }
        "SnapToEdge" => plain("Windows", &lookup(SNAP, &get("direction")).unwrap_or_else(|| "Snap window to a screen edge".into())),
        "MoveToOutput" => {
            let output = get("output");
            if !output.is_empty() {
                return ("Windows".into(), "Move window to monitor {value1}".into(), vec![("value1".into(), output)]);
            }
            plain("Windows", &lookup(MONITOR_DIRECTIONS, &casefold(&get("direction"))).unwrap_or_else(|| "Move window to another monitor".into()))
        }
        "ShowMenu" => {
            let menu = get("menu");
            if menu == "client-menu" {
                return plain("Windows", "Show the window menu");
            }
            ("Launchers".into(), "Show the {value1} menu".into(), vec![("value1".into(), menu)])
        }
        "GoToDesktop" | "SendToDesktop" => {
            let target = get("to");
            let relative = match target.to_lowercase().as_str() { "left" => Some("previous"), "right" => Some("next"), _ => None };
            if let Some(relative) = relative {
                let text = match (action, relative) {
                    ("GoToDesktop", "previous") => "Switch to the previous workspace",
                    ("GoToDesktop", _) => "Switch to the next workspace",
                    (_, "previous") => "Move window to the previous workspace",
                    _ => "Move window to the next workspace",
                };
                return plain("Workspaces", text);
            }
            let text = if action == "GoToDesktop" { "Switch to workspace {value1}" } else { "Move window to workspace {value1}" };
            ("Workspaces".into(), text.into(), vec![("value1".into(), target)])
        }
        _ => {
            if let Some(text) = lookup(WINDOW_ACTIONS, action) {
                return plain("Windows", &text);
            }
            if let Some(text) = lookup(SYSTEM_ACTIONS, action) {
                return plain("System", &text);
            }
            plain("System", if action.is_empty() { "Disabled" } else { action })
        }
    }
}

pub type Keybinds = Vec<(String, Vec<Action>)>;

pub fn default_keybinds_from(path: &Path) -> Keybinds {
    if let Ok(data) = std::fs::read(path) {
        if let Ok(section) = labwc_settings::read_keyboard(&data) {
            let binds: Keybinds = section.keybinds.into_iter().map(|b| (b.key, b.actions)).collect();
            if !binds.is_empty() {
                return binds;
            }
        }
    }
    FALLBACK_DEFAULTS.iter().map(|(key, action, value)| {
        let name = match *action {
            "Execute" => Some("command"), "SnapToEdge" | "MoveToOutput" => Some("direction"), "ShowMenu" => Some("menu"), _ => None,
        };
        let mut attributes = name.map(|n| vec![(n.to_owned(), value.to_string())]).unwrap_or_default();
        // As rc.xml.all has them, for a default moved to another key.
        if *action == "SnapToEdge" {
            attributes.push(("combine".into(), "yes".into()));
        }
        if *action == "MoveToOutput" {
            attributes.push(("wrap".into(), "yes".into()));
        }
        (key.to_string(), vec![Action { name: action.to_string(), attributes }])
    }).collect()
}

pub fn default_keybinds() -> Keybinds { default_keybinds_from(Path::new(DEFAULTS_FILE)) }

/// tessel-configure-session's keybinding block (`tessel_core::session_keys`).
pub fn suite_keybinds() -> &'static Keybinds {
    static TABLE: LazyLock<Keybinds> = LazyLock::new(|| {
        tessel_core::session_keys::keybindings().into_iter()
            .map(|(key, name, attribute, value)| (key, vec![Action::new(name, &[(attribute, &value)])])).collect()
    });
    &TABLE
}

/// Actions compared by name and attributes, ignoring case of names and attribute order.
fn action_key(actions: &[Action]) -> Vec<(String, Vec<(String, String)>)> {
    actions.iter().map(|action| {
        let mut attributes: Vec<(String, String)> = action.attributes.iter().map(|(n, v)| (casefold(n), v.clone())).collect();
        attributes.sort();
        (casefold(&action.name), attributes)
    }).collect()
}

/// Shipped key of each keybind in the suite block, by start offset. As
/// tessel-configure-session keeps rebound keys, the nth block keybind with an
/// action pairs with the nth table row with that action.
pub fn suite_defaults(section: &KeyboardSection, table: &Keybinds) -> HashMap<usize, String> {
    pair_defaults(section, table, |b| b.suite && !b.tiling)
}

/// [`suite_defaults`] for the tiling block, which tessel-tiling writes in table order.
pub fn tiling_defaults(section: &KeyboardSection, table: &Keybinds) -> HashMap<usize, String> { pair_defaults(section, table, |b| b.tiling) }

fn pair_defaults(section: &KeyboardSection, table: &Keybinds, pick: impl Fn(&Keybind) -> bool) -> HashMap<usize, String> {
    let mut rows: HashMap<_, VecDeque<&str>> = HashMap::new();
    for (key, actions) in table {
        rows.entry(action_key(actions)).or_default().push_back(key);
    }
    let mut result = HashMap::new();
    for bind in section.keybinds.iter().filter(|b| pick(b)) {
        if let Some(key) = rows.get_mut(&action_key(&bind.actions)).and_then(VecDeque::pop_front) {
            result.insert(bind.start, key.to_owned());
        }
    }
    result
}

/// `(start, key, default)` of every changed suite keybind, and how many are
/// kept because a keybind of the user's own outside the block uses the default.
pub fn reset_plan(section: &KeyboardSection, table: &Keybinds) -> (Vec<(usize, String, String)>, usize) {
    let defaults = suite_defaults(section, table);
    let own: HashSet<String> = section.keybinds.iter()
        .filter(|b| !b.suite && !b.tiling && b.actions.first().is_some_and(|a| a.name != "None"))
        .map(|b| normalize(&b.key)).collect();
    let (mut changes, mut kept) = (Vec::new(), 0);
    for bind in &section.keybinds {
        let Some(default) = defaults.get(&bind.start) else { continue };
        if normalize(&bind.key) == normalize(default) {
            continue;
        }
        if own.contains(&normalize(default)) {
            kept += 1;
        } else {
            changes.push((bind.start, bind.key.clone(), default.clone()));
        }
    }
    (changes, kept)
}

fn natural(text: &str) -> Vec<(u8, u128, String)> {
    // re.split(r'(\d+)'): digits compare as ints (Python would compare int with
    // str only if the shapes differ, which the split keeps aligned).
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut digits = false;
    let flush = |current: &mut String, digits: bool, parts: &mut Vec<(u8, u128, String)>| {
        if digits {
            parts.push((1, current.parse().unwrap_or(u128::MAX), String::new()));
        } else {
            parts.push((0, 0, casefold(current)));
        }
        current.clear();
    };
    for c in text.chars() {
        let is_digit = c.is_ascii_digit();
        if is_digit != digits && (!current.is_empty() || is_digit) {
            flush(&mut current, digits, &mut parts);
        }
        digits = is_digit;
        current.push(c);
    }
    flush(&mut current, digits, &mut parts);
    // Python's split alternates text/number/text…; compare position-wise.
    parts.into_iter().map(|(kind, number, text)| if kind == 1 { (0, number, String::new()) } else { (0, 0, text) }).collect()
}

/// Effective shortcuts, ordered by group then description.
pub fn collect(rc_data: &[u8], tiling: &[TilingBinding], defaults: Option<&Keybinds>) -> Result<Vec<Shortcut>> {
    collect_with(rc_data, tiling, defaults, &KeyMap::new())
}

/// [`collect`] with the keys chosen for tiling shortcuts, which the list shows
/// while tiling is off.
pub fn collect_with(rc_data: &[u8], tiling: &[TilingBinding], defaults: Option<&Keybinds>, tiling_keys: &KeyMap) -> Result<Vec<Shortcut>> {
    let section = labwc_settings::read_keyboard(rc_data)?;
    let loaded;
    let default_binds = match defaults {
        Some(d) => d,
        None => {
            loaded = default_keybinds();
            &loaded
        }
    };
    let load_defaults = section.has_default || section.keybinds.is_empty();
    let suite = suite_defaults(&section, suite_keybinds());
    let table = tiling_table(tiling);
    let tiling_shipped = tiling_defaults(&section, &table);
    let mut result: Vec<(String, Shortcut)> = Vec::new();
    let mut shadowed: Vec<Shortcut> = Vec::new();
    let make = |key: &str, first: &Action, source: &str, start: i64, overrides: String, default_key: String, name: &str| {
        let (mut group, description, values) = describe(&first.name, &first.attributes, tiling);
        // Commands added on the page are "Custom"; tessel-wc actions added there keep their group (Windows).
        if source == "custom" && first.name == "Execute" {
            group = "Custom".into();
        }
        Shortcut { key: key.into(), description, values, group, source: source.into(), name: name.into(), active: first.name != "None",
                   start, overrides, default_key, action: first.name.clone(), ..Default::default() }
    };
    if load_defaults {
        for (key, actions) in default_binds {
            let normal = normalize(key);
            match actions.first() {
                None => result.retain(|(k, _)| *k != normal),
                Some(first) => {
                    let item = make(key, first, "default", -1, String::new(), key.clone(), "");
                    if let Some(slot) = result.iter_mut().find(|(k, _)| *k == normal) { slot.1 = item } else { result.push((normal, item)) }
                }
            }
        }
    }
    for bind in &section.keybinds {
        let normal = normalize(&bind.key);
        let Some(first) = bind.actions.first() else {
            result.retain(|(k, _)| *k != normal); // an empty keybind removes an earlier one
            continue;
        };
        let overrides = result.iter().find(|(k, _)| *k == normal).filter(|(_, p)| p.source == "default")
            .map(|(_, p)| p.description.clone()).unwrap_or_default();
        let default_key = if bind.tiling {
            tiling_shipped.get(&bind.start).cloned().unwrap_or_default()
        } else if bind.changed_default {
            bind.default_of.clone()
        } else {
            suite.get(&bind.start).cloned().unwrap_or_default()
        };
        let source = if bind.tiling { "tiling" } else if bind.custom { "custom" } else { "user" };
        let name = if bind.custom { bind.name.as_str() } else { "" };
        let mut item = make(&bind.key, first, source, bind.start as i64, overrides, default_key, crate::compat::strip(name));
        item.moved = bind.changed_default && !item.default_key.is_empty();
        if let Some(slot) = result.iter_mut().find(|(k, _)| *k == normal) {
            // A tiling row turns a shortcut of the user's (or the suite's) off while tiling is on: list it still, so it can be changed.
            if bind.tiling && slot.1.source != "default" && slot.1.source != "tiling" && slot.1.active {
                let mut earlier = std::mem::take(&mut slot.1);
                earlier.active = false;
                earlier.shadowed = true;
                shadowed.push(earlier);
            }
            slot.1 = item;
        } else {
            result.push((normal, item));
        }
    }
    let mut items: Vec<Shortcut> = result.into_iter().map(|(_, s)| s).chain(shadowed).collect();
    if !section.keybinds.iter().any(|b| b.tiling) {
        // Tiling is off: list its shortcuts, with the keys chosen for them, as available when it is turned on.
        for (shipped, actions) in &table {
            let key = tiling_keys.get(shipped).cloned().unwrap_or_else(|| shipped.clone());
            let mut item = make(&key, &actions[0], "tiling", -1, String::new(), shipped.clone(), "");
            item.active = false;
            items.push(item);
        }
    }
    let order = |group: &str| GROUPS.iter().position(|g| *g == group).unwrap_or(99);
    items.sort_by(|a, b| (order(&a.group), natural(&a.formatted()), natural(&a.key))
        .cmp(&(order(&b.group), natural(&b.formatted()), natural(&b.key))));
    Ok(items)
}

/// Shortcuts already using `key`, other than `ignore`.
pub fn conflicts<'a>(shortcuts: &'a [Shortcut], key: &str, ignore: Option<&Shortcut>) -> Vec<&'a Shortcut> {
    let wanted = normalize(key);
    shortcuts.iter().filter(|item| {
        normalize(&item.key) == wanted
            && !ignore.is_some_and(|i| std::ptr::eq(*item, i) || (item.start == i.start && item.source == i.source))
    }).collect()
}

/// The active shortcut of the user's own (or another suite binding) that holds
/// `shortcut`'s default key. tessel-wc and tiling shortcuts there are the shipped state.
pub fn reset_blocker<'a>(shortcuts: &'a [Shortcut], shortcut: &Shortcut) -> Option<&'a Shortcut> {
    if shortcut.default_key.is_empty() {
        return None;
    }
    conflicts(shortcuts, &shortcut.default_key, Some(shortcut)).into_iter().find(|i| {
        // A suite row on its own shipped key shares it with tiling as shipped (Super+Ctrl+Left).
        let shipped_overlap = shortcut.source == "tiling" && !i.moved && !i.default_key.is_empty() && normalize(&i.key) == normalize(&i.default_key);
        (i.active || i.shadowed) && (i.source == "user" || i.custom()) && !shipped_overlap
    })
}

/// tessel-wc key string for a GTK key press, or "" for a lone modifier.
pub fn key_from_event(keyval: gdk::Key, state: gdk::ModifierType, display: Option<&gdk::Display>, keycode: Option<u32>) -> String {
    let mut name = keyval.name().map(|n| n.to_string()).unwrap_or_default();
    if ["Shift_", "Control_", "Alt_", "Meta_", "Super_", "Hyper_", "ISO_Level3", "Caps_Lock"].iter().any(|p| name.starts_with(p)) {
        return String::new();
    }
    if let (Some(display), Some(keycode)) = (display, keycode) {
        if let Some((base, ..)) = display.translate_key(keycode, gdk::ModifierType::empty(), 0) {
            if let Some(base_name) = base.name() {
                name = base_name.to_string();
            }
        }
    }
    key_string(&name, state)
}

/// The modifier prefix + (lowercased single-letter) key name.
pub fn key_string(name: &str, state: gdk::ModifierType) -> String {
    let name = if name.chars().count() == 1 { name.to_lowercase() } else { name.to_owned() };
    let mut prefix = String::new();
    for (mask, letter) in [(gdk::ModifierType::SUPER_MASK, "W"), (gdk::ModifierType::CONTROL_MASK, "C"),
                           (gdk::ModifierType::ALT_MASK, "A"), (gdk::ModifierType::SHIFT_MASK, "S")] {
        if state.contains(mask) {
            prefix.push_str(letter);
            prefix.push('-');
        }
    }
    prefix + &name
}

/// What [`Shortcuts::reset_all`] did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ResetSummary {
    pub reset: usize,
    /// Left as they are: a shortcut of the user's own uses the default key.
    pub kept: usize,
}

/// `done(okay, summary)` of [`Shortcuts::reset_all`].
pub type ResetDone = Box<dyn FnOnce(bool, ResetSummary)>;

/// `ShortcutStore(path, reload)` and what the page needs of it.
pub trait Shortcuts {
    fn load(&self) -> Result<Vec<Shortcut>>;
    fn rebind(&self, shortcut: &Shortcut, new_key: &str, done: Option<Done>) -> Result<()>;
    /// Put the shipped key back. Returns the shortcut that holds it instead
    /// (nothing is written then).
    fn reset(&self, shortcut: &Shortcut, done: Option<Done>) -> Result<Option<Shortcut>>;
    /// Put every changed suite key back in one write and one reload.
    fn reset_all(&self, done: Option<ResetDone>) -> Result<()>;
    /// Add a shortcut of the user's own that runs `command`.
    fn add(&self, name: &str, command: &str, key: &str, done: Option<Done>) -> Result<()>;
    /// Add a shortcut of the user's own that runs tessel-wc `actions` (Move window to another monitor).
    fn add_actions(&self, actions: &[Action], key: &str, done: Option<Done>) -> Result<()>;
    /// Remove a shortcut added with [`Shortcuts::add`].
    fn remove(&self, shortcut: &Shortcut, done: Option<Done>) -> Result<()>;
}

pub struct ShortcutStore {
    pub path: PathBuf,
    pub reload: Reconfigure,
    /// `_tiling_bindings()` (patched in tests).
    pub tiling: Option<Vec<TilingBinding>>,
    pub defaults: Option<Keybinds>,
    /// tessel-tiling's `(state, config)` directories (tests use scratch ones).
    pub tiling_dirs: Option<(PathBuf, PathBuf)>,
}

impl ShortcutStore {
    pub fn new(path: Option<&Path>, reload: Option<Reconfigure>) -> ShortcutStore {
        ShortcutStore { path: path.map(Path::to_path_buf).unwrap_or_else(labwc_settings::rc_path),
                        reload: reload.unwrap_or_else(labwc_settings::default_reconfigure), tiling: None, defaults: None, tiling_dirs: None }
    }

    fn tiling_config(&self) -> tessel_tiling::config::TilingConfig {
        let (state, config) = self.tiling_dirs.clone().map_or((None, None), |(s, c)| (Some(s), Some(c)));
        tessel_tiling::config::TilingConfig::new(None, state, config, None, None, None)
    }

    /// The keys chosen for tiling shortcuts (unreadable preferences: none).
    pub fn tiling_keys(&self) -> KeyMap { self.tiling_config().keys().unwrap_or_default() }

    fn default_binds(&self) -> std::borrow::Cow<'_, Keybinds> {
        match &self.defaults {
            Some(defaults) => std::borrow::Cow::Borrowed(defaults),
            None => std::borrow::Cow::Owned(default_keybinds()),
        }
    }

    fn finish(&self, changed: bool, done: Option<Done>) {
        if changed {
            (self.reload)(done);
        } else if let Some(done) = done {
            done(true, String::new());
        }
    }

    /// A tiling shortcut: the key is saved in the tiling preferences (tessel-tiling
    /// writes it whenever tiling turns on), and changed in rc.xml's tiling block now.
    fn rebind_tiling(&self, shortcut: &Shortcut, new_key: &str, done: Option<Done>) -> Result<()> {
        let config = self.tiling_config();
        let tiling_error = |e: tessel_tiling::config::Error| crate::compat::Error::Os(e.to_string());
        let previous = config.keys().map_err(tiling_error)?;
        let mut keys = previous.clone();
        if normalize(new_key) == normalize(&shortcut.default_key) {
            keys.remove(&shortcut.default_key);
        } else {
            keys.insert(shortcut.default_key.clone(), new_key.to_owned());
        }
        config.set_keys(&keys).map_err(tiling_error)?;
        let changed = if shortcut.start >= 0 {
            labwc_settings::update_rc(|data| labwc_settings::rebind(data, shortcut.start as usize, &shortcut.key, new_key), Some(&self.path))
        } else {
            Ok(false)
        };
        match changed {
            Ok(changed) => {
                self.finish(changed, done);
                Ok(())
            }
            Err(error) => {
                let _ = config.set_keys(&previous);
                Err(error)
            }
        }
    }
}

/// What changing `shortcut`'s key to `new_key` writes into rc.xml (`data`).
/// A shortcut of the suite (or one of the user's in rc.xml) that replaced a
/// tessel-wc default on its old key takes that default along: the old key is
/// turned off, so it stops working (issue #53). Shortcuts added on this page,
/// moved defaults and tiling shortcuts only took the key over: the default
/// comes back when they leave it.
pub fn plan_rebind(data: &[u8], shortcut: &Shortcut, new_key: &str, defaults: &Keybinds) -> Result<KeyPlan> {
    let section = labwc_settings::read_keyboard(data)?;
    let mut plan = KeyPlan::default();
    let same = |a: &str, b: &str| normalize(a) == normalize(b);
    if shortcut.source == "default" {
        if same(new_key, &shortcut.key) {
            return Ok(plan);
        }
        let Some((_, actions)) = defaults.iter().find(|(key, _)| same(key, &shortcut.key)) else {
            return crate::compat::runtime("The shortcut changed while it was being edited. Try again.");
        };
        plan.off.push(shortcut.key.clone());
        plan.moves.push((new_key.to_owned(), shortcut.key.clone(), actions.clone()));
        return Ok(plan);
    }
    let start = shortcut.start as usize;
    if shortcut.moved {
        if same(new_key, &shortcut.default_key) {
            plan.unmoves.push(start);
            plan.on.push(shortcut.default_key.clone());
        } else {
            plan.rebinds.push((start, shortcut.key.clone(), new_key.to_owned()));
        }
        return Ok(plan);
    }
    plan.rebinds.push((start, shortcut.key.clone(), new_key.to_owned()));
    if shortcut.custom() || shortcut.source == "tiling" {
        return Ok(plan);
    }
    let loaded = section.has_default || section.keybinds.is_empty();
    let default_there = defaults.iter().any(|(key, actions)| !actions.is_empty() && same(key, &shortcut.key));
    let others = section.keybinds.iter().any(|b| b.start != start && !b.tiling && !b.actions.is_empty() && same(&b.key, &shortcut.key));
    if loaded && default_there && !others {
        plan.off.push(shortcut.key.clone());
    }
    if !shortcut.default_key.is_empty() && same(new_key, &shortcut.default_key) {
        plan.on.push(new_key.to_owned());
    }
    Ok(plan)
}

impl Shortcuts for ShortcutStore {
    fn load(&self) -> Result<Vec<Shortcut>> {
        let tiling = self.tiling.clone().unwrap_or_else(tiling_bindings);
        collect_with(&labwc_settings::read_bytes(&self.path)?, &tiling, self.defaults.as_ref(), &self.tiling_keys())
    }

    fn rebind(&self, shortcut: &Shortcut, new_key: &str, done: Option<Done>) -> Result<()> {
        if !shortcut.editable() {
            return crate::compat::value("Only your own shortcuts can be changed here.");
        }
        if !labwc_settings::valid_key(new_key) {
            return crate::compat::value("Invalid key combination.");
        }
        if new_key == shortcut.key {
            self.finish(false, done);
            return Ok(());
        }
        if shortcut.source == "tiling" {
            return self.rebind_tiling(shortcut, new_key, done);
        }
        let defaults = self.default_binds();
        let changed = labwc_settings::update_rc(|data| labwc_settings::edit_keys(data, &plan_rebind(data, shortcut, new_key, &defaults)?),
                                                Some(&self.path))?;
        self.finish(changed, done);
        Ok(())
    }

    fn reset(&self, shortcut: &Shortcut, done: Option<Done>) -> Result<Option<Shortcut>> {
        if !shortcut.editable() || shortcut.default_key.is_empty() {
            return crate::compat::value("Only your own shortcuts can be changed here.");
        }
        if let Some(blocker) = reset_blocker(&self.load()?, shortcut) {
            return Ok(Some(blocker.clone()));
        }
        self.rebind(shortcut, &shortcut.default_key, done)?;
        Ok(None)
    }

    fn reset_all(&self, done: Option<ResetDone>) -> Result<()> {
        let summary = Cell::new(ResetSummary::default());
        let config = self.tiling_config();
        let tiling_error = |e: tessel_tiling::config::Error| crate::compat::Error::Os(e.to_string());
        let previous_keys = config.keys().map_err(tiling_error)?;
        let kept_keys = Cell::new(None::<KeyMap>);
        let tiling = self.tiling.clone().unwrap_or_else(tiling_bindings);
        let changed = labwc_settings::update_rc(|data| {
            let section = labwc_settings::read_keyboard(data)?;
            let (changes, mut kept) = reset_plan(&section, suite_keybinds());
            let own: HashSet<String> = section.keybinds.iter()
                .filter(|b| !b.suite && !b.tiling && b.actions.first().is_some_and(|a| a.name != "None"))
                .map(|b| normalize(&b.key)).collect();
            let mut plan = KeyPlan { rebinds: changes.clone(), ..Default::default() };
            plan.on.extend(changes.iter().map(|(_, _, default)| default.clone()));
            // Moved tessel-wc defaults go back to their keys.
            for bind in section.keybinds.iter().filter(|b| b.changed_default && !b.actions.is_empty() && !b.default_of.is_empty()) {
                let others = section.keybinds.iter().any(|o| o.start != bind.start && !o.suite && !o.tiling && !o.changed_default
                    && o.actions.first().is_some_and(|a| a.name != "None") && normalize(&o.key) == normalize(&bind.default_of));
                if others {
                    kept += 1;
                } else {
                    plan.unmoves.push(bind.start);
                    plan.on.push(bind.default_of.clone());
                }
            }
            // Tiling keys: in its block while tiling is on, and in its preferences.
            let shipped = tiling_defaults(&section, &tiling_table(&tiling));
            let mut keys = KeyMap::new();
            let mut reset = 0;
            for (default, chosen) in &previous_keys {
                if own.contains(&normalize(default)) {
                    keys.insert(default.clone(), chosen.clone());
                    kept += 1;
                } else {
                    reset += 1;
                }
            }
            for bind in section.keybinds.iter().filter(|b| b.tiling) {
                if let Some(default) = shipped.get(&bind.start).filter(|d| normalize(d) != normalize(&bind.key)) {
                    if !keys.contains_key(default) {
                        plan.rebinds.push((bind.start, bind.key.clone(), default.clone()));
                        if !previous_keys.contains_key(default) {
                            reset += 1;
                        }
                    }
                }
            }
            summary.set(ResetSummary { reset: changes.len() + plan.unmoves.len() + reset, kept });
            kept_keys.set(Some(keys));
            if plan == KeyPlan::default() { Ok(data.to_vec()) } else { labwc_settings::edit_keys(data, &plan) }
        }, Some(&self.path))?;
        if let Some(keys) = kept_keys.take().filter(|keys| *keys != previous_keys) {
            config.set_keys(&keys).map_err(tiling_error)?;
        }
        let summary = summary.get();
        if changed {
            (self.reload)(done.map(|done| -> Done { Box::new(move |okay, _| done(okay, summary)) }));
        } else if let Some(done) = done {
            done(true, summary);
        }
        Ok(())
    }

    fn add(&self, name: &str, command: &str, key: &str, done: Option<Done>) -> Result<()> {
        let shortcuts = self.load()?;
        if conflicts(&shortcuts, key, None).iter().any(|i| (i.active || i.shadowed) && i.source != "default") {
            return crate::compat::value("This key combination is already used.");
        }
        labwc_settings::update_rc(|data| labwc_settings::add_custom(data, key, name, command), Some(&self.path))?;
        (self.reload)(done);
        Ok(())
    }

    fn add_actions(&self, actions: &[Action], key: &str, done: Option<Done>) -> Result<()> {
        let shortcuts = self.load()?;
        if conflicts(&shortcuts, key, None).iter().any(|i| (i.active || i.shadowed) && i.source != "default") {
            return crate::compat::value("This key combination is already used.");
        }
        labwc_settings::update_rc(|data| labwc_settings::add_custom_actions(data, key, actions), Some(&self.path))?;
        (self.reload)(done);
        Ok(())
    }

    fn remove(&self, shortcut: &Shortcut, done: Option<Done>) -> Result<()> {
        if !shortcut.custom() || shortcut.start < 0 {
            return crate::compat::value("Only shortcuts you added can be removed.");
        }
        let changed = labwc_settings::update_rc(|data| labwc_settings::remove_custom(data, shortcut.start as usize, &shortcut.key),
                                                Some(&self.path))?;
        self.finish(changed, done);
        Ok(())
    }
}

/// The command a custom shortcut runs to open an installed application:
/// `gtk4-launch` with its desktop file id, quoted for tessel-wc (which splits
/// commands like a shell, without running one).
pub fn launch_command(desktop_id: &str) -> String {
    format!("gtk4-launch {}", tessel_core::shell::shell_quote(desktop_id))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::labwc_settings::tests::RC;
    use crate::testutil::{scratch, EnvGuard};
    use std::cell::RefCell;
    use std::rc::Rc;

    pub fn tiling() -> Vec<TilingBinding> {
        vec![("W-t".into(), "Super + T".into(), "Toggle this window between tiled and floating".into(), "float".into()),
             ("W-1".into(), "Super + 1".into(), "Switch to workspace 1".into(), "workspace 1".into())]
    }

    pub fn defaults() -> Keybinds {
        vec![("A-F4".into(), vec![Action::new("Close", &[])]), ("W-d".into(), vec![Action::new("ToggleShowDesktop", &[])]),
             ("W-a".into(), vec![Action::new("ToggleMaximize", &[])])]
    }

    fn run(data: &[u8]) -> HashMap<String, Shortcut> {
        collect(data, &tiling(), Some(&defaults())).unwrap().into_iter().map(|s| (s.key.clone(), s)).collect()
    }

    #[test]
    fn defaults_user_overrides_removals_and_tiling_are_merged() {
        let items = run(RC);
        assert!(!items.contains_key("A-F4"));
        assert_eq!(items["W-a"].source, "default");
        assert_eq!((items["W-d"].source.as_str(), items["W-d"].overrides.as_str()), ("user", "Show the desktop"));
        assert_eq!((items["W-l"].group.as_str(), items["W-l"].description.as_str(), items["W-l"].editable()), ("System", "Lock screen", true));
        assert_eq!((items["W-t"].source.as_str(), items["W-t"].group.as_str(), items["W-t"].editable()), ("tiling", "Tiling", true));
        assert_eq!((items["W-t"].default_key.as_str(), items["W-a"].default_key.as_str(), items["W-a"].editable()), ("W-t", "W-a", true));
        assert!(!items.contains_key("W-1"));
        let groups: Vec<usize> = collect(RC, &tiling(), Some(&defaults())).unwrap().iter()
            .map(|i| GROUPS.iter().position(|g| *g == i.group).unwrap()).collect();
        let mut sorted = groups.clone();
        sorted.sort();
        assert_eq!(groups, sorted);
    }

    #[test]
    fn inactive_tiling_shortcuts_are_listed_without_defaults_when_disabled() {
        let data = String::from_utf8_lossy(RC).replace("<default/>", "").replace("<!-- Tessel Tiling keyboard begin -->", "")
            .replace("<!-- Tessel Tiling keyboard end -->", "");
        let items = run(data.as_bytes());
        assert!(!items.contains_key("W-a"));
        assert_eq!(items["W-1"].group, "Workspaces");
        assert!(!items["W-1"].active);
    }

    #[test]
    fn suite_keybinding_block_is_described_and_editable() {
        let block = br#"<labwc_config><keyboard><default/><!-- Tessel keybindings begin: x --><keybind key="W-slash"><action name="Execute" command="~/.local/bin/tessel-action shortcuts"/></keybind><keybind key="C-A-Right"><action name="GoToDesktop" to="right"/></keybind><keybind key="W-S-2"><action name="SendToDesktop" to="2"/></keybind><!-- Tessel keybindings end --></keyboard></labwc_config>"#;
        let items = run(block);
        assert_eq!((items["W-slash"].description.as_str(), items["W-slash"].group.as_str(), items["W-slash"].editable()),
                   ("Show keyboard shortcuts", "System", true));
        assert_eq!(items["C-A-Right"].description, "Switch to the next workspace");
        assert_eq!(items["W-S-2"].description, "Move window to workspace {value1}");
        assert_eq!(items["W-S-2"].values, vec![("value1".to_string(), "2".to_string())]);
    }

    #[test]
    fn conflicts_and_normalization() {
        let items = collect(RC, &tiling(), Some(&defaults())).unwrap();
        assert_eq!(normalize("S-W-D"), normalize("W-S-d"));
        let lock = items.iter().find(|i| i.key == "W-l").unwrap();
        assert_eq!(conflicts(&items, "w-D", Some(lock)).iter().map(|i| i.key.as_str()).collect::<Vec<_>>(), ["W-d"]);
        assert!(conflicts(&items, "W-l", Some(lock)).is_empty());
        assert_eq!(display_key("W-S-Return"), "Super + Shift + Enter");
        assert_eq!(display_key("XF86AudioMute"), "Mute");
        // A modifier bound by itself is one key: its side is named (issue #87).
        assert_eq!((display_key("Super_L"), display_key("W-Control_R")), ("Left Super".into(), "Super + Right Ctrl".into()));
        assert_eq!(display_key("W-grave"), "Super + `");
        assert_eq!(display_key("W-x"), "Super + X");
        assert_eq!(display_key_with("W-x", &|s| format!("<{s}>")), "<Super> + X");
        assert_eq!(normalize("C--"), "C--");
        assert_eq!(key_string("E", gdk::ModifierType::SUPER_MASK | gdk::ModifierType::SHIFT_MASK), "W-S-e");
    }

    #[test]
    fn natural_sort_orders_numbers_numerically() {
        let mut items = vec!["Switch to workspace 10", "Switch to workspace 2", "Switch to workspace 1"];
        items.sort_by_key(|s| natural(s));
        assert_eq!(items, ["Switch to workspace 1", "Switch to workspace 2", "Switch to workspace 10"]);
    }

    #[test]
    fn fallback_defaults_when_documentation_missing() {
        let binds = default_keybinds_from(Path::new("/nonexistent/rc.xml.all"));
        assert_eq!(binds.len(), FALLBACK_DEFAULTS.len());
        assert_eq!(binds[2].1[0].get("command", ""), "tessel-wc-terminal");
        assert!(!tiling_bindings().is_empty());
    }

    #[test]
    fn store_rebinds_through_rc_and_reloads() {
        let folder = scratch("shortcut-store");
        let _env = EnvGuard::set(&[("XDG_STATE_HOME", folder.to_str().unwrap())]);
        let path = folder.join("rc.xml");
        std::fs::write(&path, RC).unwrap();
        let reloads = Rc::new(RefCell::new(0));
        let counter = reloads.clone();
        let mut store = ShortcutStore::new(Some(&path), Some(Rc::new(move |_| *counter.borrow_mut() += 1)));
        store.tiling = Some(tiling());
        store.tiling_dirs = Some((folder.join("tiling-state"), folder.join("tiling-config")));
        let lock = store.load().unwrap().into_iter().find(|i| i.key == "W-l").unwrap();
        store.rebind(&lock, "W-C-l", None).unwrap();
        assert!(String::from_utf8(std::fs::read(&path).unwrap()).unwrap().contains("key=\"W-C-l\""));
        assert_eq!(*reloads.borrow(), 1);
        // Tiling shortcuts too (issue #53): in rc.xml now, and in the tiling preferences for later.
        let tiling = store.load().unwrap().into_iter().find(|i| i.key == "W-t").unwrap();
        store.rebind(&tiling, "W-y", None).unwrap();
        assert!(String::from_utf8(std::fs::read(&path).unwrap()).unwrap().contains("<keybind key=\"W-y\"><action name=\"Tiling\" command=\"float\"/>"));
        assert_eq!(store.tiling_keys().into_iter().collect::<Vec<_>>(), [("W-t".to_string(), "W-y".to_string())]);
        assert_eq!(*reloads.borrow(), 2);
        assert!(store.rebind(&lock, "W-\"", None).unwrap_err().is_value());
    }

    /// The block in the shape tessel-configure-session writes it.
    pub fn suite_block() -> String {
        let mut lines = vec![format!("{}: generated by tessel-configure-session.", tessel_core::session_keys::BLOCK_BEGIN),
                             "     Keys changed in Global Settings are kept on reinstall. -->".to_owned()];
        for (key, name, attribute, value) in tessel_core::session_keys::keybindings() {
            lines.push(format!("<keybind key=\"{key}\"><action name=\"{name}\" {attribute}={}/></keybind>", labwc_settings::quoteattr(&value)));
        }
        lines.push(tessel_core::session_keys::BLOCK_END.to_owned());
        lines.join("\n    ")
    }

    /// An rc.xml as tessel-configure-session writes it, with a keybind of the
    /// user's own and the tiling block (which overrides W-C-Left).
    pub fn suite_rc() -> String {
        format!(r#"<?xml version="1.0"?>
<labwc_config>
  <keyboard>
    <default/>
    {}
    <keybind key="W-x"><action name="Execute" command="foo"/></keybind>
    <!-- Tessel Tiling keyboard begin -->
    <keybind key="W-t"><action name="Tiling" command="float"/></keybind>
    <keybind key="W-C-Left"><action name="Tiling" command="group prev"/></keybind>
    <!-- Tessel Tiling keyboard end -->
  </keyboard>
</labwc_config>
"#, suite_block())
    }

    /// Change the key of the nth suite row with `key`.
    pub fn rekey(text: &str, key: &str, new_key: &str) -> String {
        text.replacen(&format!("<keybind key=\"{key}\">"), &format!("<keybind key=\"{new_key}\">"), 1)
    }

    fn suite_defaults_for(text: &str) -> Vec<(String, String, String)> {
        let section = labwc_settings::read_keyboard(text.as_bytes()).unwrap();
        let defaults = suite_defaults(&section, suite_keybinds());
        section.keybinds.iter().map(|b| (b.key.clone(), defaults.get(&b.start).cloned().unwrap_or_default(),
                                         b.actions.first().map(|a| a.get("to", "")).unwrap_or_default())).collect()
    }

    fn store_on(text: &str, name: &str) -> (PathBuf, ShortcutStore, Rc<RefCell<i32>>, EnvGuard) {
        let folder = scratch(name);
        let env = EnvGuard::set(&[("XDG_STATE_HOME", folder.join("state").to_str().unwrap())]);
        let path = folder.join("rc.xml");
        std::fs::write(&path, text).unwrap();
        let reloads = Rc::new(RefCell::new(0));
        let counter = reloads.clone();
        let mut store = ShortcutStore::new(Some(&path), Some(Rc::new(move |done: Option<Done>| {
            *counter.borrow_mut() += 1;
            if let Some(done) = done { done(true, String::new()) }
        })));
        store.tiling = Some(tiling());
        store.tiling_dirs = Some((folder.join("tiling-state"), folder.join("tiling-config")));
        let mut labwc = defaults();
        labwc.push(("W-Return".into(), vec![Action::new("Execute", &[("command", "tessel-wc-terminal")])]));
        store.defaults = Some(labwc);
        (path, store, reloads, env)
    }

    #[test]
    fn suite_table_is_parsed_and_markers_match_session_startup() {
        assert_eq!(suite_keybinds().len(), tessel_core::session_keys::keybindings().len());
        assert_eq!(suite_keybinds()[2].1[0].get("command", ""), format!("{} terminal", tessel_core::session_keys::ACTION));
        assert_eq!(tessel_core::session_keys::BLOCK_BEGIN, format!("<!-- {}", labwc_settings::TESSEL_KEYBINDINGS_BEGIN));
        assert_eq!(tessel_core::session_keys::BLOCK_END, format!("<!-- {} -->", labwc_settings::TESSEL_KEYBINDINGS_END));
    }

    #[test]
    fn suite_rows_pair_with_their_shipped_keys_by_action() {
        let text = suite_rc();
        // Unchanged: every block row's default is its own key.
        let rows = suite_defaults_for(&text);
        assert_eq!(rows.iter().filter(|(_, d, _)| !d.is_empty()).count(), suite_keybinds().len());
        assert!(rows.iter().all(|(key, d, _)| d.is_empty() || key == d));
        // A changed key, and duplicate actions swapped: paired first to first.
        let changed = rekey(&rekey(&rekey(&rekey(&text, "W-Return", "C-A-t"), "W-C-Left", "Swap"), "C-A-Left", "W-C-Left"), "Swap", "C-A-Left");
        let changed = changed.replacen("<keybind key=\"C-A-Left\"><action name=\"GoToDesktop\" to=\"left\"/>",
                                       "<keybind key=\"C-A-Left\"><action To=\"left\" name=\"GoToDesktop\"/>", 1);
        let rows = suite_defaults_for(&changed);
        let find = |key: &str| rows.iter().filter(|(k, _, _)| k == key).map(|(_, d, _)| d.clone()).collect::<Vec<_>>();
        assert_eq!(find("C-A-t"), ["W-Return"]);
        // Block order is now C-A-Left (first left row), then W-C-Left; tiling's W-C-Left has none.
        let left: Vec<_> = rows.iter().filter(|(_, _, to)| to == "left").map(|(k, d, _)| (k.as_str(), d.as_str())).collect();
        assert_eq!(left, [("C-A-Left", "W-C-Left"), ("W-C-Left", "C-A-Left")]);
        assert_eq!(find("W-x"), [""]);
        assert_eq!(find("W-t"), [""]);
        let items = collect(changed.as_bytes(), &tiling(), Some(&defaults())).unwrap();
        let get = |key: &str| items.iter().find(|i| i.key == key && !i.shadowed).unwrap().clone();
        assert!(get("C-A-t").changed());
        assert_eq!(get("C-A-t").default_key, "W-Return");
        assert_eq!(get("W-slash").default_key, "W-slash");
        assert!(!get("W-slash").changed());
        // tessel-wc defaults and tiling rows ship their own key (issue #53).
        assert_eq!((get("W-x").default_key.as_str(), get("W-a").default_key.as_str(), get("W-t").default_key.as_str()), ("", "W-a", "W-t"));
        assert_eq!((get("W-a").source.as_str(), get("W-t").source.as_str()), ("default", "tiling"));
        // Tiling's W-C-Left overrides the block row there, which stays listed as off while tiling is on.
        assert_eq!(get("W-C-Left").source, "tiling");
        let under: Vec<_> = items.iter().filter(|i| i.key == "W-C-Left" && i.shadowed).collect();
        assert_eq!(under.len(), 1);
        assert!(!under[0].active && under[0].editable() && under[0].description == "Switch to the previous workspace");
        assert!(get("C-A-Left").changed());
    }

    #[test]
    fn reset_writes_the_default_key_and_reloads_once() {
        let (path, store, reloads, _env) = store_on(&rekey(&suite_rc(), "W-Return", "C-A-t"), "shortcut-reset");
        let terminal = store.load().unwrap().into_iter().find(|i| i.key == "C-A-t").unwrap();
        // The tessel-wc default on W-Return is the shipped state: it does not block.
        assert!(store.load().unwrap().iter().any(|i| i.key == "W-Return" && i.source == "default"));
        let message = Rc::new(RefCell::new(None));
        let m = message.clone();
        assert_eq!(store.reset(&terminal, Some(Box::new(move |okay, _| *m.borrow_mut() = Some(okay)))).unwrap(), None);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), suite_rc());
        assert_eq!((*reloads.borrow(), *message.borrow()), (1, Some(true)));
        // Stale: the file no longer has C-A-t there.
        assert!(store.reset(&terminal, None).unwrap_err().is_runtime());
        // A tiling shortcut on the default key does not block either.
        std::fs::write(&path, rekey(&suite_rc(), "W-C-Left", "W-S-Down")).unwrap();
        let left = store.load().unwrap().into_iter().find(|i| i.key == "W-S-Down").unwrap();
        assert_eq!(store.reset(&left, None).unwrap(), None);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), suite_rc());
        assert_eq!(*reloads.borrow(), 2);
        let own = store.load().unwrap().into_iter().find(|i| i.key == "W-x").unwrap();
        assert!(store.reset(&own, None).unwrap_err().is_value());
    }

    #[test]
    fn reset_is_refused_while_a_user_shortcut_holds_the_default_key() {
        // The terminal and shortcut-sheet rows moved: W-Return now opens the sheet.
        let text = rekey(&rekey(&suite_rc(), "W-Return", "C-A-t"), "W-slash", "W-Return");
        let (path, store, reloads, _env) = store_on(&text, "shortcut-reset-clash");
        let items = store.load().unwrap();
        let terminal = items.iter().find(|i| i.key == "C-A-t").unwrap();
        let blocker = store.reset(terminal, None).unwrap().unwrap();
        assert_eq!((blocker.key.as_str(), blocker.description.as_str()), ("W-Return", "Show keyboard shortcuts"));
        assert_eq!(reset_blocker(&items, terminal).map(|b| b.key.as_str()), Some("W-Return"));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
        assert_eq!(*reloads.borrow(), 0);
        // A keybind of the user's own outside the block blocks too.
        let own = rekey(&suite_rc(), "W-Return", "C-A-t").replace("<keybind key=\"W-x\">", "<keybind key=\"W-Return\">");
        std::fs::write(&path, &own).unwrap();
        let terminal = store.load().unwrap().into_iter().find(|i| i.key == "C-A-t").unwrap();
        assert_eq!(store.reset(&terminal, None).unwrap().unwrap().description, "Run {value1}");
        assert_eq!(*reloads.borrow(), 0);
    }

    #[test]
    fn reset_all_restores_every_suite_key_in_one_write() {
        let mut text = suite_rc();
        for (key, new_key) in [("W-Return", "C-A-t"), ("W-l", "W-C-S-l"), ("W-S-1", "F9"), ("W-C-Right", "C-A-S-Right"),
                               ("W-C-Left", "Swap"), ("C-A-Left", "W-C-Left"), ("Swap", "C-A-Left"), ("W-2", "W-F2")] {
            text = rekey(&text, key, new_key);
        }
        // The user's own keybind on W-2 keeps that row where it is.
        text = text.replace("<keybind key=\"W-x\">", "<keybind key=\"W-2\">");
        let (path, store, reloads, _env) = store_on(&text, "shortcut-reset-all");
        let summary = Rc::new(RefCell::new(None));
        let s = summary.clone();
        store.reset_all(Some(Box::new(move |okay, result| *s.borrow_mut() = Some((okay, result))))).unwrap();
        assert_eq!(*summary.borrow(), Some((true, ResetSummary { reset: 6, kept: 1 })));
        assert_eq!(*reloads.borrow(), 1);
        let expected = rekey(&suite_rc(), "W-2", "W-F2").replace("<keybind key=\"W-x\">", "<keybind key=\"W-2\">");
        let written = std::fs::read_to_string(&path).unwrap();
        assert_eq!(written, expected);
        labwc_settings::read_keyboard(written.as_bytes()).unwrap();
        assert!(path.parent().unwrap().join("state/tessel/backups/tessel-wc-rc/rc.xml.orig").is_file());
        // Again: only the kept row differs, nothing is written or reloaded.
        let s = summary.clone();
        store.reset_all(Some(Box::new(move |okay, result| *s.borrow_mut() = Some((okay, result))))).unwrap();
        assert_eq!(*summary.borrow(), Some((true, ResetSummary { reset: 0, kept: 1 })));
        assert_eq!(*reloads.borrow(), 1);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), expected);
    }

    #[test]
    fn reset_all_with_nothing_changed_writes_nothing() {
        let (path, store, reloads, _env) = store_on(&suite_rc(), "shortcut-reset-none");
        assert!(!store.load().unwrap().iter().any(Shortcut::changed));
        let summary = Rc::new(RefCell::new(None));
        let s = summary.clone();
        store.reset_all(Some(Box::new(move |okay, result| *s.borrow_mut() = Some((okay, result))))).unwrap();
        assert_eq!(*summary.borrow(), Some((true, ResetSummary::default())));
        assert_eq!(*reloads.borrow(), 0);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), suite_rc());
        assert!(!path.parent().unwrap().join("state/tessel/backups/tessel-wc-rc/rc.xml.orig").exists());
    }

    #[test]
    fn custom_shortcuts_are_listed_by_name_and_can_be_added_rebound_and_removed() {
        let (path, store, reloads, _env) = store_on(&suite_rc(), "shortcut-custom");
        // A key in use is refused, before anything is written.
        assert!(store.add("Terminal", "foot", "W-Return", None).unwrap_err().is_value());
        assert!(store.add("Mine", "foo", "w-X", None).unwrap_err().is_value());
        assert_eq!((std::fs::read_to_string(&path).unwrap(), *reloads.borrow()), (suite_rc(), 0));
        let message = Rc::new(RefCell::new(None));
        let m = message.clone();
        store.add("Web <browser> & \"more\"", "gtk4-launch org.mozilla.firefox.desktop", "W-b",
                  Some(Box::new(move |okay, _| *m.borrow_mut() = Some(okay)))).unwrap();
        assert_eq!((*reloads.borrow(), *message.borrow()), (1, Some(true)));
        // A tessel-wc default key may be taken over, as when rebinding.
        store.add("Maximize differently", "foo --max", "W-a", None).unwrap();
        let items = store.load().unwrap();
        let browser = items.iter().find(|i| i.key == "W-b").unwrap().clone();
        assert_eq!((browser.group.as_str(), browser.source.as_str(), browser.name.as_str()), ("Custom", "custom", "Web <browser> & \"more\""));
        assert!(browser.editable() && browser.custom() && !browser.changed());
        assert_eq!((browser.translated(), browser.formatted()), (browser.name.clone(), browser.name.clone()));
        let maximize = items.iter().find(|i| i.key == "W-a").unwrap();
        assert_eq!((maximize.source.as_str(), maximize.overrides.as_str()), ("custom", "Maximize or restore window"));
        // Custom comes last.
        assert_eq!(items.last().unwrap().group, "Custom");
        // It blocks a reset onto its key like any shortcut of the user's.
        let text = rekey(&std::fs::read_to_string(&path).unwrap(), "W-slash", "W-S-slash");
        std::fs::write(&path, &text).unwrap();
        store.rebind(&store.load().unwrap().into_iter().find(|i| i.key == "W-b").unwrap(), "W-slash", None).unwrap();
        let sheet = store.load().unwrap().into_iter().find(|i| i.key == "W-S-slash").unwrap();
        assert_eq!(store.reset(&sheet, None).unwrap().map(|b| b.name), Some("Web <browser> & \"more\"".into()));
        // Removed: the suite block and everything else as before.
        for key in ["W-slash", "W-a"] {
            let item = store.load().unwrap().into_iter().find(|i| i.key == key && i.custom()).unwrap();
            store.remove(&item, None).unwrap();
        }
        assert_eq!(std::fs::read_to_string(&path).unwrap(), rekey(&suite_rc(), "W-slash", "W-S-slash"));
        let own = store.load().unwrap().into_iter().find(|i| i.key == "W-x").unwrap();
        assert!(store.remove(&own, None).unwrap_err().is_value());
        assert_eq!(*reloads.borrow(), 5);
    }

    fn text(path: &Path) -> String { std::fs::read_to_string(path).unwrap() }

    fn find(store: &ShortcutStore, key: &str) -> Shortcut {
        store.load().unwrap().into_iter().find(|i| i.key == key && !i.shadowed).unwrap_or_else(|| panic!("{key} is not listed"))
    }

    /// The keys tessel-wc runs something on, as it reads rc.xml: defaults (with
    /// `<default/>`), then each keybind replaces an earlier one on its key, and
    /// an empty keybind removes it (`deduplicate_key_bindings`).
    fn effective(data: &str, defaults: &Keybinds) -> HashMap<String, String> {
        let section = labwc_settings::read_keyboard(data.as_bytes()).unwrap();
        let mut keys = HashMap::new();
        if section.has_default || section.keybinds.is_empty() {
            for (key, actions) in defaults {
                keys.insert(normalize(key), format!("{actions:?}"));
            }
        }
        for bind in &section.keybinds {
            if bind.actions.is_empty() { keys.remove(&normalize(&bind.key)) } else { keys.insert(normalize(&bind.key), format!("{:?}", bind.actions)) };
        }
        keys
    }

    /// Issue #53: a tessel-wc default, a tiling shortcut and a suite shortcut
    /// each get any key; a reset puts rc.xml back byte for byte.
    #[test]
    fn every_kind_of_shortcut_can_get_any_key_and_be_reset() {
        let (path, store, reloads, _env) = store_on(&suite_rc(), "i53-every");
        let labwc = store.defaults.clone().unwrap();
        // A tessel-wc default (not in rc.xml): moved into the changed-defaults block.
        let close = find(&store, "A-F4");
        assert_eq!((close.source.as_str(), close.editable(), close.changed()), ("default", true, false));
        store.rebind(&close, "W-F4", None).unwrap();
        let written = text(&path);
        assert!(written.contains("<default/>\n    <!-- Tessel changed defaults begin -->\n    <keybind key=\"A-F4\"/>\n    \
                                  <keybind key=\"W-F4\" tesselDefault=\"A-F4\"><action name=\"Close\"/></keybind>\n    \
                                  <!-- Tessel changed defaults end -->\n    <!-- Tessel keybindings begin"), "{written}");
        let keys = effective(&written, &labwc);
        assert!(!keys.contains_key("A-f4") && keys["W-f4"].contains("Close"), "{keys:?}");
        let moved = find(&store, "W-F4");
        assert!(moved.moved && moved.changed() && moved.editable() && moved.default_key == "A-F4");
        assert!(!store.load().unwrap().iter().any(|i| i.key == "A-F4"), "the old key is gone from the list too");
        // Moved again, then back: the block goes away.
        store.rebind(&moved, "C-q", None).unwrap();
        assert!(text(&path).contains("<keybind key=\"C-q\" tesselDefault=\"A-F4\">"));
        assert_eq!(store.reset(&find(&store, "C-q"), None).unwrap(), None);
        assert_eq!(text(&path), suite_rc());
        assert_eq!(find(&store, "A-F4").source, "default");
        // A tiling shortcut while tiling is on: the block row and the preferences.
        let float = find(&store, "W-t");
        store.rebind(&float, "W-y", None).unwrap();
        assert!(text(&path).contains("<keybind key=\"W-y\"><action name=\"Tiling\" command=\"float\"/>"));
        let float = find(&store, "W-y");
        assert!(float.changed() && float.default_key == "W-t");
        assert_eq!(store.reset(&float, None).unwrap(), None);
        assert_eq!(text(&path), suite_rc());
        assert!(store.tiling_keys().is_empty());
        // A suite shortcut, and the same one reset.
        let files = find(&store, "W-e");
        store.rebind(&files, "C-A-e", None).unwrap();
        assert!(find(&store, "C-A-e").changed());
        store.reset(&find(&store, "C-A-e"), None).unwrap();
        assert_eq!(text(&path), suite_rc());
        assert_eq!(*reloads.borrow(), 7);
    }

    /// Issue #53: after a remap the old key does nothing, also when a tessel-wc
    /// default had the same key (Super+Enter opens a terminal both ways).
    #[test]
    fn a_remapped_shortcut_leaves_its_old_key_dead() {
        let (path, store, _reloads, _env) = store_on(&suite_rc(), "i53-old-key");
        let labwc = store.defaults.clone().unwrap();
        let terminal = find(&store, "W-Return");
        assert_eq!(terminal.overrides, "Open a terminal");
        store.rebind(&terminal, "C-A-t", None).unwrap();
        let written = text(&path);
        assert!(!effective(&written, &labwc).contains_key("W-return"), "{written}");
        assert!(!store.load().unwrap().iter().any(|i| i.key == "W-Return" && i.active));
        // Changed again: still off. Reset: the default key is the suite's again, the file as shipped.
        store.rebind(&find(&store, "C-A-t"), "C-A-S-t", None).unwrap();
        assert!(!effective(&text(&path), &labwc).contains_key("W-return"));
        store.reset(&find(&store, "C-A-S-t"), None).unwrap();
        assert_eq!(text(&path), suite_rc());
        // A keybind of the user's own that replaced a default (Alt+F4, with an attribute Settings does not know).
        let own = suite_rc().replace("<keybind key=\"W-x\"><action name=\"Execute\" command=\"foo\"/></keybind>",
                                     "<keybind key=\"A-F4\" overrideInhibition=\"yes\"><action name=\"Close\"/></keybind>");
        std::fs::write(&path, &own).unwrap();
        store.rebind(&find(&store, "A-F4"), "W-F4", None).unwrap();
        let written = text(&path);
        assert!(written.contains("<keybind key=\"W-F4\" overrideInhibition=\"yes\"><action name=\"Close\"/></keybind>"), "{written}");
        let keys = effective(&written, &labwc);
        assert!(!keys.contains_key("A-f4") && keys.contains_key("W-f4"), "{keys:?}");
        // A shortcut added on this page only took the key over: the default comes back.
        std::fs::write(&path, suite_rc()).unwrap();
        store.add("Max", "foo --max", "W-a", None).unwrap();
        store.rebind(&store.load().unwrap().into_iter().find(|i| i.custom()).unwrap(), "W-S-a", None).unwrap();
        assert!(effective(&text(&path), &labwc)["W-a"].contains("ToggleMaximize"));
        assert!(!text(&path).contains("Tessel changed defaults"));
    }

    /// Issue #53: rows of the changed-defaults block keep attributes Settings
    /// does not know; a moved default may land on another default's key.
    #[test]
    fn moved_defaults_keep_their_attributes() {
        let (path, store, _reloads, _env) = store_on(&suite_rc(), "i53-attributes");
        let labwc = store.defaults.clone().unwrap();
        store.rebind(&find(&store, "A-F4"), "W-a", None).unwrap();
        let keys = effective(&text(&path), &labwc);
        assert!(keys["W-a"].contains("Close") && !keys.contains_key("A-f4"));
        // The maintainer (or the user) adds overrideInhibition to the row.
        let edited = text(&path).replace("tesselDefault=\"A-F4\">", "tesselDefault=\"A-F4\" overrideInhibition=\"yes\">");
        std::fs::write(&path, &edited).unwrap();
        // A second default moved: the first row is kept as written.
        store.rebind(&find(&store, "W-d"), "W-S-d", None).unwrap();
        store.rebind(&find(&store, "W-a"), "W-F4", None).unwrap();
        let written = text(&path);
        assert!(written.contains("<keybind key=\"W-F4\" tesselDefault=\"A-F4\" overrideInhibition=\"yes\"><action name=\"Close\"/></keybind>"), "{written}");
        // W-a was only taken over: Maximize is back there.
        let keys = effective(&written, &labwc);
        assert!(keys["W-a"].contains("ToggleMaximize") && keys["W-f4"].contains("Close"), "{keys:?}");
        assert_eq!(find(&store, "W-S-d").default_key, "W-d");
    }

    /// Issue #53: a tiling key chosen while tiling is off, or on, is kept when tiling is turned off and on.
    #[test]
    fn tiling_keys_survive_turning_tiling_off_and_on() {
        let launcher = tessel_core::paths::program("tessel-tiling");
        let plain = suite_rc().replace("    <!-- Tessel Tiling keyboard begin -->\n    <keybind key=\"W-t\"><action name=\"Tiling\" command=\"float\"/></keybind>\n    \
                                         <keybind key=\"W-C-Left\"><action name=\"Tiling\" command=\"group prev\"/></keybind>\n    \
                                         <!-- Tessel Tiling keyboard end -->\n", "");
        assert!(!plain.contains("Tiling"));
        let (path, mut store, _reloads, _env) = store_on(&plain, "i53-tiling");
        store.tiling = None; // tessel-tiling's own table
        // Off: listed with its shipped key, and changed in the preferences only.
        let close = store.load().unwrap().into_iter().find(|i| i.key == "W-q" && i.source == "tiling").unwrap();
        assert!(!close.active && close.editable() && close.default_key == "W-q");
        store.rebind(&close, "W-x", None).unwrap();
        assert_eq!(text(&path), plain);
        let listed = store.load().unwrap().into_iter().find(|i| i.source == "tiling" && i.default_key == "W-q").unwrap();
        assert!(listed.key == "W-x" && listed.changed());
        // Turned on: tessel-tiling writes the chosen key.
        let on = tessel_tiling::config::edit_bindings_with(plain.as_bytes(), true, &launcher, &store.tiling_keys()).unwrap();
        std::fs::write(&path, &on).unwrap();
        let text_on = text(&path);
        assert!(text_on.contains("<keybind key=\"W-x\"><action name=\"Tiling\" command=\"close\"/>") && !text_on.contains("<keybind key=\"W-q\">"));
        // Changed while on; off and on again keeps it.
        let pseudo = find(&store, "W-p");
        assert_eq!((pseudo.source.as_str(), pseudo.default_key.as_str()), ("tiling", "W-p"));
        store.rebind(&pseudo, "W-S-p", None).unwrap();
        let off = tessel_tiling::config::edit_bindings_with(text(&path).as_bytes(), false, &launcher, &store.tiling_keys()).unwrap();
        assert_eq!(String::from_utf8(off.clone()).unwrap(), plain);
        let again = tessel_tiling::config::edit_bindings_with(&off, true, &launcher, &store.tiling_keys()).unwrap();
        assert_eq!(String::from_utf8(again).unwrap(), text(&path));
        // The Execute rows of the block (Super+K) can change too.
        let sheet = find(&store, "W-k");
        assert_eq!(sheet.default_key, "W-k");
        store.rebind(&sheet, "W-S-k", None).unwrap();
        assert_eq!(store.tiling_keys().len(), 3);
        // Reset all puts every tiling key back, in rc.xml and the preferences.
        let summary = Rc::new(RefCell::new(None));
        let s2 = summary.clone();
        store.reset_all(Some(Box::new(move |okay, result| *s2.borrow_mut() = Some((okay, result))))).unwrap();
        assert_eq!(*summary.borrow(), Some((true, ResetSummary { reset: 3, kept: 0 })));
        assert!(store.tiling_keys().is_empty());
        assert_eq!(text(&path).as_bytes(), tessel_tiling::config::edit_bindings(plain.as_bytes(), true, &launcher).unwrap());
    }

    #[test]
    fn reset_all_also_puts_moved_defaults_back() {
        let (path, store, _reloads, _env) = store_on(&suite_rc(), "i53-reset-all");
        store.rebind(&find(&store, "A-F4"), "W-F4", None).unwrap();
        store.rebind(&find(&store, "W-Return"), "C-A-t", None).unwrap();
        store.rebind(&find(&store, "W-t"), "W-y", None).unwrap();
        let summary = Rc::new(RefCell::new(None));
        let s2 = summary.clone();
        store.reset_all(Some(Box::new(move |okay, result| *s2.borrow_mut() = Some((okay, result))))).unwrap();
        assert_eq!(*summary.borrow(), Some((true, ResetSummary { reset: 3, kept: 0 })));
        assert_eq!(text(&path), suite_rc());
        assert!(store.tiling_keys().is_empty());
    }

    #[test]
    fn changed_defaults_markers_match_session_startup() {
        let session = include_str!("../../../session-startup/src/session.rs");
        for marker in [labwc_settings::TESSEL_DEFAULTS_BEGIN, labwc_settings::TESSEL_DEFAULTS_END] {
            assert!(session.contains(&format!("\"<!-- {marker} -->\"")), "{marker}");
        }
    }

    /// Shift+volume keys (issue #72): 1 % steps, labelled as such, on keys
    /// nothing else ships.
    #[test]
    fn fine_volume_keys_are_media_shortcuts_on_free_keys() {
        let command = |c: &str| vec![("command".to_string(), c.to_string())];
        let action = tessel_core::session_keys::ACTION;
        for (name, text) in [("fine-volume-up", "Raise volume by 1%"), ("fine-volume-down", "Lower volume by 1%")] {
            assert_eq!(describe("Execute", &command(&format!("{action} {name}")), &[]), ("Media".into(), text.into(), vec![]));
            assert_eq!(describe("Execute", &command(&format!("tessel-audio --{name}")), &[]), ("Media".into(), text.into(), vec![]));
        }
        // The plain keys keep their labels.
        assert_eq!(describe("Execute", &command(&format!("{action} volume-up")), &[]).1, "Raise volume");
        assert_eq!(describe("Execute", &command("tessel-audio --volume-down"), &[]).1, "Lower volume");
        let suite: Vec<String> = tessel_core::session_keys::keybindings().into_iter().map(|(key, ..)| key).collect();
        let fine = [normalize("S-XF86AudioRaiseVolume"), normalize("S-XF86AudioLowerVolume")];
        assert_eq!(suite.iter().filter(|key| fine.contains(&normalize(key))).count(), 2);
        let shipped = default_keybinds_from(Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../wc/docs/rc.xml.all")));
        let others = tessel_tiling::bindings::BINDINGS.iter().map(|b| b.key.clone()).chain(shipped.into_iter().map(|(key, _)| key));
        for key in others {
            assert!(!fine.contains(&normalize(&key)), "{key}");
        }
    }

    /// Move window to another monitor (MoveToOutput): its shipped keys are
    /// tessel-wc defaults in the Windows group, and they move like any default.
    #[test]
    fn move_to_another_monitor_is_a_window_shortcut() {
        let shipped = default_keybinds_from(Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../wc/docs/rc.xml.all")));
        let fallback = default_keybinds_from(Path::new("/nonexistent/rc.xml.all"));
        // The fallback table is tessel-wc's built-in defaults, as rc.xml.all lists them.
        assert_eq!(fallback.iter().map(|(k, a)| (k.clone(), action_key(a))).collect::<Vec<_>>(),
                   shipped.iter().map(|(k, a)| (k.clone(), action_key(a))).collect::<Vec<_>>());
        for (key, direction, text) in [("W-C-S-Left", "left", "Move window to the monitor on the left"),
                                       ("W-C-S-Right", "right", "Move window to the monitor on the right"),
                                       ("W-C-S-Up", "up", "Move window to the monitor above"),
                                       ("W-C-S-Down", "down", "Move window to the monitor below")] {
            let (_, actions) = shipped.iter().find(|(k, _)| k == key).unwrap_or_else(|| panic!("{key} is not shipped"));
            assert_eq!(actions, &vec![move_to_output(direction, "")]);
            let items = collect(b"<labwc_config><keyboard><default/></keyboard></labwc_config>", &tiling(), Some(&shipped)).unwrap();
            let item = items.iter().find(|i| i.key == key).unwrap();
            assert_eq!((item.group.as_str(), item.description.as_str(), item.source.as_str(), item.editable(), item.active),
                       ("Windows", text, "default", true, true));
        }
        // tessel-wc's own defaults leave Super+Shift+Left/Right (tessel-configure-session's
        // previous/next monitor, tiling's swap tiles) alone.
        assert!(!shipped.iter().any(|(k, _)| normalize(k) == normalize("W-S-Left") || normalize(k) == normalize("W-S-Right")));
        // Nor does tiling or tessel-configure-session's block use the new keys.
        let new_keys = ["W-C-S-Left", "W-C-S-Right", "W-C-S-Up", "W-C-S-Down"].map(normalize);
        let others = tessel_tiling::bindings::BINDINGS.iter().map(|b| b.key.clone())
            .chain(tessel_core::session_keys::keybindings().into_iter().map(|(key, ..)| key));
        for key in others {
            assert!(!new_keys.contains(&normalize(&key)), "{key}");
        }
        let attributes = |pairs: &[(&str, &str)]| pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect::<Vec<_>>();
        assert_eq!(describe("MoveToOutput", &attributes(&[("direction", "Up")]), &[]).1, "Move window to the monitor above");
        assert_eq!(describe("MoveToOutput", &attributes(&[("direction", "down"), ("wrap", "yes")]), &[]).1, "Move window to the monitor below");
        assert_eq!(describe("MoveToOutput", &attributes(&[("output", "DP-2"), ("direction", "left")]), &[]),
                   ("Windows".into(), "Move window to monitor {value1}".into(), vec![("value1".into(), "DP-2".into())]));
        assert_eq!(describe("MoveToOutput", &[], &[]), ("Windows".into(), "Move window to another monitor".into(), vec![]));
        assert_eq!(move_to_output("up", "HDMI-A-1"), Action::new("MoveToOutput", &[("output", "HDMI-A-1")]));
    }

    /// Issue #115: the next and previous monitor (by connector name, wrapping)
    /// can be added on other keys too; tessel-wc's own defaults have no key
    /// for them (tessel-configure-session's block does, see below).
    #[test]
    fn next_and_previous_monitor_can_be_added() {
        assert_eq!(move_to_output("next", ""), Action::new("MoveToOutput", &[("direction", "next")]));
        assert_eq!(move_to_output("previous", ""), Action::new("MoveToOutput", &[("direction", "previous")]));
        let attributes = |pairs: &[(&str, &str)]| pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect::<Vec<_>>();
        assert_eq!(describe("MoveToOutput", &attributes(&[("direction", "next")]), &[]),
                   ("Windows".into(), "Move window to the next monitor".into(), vec![]));
        assert_eq!(describe("MoveToOutput", &attributes(&[("direction", "Previous")]), &[]).1, "Move window to the previous monitor");
        let shipped = default_keybinds_from(Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../wc/docs/rc.xml.all")));
        assert!(!shipped.iter().any(|(_, actions)| actions.iter().any(|a| a.attributes.iter()
            .any(|(n, v)| n == "direction" && (v == "next" || v == "previous")))));
        let (path, store, _reloads, _env) = store_on(&suite_rc(), "shortcut-next-monitor");
        store.add_actions(&[move_to_output("next", "")], "W-C-A-Right", None).unwrap();
        store.add_actions(&[move_to_output("previous", "")], "W-C-A-Left", None).unwrap();
        let written = text(&path);
        assert!(written.contains("<keybind key=\"W-C-A-Right\"><action name=\"MoveToOutput\" direction=\"next\"/></keybind>\n    \
                                  <keybind key=\"W-C-A-Left\"><action name=\"MoveToOutput\" direction=\"previous\"/></keybind>"), "{written}");
        let next = find(&store, "W-C-A-Right");
        assert_eq!((next.group.as_str(), next.translated(), next.custom(), next.editable()),
                   ("Windows", "Move window to the next monitor".to_owned(), true, true));
        assert_eq!(find(&store, "W-C-A-Left").translated(), "Move window to the previous monitor");
        for key in ["W-C-A-Right", "W-C-A-Left"] {
            store.remove(&find(&store, key), None).unwrap();
        }
        assert_eq!(text(&path), suite_rc());
    }

    /// Issues #115, #114 and #126: the suite block's Super+Shift+Left/Right
    /// (previous/next monitor), Super+Shift+T (snap layout editor) and
    /// Super+Shift+W (Activities) are listed by name, move and reset like any
    /// suite row; tiling's swap keys take Super+Shift+Left/Right while it is
    /// on, and the monitor rows are listed as off then.
    #[test]
    fn monitor_snap_editor_and_activities_keys_are_suite_shortcuts() {
        let items = collect(suite_rc().as_bytes(), &tiling(), Some(&defaults())).unwrap();
        let get = |key: &str| items.iter().find(|i| i.key == key && !i.shadowed).unwrap_or_else(|| panic!("{key}")).clone();
        for (key, group, text) in [("W-S-Left", "Windows", "Move window to the previous monitor"),
                                   ("W-S-Right", "Windows", "Move window to the next monitor"),
                                   ("W-S-t", "Windows", "Open the snap layout editor"),
                                   ("W-S-w", "Windows", "Show all open windows (Activities)")] {
            let item = get(key);
            assert_eq!((item.group.as_str(), item.translated(), item.source.as_str(), item.default_key.as_str(), item.active, item.editable()),
                       (group, text.to_owned(), "user", key, true, true), "{key}");
        }
        // Tiling on, with its swap keys: they win, and the monitor rows stay listed, off.
        let swap = tessel_tiling::bindings::BINDINGS.iter().filter(|b| ["W-S-Left", "W-S-Right", "W-w"].contains(&b.key.as_str()))
            .map(|b| format!("<keybind key=\"{}\"><action name=\"Tiling\" command=\"{}\"/></keybind>\n    ", b.key, b.command)).collect::<String>();
        assert_eq!((swap.matches("swap").count(), swap.matches("park").count()), (2, 1), "{swap}");
        let on = suite_rc().replace("<!-- Tessel Tiling keyboard end -->", &format!("{swap}<!-- Tessel Tiling keyboard end -->"));
        let items = collect(on.as_bytes(), &tiling_bindings(), Some(&defaults())).unwrap();
        for (key, text, swapped) in [("W-S-Left", "Move window to the previous monitor", "Swap window left"),
                                     ("W-S-Right", "Move window to the next monitor", "Swap window right")] {
            let now: Vec<_> = items.iter().filter(|i| i.key == key).collect();
            assert_eq!(now.len(), 2, "{key}: {now:?}");
            let tiled = now.iter().find(|i| !i.shadowed).unwrap();
            assert_eq!((tiled.source.as_str(), tiled.translated(), tiled.active), ("tiling", swapped.to_owned(), true));
            let off = now.iter().find(|i| i.shadowed).unwrap();
            assert_eq!((off.translated(), off.active, off.editable()), (text.to_owned(), false, true));
        }
        // Super+W is tiling's (park window) alone; Activities stays on Super+Shift+W and works.
        let park: Vec<_> = items.iter().filter(|i| i.key == "W-w").map(|i| (i.source.as_str(), i.translated(), i.shadowed)).collect();
        assert_eq!(park, [("tiling", "Park window (keep the application running)".to_owned(), false)]);
        let activities = items.iter().find(|i| i.key == "W-S-w").unwrap();
        assert!(activities.active && !activities.shadowed);
        // Moved and reset like any row of the block.
        let (path, store, reloads, _env) = store_on(&suite_rc(), "shortcut-suite-new-keys");
        for (key, other) in [("W-S-Left", "W-C-A-Left"), ("W-S-t", "W-C-A-t"), ("W-S-w", "W-C-A-w")] {
            store.rebind(&find(&store, key), other, None).unwrap();
            let moved = find(&store, other);
            assert!(moved.changed() && moved.default_key == key, "{moved:?}");
            assert!(!store.load().unwrap().iter().any(|i| i.key == key && i.source == "user"), "{key} still bound");
            assert_eq!(store.reset(&moved, None).unwrap(), None);
            assert_eq!(text(&path), suite_rc(), "{key}");
        }
        assert_eq!(*reloads.borrow(), 6);
    }

    #[test]
    fn move_to_another_monitor_can_be_added_moved_and_removed() {
        let (path, mut store, reloads, _env) = store_on(&suite_rc(), "shortcut-monitor");
        let mut labwc = store.defaults.clone().unwrap();
        labwc.push(("W-C-S-Left".into(), vec![move_to_output("left", "")]));
        store.defaults = Some(labwc);
        // A key in use is refused, a default's key may be taken over.
        assert!(store.add_actions(&[move_to_output("up", "")], "W-x", None).unwrap_err().is_value());
        assert!(store.add_actions(&[], "W-C-S-Up", None).unwrap_err().is_value());
        assert!(store.add_actions(&[Action::new("Move To", &[])], "W-C-S-Up", None).unwrap_err().is_value());
        assert_eq!((text(&path), *reloads.borrow()), (suite_rc(), 0));
        store.add_actions(&[move_to_output("up", "")], "W-C-S-Up", None).unwrap();
        store.add_actions(&[move_to_output("", "DP-2")], "W-C-S-2", None).unwrap();
        assert_eq!(*reloads.borrow(), 2);
        let written = text(&path);
        assert!(written.contains("<!-- Tessel custom shortcuts begin -->\n    <keybind key=\"W-C-S-Up\"><action name=\"MoveToOutput\" \
                                  direction=\"up\" wrap=\"yes\"/></keybind>\n    <keybind key=\"W-C-S-2\"><action name=\"MoveToOutput\" \
                                  output=\"DP-2\"/></keybind>\n    <!-- Tessel custom shortcuts end -->"), "{written}");
        let up = find(&store, "W-C-S-Up");
        assert_eq!((up.group.as_str(), up.translated(), up.custom(), up.editable(), up.name.as_str()),
                   ("Windows", "Move window to the monitor above".to_owned(), true, true, ""));
        assert_eq!(find(&store, "W-C-S-2").formatted(), "Move window to monitor DP-2");
        // Its key changes in place (other attributes stay), and it can be removed.
        store.rebind(&up, "W-C-S-Down", None).unwrap();
        assert!(text(&path).contains("<keybind key=\"W-C-S-Down\"><action name=\"MoveToOutput\" direction=\"up\" wrap=\"yes\"/>"));
        // The shipped default moves like any tessel-wc default; its wrap attribute goes along.
        store.rebind(&find(&store, "W-C-S-Left"), "W-A-S-Left", None).unwrap();
        assert!(text(&path).contains("<keybind key=\"W-C-S-Left\"/>\n    <keybind key=\"W-A-S-Left\" tesselDefault=\"W-C-S-Left\">\
                                      <action name=\"MoveToOutput\" direction=\"left\" wrap=\"yes\"/></keybind>"), "{}", text(&path));
        let moved = find(&store, "W-A-S-Left");
        assert!(moved.changed() && moved.group == "Windows");
        assert!(store.reset(&moved, None).unwrap().is_none());
        for key in ["W-C-S-Down", "W-C-S-2"] {
            store.remove(&find(&store, key), None).unwrap();
        }
        assert_eq!(text(&path), suite_rc());
    }

    #[test]
    fn applications_launch_by_their_desktop_id() {
        assert_eq!(launch_command("org.mozilla.firefox.desktop"), "gtk4-launch org.mozilla.firefox.desktop");
        assert_eq!(launch_command("kde-org.kde.dolphin.desktop"), "gtk4-launch kde-org.kde.dolphin.desktop");
        assert_eq!(launch_command("my app;$HOME.desktop"), "gtk4-launch 'my app;$HOME.desktop'");
        assert_eq!(launch_command("a'b.desktop"), "gtk4-launch 'a'\"'\"'b.desktop'");
    }
}
