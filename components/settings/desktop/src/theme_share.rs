//! Theme packs (issue #29): save the current look as one `.tessel-theme`
//! file, apply it again later, export it to share it, and import one made
//! by someone else. The file format is described in
//! `contracts/tessel-theme-pack.md`.
//!
//! A pack holds the style (light/dark), icon and pointer themes, the pointer
//! size, the fonts, the dock, panel and desktop layout (the same fields a
//! Desktop Layout preset holds, without the machine's display names) and the
//! wallpapers, whose pictures or videos are embedded in the file. It never
//! holds pinned applications, launchers, shortcuts, startup apps, commands,
//! free-form compositor XML or anything secret.
//!
//! Every pack, also one saved here, is untrusted: [`parse_pack`] accepts
//! only the keys listed in the format, checks every value with the same
//! rules the settings pages use and refuses embedded files that are not
//! pictures or videos. Imported packs are re-written from the checked
//! values, never copied byte for byte. Applying goes through the same
//! backends the Theme & Wallpaper and Desktop Layout pages use, and keeps the
//! look from before as an automatic "Before …" pack.
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use gs_base::style::{choose, Toast};
use gtk::prelude::*;
use serde_json::{Map, Value};
use tessel_core::clock::ClockPreferences;
use tessel_core::tr;
use tessel_dock::core::config::DockConfig;

use crate::bridge::{settings_fields, PresetBridge};
use crate::cursor_themes::CursorThemeSettings;
use crate::fonts::{FontRole, FontSettings};
use crate::icon_themes::IconThemeSettings;
use crate::layout_presets::{self as presets, ClockBackend, DesktopIconsBackend, PresetIcon, TilingBackend, WorkspaceBackend};
use crate::theme::{ColorSettings, COLOR_SCHEMES, MODES};
use crate::util::{label, Runner};

pub const FORMAT: &str = "tessel-theme-pack";
pub const VERSION: i64 = 1;
pub const EXTENSION: &str = "tessel-theme";
/// Largest pack file read (embedded media are base64, a third larger).
pub const MAX_PACK_BYTES: u64 = 96 << 20;
/// All embedded files of one pack together, decoded.
pub const MAX_MEDIA_TOTAL: usize = 64 << 20;
pub const MAX_MEDIA: usize = 8;
pub const MAX_WALLPAPERS: usize = 16;
pub const MAX_NAME_CHARS: usize = 64;
pub const MAX_AUTHOR_CHARS: usize = 100;
pub const MAX_DESCRIPTION_CHARS: usize = 1000;
pub const MAX_FONT_CHARS: usize = 200;
pub const MAX_THEME_ID_CHARS: usize = 128;
pub const MAX_MEDIA_NAME_CHARS: usize = 96;
pub const MAX_COLOR_CHARS: usize = 64;
pub const MAX_SAVED: usize = 200;
/// Dock fields that name this machine's displays: never part of a pack that
/// is shared. Only this computer's own "Before …" backups keep them, so Undo
/// puts the dock back on each display exactly; export and import drop them.
pub const MACHINE_DOCK_FIELDS: &[&str] = &["monitor", "monitor_overrides"];

const TOP_KEYS: &[&str] = &["format", "version", "name", "author", "description", "backup", "appearance", "layout",
                            "wallpapers", "media"];
const APPEARANCE_KEYS: &[&str] = &["color_scheme", "icon_theme", "cursor_theme", "cursor_size", "fonts"];
const LAYOUT_KEYS: &[&str] = &["dock", "workspaces", "gapless", "clock", "desktop_icons"];
const WALLPAPER_KEYS: &[&str] = &["monitor", "mode", "color", "media"];
const MEDIA_KEYS: &[&str] = &["name", "data"];
const FONT_KEYS: [&str; 4] = ["interface", "document", "monospace", "titlebar"];
const COLOR_ONLY: &str = "Color Only";

/// The font role of a pack's `fonts` key.
pub fn font_role(key: &str) -> Option<FontRole> {
    match key {
        "interface" => Some(FontRole::Interface),
        "document" => Some(FontRole::Document),
        "monospace" => Some(FontRole::Monospace),
        "titlebar" => Some(FontRole::Titlebar),
        _ => None,
    }
}

// ------------------------------------------------------------------ the pack

/// Style, themes and fonts. `None` / missing = left as it is.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Appearance {
    pub color_scheme: Option<String>,
    pub icon_theme: Option<String>,
    pub cursor_theme: Option<String>,
    pub cursor_size: Option<i32>,
    /// `interface`, `document`, `monospace`, `titlebar` → Pango font description.
    pub fonts: BTreeMap<String, String>,
}

impl Appearance {
    pub fn is_empty(&self) -> bool {
        self.color_scheme.is_none() && self.icon_theme.is_none() && self.cursor_theme.is_none() && self.cursor_size.is_none()
            && self.fonts.is_empty()
    }
}

/// One display's wallpaper. `media` names an embedded file (`None` for Color Only).
#[derive(Clone, Debug, PartialEq)]
pub struct Wallpaper {
    pub monitor: String,
    pub mode: String,
    pub color: String,
    pub media: Option<String>,
}

/// What an embedded file is, from its first bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaKind {
    Png,
    Jpeg,
    Gif,
    Webp,
    Bmp,
    /// MP4, M4V and QuickTime (ISO base media `ftyp`).
    IsoMedia,
    Webm,
}

impl MediaKind {
    /// Whether a file name's extension fits these bytes.
    pub fn fits(self, extension: &str) -> bool {
        matches!((self, extension), (MediaKind::Png, "png") | (MediaKind::Jpeg, "jpg" | "jpeg") | (MediaKind::Gif, "gif")
            | (MediaKind::Webp, "webp") | (MediaKind::Bmp, "bmp") | (MediaKind::IsoMedia, "mp4" | "m4v" | "mov")
            | (MediaKind::Webm, "webm"))
    }

    pub fn extension(self) -> &'static str {
        match self {
            MediaKind::Png => "png",
            MediaKind::Jpeg => "jpg",
            MediaKind::Gif => "gif",
            MediaKind::Webp => "webp",
            MediaKind::Bmp => "bmp",
            MediaKind::IsoMedia => "mp4",
            MediaKind::Webm => "webm",
        }
    }
}

/// The kind of picture or video `data` holds, or `None` for anything else.
pub fn sniff(data: &[u8]) -> Option<MediaKind> {
    if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some(MediaKind::Png)
    } else if data.starts_with(&[0xff, 0xd8, 0xff]) {
        Some(MediaKind::Jpeg)
    } else if data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a") {
        Some(MediaKind::Gif)
    } else if data.len() >= 12 && &data[..4] == b"RIFF" && &data[8..12] == b"WEBP" {
        Some(MediaKind::Webp)
    } else if data.len() >= 26 && data.starts_with(b"BM") {
        Some(MediaKind::Bmp)
    } else if data.len() >= 12 && &data[4..8] == b"ftyp" {
        Some(MediaKind::IsoMedia)
    } else if data.starts_with(&[0x1a, 0x45, 0xdf, 0xa3]) {
        Some(MediaKind::Webm)
    } else {
        None
    }
}

/// An embedded wallpaper file.
#[derive(Clone, PartialEq)]
pub struct Media {
    /// Safe file name (checked by [`valid_media_name`]).
    pub name: String,
    pub kind: MediaKind,
    pub data: Vec<u8>,
}

impl std::fmt::Debug for Media {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Media({:?}, {:?}, {} bytes)", self.name, self.kind, self.data.len())
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ThemePack {
    pub name: String,
    pub author: Option<String>,
    pub description: Option<String>,
    /// An automatic "Before …" pack (applying it makes no new backup).
    pub backup: bool,
    pub appearance: Appearance,
    /// The checked layout section (`dock`, `workspaces`, `gapless`, `clock`, `desktop_icons`).
    pub layout: Option<Map<String, Value>>,
    pub wallpapers: Vec<Wallpaper>,
    /// Key → embedded file.
    pub media: BTreeMap<String, Media>,
}

// ---------------------------------------------------------------- validation

fn not_a_pack() -> String { tr!("This file is not a Tessel theme pack.") }
fn too_large() -> String { tr!("The theme pack is too large.") }
fn refused(key: &str) -> String { tr!("The theme pack contains a setting Tessel does not accept: {key}", key = key) }
fn invalid(key: &str) -> String { tr!("The theme pack has an invalid value for {key}.", key = key) }

/// Characters that may hide or reorder text in a dialog.
fn spoofing(c: char) -> bool {
    matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}')
}

/// A trimmed, non-empty text of at most `max` characters without control
/// characters (newlines only when `multiline`).
pub fn clean_text(text: &str, max: usize, multiline: bool) -> Option<String> {
    let text = text.trim();
    let bad = |c: char| (c.is_control() && !(multiline && c == '\n')) || spoofing(c);
    (!text.is_empty() && text.chars().count() <= max && !text.chars().any(bad)).then(|| text.to_owned())
}

fn check_keys(map: &Map<String, Value>, allowed: &[&str], prefix: &str) -> Result<(), String> {
    let mut keys: Vec<&String> = map.keys().collect();
    keys.sort();
    match keys.into_iter().find(|key| !allowed.contains(&key.as_str())) {
        Some(key) => Err(refused(&format!("{prefix}{key}"))),
        None => Ok(()),
    }
}

/// An icon or pointer theme id (a directory name, never a path).
pub fn valid_theme_id(id: &str) -> bool {
    id.chars().count() <= MAX_THEME_ID_CHARS && tessel_core::cursor_theme::valid_id(id) && id != ".." && !id.chars().any(spoofing)
}

/// A Pango font description with a family.
pub fn valid_font(text: &str) -> Option<String> {
    let text = clean_text(text, MAX_FONT_CHARS, false)?;
    let family = gtk::pango::FontDescription::from_string(&text).family().map(|f| f.to_string()).unwrap_or_default();
    (!family.trim().is_empty()).then_some(text)
}

/// The family of a font description (`"Cantarell Bold 11"` → `Cantarell`).
pub fn font_family(text: &str) -> String {
    gtk::pango::FontDescription::from_string(text).family().map(|f| f.to_string()).unwrap_or_default()
}

/// A display connector name (`DP-1`, `HDMI-A-1`, `Monitor-1`).
pub fn valid_monitor(name: &str) -> bool {
    (1..=64).contains(&name.len()) && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        && !name.starts_with('.')
}

/// A colour the wallpaper service accepts, normalized (`rgb(…)`).
pub fn valid_color(text: &str) -> Option<String> {
    if text.len() > MAX_COLOR_CHARS || !text.chars().all(|c| c.is_ascii_graphic() || c == ' ') {
        return None;
    }
    gtk::gdk::RGBA::parse(text).ok().map(|rgba| rgba.to_str().to_string())
}

/// The lowercase extension of a safe embedded file name, or `None`: plain
/// characters only, no folders, no leading dot, a picture or video suffix.
pub fn valid_media_name(name: &str) -> Option<String> {
    use tessel_shell::wallpaper_chooser::{IMAGE_SUFFIXES, VIDEO_SUFFIXES};
    let plain = name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, ' ' | '.' | '_' | '-' | '(' | ')' | '+'));
    if !(1..=MAX_MEDIA_NAME_CHARS).contains(&name.len()) || !plain || name.starts_with(['.', ' ']) || name.ends_with(' ')
        || name.contains("..") {
        return None;
    }
    let (_, extension) = name.rsplit_once('.')?;
    let extension = extension.to_ascii_lowercase();
    IMAGE_SUFFIXES.iter().chain(VIDEO_SUFFIXES).any(|s| *s == extension).then_some(extension)
}

fn valid_media_key(key: &str) -> bool {
    (1..=32).contains(&key.len()) && key.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
}

fn optional_text(object: &Map<String, Value>, key: &str, max: usize, multiline: bool) -> Result<Option<String>, String> {
    match object.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) if text.trim().is_empty() => Ok(None),
        Some(Value::String(text)) => clean_text(text, max, multiline).map(Some).ok_or_else(|| invalid(key)),
        Some(_) => Err(invalid(key)),
    }
}

