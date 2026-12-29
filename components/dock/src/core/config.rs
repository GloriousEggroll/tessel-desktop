//! Persistent dock preferences and the read-only Cairo launcher migration
//! (port of dock_config.py; contract §8 "DockConfig schema").
//!
//! API:
//! - [`DockConfig`]: every Python field with the Python name, type and default
//!   (`Default`), `Clone + PartialEq + Debug`. Dict fields are [`OrderedMap`]s
//!   (insertion order = Python dict order; equality ignores order).
//! - [`DockConfig::from_value`] = `DockConfig.from_dict` (same validation
//!   order and error texts), [`DockConfig::to_value`] = `asdict` (dataclass
//!   field order), [`DockConfig::to_saved_value`] = `{"version": 1, **asdict}`.
//! - [`field_names`] (dataclass order), `effective_*`, [`DockConfig::is_group_visible`],
//!   [`DockConfig::uses_separate_app_dock`], [`DockConfig::for_app_dock`], [`DockConfig::for_monitor`].
//! - [`ConfigStore`]: `new(path)`, `default()` / [`default_path`]
//!   (`$XDG_CONFIG_HOME/tessel-dock/config.json`), `load(catalog, cairo_dir)` (never
//!   writes; sets `error` on a bad file and returns defaults), `save(&config)`
//!   (validates, atomic `.dock-settings-*` + fsync + replace, indent 2,
//!   `ensure_ascii=False`, trailing newline), [`save_bytes`] for the exact bytes.
//! - [`cairo_pins`], [`initial_pins`], [`PinCatalog`] (implemented by `AppCatalog`).
//! - `favorites` (issue #104): the application menu's Favorites, a list of
//!   its own beside `pins`. Settings without the key load with a copy of the
//!   pins (the menu used to show the pins); a missing file seeds both lists
//!   with the initial pins. Never patched through the settings API, never in
//!   layout presets, like `pins`.
//! - [`group_default_visible`] / [`GROUPS_OFF_BY_DEFAULT`] (Media starts off), [`DockConfig::media_enabled`].
//! - [`LEGACY_TRAY_GROUP`]: `system_tray`, merged into `service_apps` (the
//!   system tray). Loading accepts it in `group_visibility` (shown = either was
//!   shown) and in `group_layouts` (see `group_layout::validate_layouts`);
//!   saving never writes it.
//! - [`TRAY_ICON_SIZES`] / [`DEFAULT_TRAY_ICON_SIZE`]: the system tray's icon
//!   size choice (`tray_icon_size`: small = the original sizes, medium (the
//!   default, also for configs saved before the key existed), large).
//! - Bar size (Tessel addition): `bar_height` (0 = automatic) and
//!   `icon_size_follows_bar`; [`DockConfig::sized_bar_height`], [`bar_icon_size`],
//!   [`DockConfig::for_sized_bar`] (the bar surface's copy), [`migrate_bar_height`]
//!   (untouched Tessel/Win bars saved before the keys take the layouts' new size on load).
//! - Constants [`GROUPS`], [`CORNERS`], [`DEFAULT_APPS`], [`ALWAYS_VISIBLE_APPS`], [`BORDER_SIDES`].

use std::path::{Path, PathBuf};

use serde_json::{Map, Value};
use tessel_core::pyfmt::{json_dumps, JsonStyle};

use super::group_layout::{self, Layout, Layouts};
use super::ordered::OrderedMap;

pub const GROUPS: &[(&str, &str)] = &[
    ("app_menu", "Application menu"),
    // The Search button and its flyout (`ui::search`).
    ("search", "Search"),
    ("pinned", "Pinned applications"),
    ("running", "Open windows"),
    ("files", "Home and Trash"),
    ("workspaces", "Workspaces"),
    ("media", "Media"),
    // The system tray: tray applications and the built-in applets, with
    // "More apps" for the hidden ones. The id is the old applets group's.
    ("service_apps", "System tray"),
    ("weather", "Weather"),
    ("clock", "Time and date"),
    // The Notifications applet as a button of its own, outside the system
    // tray (which then leaves it out).
    ("notifications", "Notifications"),
    ("session", "Session manager"),
    // Minimize / restore windows as a button of its own; unlike
    // Notifications the system tray keeps its applet too.
    ("showdesktop", "Minimize / restore windows"),
    ("activities", "Activities"),
    ("focused_title", "Focused window title"),
];

/// The old separate tray group, merged into `service_apps`. Saved settings and
/// layout files may still name it; it is read and never written.
pub const LEGACY_TRAY_GROUP: &str = "system_tray";

/// Groups that are off until the user turns them on. Media also stops the
/// dock watching media players while it is off.
pub const GROUPS_OFF_BY_DEFAULT: &[&str] = &["media", "search", "notifications", "showdesktop"];

/// Whether a group is shown when the settings do not say.
pub fn group_default_visible(name: &str) -> bool {
    !GROUPS_OFF_BY_DEFAULT.contains(&name)
}

pub const CORNERS: &[(&str, &str)] =
    &[("top_left", "Top left"), ("top_right", "Top right"), ("bottom_left", "Bottom left"), ("bottom_right", "Bottom right")];

pub const DEFAULT_APPS: &[(&str, &str)] = &[
    ("idle_inhibitor", "Keep Awake"),
    ("screen_record", "Screen Record"),
    ("notifications", "Notifications"),
    ("power", "Power"),
    ("battery", "Battery"),
    ("capslock", "Caps Lock"),
    ("bluetooth", "Bluetooth"),
    ("tiling", "Window Tiling"),
    ("keyboard", "On-screen Keyboard"),
    ("network", "Network"),
    ("discovery", "Discover Network Devices"),
    ("printers", "Printers"),
    ("audio", "Sound"),
    ("brightness", "Displays"),
    ("showdesktop", "Minimize / restore windows"),
];
/// The applets shown in the panel itself, not behind More apps, while they have
/// something to show (Battery only where there is a battery to report).
pub const ALWAYS_VISIBLE_APPS: &[&str] = &["idle_inhibitor", "capslock", "network", "battery", "audio", "brightness", "showdesktop"];
pub const BORDER_SIDES: &[&str] = &["top", "bottom", "left", "right"];
/// System tray icon sizes (`tray_icon_size`), smallest first. Small is the
/// size the tray always had; see `ui::indicators::system_tray_icon_size`.
pub const TRAY_ICON_SIZES: &[(&str, &str)] = &[("small", "Small"), ("medium", "Medium"), ("large", "Large")];
/// New users, and configs saved before the setting existed, get Medium.
pub const DEFAULT_TRAY_ICON_SIZE: &str = "medium";
/// The buttons of the `files` group (`utility_items`), in their fixed order.
/// A button that is left out gives its windows back to the taskbar.
pub const UTILITY_ITEMS: &[(&str, &str)] = &[("home", "Home folder"), ("settings", "Global Settings"), ("trash", "Trash")];
/// How the panel shows workspaces (`workspace_indicator`): a dot each with
/// the current one drawn as a wider pill, or their names.
pub const WORKSPACE_INDICATORS: &[(&str, &str)] = &[("dots", "Dots"), ("names", "Names")];
/// New users, and configs saved before the setting existed, get dots.
pub const DEFAULT_WORKSPACE_INDICATOR: &str = "dots";
/// How a hovered panel button shows (`hover_style`): the faint background it
/// always had, a stronger one, an outline ring, or the application icon
/// popping up a little (see `ui::surface`).
pub const HOVER_STYLES: &[(&str, &str)] = &[("subtle", "Subtle"), ("strong", "Strong"), ("outline", "Outline"), ("pop", "Icon pop")];
/// New users, and configs saved before the setting existed, get the faint one.
pub const DEFAULT_HOVER_STYLE: &str = "subtle";
/// How far magnification reaches from the pointer (`magnification_spread`):
/// several neighbours, the nearest ones, or only the icon under the pointer.
pub const MAGNIFICATION_SPREADS: &[(&str, &str)] = &[("wide", "Wide"), ("narrow", "Narrow"), ("single", "Hovered icon only")];
/// New users, and configs saved before the setting existed, keep the wide spread.
pub const DEFAULT_MAGNIFICATION_SPREAD: &str = "wide";
/// What the application menu button and the Super key open
/// (`app_menu_style`): the menu with categories, or a Start menu (pinned
/// applications above an alphabetical list, see `ui::app_menu::start`).
pub const APP_MENU_STYLES: [(&str, &str); 2] = [("categories", "Categories"), ("start", "Start menu")];
/// New users, and configs saved before the setting existed, get the categories.
pub const DEFAULT_APP_MENU_STYLE: &str = "categories";
/// Where the application menu opens (`app_menu_position`): centred on the
/// screen, or at its button like a classic Start menu (its leading edge at
/// the button's, kept on screen; beside the panel on a left or right edge).
pub const APP_MENU_POSITIONS: [(&str, &str); 2] = [("center", "Centered on the screen"), ("button", "At the menu button")];
/// New users, and configs saved before the setting existed, keep it centred.
pub const DEFAULT_APP_MENU_POSITION: &str = "center";
/// What a middle click on an application icon does (`middle_click`).
pub const MIDDLE_CLICKS: [(&str, &str); 4] = [("none", "Do nothing"), ("new_window", "Open a new window"),
    ("close_window", "Close the window used last"), ("close_all", "Close all windows")];