fn parse_appearance(value: &Value) -> Result<Appearance, String> {
    let object = value.as_object().ok_or_else(|| invalid("appearance"))?;
    check_keys(object, APPEARANCE_KEYS, "appearance.")?;
    let mut appearance = Appearance::default();
    match object.get("color_scheme") {
        None | Some(Value::Null) => {}
        Some(Value::String(scheme)) if COLOR_SCHEMES.iter().any(|(v, _)| *v == scheme.as_str()) => appearance.color_scheme = Some(scheme.clone()),
        Some(_) => return Err(invalid("appearance.color_scheme")),
    }
    for (key, slot) in [("icon_theme", &mut appearance.icon_theme), ("cursor_theme", &mut appearance.cursor_theme)] {
        match object.get(key) {
            None | Some(Value::Null) => {}
            Some(Value::String(id)) if valid_theme_id(id) => *slot = Some(id.clone()),
            Some(_) => return Err(invalid(&format!("appearance.{key}"))),
        }
    }
    match object.get("cursor_size") {
        None | Some(Value::Null) => {}
        Some(value) => {
            let size = value.as_i64().filter(|s| gs_system::accessibility_page::CURSOR_SIZES.contains(&(*s as i32)))
                .ok_or_else(|| invalid("appearance.cursor_size"))?;
            appearance.cursor_size = Some(size as i32);
        }
    }
    match object.get("fonts") {
        None | Some(Value::Null) => {}
        Some(Value::Object(fonts)) => {
            check_keys(fonts, &FONT_KEYS, "appearance.fonts.")?;
            for (key, font) in fonts {
                let font = font.as_str().and_then(valid_font).ok_or_else(|| invalid(&format!("appearance.fonts.{key}")))?;
                appearance.fonts.insert(key.clone(), font);
            }
        }
        Some(_) => return Err(invalid("appearance.fonts")),
    }
    Ok(appearance)
}

/// Check a layout section with the Desktop Layout preset rules (display
/// names only in a backup).
fn parse_layout(name: &str, value: &Value, backup: bool) -> Result<Map<String, Value>, String> {
    let object = value.as_object().ok_or_else(|| invalid("layout"))?;
    check_keys(object, LAYOUT_KEYS, "layout.")?;
    if let Some(dock) = object.get("dock") {
        let dock = dock.as_object().ok_or_else(|| invalid("layout.dock"))?;
        let allowed = settings_fields();
        let mut keys: Vec<&String> = dock.keys().collect();
        keys.sort();
        if let Some(key) = keys.into_iter().find(|k| (!backup && MACHINE_DOCK_FIELDS.contains(&k.as_str())) || !allowed.contains(*k)) {
            return Err(refused(&format!("layout.dock.{key}")));
        }
    }
    if object.get("workspaces").and_then(Value::as_i64).is_some_and(|n| n > gs_system::workspace_config::MAX_WORKSPACES) {
        return Err(invalid("layout.workspaces"));
    }
    let mut preset = object.clone();
    preset.insert("version".into(), 1.into());
    preset.insert("name".into(), name.into());
    presets::parse_preset("theme-pack", &Value::Object(preset), PresetIcon::Embedded(&[]))
        .map_err(|error| tr!("The desktop layout in this theme pack is invalid: {error}", error = error))?;
    Ok(object.clone())
}

fn parse_media(value: &Value) -> Result<BTreeMap<String, Media>, String> {
    let object = value.as_object().ok_or_else(|| invalid("media"))?;
    if object.len() > MAX_MEDIA {
        return Err(too_large());
    }
    let mut media = BTreeMap::new();
    let mut total = 0usize;
    for (key, entry) in object {
        if !valid_media_key(key) {
            return Err(invalid("media"));
        }
        let entry = entry.as_object().ok_or_else(|| invalid(&format!("media.{key}")))?;
        check_keys(entry, MEDIA_KEYS, &format!("media.{key}."))?;
        let name = entry.get("name").and_then(Value::as_str).unwrap_or_default();
        let extension = valid_media_name(name).ok_or_else(|| invalid(&format!("media.{key}.name")))?;
        let data = entry.get("data").and_then(Value::as_str).ok_or_else(|| invalid(&format!("media.{key}.data")))?;
        if data.len() / 4 * 3 > MAX_MEDIA_TOTAL - total {
            return Err(too_large());
        }
        let bytes = tessel_core::base64::decode_strict(data).ok_or_else(|| invalid(&format!("media.{key}.data")))?;
        total += bytes.len();
        if total > MAX_MEDIA_TOTAL {
            return Err(too_large());
        }
        let kind = sniff(&bytes).filter(|kind| kind.fits(&extension))
            .ok_or_else(|| tr!("The theme pack contains a file that is not a picture or video: {name}", name = name))?;
        media.insert(key.clone(), Media { name: name.to_owned(), kind, data: bytes });
    }
    Ok(media)
}

fn parse_wallpapers(value: &Value, media: &BTreeMap<String, Media>) -> Result<Vec<Wallpaper>, String> {
    let items = value.as_array().ok_or_else(|| invalid("wallpapers"))?;
    if items.len() > MAX_WALLPAPERS {
        return Err(too_large());
    }
    let mut wallpapers: Vec<Wallpaper> = Vec::new();
    for item in items {
        let entry = item.as_object().ok_or_else(|| invalid("wallpapers"))?;
        check_keys(entry, WALLPAPER_KEYS, "wallpapers.")?;
        let monitor = entry.get("monitor").and_then(Value::as_str).filter(|m| valid_monitor(m))
            .ok_or_else(|| invalid("wallpapers.monitor"))?;
        if wallpapers.iter().any(|w| w.monitor == monitor) {
            return Err(invalid("wallpapers.monitor"));
        }
        let mode = entry.get("mode").and_then(Value::as_str).filter(|m| MODES.contains(m)).ok_or_else(|| invalid("wallpapers.mode"))?;
        let color = entry.get("color").and_then(Value::as_str).and_then(valid_color).ok_or_else(|| invalid("wallpapers.color"))?;
        let file = match entry.get("media") {
            None | Some(Value::Null) => None,
            Some(Value::String(key)) if media.contains_key(key) => Some(key.clone()),
            Some(_) => return Err(invalid("wallpapers.media")),
        };
        if (mode == COLOR_ONLY) != file.is_none() {
            return Err(invalid("wallpapers.media"));
        }
        wallpapers.push(Wallpaper { monitor: monitor.to_owned(), mode: mode.to_owned(), color, media: file });
    }
    Ok(wallpapers)
}

/// Read and check a pack. Anything not in the format is refused.
pub fn parse_pack(bytes: &[u8]) -> Result<ThemePack, String> {
    if bytes.len() as u64 > MAX_PACK_BYTES {
        return Err(too_large());
    }
    let text = std::str::from_utf8(bytes).map_err(|_| not_a_pack())?;
    let Ok(Value::Object(object)) = serde_json::from_str::<Value>(text) else { return Err(not_a_pack()) };
    if object.get("format").and_then(Value::as_str) != Some(FORMAT) {
        return Err(not_a_pack());
    }
    match object.get("version").and_then(Value::as_i64) {
        Some(VERSION) if object["version"].is_i64() || object["version"].is_u64() => {}
        Some(version) if version > VERSION => return Err(tr!("This theme pack needs a newer version of Tessel.")),
        _ => return Err(not_a_pack()),
    }
    check_keys(&object, TOP_KEYS, "")?;
    let name = object.get("name").and_then(Value::as_str).and_then(|n| clean_text(n, MAX_NAME_CHARS, false))
        .ok_or_else(|| tr!("The theme pack has no valid name."))?;
    let backup = match object.get("backup") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(_) => return Err(invalid("backup")),
    };
    let appearance = match object.get("appearance") {
        None | Some(Value::Null) => Appearance::default(),
        Some(value) => parse_appearance(value)?,
    };
    let layout = match object.get("layout") {
        None | Some(Value::Null) => None,
        Some(value) => Some(parse_layout(&name, value, backup)?),
    };
    let media = match object.get("media") {
        None | Some(Value::Null) => BTreeMap::new(),
        Some(value) => parse_media(value)?,
    };
    let wallpapers = match object.get("wallpapers") {
        None | Some(Value::Null) => Vec::new(),
        Some(value) => parse_wallpapers(value, &media)?,
    };
    if media.keys().any(|key| !wallpapers.iter().any(|w| w.media.as_ref() == Some(key))) {
        return Err(invalid("media"));
    }
    Ok(ThemePack { name, author: optional_text(&object, "author", MAX_AUTHOR_CHARS, false)?,
                   description: optional_text(&object, "description", MAX_DESCRIPTION_CHARS, true)?, backup, appearance,
                   layout, wallpapers, media })
}

impl ThemePack {
    pub fn to_value(&self) -> Value {
        let mut data = Map::new();
        data.insert("format".into(), FORMAT.into());
        data.insert("version".into(), VERSION.into());
        data.insert("name".into(), self.name.clone().into());
        if let Some(author) = &self.author {
            data.insert("author".into(), author.clone().into());
        }
        if let Some(description) = &self.description {
            data.insert("description".into(), description.clone().into());
        }
        if self.backup {
            data.insert("backup".into(), true.into());
        }
        if !self.appearance.is_empty() {
            let a = &self.appearance;
            let mut appearance = Map::new();
            for (key, value) in [("color_scheme", &a.color_scheme), ("icon_theme", &a.icon_theme), ("cursor_theme", &a.cursor_theme)] {
                if let Some(value) = value {
                    appearance.insert(key.into(), value.clone().into());
                }
            }
            if let Some(size) = a.cursor_size {
                appearance.insert("cursor_size".into(), size.into());
            }
            if !a.fonts.is_empty() {
                appearance.insert("fonts".into(), Value::Object(a.fonts.iter().map(|(k, v)| (k.clone(), Value::from(v.clone()))).collect()));
            }
            data.insert("appearance".into(), Value::Object(appearance));
        }
        if let Some(layout) = &self.layout {
            data.insert("layout".into(), Value::Object(layout.clone()));
        }
        if !self.wallpapers.is_empty() {
            data.insert("wallpapers".into(), Value::Array(self.wallpapers.iter().map(|w| {
                let mut entry = Map::new();
                entry.insert("monitor".into(), w.monitor.clone().into());
                entry.insert("mode".into(), w.mode.clone().into());
                entry.insert("color".into(), w.color.clone().into());
                if let Some(media) = &w.media {
                    entry.insert("media".into(), media.clone().into());
                }
                Value::Object(entry)
            }).collect()));
        }
        if !self.media.is_empty() {
            data.insert("media".into(), Value::Object(self.media.iter().map(|(key, media)| {
                let mut entry = Map::new();
                entry.insert("name".into(), media.name.clone().into());
                entry.insert("data".into(), tessel_core::base64::encode(&media.data).into());
                (key.clone(), Value::Object(entry))
            }).collect()));
        }
        Value::Object(data)
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut bytes = serde_json::to_vec_pretty(&self.to_value()).unwrap_or_default();
        bytes.push(b'\n');
        bytes
    }

    /// The pack as it may leave this computer: never a backup, and the dock
    /// placement without display names (see [`share_placement`]).
    pub fn shared(&self) -> ThemePack {
        let mut pack = self.clone();
        pack.backup = false;
        if let Some(Value::Object(dock)) = pack.layout.as_mut().and_then(|layout| layout.get_mut("dock")) {
            share_placement(dock, &[]);
        }
        pack
    }

    /// The layout section as a Desktop Layout preset. A pack's edge and
    /// alignment are for every display, as with the built-in layouts: per-display
    /// placement left from before would otherwise keep the dock where it was
    /// on those displays (while Dock & Panel listed the pack's edge), so it is
    /// cleared unless the pack (a backup) brings its own.
    pub fn preset(&self) -> Option<presets::Preset> {
        let mut data = self.layout.clone()?;
        if let Some(Value::Object(dock)) = data.get_mut("dock") {
            if (dock.contains_key("edge") || dock.contains_key("alignment")) && !dock.contains_key("monitor_overrides") {
                dock.insert("monitor_overrides".into(), Value::Object(Map::new()));
            }
        }
        data.insert("version".into(), 1.into());
        data.insert("name".into(), self.name.clone().into());
        presets::parse_preset("theme-pack", &Value::Object(data), PresetIcon::Embedded(&[])).ok()
    }
}

// ------------------------------------------------------------------ capture

/// What the Desktop Layout backends report.
#[derive(Clone, Debug, Default)]
pub struct LayoutState {
    pub config: DockConfig,
    pub workspaces: Option<i64>,
    pub gapless: Option<bool>,
    pub clock: Option<ClockPreferences>,
    pub desktop_icons: Option<bool>,
    /// The connected displays, in the dock's order.
    pub monitors: Vec<String>,
}

/// Fold the dock's per-display placement into the pack's `edge` and
/// `alignment`, then drop the display names. Dock & Panel saves an edge for
/// every display, so the global `edge` alone can be one nobody sees (a top
/// bar saved as `"edge": "bottom"` came back at the bottom). The placement
/// kept is the one of the display the dock is shown on: the chosen display,
/// else the first connected one (`monitors`), else the first saved.
pub fn share_placement(dock: &mut Map<String, Value>, monitors: &[String]) {
    let chosen = dock.remove("monitor").and_then(|v| v.as_str().map(str::to_owned)).filter(|m| m != "all" && m != "primary");
    let Some(Value::Object(overrides)) = dock.remove("monitor_overrides") else { return };
    let display = chosen.or_else(|| monitors.first().cloned()).or_else(|| overrides.keys().next().cloned());
    if let Some(Value::Object(placement)) = display.and_then(|name| overrides.get(&name)) {
        for key in ["edge", "alignment"] {
            if let Some(value) = placement.get(key) {
                dock.insert(key.into(), value.clone());
            }
        }
    }
}

/// The layout section of the current desktop: a preset capture. A backup
/// keeps the display names; any other pack gets the placement the dock has
/// on screen without them ([`share_placement`]).
pub fn layout_section(state: &LayoutState, backup: bool) -> Map<String, Value> {
    let Value::Object(mut data) = presets::capture(&state.config, state.workspaces, state.gapless, "", state.clock.as_ref(),
                                                   state.desktop_icons) else { return Map::new() };
    data.remove("version");
    data.remove("name");
    if let Some(Value::Object(dock)) = data.get_mut("dock") {
        if !backup {
            share_placement(dock, &state.monitors);
        }
    }
    data
}

/// Read at most `limit` bytes of a regular file (no FIFOs or devices).
pub fn read_limited(path: &Path, limit: u64) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;
    let file = std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY).open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, tr!("This is not a file.")));
    }
    if metadata.len() > limit {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, too_large()));
    }
    let mut data = Vec::new();
    file.take(limit + 1).read_to_end(&mut data)?;
    if data.len() as u64 > limit {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, too_large()));
    }
    Ok(data)
}

/// A safe embedded name for a wallpaper file.
pub fn media_name_for(path: &Path, kind: MediaKind) -> String {
    let base = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let mut name: String = base.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') { c } else { '_' }).collect();
    while name.contains("..") {
        name = name.replace("..", ".");
    }
    let name = name.trim_start_matches(['.', '_']).to_owned();
    let (stem, extension) = match name.rsplit_once('.') {
        Some((stem, extension)) if kind.fits(&extension.to_ascii_lowercase()) => (stem.to_owned(), extension.to_ascii_lowercase()),
        _ => (name.replace('.', "_"), kind.extension().to_owned()),
    };
    let stem: String = stem.chars().take(MAX_MEDIA_NAME_CHARS - extension.len() - 1).collect();
    let candidate = format!("{}.{extension}", if stem.is_empty() { "wallpaper" } else { &stem });
    if valid_media_name(&candidate).is_some() { candidate } else { format!("wallpaper.{extension}") }
}

/// The wallpapers of `saved` (wallpapers.json), displays in `monitors` first,
/// with their files embedded; messages for files that could not be.
pub fn wallpaper_section(saved: &Map<String, Value>, monitors: &[String]) -> (Vec<Wallpaper>, BTreeMap<String, Media>, Vec<String>) {
    let mut keys: Vec<&String> = monitors.iter().filter(|m| saved.contains_key(*m)).collect();
    keys.extend(saved.keys().filter(|k| !monitors.contains(k)));
    let (mut wallpapers, mut media, mut warnings) = (Vec::new(), BTreeMap::<String, Media>::new(), Vec::new());
    let mut paths: Vec<(PathBuf, String)> = Vec::new();
    let mut total = 0usize;
    for key in keys {
        if wallpapers.len() >= MAX_WALLPAPERS || !valid_monitor(key) {
            continue;
        }
        let Some(entry) = saved.get(key).and_then(Value::as_object) else { continue };
        let Some(mode) = entry.get("mode").and_then(Value::as_str).filter(|m| MODES.contains(m)) else { continue };
        let color = entry.get("color").and_then(Value::as_str).and_then(valid_color).unwrap_or_else(|| "rgb(0,0,0)".into());
        let mut file = None;
        if mode != COLOR_ONLY {
            let Some(path) = entry.get("file_path").and_then(Value::as_str).filter(|p| !p.is_empty()).map(PathBuf::from) else { continue };
            if let Some((_, existing)) = paths.iter().find(|(p, _)| *p == path) {
                file = Some(existing.clone());
            } else {
                let shown = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                let read = read_limited(&path, MAX_MEDIA_TOTAL as u64).ok()
                    .and_then(|data| sniff(&data).map(|kind| (kind, data)))
                    .filter(|(_, data)| media.len() < MAX_MEDIA && total + data.len() <= MAX_MEDIA_TOTAL);
                let Some((kind, data)) = read else {
                    warnings.push(tr!("The wallpaper “{file}” could not be included.", file = shown.as_str()));
                    continue;
                };
                total += data.len();
                let media_key = format!("m{}", media.len() + 1);
                media.insert(media_key.clone(), Media { name: media_name_for(&path, kind), kind, data });
                paths.push((path, media_key.clone()));
                file = Some(media_key);
            }
        }
        wallpapers.push(Wallpaper { monitor: key.clone(), mode: mode.to_owned(), color, media: file });
    }
    (wallpapers, media, warnings)
}

// ------------------------------------------------------------------ backends

/// The desktop's wallpapers (tests use a fake). Called from a worker thread.
pub trait WallpaperBackend: Send + Sync {
    /// wallpapers.json: connector → `{file_path, mode, color}`.
    fn saved(&self) -> Map<String, Value>;
    /// The connected displays; an error when the desktop is not running.
    fn monitors(&self) -> Result<Vec<String>, String>;
    fn set(&self, monitor: &str, file: Option<&Path>, mode: &str, color: &str) -> Result<(), String>;
}

/// Tessel Shell's wallpapers: its socket, or its saved choices when it is
/// not running (it reads them when it starts).
pub struct ShellWallpapers {
    pub config_path: PathBuf,
}

impl Default for ShellWallpapers {
    fn default() -> Self { Self { config_path: tessel_shell::desktop::config::config_file() } }
}

fn shell_running() -> bool { tessel_shell::server::socket_path().exists() }

impl WallpaperBackend for ShellWallpapers {
    fn saved(&self) -> Map<String, Value> {
        match read_limited(&self.config_path, 1 << 20).ok().and_then(|d| serde_json::from_slice::<Value>(&d).ok()) {
            Some(Value::Object(map)) => map,
            _ => Map::new(),
        }
    }

    fn monitors(&self) -> Result<Vec<String>, String> {
        let reply = crate::theme::wallpaper_request(&serde_json::json!({"cmd": "list-monitors"}))?;
        Ok(reply.get("monitors").and_then(Value::as_array)
            .map(|items| items.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default())
    }

    fn set(&self, monitor: &str, file: Option<&Path>, mode: &str, color: &str) -> Result<(), String> {
        let file_value = file.map(|f| Value::from(f.to_string_lossy().into_owned())).unwrap_or(Value::Null);
        let request = serde_json::json!({"cmd": "set", "monitor": monitor, "file": file_value, "mode": mode, "color": color});
        match crate::theme::wallpaper_request(&request) {
            Ok(_) => Ok(()),
            Err(_) if !shell_running() => {
                let mut data = self.saved();
                let path = file.filter(|_| mode != COLOR_ONLY).map(|f| f.to_string_lossy().into_owned());
                data.insert(monitor.to_owned(), tessel_shell::desktop::config::wallpaper_entry(path.as_deref(), mode, color));
                if let Some(parent) = self.config_path.parent() {
                    std::fs::create_dir_all(parent).map_err(|e| tessel_core::pyerr::os_error_path(&e, parent))?;
                }
                let text = tessel_core::pyfmt::json_dumps(&Value::Object(data), &tessel_shell::desktop::config::INDENT2);
                write_atomic(&self.config_path, text.as_bytes())?;
                // As when the running shell sets it: a chosen wallpaper ends the slideshow.
                tessel_shell::wallpaper_slideshow::turn_off(&self.config_path.with_file_name("slideshow.json")).map_err(|e| e.to_string())
            }
            Err(error) => Err(error),
        }
    }
}

/// The Desktop Layout page's backends (shared with its presets).
#[derive(Clone)]
pub struct LayoutBackends {
    pub bridge: Arc<dyn PresetBridge>,
    pub workspaces: Option<Arc<dyn WorkspaceBackend>>,
    pub tiling: Option<Arc<dyn TilingBackend>>,
    pub clock: Option<Arc<dyn ClockBackend>>,
    pub icons: Option<Arc<dyn DesktopIconsBackend>>,
}

impl LayoutBackends {
    /// Read the current layout (worker thread).
    pub fn state(&self) -> LayoutState {
        self.bridge.refresh();
        LayoutState {
            config: self.bridge.config(),
            workspaces: self.workspaces.as_ref().and_then(|b| b.load().ok()).map(|s| s.count),
            gapless: self.tiling.as_ref().and_then(|b| b.load_preferences().ok())
                .map(|prefs| prefs.get("gapless") == Some(&Value::Bool(true))),
            clock: self.clock.as_ref().and_then(|c| c.load().ok()),
            desktop_icons: self.icons.as_ref().and_then(|b| b.shown().ok()),
            monitors: self.bridge.monitors(),
        }
    }
}

/// The Theme & Wallpaper page's backends (GTK thread).
pub struct AppearanceBackends {
    pub color: Option<Rc<dyn ColorSettings>>,
    pub icons: Rc<dyn IconThemeSettings>,
    pub cursors: Rc<dyn CursorThemeSettings>,
    pub fonts: Rc<dyn FontSettings>,
    pub icon_dirs: Vec<PathBuf>,
    pub cursor_dirs: Vec<PathBuf>,
    /// Whether a font family is installed.
    pub font_installed: Rc<dyn Fn(&str) -> bool>,
}

/// Families every system resolves (fontconfig aliases).
const GENERIC_FAMILIES: [&str; 6] = ["sans", "sans-serif", "serif", "monospace", "system-ui", "cursive"];

/// Whether pango knows `family` (GTK thread).
pub fn pango_has_family(family: &str) -> bool {
    let wanted = family.trim().to_lowercase();
    if GENERIC_FAMILIES.contains(&wanted.as_str()) {
        return true;
    }
    let context = gtk::Label::new(None).pango_context();
    context.list_families().iter().any(|f| f.name().to_lowercase() == wanted)
}

impl AppearanceBackends {
    /// The same stores the Theme & Wallpaper page writes.
    pub fn system() -> Self {
        Self {
            color: crate::theme::interface_settings().map(|s| Rc::new(crate::theme::GioColorSettings::new(s)) as Rc<dyn ColorSettings>),
            icons: Rc::new(crate::icon_themes::SystemIconThemeSettings::from_session()),
            cursors: Rc::new(crate::cursor_themes::SystemCursorThemeSettings::from_session()),
            fonts: Rc::new(crate::fonts::SystemFontSettings::from_session()),
            icon_dirs: tessel_core::icon_theme::search_dirs(),
            cursor_dirs: tessel_core::icon_theme::search_dirs(),
            font_installed: Rc::new(pango_has_family),
        }
    }

    pub fn icon_installed(&self, id: &str) -> bool { tessel_core::icon_theme::is_installed(&self.icon_dirs, id) }
    pub fn cursor_installed(&self, id: &str) -> bool { tessel_core::cursor_theme::is_installed(&self.cursor_dirs, id) }
    pub fn font_available(&self, font: &str) -> bool { (self.font_installed)(&font_family(font)) }