pub const DEFAULT_MIDDLE_CLICK: &str = "none";
const EDGES: &[&str] = &["top", "bottom", "left", "right"];
const ALIGNMENTS: &[&str] = &["start", "center", "end"];

/// Remembers that `hover_scale` was a JSON integer (Python keeps `1`, not
/// `1.0`, when it re-saves). Always compares equal, like `1 == 1.0`.
#[derive(Clone, Copy, Debug, Default)]
pub struct IntHint(pub bool);

impl PartialEq for IntHint {
    fn eq(&self, _other: &Self) -> bool {
        true
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct DockConfig {
    pub pins: Vec<String>,
    /// The application menu's Favorites (issue #104), in their order: its own
    /// list, not the dock's pins. Settings saved before the key existed start
    /// with a copy of the pins (see [`DockConfig::from_value`]).
    pub favorites: Vec<String>,
    pub mode: String,
    pub separate_app_dock: bool,
    pub app_dock_edge: String,
    pub app_dock_expand: bool,
    pub app_dock_icon_size: i64,
    pub app_dock_gap: i64,
    pub app_dock_float_mode: bool,
    pub app_dock_rounded_corners: bool,
    pub app_dock_transparency: i64,
    pub app_dock_transparency_enabled: bool,
    pub app_dock_frosted: bool,
    pub app_dock_frost_strength: i64,
    pub app_dock_match_wallpaper: bool,
    pub app_dock_background_color: String,
    pub app_dock_auto_hide: bool,
    pub app_dock_shine: bool,
    pub app_dock_shadow: bool,
    /// `{}` (automatic expanded/compact defaults) or all three positions.
    pub app_dock_group_layout: Layout,
    pub application_display: String,
    pub always_show_tray: Vec<String>,
    pub always_visible_apps: Vec<String>,
    /// System tray icon size: one of [`TRAY_ICON_SIZES`].
    pub tray_icon_size: String,
    /// One of [`WORKSPACE_INDICATORS`].
    pub workspace_indicator: String,
    /// Which of [`UTILITY_ITEMS`] the `files` group shows.
    pub utility_items: Vec<String>,
    pub group_layouts: Layouts,
    pub edge: String,
    pub alignment: String,
    pub monitor: String,
    /// monitor name → `{"edge"?: …, "alignment"?: …}`.
    pub monitor_overrides: OrderedMap<OrderedMap<String>>,
    /// Tessel addition (issue #109): monitor name (connector) → the monitor's
    /// identity (make, model and serial of its output description) for the
    /// names used by `monitor`, `monitor_overrides` and `hot_corners`, so
    /// they follow the monitor to another connector ([`DockConfig::follow_monitors`]).
    pub monitor_displays: OrderedMap<String>,
    pub icon_size: i64,
    pub gap: i64,
    pub hover_scale: f64,
    #[doc(hidden)]
    pub hover_scale_int: IntHint,
    pub magnification: bool,
    pub compact_bar: bool,
    /// A bar's height in logical pixels (its width on a left or right edge);
    /// 0 = automatic, as tall as its contents. See [`DockConfig::sized_bar_height`].
    pub bar_height: i64,
    /// Icons scale with the bar's height ("Scale with the bar") instead of
    /// using `icon_size` ("Fixed size"). See [`bar_icon_size`].
    pub icon_size_follows_bar: bool,
    /// Draw the bar's start, center and end as separate islands.
    pub bar_islands: bool,
    /// Keep the middle of a top bar clear of a MacBook's camera notch:
    /// `auto`, `always` or `never` (see `core::notch`).
    pub notch_avoidance: String,
    pub transparency: i64,
    pub transparency_enabled: bool,
    pub frosted: bool,
    pub frost_strength: i64,
    pub apps_transparency: i64,
    pub apps_transparency_enabled: bool,
    pub apps_frosted: bool,
    pub apps_frost_strength: i64,
    pub apps_rounded_corners: bool,
    pub window_buttons_left: bool,
    pub colored_window_buttons: bool,
    pub window_shadows: bool,
    pub match_wallpaper: bool,
    pub background_color: Option<String>,
    /// Chosen accent (`#rrggbb`) for the dock, our apps, GTK and title bars
    /// while Match wallpaper colors is off; `None` is the built-in accent.
    pub accent_color: Option<String>,
    /// Chosen window background (`#rrggbb`) for our apps, GTK and title bars
    /// while Match wallpaper colors is off; `None` is the built-in background.
    pub apps_background_color: Option<String>,
    pub rounded_corners: bool,
    pub float_mode: bool,
    pub bar_rounded_corners: bool,
    pub bar_float_mode: bool,
    pub bar_border_enabled: bool,
    pub bar_border_sides: Vec<String>,
    pub bar_border_color: String,
    /// Legacy key name; now means "keep behind windows" for all overlap.
    pub hide_on_fullscreen: bool,
    pub menu_hotkey_fullscreen: bool,
    /// The session buttons (lock, log out, sleep, restart, power off) in the
    /// application menu's bottom corner.
    pub app_menu_session: bool,
    /// One of [`APP_MENU_STYLES`].
    pub app_menu_style: String,
    /// One of [`APP_MENU_POSITIONS`].
    pub app_menu_position: String,
    /// What a middle click on an application icon does, one of [`MIDDLE_CLICKS`].
    pub middle_click: String,
    pub group_visibility: OrderedMap<bool>,
    pub hot_corners: OrderedMap<Vec<String>>,
    pub hot_corner_delay_ms: i64,
    pub auto_hide: bool,
    pub reveal_delay_ms: i64,
    pub hide_delay_ms: i64,
    /// A dock kept behind windows reveals only when the pointer touches the
    /// screen edge, not anywhere over its area. An auto-hiding (or
    /// window-dodging) dock always reveals only at the edge.
    pub reveal_at_edge: bool,
    /// Dodge windows: the dock stays shown while no window overlaps it and
    /// hides (as auto-hide does) while one does. Never reserves space.
    pub dodge_windows: bool,
    /// The dock keeps maximized windows and desktop icons clear of it while it
    /// stays on screen. An auto-hiding dock never reserves space.
    pub reserve_space: bool,
    /// One of [`HOVER_STYLES`].
    pub hover_style: String,
    /// One of [`MAGNIFICATION_SPREADS`].
    pub magnification_spread: String,
    /// The Desktop Layout preset applied last (its file name without
    /// `.layout`, e.g. `tessel`); "" when none was. Reset layout returns to
    /// that preset's group placement.
    pub layout_preset: String,
}

const FIELD_NAMES: &[&str] = &[
    "pins", "favorites", "mode", "separate_app_dock", "app_dock_edge", "app_dock_expand", "app_dock_icon_size", "app_dock_gap",
    "app_dock_float_mode", "app_dock_rounded_corners", "app_dock_transparency", "app_dock_transparency_enabled",
    "app_dock_frosted", "app_dock_frost_strength", "app_dock_match_wallpaper", "app_dock_background_color",
    "app_dock_auto_hide", "app_dock_shine", "app_dock_shadow", "app_dock_group_layout", "application_display", "always_show_tray",
    "always_visible_apps", "tray_icon_size", "workspace_indicator", "utility_items", "group_layouts", "edge", "alignment", "monitor", "monitor_overrides", "monitor_displays", "icon_size", "gap",
    "hover_scale", "magnification", "compact_bar", "bar_height", "icon_size_follows_bar", "bar_islands", "notch_avoidance", "transparency", "transparency_enabled", "frosted", "frost_strength",
    "apps_transparency", "apps_transparency_enabled", "apps_frosted", "apps_frost_strength", "apps_rounded_corners",
    "window_buttons_left", "colored_window_buttons", "window_shadows", "match_wallpaper", "background_color",
    "accent_color", "apps_background_color", "rounded_corners", "float_mode", "bar_rounded_corners", "bar_float_mode", "bar_border_enabled", "bar_border_sides",
    "bar_border_color", "hide_on_fullscreen", "menu_hotkey_fullscreen", "app_menu_session", "app_menu_style", "app_menu_position", "middle_click", "group_visibility", "hot_corners",
    "hot_corner_delay_ms", "auto_hide", "reveal_delay_ms", "hide_delay_ms", "reveal_at_edge", "dodge_windows", "reserve_space", "hover_style",
    "magnification_spread", "layout_preset",
];

/// `DockConfig.__dataclass_fields__` in declaration order.
pub fn field_names() -> &'static [&'static str] {
    FIELD_NAMES
}

fn strings(values: &[&str]) -> Vec<String> {
    values.iter().map(|v| v.to_string()).collect()
}

impl Default for DockConfig {
    fn default() -> Self {
        Self {
            pins: Vec::new(),
            favorites: Vec::new(),
            mode: "dock".into(),
            separate_app_dock: false,
            app_dock_edge: "left".into(),
            app_dock_expand: true,
            app_dock_icon_size: 40,
            app_dock_gap: 8,
            app_dock_float_mode: false,
            app_dock_rounded_corners: false,
            app_dock_transparency: 5,
            app_dock_transparency_enabled: true,
            app_dock_frosted: false,
            app_dock_frost_strength: 50,
            app_dock_match_wallpaper: false,
            app_dock_background_color: "#38373a".into(),
            app_dock_auto_hide: false,
            app_dock_shine: false,
            app_dock_shadow: false,
            app_dock_group_layout: Layout::new(),
            application_display: "icons".into(),
            always_show_tray: Vec::new(),
            always_visible_apps: strings(ALWAYS_VISIBLE_APPS),
            tray_icon_size: DEFAULT_TRAY_ICON_SIZE.into(),
            workspace_indicator: DEFAULT_WORKSPACE_INDICATOR.into(),
            utility_items: UTILITY_ITEMS.iter().map(|(name, _)| name.to_string()).collect(),
            group_layouts: Layouts::new(),
            edge: "bottom".into(),
            alignment: "center".into(),
            monitor: "all".into(),
            monitor_overrides: OrderedMap::new(),
            monitor_displays: OrderedMap::new(),
            icon_size: 40,
            gap: 8,
            hover_scale: 1.0,
            hover_scale_int: IntHint(false),
            magnification: false,
            compact_bar: false,
            bar_height: 0,
            icon_size_follows_bar: false,
            bar_islands: false,
            notch_avoidance: super::notch::DEFAULT.into(),
            transparency: 5,
            transparency_enabled: true,
            frosted: false,
            frost_strength: 50,
            apps_transparency: 5,
            apps_transparency_enabled: false,
            apps_frosted: false,
            apps_frost_strength: 50,
            apps_rounded_corners: true,
            window_buttons_left: false,
            colored_window_buttons: false,
            window_shadows: true,
            match_wallpaper: false,
            background_color: None,
            accent_color: None,
            apps_background_color: None,
            rounded_corners: true,
            float_mode: true,
            bar_rounded_corners: false,
            bar_float_mode: false,
            bar_border_enabled: false,
            bar_border_sides: strings(BORDER_SIDES),
            bar_border_color: "#777777".into(),
            hide_on_fullscreen: true,
            menu_hotkey_fullscreen: false,
            app_menu_session: true,
            app_menu_style: DEFAULT_APP_MENU_STYLE.into(),
            app_menu_position: DEFAULT_APP_MENU_POSITION.into(),
            middle_click: DEFAULT_MIDDLE_CLICK.into(),
            group_visibility: GROUPS.iter().map(|(name, _)| (*name, group_default_visible(name))).collect(),
            hot_corners: OrderedMap::new(),
            hot_corner_delay_ms: 150,
            auto_hide: false,
            reveal_delay_ms: 120,
            hide_delay_ms: 500,
            reveal_at_edge: false,
            dodge_windows: false,
            reserve_space: true,
            hover_style: DEFAULT_HOVER_STYLE.into(),
            magnification_spread: DEFAULT_MAGNIFICATION_SPREAD.into(),
            layout_preset: String::new(),
        }
    }
}

fn is_int(value: &Value) -> bool {
    value.is_i64() || value.is_u64()
}

fn int_in(value: &Value, minimum: i64, maximum: i64) -> bool {
    value.as_i64().is_some_and(|n| (minimum..=maximum).contains(&n))
}

fn str_in(value: &Value, options: &[&str]) -> bool {
    value.as_str().is_some_and(|text| options.contains(&text))
}

fn has_control(text: &str) -> bool {
    text.chars().any(|c| (c as u32) < 32)
}

/// Python `version != 1` (where `True == 1 == 1.0`).
fn is_version_one(value: &Value) -> bool {
    match value {
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64() == Some(1.0),
        _ => false,
    }
}

pub fn valid_desktop_id(value: &str) -> bool {
    let length = value.chars().count();
    value.ends_with(".desktop")
        && length <= 512
        && length > ".desktop".len()
        && !value.contains('/')
        && !value.contains('\\')
        && !has_control(value)
}

pub fn valid_monitor_name(value: &str) -> bool {
    !tessel_core::pyjson::py_strip(value).is_empty() && value.chars().count() <= 256 && !has_control(value)
}

fn valid_monitor_value(value: &Value) -> bool {
    value.as_str().is_some_and(valid_monitor_name)
}

/// `list(dict.fromkeys(values))`.
fn dedupe(values: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut result: Vec<String> = Vec::new();
    for value in values {
        if !result.contains(&value) {
            result.push(value);
        }
    }
    result
}

/// The smallest and largest set bar height (`bar_height`; 0 is automatic).
pub const BAR_HEIGHT_MIN: i64 = 28;
pub const BAR_HEIGHT_MAX: i64 = 128;
/// The narrowest a left or right bar with a set size gets, so its two-line
/// clock still fits across it (`bar_height` is a side bar's width).
pub const SIDE_BAR_MIN_WIDTH: i64 = 48;
/// The height a bar whose icons scale with it uses while its height is automatic.
pub const SCALED_BAR_DEFAULT_HEIGHT: i64 = 40;
/// Room a sized bar leaves around an application icon across the bar: 2 px
/// of panel padding and 2 px of button padding on each side, the 1 px gap and
/// the 3 px running indicator under the icon.
pub const BAR_ICON_MARGIN: i64 = 12;
/// The smallest application icon a sized bar draws.
pub const BAR_ICON_MIN: i64 = 16;

/// The application icon size a bar `height` pixels tall draws: the height
/// minus [`BAR_ICON_MARGIN`] when icons scale with the bar (28 px in a 40 px
/// bar, 36 px in a 48 px one), else the fixed `icon_size`, made smaller only
/// where it would not fit.
pub fn bar_icon_size(height: i64, icon_size: i64, follows_bar: bool) -> i64 {
    let fits = (height - BAR_ICON_MARGIN).max(BAR_ICON_MIN);
    if follows_bar { fits } else { icon_size.min(fits) }
}

fn string_list(value: &Value) -> Vec<String> {
    value.as_array().map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect()).unwrap_or_default()
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

impl DockConfig {
    pub fn effective_transparency(&self) -> i64 {
        if self.transparency_enabled { self.transparency } else { 0 }
    }
    pub fn effective_frosted(&self) -> bool {
        self.frosted
    }
    pub fn effective_apps_transparency(&self) -> i64 {
        if self.apps_transparency_enabled { self.apps_transparency } else { 0 }
    }
    pub fn effective_apps_frosted(&self) -> bool {
        self.apps_frosted
    }
    pub fn effective_rounded_corners(&self) -> bool {
        if self.mode == "bar" { self.bar_rounded_corners } else { self.rounded_corners }
    }
    pub fn effective_float_mode(&self) -> bool {
        if self.mode == "bar" { self.bar_float_mode } else { self.float_mode }
    }
    pub fn is_group_visible(&self, name: &str) -> bool {
        self.group_visibility.get(name).copied().unwrap_or_else(|| group_default_visible(name))
    }
    /// The dock's media item is on: shown, and the dock follows media players.
    pub fn media_enabled(&self) -> bool {
        self.is_group_visible("media")
    }
    /// The bar is drawn as separate islands (start, center, end).
    pub fn uses_bar_islands(&self) -> bool {
        self.bar_islands && self.mode == "bar"
    }
    /// The height of a bar with a set size (its width on a left or right
    /// edge, at least [`SIDE_BAR_MIN_WIDTH`] there): `bar_height`, or
    /// [`SCALED_BAR_DEFAULT_HEIGHT`] while it is automatic and the icons scale
    /// with the bar; `None` for an automatic bar and for docks (which size to
    /// their icons).
    pub fn sized_bar_height(&self) -> Option<i64> {
        if self.mode != "bar" {
            return None;
        }
        let height = if self.bar_height > 0 {
            self.bar_height
        } else if self.icon_size_follows_bar {
            SCALED_BAR_DEFAULT_HEIGHT
        } else {
            return None;
        };
        Some(if matches!(self.edge.as_str(), "left" | "right") { height.max(SIDE_BAR_MIN_WIDTH) } else { height })
    }