    /// The current appearance, keeping only values a pack accepts.
    pub fn read(&self) -> Appearance {
        let mut appearance = Appearance {
            color_scheme: self.color.as_ref().map(|c| c.get_string("color-scheme"))
                .filter(|s| COLOR_SCHEMES.iter().any(|(v, _)| *v == s.as_str())),
            icon_theme: self.icons.current().filter(|id| valid_theme_id(id)),
            cursor_theme: self.cursors.current().filter(|id| valid_theme_id(id)),
            cursor_size: Some(self.cursors.size()).filter(|s| gs_system::accessibility_page::CURSOR_SIZES.contains(s)),
            fonts: BTreeMap::new(),
        };
        for key in FONT_KEYS {
            if let Some(font) = font_role(key).and_then(|role| self.fonts.current(role)).and_then(|f| valid_font(&f)) {
                appearance.fonts.insert(key.to_owned(), font);
            }
        }
        appearance
    }
}

/// Apply style, icons, fonts and pointer; themes and fonts that are not
/// installed are left as they are. `done(errors)` runs once.
pub fn apply_appearance(wanted: &Appearance, backends: &AppearanceBackends, done: Box<dyn FnOnce(Vec<String>)>) {
    let mut errors = Vec::new();
    if let (Some(scheme), Some(settings)) = (&wanted.color_scheme, &backends.color) {
        if settings.get_string("color-scheme") != *scheme && !settings.set_string("color-scheme", scheme) {
            errors.push(tr!("The color scheme could not be changed."));
        }
    }
    if let Some(theme) = wanted.icon_theme.as_ref().filter(|t| backends.icon_installed(t)) {
        if backends.icons.current().as_deref() != Some(theme.as_str()) {
            if let Err(error) = backends.icons.set(theme) {
                errors.push(error);
            }
        }
    }
    for (key, font) in &wanted.fonts {
        let Some(role) = font_role(key) else { continue };
        if backends.font_available(font) && backends.fonts.current(role).as_deref() != Some(font.as_str()) {
            if let Err(error) = backends.fonts.set(role, font) {
                errors.push(error);
            }
        }
    }
    let cursors = backends.cursors.clone();
    let theme = wanted.cursor_theme.clone().filter(|t| backends.cursor_installed(t) && cursors.current().as_deref() != Some(t.as_str()));
    let size = wanted.cursor_size.filter(|s| cursors.size() != *s);
    let reloaded = |errors: &mut Vec<String>, applied: crate::cursor_themes::Applied| {
        errors.extend(applied.errors);
        if applied.reload_failed {
            errors.push(tr!("The pointer could not be reloaded. It changes the next time you sign in."));
        }
    };
    let finish_size = move |mut errors: Vec<String>, cursors: Rc<dyn CursorThemeSettings>| match size {
        Some(size) => cursors.set_size(size, Box::new(move |applied| {
            reloaded(&mut errors, applied);
            done(errors);
        })),
        None => done(errors),
    };
    match theme {
        Some(theme) => {
            let next = cursors.clone();
            cursors.set(&theme, Box::new(move |applied| {
                reloaded(&mut errors, applied);
                finish_size(errors, next);
            }));
        }
        None => finish_size(errors, cursors),
    }
}

/// Write `bytes` next to `path` and rename it over (never through a link).
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let parent = path.parent().unwrap_or(Path::new("."));
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let temporary = parent.join(format!(".{name}.{}.{stamp}.tmp", std::process::id()));
    let result = (|| {
        let mut file = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600)
            .custom_flags(libc::O_NOFOLLOW).open(&temporary)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&temporary, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    result.map_err(|e| tessel_core::pyerr::os_error_path(&e, path))
}

/// Create a private folder; refuse a link or a file in its place.
pub fn ensure_dir(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::DirBuilderExt;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| tessel_core::pyerr::os_error_path(&e, parent))?;
    }
    match std::fs::DirBuilder::new().mode(0o700).create(path) {
        Err(error) if error.kind() != std::io::ErrorKind::AlreadyExists => return Err(tessel_core::pyerr::os_error_path(&error, path)),
        _ => {}
    }
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_dir() => Ok(()),
        _ => Err(tr!("{path} is not a folder.", path = path.display().to_string())),
    }
}

/// The on-disk name of an embedded file.
pub fn media_file_name(key: &str, media: &Media) -> String {
    format!("{key}-{}", media.name.replace(' ', "_"))
}

/// Write the pack's files into `dir`; key → path.
pub fn extract_media(pack: &ThemePack, dir: &Path) -> Result<BTreeMap<String, PathBuf>, String> {
    let mut paths = BTreeMap::new();
    if pack.media.is_empty() {
        return Ok(paths);
    }
    ensure_dir(dir)?;
    for (key, media) in &pack.media {
        // Checked again here: the names come from a file someone else made.
        if !valid_media_key(key) || valid_media_name(&media.name).is_none() || sniff(&media.data) != Some(media.kind) {
            return Err(invalid("media"));
        }
        let path = dir.join(media_file_name(key, media));
        let same = std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_file())
            && read_limited(&path, MAX_MEDIA_TOTAL as u64).is_ok_and(|data| data == media.data);
        if !same {
            write_atomic(&path, &media.data)?;
        }
        paths.insert(key.clone(), path);
    }
    Ok(paths)
}

/// Apply the layout and wallpapers (worker thread); messages for parts that failed.
pub fn apply_layout_and_wallpapers(pack: &ThemePack, layout: &LayoutBackends, wallpapers: &dyn WallpaperBackend,
                                   media_dir: &Path) -> Vec<String> {
    let mut errors = Vec::new();
    if pack.layout.is_some() {
        // Start from the dock's settings now, not from what this page read
        // earlier (the Undo of a backup reads nothing before).
        layout.bridge.refresh();
        match pack.preset() {
            Some(preset) => match presets::apply_preset(&preset, layout.bridge.as_ref(), layout.workspaces.as_deref(),
                                                        layout.tiling.as_deref(), layout.clock.as_deref(), layout.icons.as_deref()) {
                Ok(failed) => errors.extend(failed),
                Err(error) => errors.push(error),
            },
            None => errors.push(invalid("layout")),
        }
    }
    if pack.wallpapers.is_empty() {
        return errors;
    }
    let files = match extract_media(pack, media_dir) {
        Ok(files) => files,
        Err(error) => {
            errors.push(error);
            return errors;
        }
    };
    let mut monitors = wallpapers.monitors().unwrap_or_default();
    if monitors.is_empty() {
        monitors = pack.wallpapers.iter().map(|w| w.monitor.clone()).collect();
    }
    for monitor in monitors {
        let Some(wallpaper) = pack.wallpapers.iter().find(|w| w.monitor == monitor).or(pack.wallpapers.first()) else { continue };
        let file = wallpaper.media.as_ref().and_then(|key| files.get(key));
        if let Err(error) = wallpapers.set(&monitor, file.map(PathBuf::as_path), &wallpaper.mode, &wallpaper.color) {
            errors.push(error);
        }
    }
    errors
}

/// Build a pack of the current look (worker thread); also messages for
/// wallpapers that could not be included.
pub fn capture(name: &str, appearance: Appearance, layout: &LayoutBackends, wallpapers: &dyn WallpaperBackend,
               include_wallpapers: bool, backup: bool) -> (ThemePack, Vec<String>) {
    let state = layout.state();
    let mut pack = ThemePack { name: name.to_owned(), backup, appearance, layout: Some(layout_section(&state, backup)), ..Default::default() };
    let mut warnings = Vec::new();
    if include_wallpapers {
        let monitors = wallpapers.monitors().unwrap_or_default();
        let (list, media, problems) = wallpaper_section(&wallpapers.saved(), &monitors);
        pack.wallpapers = list;
        pack.media = media;
        warnings = problems;
    }
    (pack, warnings)
}

// ------------------------------------------------------------------ library

/// `~/.local/share/tessel/themes`.
pub fn themes_dir() -> PathBuf {
    tessel_core::paths::suite_data_dir().join("themes")
}

/// A file name for a pack name: lowercase letters, digits and dashes.
pub fn slug(name: &str) -> String {
    let mut slug = String::new();
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            slug.push(c.to_ascii_lowercase());
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let slug: String = slug.trim_end_matches('-').chars().take(48).collect();
    let slug = slug.trim_end_matches('-').to_owned();
    if slug.is_empty() { "theme".into() } else { slug }
}

pub fn valid_stem(stem: &str) -> bool {
    (1..=64).contains(&stem.len()) && !stem.starts_with('-')
        && stem.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// One pack in the library.
#[derive(Clone, Debug, PartialEq)]
pub struct SavedPack {
    pub stem: String,
    pub name: String,
    pub backup: bool,
}

pub fn pack_path(dir: &Path, stem: &str) -> PathBuf {
    dir.join(format!("{stem}.{EXTENSION}"))
}

/// Read and check a pack file anywhere.
pub fn read_pack_file(path: &Path) -> Result<ThemePack, String> {
    let data = read_limited(path, MAX_PACK_BYTES).map_err(|e| match e.kind() {
        std::io::ErrorKind::InvalidData | std::io::ErrorKind::InvalidInput => e.to_string(),
        _ => tessel_core::pyerr::os_error_path(&e, path),
    })?;
    parse_pack(&data)
}

pub fn load_saved(dir: &Path, stem: &str) -> Result<ThemePack, String> {
    if !valid_stem(stem) {
        return Err(not_a_pack());
    }
    read_pack_file(&pack_path(dir, stem))
}

/// The saved packs (own packs by name, then the automatic backups), and
/// messages for files that are not valid packs.
pub fn list_saved(dir: &Path) -> (Vec<SavedPack>, Vec<String>) {
    let mut stems: Vec<String> = std::fs::read_dir(dir).map(|entries| entries.filter_map(|e| e.ok()).filter_map(|e| {
        let name = e.file_name().to_string_lossy().into_owned();
        name.strip_suffix(&format!(".{EXTENSION}")).filter(|s| valid_stem(s)).map(str::to_owned)
    }).collect()).unwrap_or_default();
    stems.sort();
    stems.truncate(MAX_SAVED);
    let (mut packs, mut problems) = (Vec::new(), Vec::new());
    for stem in stems {
        match load_saved(dir, &stem) {
            Ok(pack) => packs.push(SavedPack { stem, name: pack.name, backup: pack.backup }),
            Err(error) => problems.push(format!("{stem}.{EXTENSION}: {error}")),
        }
    }
    packs.sort_by_key(|p| (p.backup, tessel_core::pyjson::casefold(&p.name)));
    (packs, problems)
}

/// Store a pack (after checking it again) under a file named after it; a
/// pack of the same name is replaced. Returns its stem.
pub fn save_pack(dir: &Path, pack: &ThemePack) -> Result<String, String> {
    let bytes = pack.to_bytes();
    parse_pack(&bytes)?;
    ensure_dir(dir)?;
    let base = slug(&pack.name);
    for number in 1..100 {
        let stem = if number == 1 { base.clone() } else { format!("{base}-{number}") };
        let path = pack_path(dir, &stem);
        let free = std::fs::symlink_metadata(&path).is_err();
        if free || load_saved(dir, &stem).is_ok_and(|existing| existing.name == pack.name) {
            write_atomic(&path, &bytes)?;
            return Ok(stem);
        }
    }
    Err(tr!("Too many theme packs have this name."))
}

/// Write a saved pack elsewhere (re-written from its checked values).
pub fn export_saved(dir: &Path, stem: &str, destination: &Path) -> Result<(), String> {
    let pack = load_saved(dir, stem)?.shared();
    write_atomic(destination, &pack.to_bytes())
}

/// Remove a saved pack, and its extracted files unless a wallpaper uses them.
pub fn delete_saved(dir: &Path, stem: &str, in_use: &Map<String, Value>) -> Result<(), String> {
    if !valid_stem(stem) {
        return Err(not_a_pack());
    }
    let path = pack_path(dir, stem);
    std::fs::remove_file(&path).map_err(|e| tessel_core::pyerr::os_error_path(&e, &path))?;
    let media = dir.join(stem);
    let used = in_use.values().filter_map(|entry| entry.get("file_path").and_then(Value::as_str))
        .any(|file| Path::new(file).starts_with(&media));
    if !used && std::fs::symlink_metadata(&media).is_ok_and(|m| m.is_dir()) {
        let _ = std::fs::remove_dir_all(&media);
    }
    Ok(())
}

// ------------------------------------------------------------------ summary

/// What applying `pack` changes, and what it cannot (themes or fonts that
/// are not installed).
pub fn summarize(pack: &ThemePack, icon_installed: &dyn Fn(&str) -> bool, cursor_installed: &dyn Fn(&str) -> bool,
                 font_installed: &dyn Fn(&str) -> bool) -> (Vec<String>, Vec<String>) {
    let (mut lines, mut warnings) = (Vec::new(), Vec::new());
    let a = &pack.appearance;
    if let Some(scheme) = &a.color_scheme {
        let caption = COLOR_SCHEMES.iter().find(|(v, _)| *v == scheme.as_str()).map(|(_, c)| tr!(*c)).unwrap_or_default();
        lines.push(tr!("Style: {style}", style = caption.as_str()));
    }
    if let Some(theme) = &a.icon_theme {
        lines.push(tr!("Icons: {theme}", theme = theme.as_str()));
        if !icon_installed(theme) {
            warnings.push(tr!("The icon theme “{theme}” is not installed. Your current icons are kept.", theme = theme.as_str()));
        }
    }
    if let Some(theme) = &a.cursor_theme {
        lines.push(tr!("Pointer: {theme}", theme = theme.as_str()));
        if !cursor_installed(theme) {
            warnings.push(tr!("The pointer theme “{theme}” is not installed. Your current pointer is kept.", theme = theme.as_str()));
        }
    }
    if let Some(size) = a.cursor_size {
        lines.push(tr!("Pointer size: {size}", size = size));
    }
    let mut roles = Vec::new();
    for (key, font) in &a.fonts {
        if let Some(role) = font_role(key) {
            roles.push(role.title());
        }
        let family = font_family(font);
        if !font_installed(&family) {
            warnings.push(tr!("The font “{font}” is not installed. Your current font is kept.", font = family.as_str()));
        }
    }
    if !roles.is_empty() {
        lines.push(tr!("Fonts: {fonts}", fonts = roles.join(", ")));
    }
    if let Some(layout) = &pack.layout {
        if layout.get("dock").and_then(Value::as_object).is_some_and(|d| !d.is_empty()) {
            lines.push(tr!("Dock, panel and appearance options"));
        }
        if let Some(count) = layout.get("workspaces").and_then(Value::as_i64) {
            lines.push(tr!("Workspaces: {count}", count = count));
        }
        if layout.get("clock").is_some() {
            lines.push(tr!("Clock format"));
        }
    }
    if !pack.wallpapers.is_empty() {
        lines.push(tr!("Wallpapers: {count}", count = pack.wallpapers.len()));
    }
    (lines, warnings)
}

// ------------------------------------------------------------------ the page

pub const PACKS_CSS: &str = "
.theme-packs .theme-pack-name { font-weight: 600; }
.theme-packs list { background: transparent; }
.theme-packs row { padding: 6px 4px; }
";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PickKind {
    Open,
    Save,
}