    /// The bar's surface config: in a bar with a set height, `icon_size` is
    /// the size it really draws ([`bar_icon_size`]), so the status icons, the
    /// tray and everything sized from the icons follow it. Never saved.
    pub fn for_sized_bar(&self) -> DockConfig {
        match self.sized_bar_height() {
            Some(height) => DockConfig { icon_size: bar_icon_size(height, self.icon_size, self.icon_size_follows_bar), ..self.clone() },
            None => self.clone(),
        }
    }

    pub fn uses_separate_app_dock(&self) -> bool {
        self.separate_app_dock && self.mode == "bar" && self.edge == "top"
    }

    /// Derive the separate app dock's surface config without changing the bar.
    pub fn for_app_dock(&self) -> DockConfig {
        DockConfig {
            mode: "dock".into(),
            edge: self.app_dock_edge.clone(),
            alignment: "center".into(),
            application_display: "icons".into(),
            icon_size: self.app_dock_icon_size,
            gap: self.app_dock_gap,
            float_mode: self.app_dock_float_mode,
            rounded_corners: self.app_dock_rounded_corners,
            transparency: self.app_dock_transparency,
            transparency_enabled: self.app_dock_transparency_enabled,
            frosted: self.app_dock_frosted,
            frost_strength: self.app_dock_frost_strength,
            match_wallpaper: self.app_dock_match_wallpaper,
            background_color: Some(self.app_dock_background_color.clone()),
            auto_hide: self.app_dock_auto_hide,
            // Dodge windows is the bar's or dock's own mode.
            dodge_windows: false,
            // The app dock sizes to its own icons.
            bar_height: 0,
            icon_size_follows_bar: false,
            ..self.clone()
        }
    }