/// Ask for a file: `(kind, suggested name, done)`. Tests use a fake.
pub type FilePicker = Rc<dyn Fn(PickKind, &str, Box<dyn FnOnce(Option<PathBuf>)>)>;

/// Construction seams (`None` = the real ones).
#[derive(Default)]
pub struct ThemePackOptions {
    pub dir: Option<PathBuf>,
    pub appearance: Option<Rc<AppearanceBackends>>,
    pub wallpapers: Option<Arc<dyn WallpaperBackend>>,
    pub picker: Option<FilePicker>,
}

pub struct PackRow {
    pub stem: String,
    pub row: gtk::ListBoxRow,
    pub apply: gtk::Button,
    pub export: gtk::Button,
    pub delete: gtk::Button,
}

/// "Theme packs" on the Desktop Layout page.
pub struct ThemePackSection {
    pub root: gtk::Box,
    pub name_entry: gtk::Entry,
    pub include_wallpapers: gtk::CheckButton,
    pub save_button: gtk::Button,
    pub import_button: gtk::Button,
    pub list: gtk::ListBox,
    pub empty: gtk::Label,
    pub status: gtk::Label,
    pub toast: Toast,
    pub rows: RefCell<Vec<PackRow>>,
    pub saved: RefCell<Vec<SavedPack>>,
    pub busy: Cell<bool>,
    pub dir: PathBuf,
    layout: LayoutBackends,
    wallpapers: Arc<dyn WallpaperBackend>,
    appearance: RefCell<Option<Rc<AppearanceBackends>>>,
    picker: RefCell<Option<FilePicker>>,
    runner: Runner,
    on_applied: RefCell<Option<Rc<dyn Fn()>>>,
    closed: Cell<bool>,
}

fn default_picker(widget: &gtk::Widget) -> FilePicker {
    let weak = widget.downgrade();
    Rc::new(move |kind, suggested, done| {
        let filter = gtk::FileFilter::new();
        filter.set_name(Some(&tr!("Tessel theme packs")));
        filter.add_suffix(EXTENSION);
        let filters = gio::ListStore::new::<gtk::FileFilter>();
        filters.append(&filter);
        let dialog = gtk::FileDialog::builder().modal(true).build();
        dialog.set_filters(Some(&filters));
        dialog.set_default_filter(Some(&filter));
        let parent = weak.upgrade().and_then(|w| w.root()).and_downcast::<gtk::Window>();
        match kind {
            PickKind::Open => {
                dialog.set_title(&tr!("Import Theme Pack"));
                dialog.open(parent.as_ref(), gio::Cancellable::NONE, move |result| done(result.ok().and_then(|f| f.path())));
            }
            PickKind::Save => {
                dialog.set_title(&tr!("Export Theme Pack"));
                dialog.set_initial_name(Some(suggested));
                dialog.save(parent.as_ref(), gio::Cancellable::NONE, move |result| done(result.ok().and_then(|f| f.path())));
            }
        }
    })
}

impl ThemePackSection {
    pub fn new(options: ThemePackOptions, layout: LayoutBackends, runner: Runner) -> Rc<Self> {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 10);
        root.add_css_class("theme-packs");
        root.append(&label(&tr!("Theme packs"), Some("gs-section-title")));
        root.append(&label(&tr!("Save your style, icons, pointer, fonts, wallpapers, dock and panel as a theme pack, to go back to it later or share it. Pinned apps, shortcuts and startup apps are never included."), Some("subtitle")));
        let save_row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        let name_entry = gtk::Entry::builder().hexpand(true).max_length(MAX_NAME_CHARS as i32)
            .placeholder_text(tr!("Name for this look")).build();
        crate::util::accessible_label(&name_entry, &tr!("Name for this look"));
        save_row.append(&name_entry);
        let include_wallpapers = gtk::CheckButton::builder().label(tr!("Include wallpapers")).active(true).build();
        save_row.append(&include_wallpapers);
        let save_button = gtk::Button::with_label(&tr!("Save Current Look"));
        save_row.append(&save_button);
        let import_button = gtk::Button::with_label(&tr!("Import…"));
        save_row.append(&import_button);
        root.append(&save_row);
        let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).build();
        list.add_css_class("boxed-list");
        root.append(&list);
        let empty = label(&tr!("No theme packs saved yet."), Some("subtitle"));
        root.append(&empty);
        let status = label("", Some("subtitle"));
        root.append(&status);
        let toast = Toast::new();
        root.append(toast.widget());
        let section = Rc::new(Self {
            root: root.clone(), name_entry: name_entry.clone(), include_wallpapers, save_button: save_button.clone(),
            import_button: import_button.clone(), list, empty, status, toast, rows: RefCell::new(Vec::new()),
            saved: RefCell::new(Vec::new()), busy: Cell::new(false), dir: options.dir.unwrap_or_else(themes_dir), layout,
            wallpapers: options.wallpapers.unwrap_or_else(|| Arc::new(ShellWallpapers::default())),
            appearance: RefCell::new(options.appearance), picker: RefCell::new(options.picker), runner,
            on_applied: RefCell::new(None), closed: Cell::new(false),
        });
        let weak = Rc::downgrade(&section);
        save_button.connect_clicked(move |_| {
            if let Some(section) = weak.upgrade() {
                section.save_current();
            }
        });
        let weak = Rc::downgrade(&section);
        name_entry.connect_activate(move |_| {
            if let Some(section) = weak.upgrade() {
                section.save_current();
            }
        });
        let weak = Rc::downgrade(&section);
        import_button.connect_clicked(move |_| {
            if let Some(section) = weak.upgrade() {
                section.import();
            }
        });
        section.refresh();
        section
    }

    /// Called after a pack was applied (the page re-reads its layout).
    pub fn set_on_applied(&self, callback: Rc<dyn Fn()>) {
        self.on_applied.replace(Some(callback));
    }

    fn appearance(&self) -> Rc<AppearanceBackends> {
        self.appearance.borrow_mut().get_or_insert_with(|| Rc::new(AppearanceBackends::system())).clone()
    }

    fn picker(&self) -> FilePicker {
        self.picker.borrow_mut().get_or_insert_with(|| default_picker(self.root.upcast_ref::<gtk::Widget>())).clone()
    }

    fn set_status(&self, text: &str, error: bool) {
        if self.closed.get() {
            return;
        }
        self.status.set_text(text);
        if error { self.status.add_css_class("error") } else { self.status.remove_css_class("error") }
    }

    fn set_busy(&self, busy: bool) {
        self.busy.set(busy);
        for widget in [self.save_button.upcast_ref::<gtk::Widget>(), self.import_button.upcast_ref(), self.list.upcast_ref()] {
            widget.set_sensitive(!busy);
        }
    }

    pub fn row(&self, stem: &str) -> Option<(gtk::Button, gtk::Button, gtk::Button)> {
        self.rows.borrow().iter().find(|r| r.stem == stem).map(|r| (r.apply.clone(), r.export.clone(), r.delete.clone()))
    }

    /// Re-read the library (worker thread).
    pub fn refresh(self: &Rc<Self>) {
        let dir = self.dir.clone();
        let weak = Rc::downgrade(self);
        self.runner.run(move || list_saved(&dir), move |result| {
            let Some(section) = weak.upgrade() else { return };
            if let Some((packs, _problems)) = result {
                section.show_list(packs);
            }
        });
    }

    fn show_list(self: &Rc<Self>, packs: Vec<SavedPack>) {
        if self.closed.get() {
            return;
        }
        for row in self.rows.borrow_mut().drain(..) {
            self.list.remove(&row.row);
        }
        for pack in &packs {
            let line = gtk::Box::new(gtk::Orientation::Horizontal, 10);
            let text = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(2).hexpand(true).build();
            let name = gtk::Label::builder().label(&pack.name).xalign(0.0).ellipsize(gtk::pango::EllipsizeMode::End).build();
            name.add_css_class("theme-pack-name");
            text.append(&name);
            if pack.backup {
                text.append(&label(&tr!("Saved automatically before a theme pack was applied"), Some("subtitle")));
            }
            line.append(&text);
            let apply = gtk::Button::with_label(&tr!("Apply"));
            let export = gtk::Button::with_label(&tr!("Export…"));
            let delete = gtk::Button::from_icon_name("user-trash-symbolic");
            delete.set_tooltip_text(Some(&tr!("Delete")));
            crate::util::accessible_label(&delete, &tr!("Delete"));
            for button in [&apply, &export, &delete] {
                button.set_valign(gtk::Align::Center);
                line.append(button);
            }
            let row = gtk::ListBoxRow::builder().child(&line).activatable(false).build();
            self.list.append(&row);
            for (button, action) in [(&apply, 0u8), (&export, 1), (&delete, 2)] {
                let weak = Rc::downgrade(self);
                let stem = pack.stem.clone();
                button.connect_clicked(move |_| {
                    let Some(section) = weak.upgrade() else { return };
                    match action {
                        0 => section.apply_saved(&stem),
                        1 => section.export(&stem),
                        _ => section.delete(&stem),
                    }
                });
            }
            self.rows.borrow_mut().push(PackRow { stem: pack.stem.clone(), row, apply, export, delete });
        }
        self.empty.set_visible(packs.is_empty());
        self.list.set_visible(!packs.is_empty());
        self.saved.replace(packs);
    }

    /// "Save Current Look".
    pub fn save_current(self: &Rc<Self>) {
        if self.busy.get() {
            return;
        }
        let Some(name) = clean_text(&self.name_entry.text(), MAX_NAME_CHARS, false) else {
            self.set_status(&tr!("Enter a name for this look."), true);
            return;
        };
        if self.saved.borrow().iter().any(|p| p.name == name) {
            let weak = Rc::downgrade(self);
            let asked = name.clone();
            choose(&self.root, &tr!("Replace “{name}”?", name = name.as_str()),
                   &tr!("A theme pack with this name already exists. It is replaced with your current look."),
                   &[tr!("Cancel"), tr!("Replace")], move |index| {
                       if index == Some(1) {
                           if let Some(section) = weak.upgrade() {
                               section.save_named(asked);
                           }
                       }
                   }, 1, Some(0));
            return;
        }
        self.save_named(name);
    }

    fn save_named(self: &Rc<Self>, name: String) {
        self.set_busy(true);
        self.set_status(&tr!("Saving your look…"), false);
        let appearance = self.appearance().read();
        let (layout, wallpapers, dir) = (self.layout.clone(), self.wallpapers.clone(), self.dir.clone());
        let include = self.include_wallpapers.is_active();
        let worker_name = name.clone();
        let weak = Rc::downgrade(self);
        self.runner.run(move || {
            let (pack, warnings) = capture(&worker_name, appearance, &layout, wallpapers.as_ref(), include, false);
            (save_pack(&dir, &pack), warnings)
        }, move |result| {
            let Some(section) = weak.upgrade() else { return };
            section.set_busy(false);
            match result {
                Some((Ok(_), warnings)) => {
                    let mut text = tr!("“{name}” saved.", name = name.as_str());
                    for warning in warnings {
                        text = format!("{text}\n{warning}");
                    }
                    section.set_status(&text, false);
                    section.name_entry.set_text("");
                }
                Some((Err(error), _)) => section.set_status(&tr!("Could not save the theme pack: {error}", error = error.as_str()), true),
                None => section.set_status(&tr!("Could not save the theme pack: {error}", error = "worker failed"), true),
            }
            section.refresh();
        });
    }

    /// "Import…": choose a file, then [`Self::import_path`].
    pub fn import(self: &Rc<Self>) {
        if self.busy.get() {
            return;
        }
        let weak = Rc::downgrade(self);
        (self.picker())(PickKind::Open, "", Box::new(move |path| {
            if let (Some(section), Some(path)) = (weak.upgrade(), path) {
                section.import_path(&path);
            }
        }));
    }

    /// Check a pack file and show what it changes before keeping it.
    pub fn import_path(self: &Rc<Self>, path: &Path) {
        if self.busy.get() {
            return;
        }
        self.set_busy(true);
        let file = path.to_path_buf();
        let weak = Rc::downgrade(self);
        self.runner.run(move || read_pack_file(&file), move |result| {
            let Some(section) = weak.upgrade() else { return };
            section.set_busy(false);
            match result {
                Some(Ok(pack)) => {
                    // A pack from elsewhere is never one of this computer's backups.
                    section.confirm_import(pack.shared());
                }
                Some(Err(error)) => section.set_status(&tr!("This theme pack cannot be used: {error}", error = error.as_str()), true),
                None => section.set_status(&tr!("This theme pack cannot be used: {error}", error = "worker failed"), true),
            }
        });
    }

    fn detail(&self, pack: &ThemePack, ending: &str) -> String {
        let backends = self.appearance();
        let (mut lines, warnings) = summarize(pack, &|id| backends.icon_installed(id), &|id| backends.cursor_installed(id),
                                              &|family| (backends.font_installed)(family));
        if lines.is_empty() {
            lines.push(tr!("No visible changes"));
        }
        let mut detail = String::new();
        if let Some(author) = &pack.author {
            detail.push_str(&tr!("By {author}", author = author.as_str()));
            detail.push('\n');
        }
        if let Some(description) = &pack.description {
            detail.push_str(description);
            detail.push('\n');
        }
        if !detail.is_empty() {
            detail.push('\n');
        }
        detail.push_str(&format!("{}\n• {}", tr!("This changes:"), lines.join("\n• ")));
        if !warnings.is_empty() {
            detail.push_str(&format!("\n\n{}", warnings.join("\n")));
        }
        if !ending.is_empty() {
            detail.push_str(&format!("\n\n{ending}"));
        }
        detail
    }

    fn confirm_import(self: &Rc<Self>, pack: ThemePack) {
        let detail = self.detail(&pack, &tr!("Your current look is saved first, so you can go back."));
        let weak = Rc::downgrade(self);
        let message = tr!("Import “{name}”?", name = pack.name.as_str());
        choose(&self.root, &message, &detail, &[tr!("Cancel"), tr!("Save to Theme Packs"), tr!("Save and Apply")], move |index| {
            let Some(section) = weak.upgrade() else { return };
            if matches!(index, Some(1) | Some(2)) {
                section.keep_imported(pack, index == Some(2));
            }
        }, 2, Some(0));
    }

    fn keep_imported(self: &Rc<Self>, pack: ThemePack, apply: bool) {
        self.set_busy(true);
        let dir = self.dir.clone();
        let weak = Rc::downgrade(self);
        let worker_pack = pack.clone();
        self.runner.run(move || save_pack(&dir, &worker_pack), move |result| {
            let Some(section) = weak.upgrade() else { return };
            section.set_busy(false);
            match result {
                Some(Ok(stem)) => {
                    section.set_status(&tr!("“{name}” saved.", name = pack.name.as_str()), false);
                    section.refresh();
                    if apply {
                        section.apply_pack(stem, pack);
                    }
                }
                Some(Err(error)) => section.set_status(&tr!("Could not save the theme pack: {error}", error = error.as_str()), true),
                None => section.set_status(&tr!("Could not save the theme pack: {error}", error = "worker failed"), true),
            }
        });
    }

    /// A saved pack's Apply: show what it changes, then apply.
    pub fn apply_saved(self: &Rc<Self>, stem: &str) {
        if self.busy.get() {
            return;
        }
        self.set_busy(true);
        let (dir, worker_stem, stem) = (self.dir.clone(), stem.to_owned(), stem.to_owned());
        let weak = Rc::downgrade(self);
        self.runner.run(move || load_saved(&dir, &worker_stem), move |result| {
            let Some(section) = weak.upgrade() else { return };
            section.set_busy(false);
            let pack = match result {
                Some(Ok(pack)) => pack,
                Some(Err(error)) => return section.set_status(&tr!("This theme pack cannot be used: {error}", error = error.as_str()), true),
                None => return section.set_status(&tr!("This theme pack cannot be used: {error}", error = "worker failed"), true),
            };
            let ending = if pack.backup { String::new() } else { tr!("Your current look is saved first, so you can go back.") };
            let detail = section.detail(&pack, &ending);
            let weak = Rc::downgrade(&section);
            choose(&section.root, &tr!("Apply “{name}”?", name = pack.name.as_str()), &detail, &[tr!("Cancel"), tr!("Apply")],
                   move |index| {
                       if index == Some(1) {
                           if let Some(section) = weak.upgrade() {
                               section.apply_pack(stem, pack);
                           }
                       }
                   }, 1, Some(0));
        });
    }

    /// Keep the current look as "Before …", then apply `pack` (saved as `stem`).
    pub fn apply_pack(self: &Rc<Self>, stem: String, pack: ThemePack) {
        if self.busy.get() {
            return;
        }
        self.set_busy(true);
        self.set_status(&tr!("Applying “{name}”…", name = pack.name.as_str()), false);
        let backends = self.appearance();
        let current = backends.read();
        let backup_name: String = tr!("Before {name}", name = pack.name.as_str()).chars().take(MAX_NAME_CHARS).collect();
        let (layout, wallpapers, dir) = (self.layout.clone(), self.wallpapers.clone(), self.dir.clone());
        let worker_pack = pack.clone();
        let make_backup = !pack.backup;
        let worker_backup = backup_name.clone();
        let weak = Rc::downgrade(self);
        self.runner.run(move || {
            let mut backup = None;
            if make_backup {
                let (snapshot, _) = capture(&worker_backup, current, &layout, wallpapers.as_ref(), true, true);
                match save_pack(&dir, &snapshot) {
                    Ok(stem) => backup = Some(stem),
                    Err(error) => return Err(error),
                }
            }
            Ok((apply_layout_and_wallpapers(&worker_pack, &layout, wallpapers.as_ref(), &dir.join(&stem)), backup))
        }, move |result| {
            let Some(section) = weak.upgrade() else { return };
            let (errors, backup) = match result {
                Some(Ok(done)) => done,
                Some(Err(error)) => {
                    section.set_busy(false);
                    section.set_status(&tr!("Your current look could not be saved, so nothing was changed: {error}", error = error.as_str()), true);
                    return;
                }
                None => (vec!["worker failed".to_owned()], None),
            };
            let weak = Rc::downgrade(&section);
            let name = pack.name.clone();
            apply_appearance(&pack.appearance, &backends, Box::new(move |more| {
                let Some(section) = weak.upgrade() else { return };
                section.set_busy(false);
                let errors: Vec<String> = errors.into_iter().chain(more).collect();
                if errors.is_empty() {
                    let message = tr!("“{name}” applied.", name = name.as_str());
                    section.set_status(&message, false);
                    if let (Some(backup), false) = (backup, section.closed.get()) {
                        let weak = Rc::downgrade(&section);
                        section.toast.show(&message, Some(&tr!("Undo")), Some(Box::new(move || {
                            if let Some(section) = weak.upgrade() {
                                section.undo(&backup);
                            }
                        })), 10);
                    }
                } else {
                    section.set_status(&tr!("Some settings could not be applied: {error}", error = errors.join("; ")), true);
                }
                section.refresh();
                let callback = section.on_applied.borrow().clone();
                if let Some(callback) = callback {
                    callback();
                }
            }));
        });
    }

    /// Apply a backup without asking (the toast's Undo).
    pub fn undo(self: &Rc<Self>, stem: &str) {
        match load_saved(&self.dir, stem) {
            Ok(pack) => self.apply_pack(stem.to_owned(), pack),
            Err(error) => self.set_status(&tr!("This theme pack cannot be used: {error}", error = error.as_str()), true),
        }
    }

    /// A saved pack's Export…: choose where, then [`Self::export_to`].
    pub fn export(self: &Rc<Self>, stem: &str) {
        if self.busy.get() {
            return;
        }
        let weak = Rc::downgrade(self);
        let owned = stem.to_owned();
        (self.picker())(PickKind::Save, &format!("{stem}.{EXTENSION}"), Box::new(move |path| {
            if let (Some(section), Some(path)) = (weak.upgrade(), path) {
                section.export_to(&owned, &path);
            }
        }));
    }

    pub fn export_to(self: &Rc<Self>, stem: &str, path: &Path) {
        let mut path = path.to_path_buf();
        if path.extension().is_none_or(|e| e != EXTENSION) {
            let mut name = path.file_name().unwrap_or_default().to_os_string();
            name.push(format!(".{EXTENSION}"));
            path.set_file_name(name);
        }
        self.set_busy(true);
        let (dir, stem, destination) = (self.dir.clone(), stem.to_owned(), path.clone());
        let weak = Rc::downgrade(self);
        self.runner.run(move || export_saved(&dir, &stem, &destination), move |result| {
            let Some(section) = weak.upgrade() else { return };
            section.set_busy(false);
            match result {
                Some(Ok(())) => section.set_status(&tr!("Exported to {path}.", path = path.display().to_string()), false),
                Some(Err(error)) => section.set_status(&tr!("Could not export the theme pack: {error}", error = error.as_str()), true),
                None => section.set_status(&tr!("Could not export the theme pack: {error}", error = "worker failed"), true),
            }
        });
    }

    /// A saved pack's Delete (asks first).
    pub fn delete(self: &Rc<Self>, stem: &str) {
        if self.busy.get() {
            return;
        }
        let found = self.saved.borrow().iter().find(|p| p.stem == stem).cloned();
        let Some(pack) = found else { return };
        let weak = Rc::downgrade(self);
        choose(&self.root, &tr!("Delete “{name}”?", name = pack.name.as_str()),
               &tr!("The theme pack is removed. Your current look does not change."), &[tr!("Cancel"), tr!("Delete")],
               move |index| {
                   if index != Some(1) {
                       return;
                   }
                   let Some(section) = weak.upgrade() else { return };
                   let in_use = section.wallpapers.saved();
                   match delete_saved(&section.dir, &pack.stem, &in_use) {
                       Ok(()) => section.set_status(&tr!("“{name}” deleted.", name = pack.name.as_str()), false),
                       Err(error) => section.set_status(&tr!("Could not delete the theme pack: {error}", error = error.as_str()), true),
                   }
                   section.refresh();
               }, 0, Some(0));
    }

    pub fn close(&self) {
        self.closed.set(true);
        self.toast.dismiss();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01\x08\x06\0\0\0\x1f\x15\xc4\x89";

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("gs-theme-share-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn sample() -> ThemePack {
        let mut fonts = BTreeMap::new();
        fonts.insert("interface".to_owned(), "Cantarell 11".to_owned());
        fonts.insert("titlebar".to_owned(), "Noto Sans Bold 10".to_owned());
        let mut media = BTreeMap::new();
        media.insert("m1".to_owned(), Media { name: "sunset beach.png".into(), kind: MediaKind::Png, data: PNG.to_vec() });
        ThemePack {
            name: "Night Owl".into(), author: Some("Someone".into()), description: Some("Dark.\nCalm.".into()), backup: false,
            appearance: Appearance { color_scheme: Some("prefer-dark".into()), icon_theme: Some("Papirus-Dark".into()),
                                     cursor_theme: Some("Bibata".into()), cursor_size: Some(32), fonts },
            layout: Some(layout_section(&LayoutState { workspaces: Some(3), gapless: Some(true), ..Default::default() }, false)),
            wallpapers: vec![Wallpaper { monitor: "DP-1".into(), mode: "Fill".into(), color: "rgb(0,0,0)".into(), media: Some("m1".into()) },
                             Wallpaper { monitor: "HDMI-A-1".into(), mode: "Color Only".into(), color: "rgb(18,52,86)".into(), media: None }],
            media,
        }
    }

    fn with(edit: impl FnOnce(&mut Map<String, Value>)) -> Result<ThemePack, String> {
        let Value::Object(mut data) = sample().to_value() else { unreachable!() };
        edit(&mut data);
        parse_pack(&serde_json::to_vec(&Value::Object(data)).unwrap())
    }

    #[test]
    fn a_pack_round_trips_and_holds_no_machine_fields() {
        let pack = sample();
        assert_eq!(parse_pack(&pack.to_bytes()).unwrap(), pack);
        let dock = pack.layout.as_ref().unwrap()["dock"].as_object().unwrap();
        assert!(!dock.contains_key("monitor") && !dock.contains_key("monitor_overrides") && !dock.contains_key("pins"));
        assert!(dock.contains_key("edge") && dock.contains_key("accent_color"));
        let preset = pack.preset().unwrap();
        assert_eq!((preset.workspaces, preset.gapless), (Some(3), Some(true)));
        // Minimal pack: only a name.
        let minimal = parse_pack(br#"{"format": "tessel-theme-pack", "version": 1, "name": " Plain "}"#).unwrap();
        assert_eq!((minimal.name.as_str(), minimal.layout.is_none(), minimal.appearance.is_empty()), ("Plain", true, true));
    }

    #[test]
    fn unknown_keys_and_commands_are_refused() {
        let cases: Vec<(&str, Box<dyn FnOnce(&mut Map<String, Value>)>)> = vec![
            ("exec", Box::new(|d| { d.insert("exec".into(), "rm -rf ~".into()); })),
            ("autostart", Box::new(|d| { d.insert("autostart".into(), serde_json::json!(["evil.desktop"])); })),
            ("appearance.gtk_css", Box::new(|d| { d["appearance"]["gtk_css"] = "* {}".into(); })),
            ("layout.dock.pins", Box::new(|d| { d["layout"]["dock"]["pins"] = serde_json::json!(["evil.desktop"]); })),
            ("layout.dock.monitor", Box::new(|d| { d["layout"]["dock"]["monitor"] = "DP-1".into(); })),
            ("layout.dock.launchers", Box::new(|d| { d["layout"]["dock"]["launchers"] = serde_json::json!([{"Exec": "sh -c id"}]); })),
            ("layout.shortcuts", Box::new(|d| { d["layout"]["shortcuts"] = serde_json::json!({"W-x": "sh"}); })),
            ("layout.rc_xml", Box::new(|d| { d["layout"]["rc_xml"] = "<keybind/>".into(); })),
            ("wallpapers.command", Box::new(|d| { d["wallpapers"][0]["command"] = "mpv".into(); })),
            ("media.m1.exec", Box::new(|d| { d["media"]["m1"]["exec"] = "x".into(); })),
        ];
        for (key, edit) in cases {
            let error = with(edit).unwrap_err();
            assert!(error.contains(key), "{key}: {error}");
        }
    }

    #[test]
    fn invalid_values_are_refused() {
        let cases: Vec<(&str, Box<dyn FnOnce(&mut Map<String, Value>)>)> = vec![
            ("bad scheme", Box::new(|d| { d["appearance"]["color_scheme"] = "neon".into(); })),
            ("icon path", Box::new(|d| { d["appearance"]["icon_theme"] = "../../.ssh".into(); })),
            ("cursor size", Box::new(|d| { d["appearance"]["cursor_size"] = 13.into(); })),
            ("font control", Box::new(|d| { d["appearance"]["fonts"]["interface"] = "Sans\u{7} 11".into(); })),
            ("dock value", Box::new(|d| { d["layout"]["dock"]["icon_size"] = 4000.into(); })),
            ("workspaces", Box::new(|d| { d["layout"]["workspaces"] = 1000.into(); })),
            ("mode", Box::new(|d| { d["wallpapers"][0]["mode"] = "Spin".into(); })),
            ("color", Box::new(|d| { d["wallpapers"][1]["color"] = "url(file:///etc/passwd)".into(); })),
            ("monitor", Box::new(|d| { d["wallpapers"][0]["monitor"] = "../DP-1".into(); })),
            ("missing media", Box::new(|d| { d["wallpapers"][0]["media"] = "m9".into(); })),
            ("unreferenced media", Box::new(|d| { d["wallpapers"].as_array_mut().unwrap().remove(0); })),
            ("name control", Box::new(|d| { d["name"] = "Bad\u{1b}[31m".into(); })),
            ("name bidi", Box::new(|d| { d["name"] = "abc\u{202e}gnp.exe".into(); })),
            ("name missing", Box::new(|d| { d.remove("name"); })),
            ("version", Box::new(|d| { d["version"] = "1".into(); })),
            ("format", Box::new(|d| { d["format"] = "something-else".into(); })),
        ];
        for (what, edit) in cases {
            assert!(with(edit).is_err(), "{what} was accepted");
        }
        assert!(with(|d| { d["version"] = 2.into(); }).unwrap_err().contains("newer"));
        assert!(parse_pack(b"not json").is_err());
        assert!(parse_pack(b"[]").is_err());
    }

    #[test]
    fn traversal_names_and_files_that_are_not_media_are_refused() {
        for name in ["../evil.png", "a/b.png", "/etc/x.png", ".hidden.png", "x.png/..", "evil.sh", "evil.desktop", "x..png", "noext",
                     "a\\b.png", ""] {
            assert!(with(|d| { d["media"]["m1"]["name"] = name.into(); }).is_err(), "{name:?} was accepted");
        }
        let script = tessel_core::base64::encode(b"#!/bin/sh\nrm -rf ~\n");
        assert!(with(|d| { d["media"]["m1"]["data"] = script.into(); }).unwrap_err().contains("picture or video"));
        // PNG bytes named as a video.
        assert!(with(|d| { d["media"]["m1"]["name"] = "clip.mp4".into(); }).is_err());
        assert!(with(|d| { d["media"]["m1"]["data"] = "***".into(); }).is_err());
        assert!(with(|d| { d["media"]["../x"] = d["media"]["m1"].clone(); }).is_err());
    }

    #[test]
    fn oversized_packs_and_media_are_refused() {
        let big = vec![b' '; MAX_PACK_BYTES as usize + 1];
        assert!(parse_pack(&big).unwrap_err().contains("too large"));
        let mut data = PNG.to_vec();
        data.resize(MAX_MEDIA_TOTAL + 1, 0);
        let encoded = tessel_core::base64::encode(&data);
        assert!(with(|d| { d["media"]["m1"]["data"] = encoded.into(); }).unwrap_err().contains("too large"));
        let many: Vec<Value> = (0..=MAX_WALLPAPERS).map(|i| serde_json::json!({"monitor": format!("DP-{i}"), "mode": "Color Only", "color": "black"})).collect();
        assert!(with(|d| { d["wallpapers"] = Value::Array(many); d.remove("media"); }).is_err());
        let long = "x".repeat(MAX_NAME_CHARS + 1);
        assert!(with(|d| { d["name"] = long.into(); }).is_err());
    }

    #[test]
    fn sniffing_and_safe_names() {
        assert_eq!(sniff(PNG), Some(MediaKind::Png));
        assert_eq!(sniff(b"\0\0\0\x18ftypmp42rest"), Some(MediaKind::IsoMedia));
        assert_eq!(sniff(b"\x1a\x45\xdf\xa3rest"), Some(MediaKind::Webm));
        assert_eq!(sniff(b"GIF89a.."), Some(MediaKind::Gif));
        assert_eq!(sniff(b"<svg onload=alert(1)>"), None);
        assert_eq!(media_name_for(Path::new("/home/u/Pictures/My Sunset (1).PNG"), MediaKind::Png), "My_Sunset__1_.png");
        assert_eq!(media_name_for(Path::new("/x/..hidden"), MediaKind::Jpeg), "hidden.jpg");
        assert_eq!(media_name_for(Path::new("/x/clip.mov"), MediaKind::IsoMedia), "clip.mov");
        assert_eq!(media_name_for(Path::new("/x/clip.png"), MediaKind::Jpeg), "clip_png.jpg");
        assert_eq!(slug("Night Owl!"), "night-owl");
        assert_eq!(slug("夜"), "theme");
        assert_eq!(slug("../../etc"), "etc");
        assert!(!valid_stem("../x") && valid_stem("night-owl-2"));
    }

    struct Bridge(Mutex<DockConfig>);

    impl PresetBridge for Bridge {
        fn config(&self) -> DockConfig { self.0.lock().unwrap().clone() }
        fn refresh(&self) -> bool { true }
        fn save_config(&self, config: &DockConfig) -> bool {
            *self.0.lock().unwrap() = config.clone();
            true
        }
        fn error(&self) -> String { String::new() }
        fn close(&self) {}
    }

    #[derive(Default)]
    struct Walls {
        saved: Mutex<Map<String, Value>>,
        calls: Mutex<Vec<(String, Option<PathBuf>, String, String)>>,
    }

    impl WallpaperBackend for Walls {
        fn saved(&self) -> Map<String, Value> { self.saved.lock().unwrap().clone() }
        fn monitors(&self) -> Result<Vec<String>, String> { Ok(vec!["DP-1".into(), "eDP-1".into()]) }
        fn set(&self, monitor: &str, file: Option<&Path>, mode: &str, color: &str) -> Result<(), String> {
            self.calls.lock().unwrap().push((monitor.into(), file.map(Path::to_path_buf), mode.into(), color.into()));
            Ok(())
        }
    }

    fn backends(bridge: Arc<Bridge>) -> LayoutBackends {
        LayoutBackends { bridge, workspaces: None, tiling: None, clock: None, icons: None }
    }

    /// Issue #47: a bar moved to the top on Dock & Panel is saved per display
    /// (`monitor_overrides`) while the global edge stays "bottom".
    fn top_bar_by_display() -> DockConfig {
        let mut values = DockConfig::default().to_value();
        values["mode"] = "bar".into();
        values["edge"] = "bottom".into();
        values["monitor_overrides"] = serde_json::json!({"DP-1": {"edge": "top", "alignment": "center"},
                                                         "DP-3": {"edge": "top", "alignment": "center"}});
        DockConfig::from_value(&values).unwrap()
    }

    struct Displays(Arc<Bridge>, Vec<String>);

    impl PresetBridge for Displays {
        fn config(&self) -> DockConfig { self.0.config() }
        fn refresh(&self) -> bool { true }
        fn save_config(&self, config: &DockConfig) -> bool { self.0.save_config(config) }
        fn error(&self) -> String { String::new() }
        fn close(&self) {}
        fn monitors(&self) -> Vec<String> { self.1.clone() }
    }

    #[test]
    fn a_pack_keeps_the_placement_shown_on_screen_without_display_names() {
        let state = LayoutState { config: top_bar_by_display(), monitors: vec!["DP-3".into(), "DP-1".into()], ..Default::default() };
        let dock = layout_section(&state, false)["dock"].as_object().unwrap().clone();
        assert_eq!((dock["mode"].as_str(), dock["edge"].as_str(), dock["alignment"].as_str()), (Some("bar"), Some("top"), Some("center")));
        assert!(!dock.contains_key("monitor") && !dock.contains_key("monitor_overrides"));
        // Different edges: the display the dock is shown on, else the first connected one.
        let mut values = top_bar_by_display().to_value();
        values["monitor_overrides"]["DP-3"] = serde_json::json!({"edge": "left", "alignment": "start"});
        let mixed = DockConfig::from_value(&values).unwrap();
        let folded = |config: &DockConfig, monitors: &[&str]| {
            let state = LayoutState { config: config.clone(), monitors: monitors.iter().map(|m| m.to_string()).collect(), ..Default::default() };
            let dock = layout_section(&state, false)["dock"].clone();
            (dock["edge"].as_str().unwrap().to_owned(), dock["alignment"].as_str().unwrap().to_owned())
        };
        assert_eq!(folded(&mixed, &["DP-3", "DP-1"]), ("left".to_owned(), "start".to_owned()));
        assert_eq!(folded(&mixed, &["DP-1", "DP-3"]), ("top".to_owned(), "center".to_owned()));
        assert_eq!(folded(&mixed, &[]), ("top".to_owned(), "center".to_owned()), "first saved display");
        values["monitor"] = "DP-3".into();
        assert_eq!(folded(&DockConfig::from_value(&values).unwrap(), &["DP-1", "DP-3"]), ("left".to_owned(), "start".to_owned()));
        // No per-display placement: the global one.
        assert_eq!(folded(&DockConfig::default(), &["DP-1"]).0, DockConfig::default().edge);
        // A display without its own placement uses the global one.
        assert_eq!(folded(&top_bar_by_display(), &["HDMI-A-1"]), ("bottom".to_owned(), "center".to_owned()));
    }

    #[test]
    fn applying_a_pack_puts_the_dock_on_its_edge_on_every_display_and_undo_restores_each() {
        let dir = temp("placement");
        let library = dir.join("themes");
        let walls = Walls::default();
        // The author's top bar (per display) becomes a pack with a top bar.
        let author = Arc::new(Bridge(Mutex::new(top_bar_by_display())));
        let layout = LayoutBackends { bridge: Arc::new(Displays(author.clone(), vec!["DP-1".into(), "DP-3".into()])),
                                      workspaces: None, tiling: None, clock: None, icons: None };
        let (pack, _) = capture("Teto", Appearance::default(), &layout, &walls, false, false);
        let shared = parse_pack(&pack.to_bytes()).unwrap();
        assert_eq!(shared.layout.as_ref().unwrap()["dock"]["edge"], "top");
        // Someone with a bottom dock, and a left one on a second display.
        let mut values = DockConfig::default().to_value();
        values["mode"] = "dock".into();
        values["edge"] = "bottom".into();
        values["monitor_overrides"] = serde_json::json!({"HDMI-A-1": {"edge": "left", "alignment": "center"}});
        let theirs = DockConfig::from_value(&values).unwrap();
        let bridge = Arc::new(Bridge(Mutex::new(theirs.clone())));
        let layout = LayoutBackends { bridge: Arc::new(Displays(bridge.clone(), vec!["DP-2".into(), "HDMI-A-1".into()])),
                                      workspaces: None, tiling: None, clock: None, icons: None };
        let (before, _) = capture("Before Teto", Appearance::default(), &layout, &walls, false, true);
        let before = load_saved(&library, &save_pack(&library, &before).unwrap()).unwrap();
        assert!(before.backup);
        assert!(apply_layout_and_wallpapers(&shared, &layout, &walls, &dir).is_empty());
        let applied = bridge.config();
        assert_eq!(applied.mode, "bar");
        for display in ["DP-2", "HDMI-A-1"] {
            assert_eq!(applied.for_monitor(display).edge, "top", "{display}");
        }
        // Undo: the backup brings back each display's own placement.
        assert!(apply_layout_and_wallpapers(&before, &layout, &walls, &dir).is_empty());
        let undone = bridge.config();
        assert_eq!((undone.mode.as_str(), undone.for_monitor("DP-2").edge.as_str(), undone.for_monitor("HDMI-A-1").edge.as_str()),
                   ("dock", "bottom", "left"));
        assert_eq!(undone.monitor_overrides, theirs.monitor_overrides);
        // A backup never leaves this computer with display names.
        let exported = dir.join("out.tessel-theme");
        export_saved(&library, "before-teto", &exported).unwrap();
        let out = parse_pack(&std::fs::read(&exported).unwrap()).unwrap();
        assert!(!out.backup);
        let dock = out.layout.as_ref().unwrap()["dock"].as_object().unwrap();
        assert!(!dock.contains_key("monitor_overrides") && !dock.contains_key("monitor"));
        assert_eq!(dock["edge"], "left", "no connected displays known: the first saved display's placement");
        // Display names are refused in a pack that is not a backup, and a
        // backup's are dropped when it is shared.
        let Value::Object(mut data) = before.to_value() else { unreachable!() };
        data.remove("backup");
        assert!(parse_pack(&serde_json::to_vec(&Value::Object(data)).unwrap()).unwrap_err().contains("layout.dock.monitor"));
        let dock = before.shared().layout.unwrap()["dock"].as_object().unwrap().clone();
        assert!(!dock.contains_key("monitor_overrides") && !dock.contains_key("monitor"));
    }

    #[test]
    fn capture_embeds_wallpapers_and_apply_restores_them_through_the_backends() {
        let dir = temp("apply");
        let picture = dir.join("My Beach.png");
        std::fs::write(&picture, PNG).unwrap();
        std::fs::write(dir.join("notes.png"), b"just text").unwrap();
        let walls = Walls::default();
        walls.saved.lock().unwrap().extend([
            ("DP-1".to_owned(), serde_json::json!({"file_path": picture.to_str().unwrap(), "mode": "Fit", "color": "rgb(1,2,3)"})),
            ("eDP-1".to_owned(), serde_json::json!({"file_path": dir.join("notes.png").to_str().unwrap(), "mode": "Fill", "color": "black"})),
            ("_view_prefs".to_owned(), serde_json::json!({"hide_icons": true})),
        ]);
        let bridge = Arc::new(Bridge(Mutex::new(DockConfig::default())));
        let layout = backends(bridge.clone());
        let (pack, warnings) = capture("Mine", Appearance::default(), &layout, &walls, true, false);
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].contains("notes.png"));
        assert_eq!(pack.wallpapers.len(), 1);
        assert_eq!(pack.media["m1"].name, "My_Beach.png");
        let library = dir.join("themes");
        let stem = save_pack(&library, &pack).unwrap();
        assert_eq!(stem, "mine");
        assert_eq!(list_saved(&library).0, vec![SavedPack { stem: "mine".into(), name: "Mine".into(), backup: false }]);
        // Change the dock, then apply the pack again.
        let mut changed = DockConfig::default();
        changed.edge = "left".into();
        *bridge.0.lock().unwrap() = changed;
        let loaded = load_saved(&library, &stem).unwrap();
        let errors = apply_layout_and_wallpapers(&loaded, &layout, &walls, &library.join(&stem));
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(bridge.config().edge, DockConfig::default().edge);
        let calls = walls.calls.lock().unwrap().clone();
        let extracted = library.join("mine").join("m1-My_Beach.png");
        assert_eq!(std::fs::read(&extracted).unwrap(), PNG);
        // DP-1 gets its own wallpaper; eDP-1 (not in the pack) the first one.
        assert_eq!(calls, vec![("DP-1".into(), Some(extracted.clone()), "Fit".into(), "rgb(1,2,3)".into()),
                               ("eDP-1".into(), Some(extracted.clone()), "Fit".into(), "rgb(1,2,3)".into())]);
        // Saving the same name again replaces it; another name gets its own file.
        assert_eq!(save_pack(&library, &pack).unwrap(), "mine");
        let other = ThemePack { name: "Mine!".into(), ..pack.clone() };
        assert_eq!(save_pack(&library, &other).unwrap(), "mine-2");
        // Export re-writes the checked pack.
        export_saved(&library, "mine", &dir.join("out.tessel-theme")).unwrap();
        assert_eq!(read_pack_file(&dir.join("out.tessel-theme")).unwrap(), pack);
        // The extracted files stay while a wallpaper uses them.
        let in_use: Map<String, Value> = [("DP-1".to_owned(), serde_json::json!({"file_path": extracted.to_str().unwrap()}))].into_iter().collect();
        delete_saved(&library, "mine", &in_use).unwrap();
        assert!(extracted.exists() && !pack_path(&library, "mine").exists());
        delete_saved(&library, "mine-2", &Map::new()).unwrap();
        assert!(delete_saved(&library, "../x", &Map::new()).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn extraction_replaces_a_planted_link_instead_of_following_it() {
        let dir = temp("link");
        let target = dir.join("victim");
        std::fs::write(&target, b"keep").unwrap();
        let media_dir = dir.join("pack");
        std::fs::create_dir_all(&media_dir).unwrap();
        let pack = sample();
        std::os::unix::fs::symlink(&target, media_dir.join(media_file_name("m1", &pack.media["m1"]))).unwrap();
        let files = extract_media(&pack, &media_dir).unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"keep");
        assert!(std::fs::symlink_metadata(&files["m1"]).unwrap().is_file());
        // A link in place of the pack's folder is refused.
        let linked = dir.join("linked");
        std::os::unix::fs::symlink(&dir, &linked).unwrap();
        assert!(extract_media(&pack, &linked).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    struct Color(RefCell<String>);
    impl ColorSettings for Color {
        fn get_string(&self, _key: &str) -> String { self.0.borrow().clone() }
        fn set_string(&self, _key: &str, value: &str) -> bool { self.0.replace(value.into()); true }
        fn connect_changed(&self, _key: &str, _handler: Rc<dyn Fn()>) -> u64 { 0 }
        fn disconnect(&self, _id: u64) {}
    }
    struct Icons(RefCell<String>);
    impl IconThemeSettings for Icons {
        fn current(&self) -> Option<String> { Some(self.0.borrow().clone()) }
        fn set(&self, theme: &str) -> Result<(), String> { self.0.replace(theme.into()); Ok(()) }
        fn connect_changed(&self, _handler: Rc<dyn Fn()>) -> u64 { 0 }
        fn disconnect(&self, _id: u64) {}
    }
    struct Cursors(RefCell<String>, Cell<i32>);
    impl CursorThemeSettings for Cursors {
        fn current(&self) -> Option<String> { Some(self.0.borrow().clone()) }
        fn set(&self, theme: &str, done: crate::cursor_themes::AppliedDone) { self.0.replace(theme.into()); done(Default::default()) }
        fn size(&self) -> i32 { self.1.get() }
        fn set_size(&self, size: i32, done: crate::cursor_themes::AppliedDone) { self.1.set(size); done(Default::default()) }
        fn connect_changed(&self, _handler: Rc<dyn Fn()>) -> u64 { 0 }
        fn disconnect(&self, _id: u64) {}
    }
    struct Fonts(RefCell<BTreeMap<String, String>>);
    impl FontSettings for Fonts {
        fn current(&self, role: FontRole) -> Option<String> { self.0.borrow().get(role.target()).cloned() }
        fn set(&self, role: FontRole, font: &str) -> Result<(), String> {
            self.0.borrow_mut().insert(role.target().into(), font.into());
            Ok(())
        }
        fn is_default(&self) -> bool { false }
        fn reset(&self) -> Result<(), String> { Ok(()) }
        fn connect_changed(&self, _handler: Rc<dyn Fn()>) -> u64 { 0 }
        fn disconnect(&self, _id: u64) {}
    }

    #[test]
    fn appearance_applies_through_the_page_backends_and_skips_what_is_missing() {
        let dir = temp("appearance");
        for theme in ["Papirus-Dark", "Bibata"] {
            std::fs::create_dir_all(dir.join(theme).join("cursors")).unwrap();
            std::fs::create_dir_all(dir.join(theme).join("16x16/apps")).unwrap();
            std::fs::write(dir.join(theme).join("cursors/left_ptr"), b"x").unwrap();
            std::fs::write(dir.join(theme).join("index.theme"),
                           format!("[Icon Theme]\nName={theme}\nDirectories=16x16/apps\n\n[16x16/apps]\nSize=16\n")).unwrap();
        }
        let fonts = Rc::new(Fonts(RefCell::default()));
        let backends = AppearanceBackends {
            color: Some(Rc::new(Color(RefCell::new("default".into())))), icons: Rc::new(Icons(RefCell::new("Adwaita".into()))),
            cursors: Rc::new(Cursors(RefCell::new("Adwaita".into()), Cell::new(24))), fonts: fonts.clone(),
            icon_dirs: vec![dir.clone()], cursor_dirs: vec![dir.clone()],
            font_installed: Rc::new(|family: &str| family == "Cantarell"),
        };
        let pack = sample();
        let (lines, warnings) = summarize(&pack, &|id| backends.icon_installed(id), &|id| backends.cursor_installed(id),
                                          &|f| (backends.font_installed)(f));
        assert!(lines.iter().any(|l| l.contains("Papirus-Dark")) && lines.iter().any(|l| l.contains("Wallpapers: 2")), "{lines:?}");
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].contains("Noto Sans"));
        let result = Rc::new(RefCell::new(None));
        let slot = result.clone();
        apply_appearance(&pack.appearance, &backends, Box::new(move |errors| { slot.replace(Some(errors)); }));
        assert_eq!(result.take(), Some(Vec::new()));
        let read = backends.read();
        assert_eq!(read.color_scheme.as_deref(), Some("prefer-dark"));
        assert_eq!(read.icon_theme.as_deref(), Some("Papirus-Dark"));
        assert_eq!((read.cursor_theme.as_deref(), read.cursor_size), (Some("Bibata"), Some(32)));
        // The missing titlebar font was left alone.
        assert_eq!(read.fonts.keys().collect::<Vec<_>>(), ["interface"]);
        // A theme that is not installed is not applied.
        let missing = Appearance { icon_theme: Some("Nowhere".into()), ..Default::default() };
        apply_appearance(&missing, &backends, Box::new(|_| {}));
        assert_eq!(backends.icons.current().as_deref(), Some("Papirus-Dark"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