    /// Effective placement for one monitor; missing overrides inherit the
    /// global edge/alignment. The copy shares no mutable state.
    pub fn for_monitor(&self, name: &str) -> DockConfig {
        let mut config = self.clone();
        if let Some(override_) = self.monitor_overrides.get(name) {
            if let Some(edge) = override_.get("edge") {
                config.edge = edge.clone();
            }
            if let Some(alignment) = override_.get("alignment") {
                config.alignment = alignment.clone();
            }
        }
        config
    }

    /// The monitor names this configuration uses: `monitor` (unless `all` or
    /// `primary`), then `monitor_overrides`, then `hot_corners`, each once.
    fn monitor_names(&self) -> Vec<String> {
        let mut names: Vec<String> = Vec::new();
        let single = (!["all", "primary"].contains(&self.monitor.as_str())).then(|| self.monitor.clone());
        for name in single.into_iter().chain(self.monitor_overrides.keys().map(str::to_owned)).chain(self.hot_corners.keys().map(str::to_owned)) {
            if !names.contains(&name) {
                names.push(name);
            }
        }
        names
    }

    /// Issue #109: the same settings with every monitor name moved to the
    /// connector its monitor is on now and each name used by a connected
    /// monitor stamped with its identity, by the rules of
    /// `tessel_core::display_identity`. `screens` = (connector, identity) of
    /// every connected monitor. `None` when nothing changes.
    pub fn follow_monitors(&self, screens: &[(String, Option<String>)]) -> Option<DockConfig> {
        use tessel_core::display_identity::{plan, Change, Saved, Screen};
        let names = self.monitor_names();
        let saved: Vec<Saved> = names.iter().map(|name| Saved { key: name, identity: self.monitor_displays.get(name).map(String::as_str) }).collect();
        let screens: Vec<Screen> = screens.iter().map(|(connector, identity)| Screen { connector, identity: identity.as_deref() }).collect();
        let changes = plan(&saved, &screens);
        // Identities of names no longer used are dropped too.
        let stale = self.monitor_displays.keys().any(|key| !names.iter().any(|name| name == key));
        if changes.is_empty() && !stale {
            return None;
        }
        // old name → new name (None: removed), new name → identity
        let mut renamed: std::collections::HashMap<&str, Option<String>> = std::collections::HashMap::new();
        let mut identities: std::collections::HashMap<String, String> = std::collections::HashMap::new();
        for (index, name) in names.iter().enumerate() {
            let change = changes.iter().find(|(i, _)| *i == index).map(|(_, change)| change);
            let (new, identity) = match change {
                None => (Some(name.clone()), None),
                Some(Change::Drop) => (None, None),
                Some(Change::Set { key, identity }) => (Some(key.clone()), identity.clone()),
            };
            if let Some(new) = &new {
                if let Some(identity) = identity.or_else(|| self.monitor_displays.get(name).cloned()) {
                    identities.insert(new.clone(), identity);
                }
            }
            renamed.insert(name, new);
        }
        let new_name = |name: &str| renamed.get(name).cloned().unwrap_or_else(|| Some(name.to_owned()));
        let mut config = self.clone();
        if let Some(name) = names.first().filter(|name| **name == self.monitor) {
            // A selected monitor that cannot be named any more stays selected by its old name.
            config.monitor = new_name(name).unwrap_or_else(|| name.clone());
        }
        config.monitor_overrides = self.monitor_overrides.iter().filter_map(|(name, value)| Some((new_name(name)?, value.clone()))).collect();
        config.hot_corners = self.hot_corners.iter().filter_map(|(name, value)| Some((new_name(name)?, value.clone()))).collect();
        let used = config.monitor_names();
        config.monitor_displays = used.iter().filter_map(|name| Some((name.clone(), identities.get(name)?.clone()))).collect();
        (config != *self).then_some(config)
    }

    /// `asdict(config)`: every field in dataclass order.
    pub fn to_value(&self) -> Value {
        let mut map = Map::new();
        let mut put = |key: &str, value: Value| {
            map.insert(key.to_owned(), value);
        };
        put("pins", Value::from(self.pins.clone()));
        put("favorites", Value::from(self.favorites.clone()));
        put("mode", Value::from(self.mode.clone()));
        put("separate_app_dock", Value::from(self.separate_app_dock));
        put("app_dock_edge", Value::from(self.app_dock_edge.clone()));
        put("app_dock_expand", Value::from(self.app_dock_expand));
        put("app_dock_icon_size", Value::from(self.app_dock_icon_size));
        put("app_dock_gap", Value::from(self.app_dock_gap));
        put("app_dock_float_mode", Value::from(self.app_dock_float_mode));
        put("app_dock_rounded_corners", Value::from(self.app_dock_rounded_corners));
        put("app_dock_transparency", Value::from(self.app_dock_transparency));
        put("app_dock_transparency_enabled", Value::from(self.app_dock_transparency_enabled));
        put("app_dock_frosted", Value::from(self.app_dock_frosted));
        put("app_dock_frost_strength", Value::from(self.app_dock_frost_strength));
        put("app_dock_match_wallpaper", Value::from(self.app_dock_match_wallpaper));
        put("app_dock_background_color", Value::from(self.app_dock_background_color.clone()));
        put("app_dock_auto_hide", Value::from(self.app_dock_auto_hide));
        put("app_dock_shine", Value::from(self.app_dock_shine));
        put("app_dock_shadow", Value::from(self.app_dock_shadow));
        put("app_dock_group_layout", group_layout::layout_value(&self.app_dock_group_layout));
        put("application_display", Value::from(self.application_display.clone()));
        put("always_show_tray", Value::from(self.always_show_tray.clone()));
        put("always_visible_apps", Value::from(self.always_visible_apps.clone()));
        put("tray_icon_size", Value::from(self.tray_icon_size.clone()));
        put("workspace_indicator", Value::from(self.workspace_indicator.clone()));
        put("utility_items", Value::from(self.utility_items.clone()));
        put("group_layouts", group_layout::layouts_value(&self.group_layouts));
        put("edge", Value::from(self.edge.clone()));
        put("alignment", Value::from(self.alignment.clone()));
        put("monitor", Value::from(self.monitor.clone()));
        put(
            "monitor_overrides",
            Value::Object(
                self.monitor_overrides
                    .iter()
                    .map(|(name, o)| {
                        (name.to_owned(), Value::Object(o.iter().map(|(k, v)| (k.to_owned(), Value::from(v.clone()))).collect()))
                    })
                    .collect(),
            ),
        );
        put(
            "monitor_displays",
            Value::Object(self.monitor_displays.iter().map(|(k, v)| (k.to_owned(), Value::from(v.clone()))).collect()),
        );
        put("icon_size", Value::from(self.icon_size));
        put("gap", Value::from(self.gap));
        let integral = self.hover_scale_int.0 && self.hover_scale.fract() == 0.0 && self.hover_scale.abs() < 1e15;
        put(
            "hover_scale",
            if integral {
                Value::from(self.hover_scale as i64)
            } else {
                serde_json::Number::from_f64(self.hover_scale).map(Value::Number).unwrap_or(Value::Null)
            },
        );
        put("magnification", Value::from(self.magnification));
        put("compact_bar", Value::from(self.compact_bar));
        put("bar_height", Value::from(self.bar_height));
        put("icon_size_follows_bar", Value::from(self.icon_size_follows_bar));
        put("bar_islands", Value::from(self.bar_islands));
        put("notch_avoidance", Value::from(self.notch_avoidance.clone()));
        put("transparency", Value::from(self.transparency));
        put("transparency_enabled", Value::from(self.transparency_enabled));
        put("frosted", Value::from(self.frosted));
        put("frost_strength", Value::from(self.frost_strength));
        put("apps_transparency", Value::from(self.apps_transparency));
        put("apps_transparency_enabled", Value::from(self.apps_transparency_enabled));
        put("apps_frosted", Value::from(self.apps_frosted));
        put("apps_frost_strength", Value::from(self.apps_frost_strength));
        put("apps_rounded_corners", Value::from(self.apps_rounded_corners));
        put("window_buttons_left", Value::from(self.window_buttons_left));
        put("colored_window_buttons", Value::from(self.colored_window_buttons));
        put("window_shadows", Value::from(self.window_shadows));
        put("match_wallpaper", Value::from(self.match_wallpaper));
        put("background_color", self.background_color.clone().map(Value::from).unwrap_or(Value::Null));
        put("accent_color", self.accent_color.clone().map(Value::from).unwrap_or(Value::Null));
        put("apps_background_color", self.apps_background_color.clone().map(Value::from).unwrap_or(Value::Null));
        put("rounded_corners", Value::from(self.rounded_corners));
        put("float_mode", Value::from(self.float_mode));
        put("bar_rounded_corners", Value::from(self.bar_rounded_corners));
        put("bar_float_mode", Value::from(self.bar_float_mode));
        put("bar_border_enabled", Value::from(self.bar_border_enabled));
        put("bar_border_sides", Value::from(self.bar_border_sides.clone()));
        put("bar_border_color", Value::from(self.bar_border_color.clone()));
        put("hide_on_fullscreen", Value::from(self.hide_on_fullscreen));
        put("menu_hotkey_fullscreen", Value::from(self.menu_hotkey_fullscreen));
        put("app_menu_session", Value::from(self.app_menu_session));
        put("app_menu_style", Value::from(self.app_menu_style.clone()));
        put("app_menu_position", Value::from(self.app_menu_position.clone()));
        put("middle_click", Value::from(self.middle_click.clone()));
        put(
            "group_visibility",
            Value::Object(self.group_visibility.iter().map(|(k, v)| (k.to_owned(), Value::from(*v))).collect()),
        );
        put(
            "hot_corners",
            Value::Object(self.hot_corners.iter().map(|(k, v)| (k.to_owned(), Value::from(v.clone()))).collect()),
        );
        put("hot_corner_delay_ms", Value::from(self.hot_corner_delay_ms));
        put("auto_hide", Value::from(self.auto_hide));
        put("reveal_delay_ms", Value::from(self.reveal_delay_ms));
        put("hide_delay_ms", Value::from(self.hide_delay_ms));
        put("reveal_at_edge", Value::from(self.reveal_at_edge));
        put("dodge_windows", Value::from(self.dodge_windows));
        put("reserve_space", Value::from(self.reserve_space));
        put("hover_style", Value::from(self.hover_style.clone()));
        put("magnification_spread", Value::from(self.magnification_spread.clone()));
        put("layout_preset", Value::from(self.layout_preset.clone()));
        Value::Object(map)
    }

    /// The saved payload: `{"version": 1, **asdict(config)}`.
    pub fn to_saved_value(&self) -> Value {
        let mut map = Map::new();
        map.insert("version".into(), Value::from(1));
        if let Value::Object(fields) = self.to_value() {
            map.extend(fields);
        }
        Value::Object(map)
    }

    /// `DockConfig.from_dict(value)`: same checks, order and messages.
    pub fn from_value(value: &Value) -> Result<DockConfig, String> {
        let Some(input) = value.as_object() else {
            return Err("Dock settings must be an object.".into());
        };
        if let Some(version) = input.get("version") {
            if !is_version_one(version) {
                return Err("This dock settings version is not supported.".into());
            }
        }
        let mut known: Map<String, Value> =
            FIELD_NAMES.iter().filter_map(|k| input.get(*k).map(|v| (k.to_string(), v.clone()))).collect();
        for prefix in ["", "apps_"] {
            let strength = format!("{prefix}frost_strength");
            if !known.contains_key(&strength) && known.get(&format!("{prefix}frosted")) == Some(&Value::Bool(true)) {
                let copied = known.get(&format!("{prefix}transparency")).cloned().unwrap_or(Value::from(20));
                known.insert(strength, copied);
            }
        }
        // Media used to be an always-visible applet: keeping it there meant it was on.
        let mut legacy_media = false;
        if let Some(Value::Array(apps)) = known.get_mut("always_visible_apps") {
            legacy_media = apps.iter().any(|name| name.as_str() == Some("media"));
            apps.retain(|name| name.as_str() != Some("media"));
        }
        let saved_media = known.get("group_visibility").and_then(Value::as_object).is_some_and(|v| v.contains_key("media"));
        let legacy_media = legacy_media && !saved_media;
        // `cls(**known)`: defaults for missing fields, values untyped until checked.
        let mut c = match DockConfig::default().to_value() {
            Value::Object(map) => map,
            _ => unreachable!(),
        };
        // Issue #104: Favorites used to be the pins. Settings saved before
        // they were separate keep what the menu showed: a copy of the pins.
        if !known.contains_key("favorites") {
            if let Some(pins) = known.get("pins").cloned() {
                known.insert("favorites".into(), pins);
            }
        }
        for (key, value) in known {
            c.insert(key, value);
        }

        for name in ["background_color", "accent_color", "apps_background_color", "app_dock_background_color", "bar_border_color"] {
            let color = &c[name];
            if color.is_null() && ["background_color", "accent_color", "apps_background_color"].contains(&name) {
                continue;
            }
            let valid = color
                .as_str()
                .is_some_and(|s| s.chars().count() == 7 && s.starts_with('#') && s[1..].chars().all(|ch| ch.is_ascii_hexdigit()));
            if !valid {
                return Err("Choose a color in #RRGGBB format.".into());
            }
            let lowered = color.as_str().unwrap().to_lowercase();
            c.insert(name.into(), Value::from(lowered));
        }
        if !c["bar_border_enabled"].is_boolean() {
            return Err("Invalid bar border setting.".into());
        }
        let sides_valid = c["bar_border_sides"].as_array().is_some_and(|sides| sides.iter().all(|s| str_in(s, BORDER_SIDES)));
        if !sides_valid {
            return Err("Choose valid bar border sides: top, bottom, left or right.".into());
        }
        let sides = string_list(&c["bar_border_sides"]);
        let bar_border_sides: Vec<String> = BORDER_SIDES.iter().filter(|s| sides.iter().any(|x| x == *s)).map(|s| s.to_string()).collect();
        if !str_in(&c["mode"], &["dock", "bar"]) {
            return Err("Choose Dock or Bar mode.".into());
        }
        if !str_in(&c["app_dock_edge"], &["left", "right", "bottom"]) {
            return Err("Choose Left, Right or Bottom for the separate app dock.".into());
        }
        for name in [
            "separate_app_dock", "app_dock_expand", "app_dock_float_mode", "app_dock_rounded_corners",
            "app_dock_transparency_enabled", "app_dock_frosted", "app_dock_match_wallpaper", "app_dock_auto_hide",
            "app_dock_shine", "app_dock_shadow",
        ] {
            if !c[name].is_boolean() {
                return Err(format!("Invalid separate app dock setting: {name}."));
            }
        }
        if !str_in(&c["application_display"], &["icons", "title"]) {
            return Err("Choose application icons or the focused window title.".into());
        }
        let application_display = text(&c["application_display"]);
        let group_layouts = group_layout::validate_layouts(&c["group_layouts"], &application_display)?;
        let app_dock_expand = c["app_dock_expand"].as_bool().unwrap_or(true);
        let app_dock_group_layout = group_layout::validate_app_dock_layout(&c["app_dock_group_layout"], app_dock_expand)?;
        if !str_in(&c["edge"], EDGES) {
            return Err("Choose a screen edge for the dock.".into());
        }
        if !str_in(&c["alignment"], ALIGNMENTS) {
            return Err("Choose a valid dock alignment.".into());
        }
        if !valid_monitor_value(&c["monitor"]) {
            return Err("Choose a valid monitor.".into());
        }
        let Some(overrides) = c["monitor_overrides"].as_object() else {
            return Err("Monitor placement overrides must be an object.".into());
        };
        let mut monitor_overrides = OrderedMap::new();
        for (name, override_) in overrides {
            let Some(override_) = override_.as_object().filter(|_| valid_monitor_name(name)) else {
                return Err("Invalid monitor placement override.".into());
            };
            if override_.keys().any(|k| k != "edge" && k != "alignment") {
                return Err("Monitor overrides support only edge and alignment.".into());
            }
            if override_.get("edge").is_some_and(|edge| !str_in(edge, EDGES)) {
                return Err("Choose a valid screen edge for the monitor.".into());
            }
            if override_.get("alignment").is_some_and(|a| !str_in(a, ALIGNMENTS)) {
                return Err("Choose a valid alignment for the monitor.".into());
            }
            monitor_overrides.insert(name.clone(), override_.iter().map(|(k, v)| (k.clone(), text(v))).collect::<OrderedMap<String>>());
        }
        // Identities are only a hint: anything unusable is left out, never an error.
        let monitor_displays: OrderedMap<String> = c["monitor_displays"].as_object().map(|map| map.iter()
            .filter_map(|(name, identity)| Some((name.clone(), identity.as_str().filter(|i| valid_monitor_name(i))?.to_owned())))
            .filter(|(name, _)| valid_monitor_name(name))
            .collect()).unwrap_or_default();
        let Some(corners_map) = c["hot_corners"].as_object() else {
            return Err("Hot corners must map monitor names to enabled corners.".into());
        };
        let mut hot_corners = OrderedMap::new();
        for (monitor, corners) in corners_map {
            let Some(corners) = corners.as_array().filter(|_| valid_monitor_name(monitor)) else {
                return Err("Invalid monitor hot corner setting.".into());
            };
            if corners.iter().any(|corner| !corner.as_str().is_some_and(|s| CORNERS.iter().any(|(n, _)| *n == s))) {
                return Err("Choose a valid monitor corner.".into());
            }
            hot_corners.insert(monitor.clone(), dedupe(corners.iter().map(text)));
        }
        for (name, minimum, maximum) in [
            ("icon_size", 16, 128),
            ("gap", 0, 48),
            ("transparency", 0, 100),
            ("app_dock_icon_size", 16, 128),
            ("app_dock_gap", 0, 48),
            ("app_dock_transparency", 0, 100),
            ("app_dock_frost_strength", 0, 100),
            ("apps_transparency", 0, 100),
            ("frost_strength", 0, 100),
            ("apps_frost_strength", 0, 100),
            ("hot_corner_delay_ms", 100, 2000),
            ("reveal_delay_ms", 0, 5000),
            ("hide_delay_ms", 0, 5000),
        ] {
            if !is_int(&c[name]) || !int_in(&c[name], minimum, maximum) {
                return Err(format!("Invalid dock setting: {name}."));
            }
        }
        let hover = &c["hover_scale"];
        let hover_scale = hover.as_f64().filter(|h| h.is_finite() && (1.0..=2.0).contains(h));
        let Some(hover_scale) = hover_scale else {
            return Err("Invalid dock icon hover scale.".into());
        };
        let hover_scale_int = IntHint(is_int(hover));
        if !c["hide_on_fullscreen"].is_boolean() {
            return Err("Invalid window stacking setting.".into());
        }
        if !c["menu_hotkey_fullscreen"].is_boolean() {
            return Err("Invalid fullscreen application menu hotkey setting.".into());
        }
        if !c["app_menu_session"].is_boolean() {
            return Err("Invalid application menu session buttons setting.".into());
        }
        if !str_in(&c["app_menu_style"], &APP_MENU_STYLES.map(|(name, _)| name)) {
            return Err("Invalid application menu style.".into());
        }
        if !str_in(&c["app_menu_position"], &APP_MENU_POSITIONS.map(|(name, _)| name)) {
            return Err("Invalid application menu position.".into());
        }
        if !str_in(&c["middle_click"], &MIDDLE_CLICKS.map(|(name, _)| name)) {
            return Err("Invalid middle-click setting.".into());
        }
        let Some(visibility) = c["group_visibility"].as_object() else {
            return Err("Dock group visibility must be an object.".into());
        };
        if visibility.keys().any(|k| k != LEGACY_TRAY_GROUP && !GROUPS.iter().any(|(g, _)| g == k)) {
            return Err("Unknown dock group visibility setting.".into());
        }
        if visibility.values().any(|v| !v.is_boolean()) {
            return Err("Dock group visibility values must be true or false.".into());
        }
        let group_visibility: OrderedMap<bool> = GROUPS.iter().map(|(name, _)| {
            if *name == "media" && legacy_media {
                return (*name, true);
            }
            let saved = visibility.get(*name).and_then(Value::as_bool).unwrap_or_else(|| group_default_visible(name));
            // The merged system tray shows when either old group was shown.
            if *name == "service_apps" {
                if let Some(tray) = visibility.get(LEGACY_TRAY_GROUP).and_then(Value::as_bool) {
                    return (*name, saved || tray);
                }
            }
            (*name, saved)
        }).collect();
        if !c["auto_hide"].is_boolean() {
            return Err("Invalid automatic hiding setting.".into());
        }
        if !c["match_wallpaper"].is_boolean() {
            return Err("Invalid wallpaper color matching setting.".into());
        }
        for name in ["transparency_enabled", "frosted", "apps_transparency_enabled", "apps_frosted", "apps_rounded_corners"] {
            if !c[name].is_boolean() {
                return Err(format!("Invalid transparency setting: {name}."));
            }
        }
        if !is_int(&c["bar_height"])
            || !(c["bar_height"].as_i64() == Some(0) || int_in(&c["bar_height"], BAR_HEIGHT_MIN, BAR_HEIGHT_MAX)) {
            return Err(format!("Choose Automatic or a bar height from {BAR_HEIGHT_MIN} to {BAR_HEIGHT_MAX} pixels."));
        }
        for name in ["magnification", "compact_bar", "icon_size_follows_bar", "bar_islands", "window_buttons_left", "colored_window_buttons", "window_shadows"] {
            if !c[name].is_boolean() {
                return Err(format!("Invalid appearance setting: {name}."));
            }
        }
        if !c["rounded_corners"].is_boolean() {
            return Err("Invalid rounded corners setting.".into());
        }
        if !c["float_mode"].is_boolean() {
            return Err("Invalid float mode setting.".into());
        }
        if !c["bar_rounded_corners"].is_boolean() {
            return Err("Invalid Bar rounded corners setting.".into());
        }
        if !c["bar_float_mode"].is_boolean() {
            return Err("Invalid Bar float mode setting.".into());
        }
        let pins_valid = c["pins"].as_array().is_some_and(|pins| pins.iter().all(|p| p.as_str().is_some_and(valid_desktop_id)));
        if !pins_valid {
            return Err("Pinned applications must use desktop entry IDs.".into());
        }
        let favorites_valid = c["favorites"].as_array().is_some_and(|ids| ids.iter().all(|id| id.as_str().is_some_and(valid_desktop_id)));
        if !favorites_valid {
            return Err("Favorite applications must use desktop entry IDs.".into());
        }
        let tray_valid = c["always_show_tray"].as_array().is_some_and(|items| {
            items.len() <= 512
                && items.iter().all(|ident| {
                    ident.as_str().is_some_and(|s| {
                        !tessel_core::pyjson::py_strip(s).is_empty() && s.chars().count() <= 512 && !has_control(s)
                    })
                })
        });
        if !tray_valid {
            return Err("Always show tray applications must use valid application identifiers.".into());
        }
        let apps_valid = c["always_visible_apps"]
            .as_array()
            .is_some_and(|apps| apps.iter().all(|name| name.as_str().is_some_and(|s| DEFAULT_APPS.iter().any(|(n, _)| *n == s))));
        if !apps_valid {
            return Err("Always visible apps must use supported applet names.".into());
        }
        let tray_sizes: Vec<&str> = TRAY_ICON_SIZES.iter().map(|(name, _)| *name).collect();
        if !str_in(&c["tray_icon_size"], &tray_sizes) {
            return Err("Choose a small, medium or large system tray icon size.".into());
        }
        let workspace_choices: Vec<&str> = WORKSPACE_INDICATORS.iter().map(|(name, _)| *name).collect();
        if !str_in(&c["workspace_indicator"], &workspace_choices) {
            return Err("Choose Dots or Names for the workspace indicator.".into());
        }
        let utility_valid = c["utility_items"].as_array()
            .is_some_and(|items| items.iter().all(|name| name.as_str().is_some_and(|s| UTILITY_ITEMS.iter().any(|(n, _)| *n == s))));
        if !utility_valid {
            return Err("Choose Home, Settings or Trash for the Home and Trash group.".into());
        }
        let notch_choices: Vec<&str> = super::notch::CHOICES.iter().map(|(name, _)| *name).collect();
        if !str_in(&c["notch_avoidance"], &notch_choices) {
            return Err("Choose Automatic, Always or Never for avoiding the camera notch.".into());
        }
        for name in ["reveal_at_edge", "dodge_windows", "reserve_space"] {
            if !c[name].is_boolean() {
                return Err(format!("Invalid dock setting: {name}."));
            }
        }
        let hover_styles: Vec<&str> = HOVER_STYLES.iter().map(|(name, _)| *name).collect();
        if !str_in(&c["hover_style"], &hover_styles) {
            return Err("Choose Subtle, Strong, Outline or Icon pop for the hover style.".into());
        }
        let spreads: Vec<&str> = MAGNIFICATION_SPREADS.iter().map(|(name, _)| *name).collect();
        if !str_in(&c["magnification_spread"], &spreads) {
            return Err("Choose Wide, Narrow or Hovered icon only for the magnification spread.".into());
        }
        if !c["layout_preset"].as_str().is_some_and(|name| {
            name.len() <= 64 && name.chars().all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-' || ch == '_')
        }) {
            return Err("Invalid desktop layout name.".into());
        }
        let flag = |name: &str| c[name].as_bool().unwrap_or_default();
        let int = |name: &str| c[name].as_i64().unwrap_or_default();
        Ok(DockConfig {
            pins: dedupe(string_list(&c["pins"])),
            favorites: dedupe(string_list(&c["favorites"])),
            mode: text(&c["mode"]),
            separate_app_dock: flag("separate_app_dock"),
            app_dock_edge: text(&c["app_dock_edge"]),
            app_dock_expand,
            app_dock_icon_size: int("app_dock_icon_size"),
            app_dock_gap: int("app_dock_gap"),
            app_dock_float_mode: flag("app_dock_float_mode"),
            app_dock_rounded_corners: flag("app_dock_rounded_corners"),
            app_dock_transparency: int("app_dock_transparency"),
            app_dock_transparency_enabled: flag("app_dock_transparency_enabled"),
            app_dock_frosted: flag("app_dock_frosted"),
            app_dock_frost_strength: int("app_dock_frost_strength"),
            app_dock_match_wallpaper: flag("app_dock_match_wallpaper"),
            app_dock_background_color: text(&c["app_dock_background_color"]),
            app_dock_auto_hide: flag("app_dock_auto_hide"),
            app_dock_shine: flag("app_dock_shine"),
            app_dock_shadow: flag("app_dock_shadow"),
            app_dock_group_layout,
            application_display,
            always_show_tray: dedupe(string_list(&c["always_show_tray"])),
            always_visible_apps: dedupe(string_list(&c["always_visible_apps"])),
            tray_icon_size: text(&c["tray_icon_size"]),
            workspace_indicator: text(&c["workspace_indicator"]),
            utility_items: {
                // Always in the buttons' own order, whatever order was saved.
                let wanted = string_list(&c["utility_items"]);
                UTILITY_ITEMS.iter().map(|(name, _)| name.to_string()).filter(|name| wanted.contains(name)).collect()
            },
            group_layouts,
            edge: text(&c["edge"]),
            alignment: text(&c["alignment"]),
            monitor: text(&c["monitor"]),
            monitor_overrides,
            monitor_displays,
            icon_size: int("icon_size"),
            gap: int("gap"),
            hover_scale,
            hover_scale_int,
            magnification: flag("magnification"),
            compact_bar: flag("compact_bar"),
            bar_height: int("bar_height"),
            icon_size_follows_bar: flag("icon_size_follows_bar"),
            bar_islands: flag("bar_islands"),
            notch_avoidance: text(&c["notch_avoidance"]),
            transparency: int("transparency"),
            transparency_enabled: flag("transparency_enabled"),
            frosted: flag("frosted"),
            frost_strength: int("frost_strength"),
            apps_transparency: int("apps_transparency"),
            apps_transparency_enabled: flag("apps_transparency_enabled"),
            apps_frosted: flag("apps_frosted"),
            apps_frost_strength: int("apps_frost_strength"),
            apps_rounded_corners: flag("apps_rounded_corners"),
            window_buttons_left: flag("window_buttons_left"),
            colored_window_buttons: flag("colored_window_buttons"),
            window_shadows: flag("window_shadows"),
            match_wallpaper: flag("match_wallpaper"),
            background_color: c["background_color"].as_str().map(str::to_owned),
            accent_color: c["accent_color"].as_str().map(str::to_owned),
            apps_background_color: c["apps_background_color"].as_str().map(str::to_owned),
            rounded_corners: flag("rounded_corners"),
            float_mode: flag("float_mode"),
            bar_rounded_corners: flag("bar_rounded_corners"),
            bar_float_mode: flag("bar_float_mode"),
            bar_border_enabled: flag("bar_border_enabled"),
            bar_border_sides,
            bar_border_color: text(&c["bar_border_color"]),
            hide_on_fullscreen: flag("hide_on_fullscreen"),
            menu_hotkey_fullscreen: flag("menu_hotkey_fullscreen"),
            app_menu_session: flag("app_menu_session"),
            app_menu_style: text(&c["app_menu_style"]),
            app_menu_position: text(&c["app_menu_position"]),
            middle_click: text(&c["middle_click"]),
            group_visibility,
            hot_corners,
            hot_corner_delay_ms: int("hot_corner_delay_ms"),
            auto_hide: flag("auto_hide"),
            reveal_delay_ms: int("reveal_delay_ms"),
            hide_delay_ms: int("hide_delay_ms"),
            reveal_at_edge: flag("reveal_at_edge"),
            dodge_windows: flag("dodge_windows"),
            reserve_space: flag("reserve_space"),
            hover_style: text(&c["hover_style"]),
            magnification_spread: text(&c["magnification_spread"]),
            layout_preset: text(&c["layout_preset"]),
        })
    }
}

/// What first-run pin import needs from a catalog (`AppCatalog` implements it;
/// test fakes may omit `resolve`/`default_browser` like the Python fakes).
pub trait PinCatalog {
    /// `catalog.get(desktop_id).id`.
    fn get_id(&self, desktop_id: &str) -> Option<String>;
    /// `catalog.resolve(value).id` (`hasattr(catalog, "resolve")`).
    fn resolve_id(&self, _value: &str) -> Option<String> {
        None
    }
    /// `catalog.default_browser().id` (`hasattr(catalog, "default_browser")`).
    fn default_browser_id(&self) -> Option<String> {
        None
    }
}

/// Minimal `configparser.ConfigParser(interpolation=None, strict=False)` with
/// `optionxform = str` (Python 3.14 `_read_inner` rules: full-line `#`/`;`
/// comments, empty lines kept inside values, deeper-indented continuation
/// lines, first `=`/`:` delimits). Returns the `[Desktop Entry]` options
/// (with `[DEFAULT]` fallbacks), or `None` on a parse error or a missing
/// section — Python skips such launchers.
fn desktop_entry_section(text: &str) -> Option<OrderedMap<String>> {
    let mut sections: OrderedMap<OrderedMap<Vec<String>>> = OrderedMap::new();
    let mut current: Option<String> = None;
    let mut option: Option<String> = None;
    let mut indent_level = usize::MAX;
    let mut failed = false;
    let mut lines: Vec<&str> = text.split_inclusive('\n').collect();
    if text.is_empty() {
        lines.clear();
    }
    for line in lines {
        let clean = line.trim();
        let comment = clean.starts_with('#') || clean.starts_with(';');
        if clean.is_empty() || comment {
            if !comment {
                if let (Some(section), Some(key)) = (&current, &option) {
                    sections[section.as_str()][key.as_str()].push(String::new());
                }
            }
            continue;
        }
        let indent = line.chars().take_while(|c| c.is_whitespace()).count();
        if let (Some(section), Some(key)) = (&current, &option) {
            if !key.is_empty() {
                if indent > indent_level {
                    sections[section.as_str()][key.as_str()].push(clean.to_owned());
                    continue;
                }
            }
        }
        indent_level = indent;
        let header = clean.strip_prefix('[').and_then(|rest| rest.rfind(']').map(|end| &rest[..end])).filter(|h| !h.is_empty());
        if let Some(header) = header {
            sections.setdefault(header.to_owned(), OrderedMap::new());
            current = Some(header.to_owned());
            option = None;
            continue;
        }
        let Some(section) = &current else {
            return None; // MissingSectionHeaderError
        };
        match clean.find(['=', ':']) {
            Some(index) => {
                let key = clean[..index].trim_end().to_owned();
                if key.is_empty() {
                    failed = true;
                }
                let value = clean[index + 1..].trim().to_owned();
                sections[section.as_str()].insert(key.clone(), vec![value]);
                option = Some(key);
            }
            None => failed = true,
        }
    }
    if failed {
        return None;
    }
    let join = |values: OrderedMap<Vec<String>>| -> OrderedMap<String> {
        values.into_iter().map(|(k, v)| (k, v.join("\n").trim_end().to_owned())).collect()
    };
    let defaults = sections.remove("DEFAULT").map(join).unwrap_or_default();
    let mut entry = join(sections.remove("Desktop Entry")?);
    for (key, value) in defaults {
        if !entry.contains_key(&key) {
            entry.insert(key, value);
        }
    }
    Some(entry)
}

fn cairo_order(text: &str) -> Option<f64> {
    let order = tessel_core::pyjson::py_float(&Value::from(text))?;
    Some(if order.is_finite() { order } else { f64::INFINITY })
}

/// Resolve only installed apps from Cairo-Dock main-dock launcher metadata,
/// never its Exec. `cairo_dir` defaults to `~/.config/cairo-dock/current_theme`.
pub fn cairo_pins(catalog: &dyn PinCatalog, cairo_dir: Option<&Path>) -> Vec<String> {
    let root = cairo_dir.map(Path::to_path_buf).unwrap_or_else(|| tessel_core::paths::home().join(".config/cairo-dock/current_theme"));
    let launchers = if root.file_name().is_some_and(|n| n == "launchers") { root } else { root.join("launchers") };
    let mut paths: Vec<(String, PathBuf)> = std::fs::read_dir(&launchers)
        .map(|entries| {
            entries
                .flatten()
                .filter_map(|e| {
                    let name = e.file_name().into_string().ok()?;
                    name.ends_with(".desktop").then(|| (name, e.path()))
                })
                .collect()
        })
        .unwrap_or_default();
    paths.sort();
    let mut ordered: Vec<(f64, String, String)> = Vec::new();
    let leading_digits = regex::Regex::new(r"^\d+").expect("regex");
    for (name, path) in paths {
        let Ok(bytes) = std::fs::read(&path) else { continue };
        let Ok(text) = String::from_utf8(bytes) else { continue };
        let Some(section) = desktop_entry_section(&text) else { continue };
        if section.get("Type").map(String::as_str) != Some("Application")
            || section.get("Container").map(String::as_str).unwrap_or("_MainDock_") != "_MainDock_"
        {
            continue;
        }
        let Some(order) = cairo_order(section.get("Order").map(String::as_str).unwrap_or("inf")) else { continue };
        let mut candidates: Vec<String> = section
            .get("Origin")
            .map(String::as_str)
            .unwrap_or("")
            .split(';')
            .filter(|o| !o.is_empty())
            .map(|o| Path::new(o).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default())
            .collect();
        candidates.push(name.clone());
        candidates.push(leading_digits.replace(&name, "").into_owned());
        let found = candidates.iter().find_map(|candidate| catalog.get_id(candidate).or_else(|| catalog.resolve_id(candidate)));
        if let Some(id) = found {
            ordered.push((order, name, id));
        }
    }
    ordered.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)).then_with(|| a.2.cmp(&b.2)));
    dedupe(ordered.into_iter().map(|item| item.2))
}

/// First-run defaults only: App Center, the default browser, then Cairo pins.
pub fn initial_pins(catalog: &dyn PinCatalog, cairo_dir: Option<&Path>) -> Vec<String> {
    let mut defaults: Vec<String> = Vec::new();
    defaults.extend(catalog.get_id("org.dnf.AppCenter.desktop"));
    defaults.extend(catalog.default_browser_id());
    defaults.extend(cairo_pins(catalog, cairo_dir));
    dedupe(defaults)
}

/// Leaves out group names a newer dock saved and this one does not know, so
/// going back to an older dock keeps the rest of the settings. Only for the
/// saved file: settings requests still reject unknown groups.
fn drop_unknown_groups(value: &mut Value) {
    match value {
        Value::Object(map) => {
            for (key, item) in map.iter_mut() {
                match key.as_str() {
                    "group_layouts" => {
                        if let Some(modes) = item.as_object_mut() {
                            for layout in modes.values_mut() {
                                retain_group_names(layout, |name| {
                                    name == LEGACY_TRAY_GROUP || group_layout::LAYOUT_GROUPS.iter().any(|(g, _)| *g == name)
                                });
                            }
                        }
                    }
                    "app_dock_group_layout" => retain_group_names(item, |name| group_layout::APP_DOCK_GROUPS.contains(&name)),
                    "group_visibility" => {
                        if let Some(visibility) = item.as_object_mut() {
                            visibility.retain(|name, _| name == LEGACY_TRAY_GROUP || GROUPS.iter().any(|(g, _)| g == name));
                        }
                    }
                    _ => drop_unknown_groups(item),
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(drop_unknown_groups),
        _ => {}
    }
}

fn retain_group_names(layout: &mut Value, known: impl Fn(&str) -> bool) {
    if let Some(positions) = layout.as_object_mut() {
        for names in positions.values_mut() {
            if let Some(names) = names.as_array_mut() {
                names.retain(|name| name.as_str().is_none_or(&known));
            }
        }
    }
}

/// `~/.config/tessel/dock/config.json`.
pub fn default_path() -> PathBuf {
    tessel_core::paths::component_config_dir("dock").join("config.json")
}

/// The exact bytes `ConfigStore.save` writes for an (already validated) config.
pub fn save_bytes(config: &DockConfig) -> String {
    let style = JsonStyle { ensure_ascii: false, indent: Some(2), ..JsonStyle::DEFAULT };
    json_dumps(&config.to_saved_value(), &style) + "\n"
}

#[derive(Debug, Clone)]
pub struct ConfigStore {
    pub path: PathBuf,
    /// Last load/save problem (`str(error)` in Python); empty when fine.
    pub error: String,
    /// A missing file means a new user, who starts on [`new_user_config`].
    new_user_layout: bool,
}

/// The Tessel layout of Global Settings > Desktop Layout, which a new user starts on.
const NEW_USER_LAYOUT: &str = include_str!("../../../settings/desktop/layouts/tessel.layout");

/// The built-in Desktop Layout presets (Global Settings > Desktop Layout).
const PRESET_LAYOUTS: &[(&str, &str)] = &[
    ("gnome", include_str!("../../../settings/desktop/layouts/gnome.layout")),
    ("gnome-ubuntu", include_str!("../../../settings/desktop/layouts/gnome-ubuntu.layout")),
    ("kde", include_str!("../../../settings/desktop/layouts/kde.layout")),
    ("mac", include_str!("../../../settings/desktop/layouts/mac.layout")),
    ("tessel", NEW_USER_LAYOUT),
    ("win", include_str!("../../../settings/desktop/layouts/win.layout")),
];

/// The dock settings of the built-in preset `name` ([`DockConfig::layout_preset`]),
/// or of the Tessel layout new users start on when `name` is none of them.
pub fn preset_dock_settings(name: &str) -> Map<String, Value> {
    let text = PRESET_LAYOUTS.iter().find(|(key, _)| *key == name).map_or(NEW_USER_LAYOUT, |(_, text)| *text);
    serde_json::from_str::<Value>(text).ok().and_then(|v| v.get("dock").and_then(Value::as_object).cloned()).unwrap_or_default()
}

/// Presets whose bar got a set height ([`DockConfig::bar_height`]).
const SIZED_BAR_PRESETS: &[&str] = &["tessel", "win"];

/// Settings saved before `bar_height` existed, still on the Tessel or Win
/// layout with that layout's old bar size untouched (a 40 px icon bar, not
/// compact), take the layout's new bar height and icon sizing. Anything else
/// is left alone: a changed icon size, the compact bar, a dock, another or no
/// layout, or settings that already say a bar height or icon sizing. Applied
/// on every load until the next save writes the keys.
pub fn migrate_bar_height(value: &mut Value) {
    let Some(saved) = value.as_object_mut() else { return };
    if saved.contains_key("bar_height") || saved.contains_key("icon_size_follows_bar") {
        return;
    }
    let Some(preset) = saved.get("layout_preset").and_then(Value::as_str).filter(|name| SIZED_BAR_PRESETS.contains(name)) else {
        return;
    };
    let defaults = DockConfig::default();
    let mode = saved.get("mode").and_then(Value::as_str).unwrap_or(&defaults.mode);
    let icon_size = saved.get("icon_size").map_or(Some(defaults.icon_size), Value::as_i64);
    let compact = saved.get("compact_bar").and_then(Value::as_bool).unwrap_or(defaults.compact_bar);
    if mode != "bar" || icon_size != Some(40) || compact {
        return;
    }
    let preset = preset_dock_settings(preset);
    for key in ["bar_height", "icon_size_follows_bar", "icon_size"] {
        if let Some(wanted) = preset.get(key) {
            saved.insert(key.into(), wanted.clone());
        }
    }
}

/// The default settings with [`NEW_USER_LAYOUT`] applied.
pub fn new_user_config() -> DockConfig {
    let layout: Value = serde_json::from_str(NEW_USER_LAYOUT).unwrap_or_default();
    let mut values = DockConfig::default().to_value();
    if let (Some(values), Some(dock)) = (values.as_object_mut(), layout["dock"].as_object()) {
        values.extend(dock.iter().map(|(key, value)| (key.clone(), value.clone())));
    }
    let config = DockConfig::from_value(&values).unwrap_or_default();
    DockConfig { layout_preset: "tessel".into(), ..config }
}

impl Default for ConfigStore {
    fn default() -> Self {
        Self { new_user_layout: true, ..Self::new(default_path()) }
    }
}

impl ConfigStore {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into(), error: String::new(), new_user_layout: false }
    }

    /// Read settings; only a missing file triggers defaults and the Cairo
    /// import. Never writes. A malformed file is left intact, `error` is set
    /// and defaults are returned.
    pub fn load(&mut self, catalog: Option<&dyn PinCatalog>, cairo_dir: Option<&Path>) -> DockConfig {
        self.error.clear();
        match self.read() {
            Ok(config) => config,
            Err(None) => {
                let start = if self.new_user_layout { new_user_config() } else { DockConfig::default() };
                let pins = catalog.map(|c| initial_pins(c, cairo_dir)).unwrap_or_default();
                // Favorites start as the first pins; from here on each list is the user's own.
                DockConfig { favorites: pins.clone(), pins, ..start }
            }
            Err(Some(error)) => {
                // Keep what could not be read: the next save replaces it.
                let _ = std::fs::copy(&self.path, self.unreadable_copy_path());
                self.error = error;
                // Default settings come with the default pins (and those as Favorites).
                let pins = catalog.map(|c| initial_pins(c, None)).unwrap_or_default();
                DockConfig { favorites: pins.clone(), pins, ..DockConfig::default() }
            }
        }
    }

    /// `config.json.unreadable` beside the settings file.
    pub fn unreadable_copy_path(&self) -> PathBuf {
        let mut name = self.path.file_name().map(|n| n.to_os_string()).unwrap_or_default();
        name.push(".unreadable");
        self.path.with_file_name(name)
    }

    /// `Err(None)` = FileNotFoundError.
    fn read(&self) -> Result<DockConfig, Option<String>> {
        let os = |error: std::io::Error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                None
            } else {
                Some(tessel_core::pyerr::os_error_path(&error, &self.path))
            }
        };
        let metadata = std::fs::metadata(&self.path).map_err(os)?;
        if metadata.len() > 1024 * 1024 {
            return Err(Some("Dock settings file is too large.".into()));
        }
        let bytes = std::fs::read(&self.path).map_err(os)?;
        let text = super::pyjson_loads::decode_utf8(&bytes).map_err(Some)?;
        // Path.read_text uses universal newlines.
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        let mut value: Value = super::pyjson_loads::loads(&text).map_err(Some)?;
        drop_unknown_groups(&mut value);
        migrate_bar_height(&mut value);
        DockConfig::from_value(&value).map_err(Some)
    }

    /// Validate and atomically write the config; returns the validated copy.
    pub fn save(&mut self, config: &DockConfig) -> Result<DockConfig, String> {
        let validated = DockConfig::from_value(&config.to_value())?;
        let data = save_bytes(&validated);
        tessel_core::clock::atomic_write(&self.path, data.as_bytes(), ".dock-settings-")
            .map_err(|e| tessel_core::pyerr::os_error_path(&e, &self.path))?;
        self.error.clear();
        Ok(validated)
    }
}
