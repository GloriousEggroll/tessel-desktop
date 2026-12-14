//! Names and icons for windows whose app id has no desktop entry of its own,
//! shared by the dock and the Alt+Tab switcher (issue #52).
//!
//! Games and some programs report app ids that no installed desktop entry
//! declares: Proton games are `steam_app_<id>`, Wine and Proton programs are
//! the Windows executable (`wow.exe`), and AppImages often use a reverse-DNS
//! id without an installed entry. This module reads, never writes:
//!
//! - [`command_launches`]: whether a desktop entry's Exec starts that app
//!   (`steam://rungameid/<id>` for any Steam install, or the `.exe`). The
//!   catalogs use it as their last resolve step, so Steam's own game entries
//!   (`Icon=steam_icon_<id>`) and entries Wine made are found.
//! - [`Identities`]: what Steam knows without an entry: the game name from
//!   `appmanifest_<id>.acf` in every library of `libraryfolders.vdf`, non-Steam
//!   shortcuts from `userdata/*/config/shortcuts.vdf` (binary VDF), icons from
//!   the `steam_icon_<id>` theme icon or Steam's library cache. Native
//!   (`~/.local/share/Steam`, `~/.steam/steam`) and Flatpak installs
//!   (`~/.var/app/<id containing "steam">/…`) are all read.
//! - [`fallback_name`] / [`fallback_icon`]: a readable name for anything else
//!   (the window title for Steam and Windows ids, otherwise the title-cased
//!   last part of the id) and themed icon names GTK tries in order.
//! - Icons that are only a guess (no entry, no Steam icon) come as
//!   [`IconSource::WindowOr`]: a caller that can ask tessel-wc for the
//!   window's own icon (the dock) shows that instead ([`IconSource::Image`]),
//!   e.g. what Wine sets for a game run by umu, Lutris or plain Wine.
//!
//! Results are remembered per app id until [`Identities::clear`]; misses are
//! retried after [`RETRY`], so a game installed while the session runs is
//! picked up.

use std::cell::RefCell;
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::pyjson::casefold;

/// How long a miss (and the scanned Steam folders) stay remembered.
pub const RETRY: Duration = Duration::from_secs(10);
/// Largest metadata file read (libraryfolders.vdf, manifests, shortcuts.vdf).
const MAX_FILE: u64 = 8 * 1024 * 1024;
const GENERIC_ICON: &str = "application-x-executable";
const IMAGE_EXTENSIONS: [&str; 6] = ["png", "jpg", "jpeg", "svg", "ico", "bmp"];

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IconSource {
    /// Icon theme names, the first one the theme has wins.
    Themed(Vec<String>),
    /// An image file.
    File(PathBuf),
    /// Only a guess: nothing named this app's icon. The window's own icon
    /// (tessel-wc's `icon` request) is better where the caller can get one;
    /// otherwise this icon ([`gicon`](Self::gicon) shows it).
    WindowOr(Box<IconSource>),
    /// The icon a window set itself, as the compositor sent it.
    Image(WindowImage),
}

/// Encoded image data (PNG) of a window's own icon. Compared by `key` (the
/// compositor's hash of the image) and length, never byte by byte.
#[derive(Clone)]
pub struct WindowImage {
    pub key: String,
    pub bytes: std::sync::Arc<[u8]>,
}

impl PartialEq for WindowImage {
    fn eq(&self, other: &Self) -> bool {
        self.key == other.key && self.bytes.len() == other.bytes.len()
    }
}

impl Eq for WindowImage {}

impl std::fmt::Debug for WindowImage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "WindowImage({}, {} bytes)", self.key, self.bytes.len())
    }
}

impl IconSource {
    pub fn themed(names: &[&str]) -> Self {
        Self::Themed(names.iter().map(|n| n.to_string()).collect())
    }

    /// `icon`, marked as a guess the window's own icon may replace.
    pub fn window_or(icon: IconSource) -> Self {
        match icon {
            Self::WindowOr(_) => icon,
            other => Self::WindowOr(Box::new(other)),
        }
    }

    pub fn gicon(&self) -> gio::Icon {
        use gio::prelude::*;
        match self {
            Self::Themed(names) => {
                let names: Vec<&str> = names.iter().map(String::as_str).collect();
                gio::ThemedIcon::from_names(&names).upcast()
            }
            Self::File(path) => gio::FileIcon::new(&gio::File::for_path(path)).upcast(),
            Self::WindowOr(fallback) => fallback.gicon(),
            Self::Image(image) => gio::BytesIcon::new(&glib::Bytes::from(&image.bytes[..])).upcast(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Identity {
    pub name: String,
    pub icon: IconSource,
}

// ---- App id kinds -----------------------------------------------------------

/// The Steam app id of a `steam_app_<digits>` app id (never 0).
pub fn steam_app_id(app_id: &str) -> Option<u64> {
    let app_id = app_id.trim();
    let prefix = app_id.get(..10)?;
    if !prefix.eq_ignore_ascii_case("steam_app_") {
        return None;
    }
    let digits = &app_id[10..];
    if digits.is_empty() || digits.len() > 20 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok().filter(|id| *id != 0)
}

/// The executable name of a Windows program's app id (`wow.exe`).
pub fn windows_executable(app_id: &str) -> Option<&str> {
    let app_id = app_id.trim();
    let stem_len = app_id.len().checked_sub(4).filter(|n| *n > 0)?;
    let ext = app_id.get(stem_len..)?;
    (ext.eq_ignore_ascii_case(".exe") && !app_id.contains(['/', '\\', ' '])).then_some(app_id)
}

/// The last part of a path in Unix or Windows notation.
fn base_name(value: &str) -> &str {
    value.rsplit(['/', '\\']).next().unwrap_or(value)
}

fn command_tokens(commandline: &str) -> impl Iterator<Item = &str> {
    commandline.split(|c: char| c.is_whitespace() || c == '"' || c == '\'').filter(|t| !t.is_empty())
}

/// Whether a desktop entry whose Exec is `commandline` starts the program
/// that reports `app_id`. Only Steam game and Windows executable ids match
/// this way; every other id needs its own desktop id or StartupWMClass.
pub fn command_launches(app_id: &str, commandline: &str) -> bool {
    if let Some(id) = steam_app_id(app_id) {
        let wanted = id.to_string();
        for scheme in ["steam://rungameid/", "steam://run/", "steam://launch/"] {
            let mut rest = commandline;
            while let Some(at) = rest.find(scheme) {
                rest = &rest[at + scheme.len()..];
                if rest.starts_with(&wanted) && !rest[wanted.len()..].starts_with(|c: char| c.is_ascii_digit()) {
                    return true;
                }
            }
        }
        return false;
    }
    if let Some(exe) = windows_executable(app_id) {
        let exe = casefold(exe);
        return command_tokens(commandline).any(|token| casefold(base_name(token)) == exe);
    }
    false
}

// ---- Fallbacks --------------------------------------------------------------

fn title_case(text: &str) -> String {
    let words: Vec<String> = text
        .split(|c: char| c == '_' || c == '-' || c.is_whitespace())
        .filter(|w| !w.is_empty())
        .map(|word| {
            let mut chars = word.chars();
            chars.next().map(|first| first.to_uppercase().chain(chars).collect()).unwrap_or_default()
        })
        .collect();
    words.join(" ")
}

/// A readable name for a window no catalog entry or Steam metadata names.
/// Steam games and Windows programs use the window title (their ids say
/// nothing); otherwise the id's last part, title-cased
/// (`pro.tuxcore.Lightforge` → `Lightforge`, `gnome-mines` → `Gnome Mines`).
pub fn fallback_name(app_id: &str, title: &str) -> String {
    let app_id = app_id.trim();
    let title = title.trim();
    if (steam_app_id(app_id).is_some() || windows_executable(app_id).is_some()) && !title.is_empty() {
        return title.to_owned();
    }
    let id = app_id.strip_suffix(".desktop").unwrap_or(app_id);
    let id = windows_executable(id).map(|exe| &exe[..exe.len() - 4]).unwrap_or(id);
    let id = base_name(id);
    let last = if id.contains('.') { id.rsplit('.').find(|p| !p.is_empty()).unwrap_or(id) } else { id };
    let name = title_case(last);
    if name.is_empty() { app_id.to_owned() } else { name }
}

/// Theme icons worth trying for an unknown app id.
pub fn fallback_icon(app_id: &str) -> IconSource {
    let app_id = app_id.trim();
    if let Some(id) = steam_app_id(app_id) {
        return IconSource::Themed(vec![format!("steam_icon_{id}"), "steam".into(), GENERIC_ICON.into()]);
    }
    if windows_executable(app_id).is_some() {
        return IconSource::themed(&["wine", GENERIC_ICON]);
    }
    let mut names: Vec<String> = Vec::new();
    let id = app_id.strip_suffix(".desktop").unwrap_or(app_id);
    if !id.is_empty() && !id.contains(['/', '\\']) {
        names.push(id.to_owned());
        let lower = id.to_lowercase();
        if lower != id {
            names.push(lower.clone());
        }
        if let Some(last) = lower.rsplit('.').next().filter(|last| *last != lower && !last.is_empty()) {
            names.push(last.to_owned());
        }
    }
    names.push(GENERIC_ICON.into());
    IconSource::Themed(names)
}

// ---- VDF --------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub enum Vdf {
    Str(String),
    Int(u64),
    Map(Vec<(String, Vdf)>),
}

impl Vdf {
    /// A child by key, ignoring ASCII case (Steam is not consistent).
    pub fn get(&self, key: &str) -> Option<&Vdf> {
        match self {
            Vdf::Map(items) => items.iter().find(|(k, _)| k.eq_ignore_ascii_case(key)).map(|(_, v)| v),
            _ => None,
        }
    }

    pub fn text(&self, key: &str) -> Option<&str> {
        match self.get(key)? {
            Vdf::Str(s) => Some(s.as_str()),
            _ => None,
        }
    }

    pub fn int(&self, key: &str) -> Option<u64> {
        match self.get(key)? {
            Vdf::Int(n) => Some(*n),
            Vdf::Str(s) => s.trim().parse().ok(),
            _ => None,
        }
    }

    pub fn children(&self) -> &[(String, Vdf)] {
        match self {
            Vdf::Map(items) => items,
            _ => &[],
        }
    }
}

enum Token {
    Text(String),
    Open,
    Close,
}

fn text_tokens(text: &str) -> Vec<Token> {
    let mut tokens = Vec::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '{' => tokens.push(Token::Open),
            '}' => tokens.push(Token::Close),
            '"' => {
                let mut value = String::new();
                while let Some(c) = chars.next() {
                    match c {
                        '"' => break,
                        '\\' => match chars.next() {
                            Some('n') => value.push('\n'),
                            Some('t') => value.push('\t'),
                            Some(other) => value.push(other),
                            None => break,
                        },
                        other => value.push(other),
                    }
                }
                tokens.push(Token::Text(value));
            }
            '/' if chars.peek() == Some(&'/') => {
                for c in chars.by_ref() {
                    if c == '\n' {
                        break;
                    }
                }
            }
            c if c.is_whitespace() => {}
            c => {
                let mut value = String::from(c);
                while let Some(&next) = chars.peek() {
                    if next.is_whitespace() || matches!(next, '{' | '}' | '"') {
                        break;
                    }
                    value.push(next);
                    chars.next();
                }
                // `[$WIN32]` platform conditions follow a value; they are no keys.
                if !(value.starts_with('[') && value.ends_with(']')) {
                    tokens.push(Token::Text(value));
                }
            }
        }
    }
    tokens
}

fn text_map(tokens: &mut std::iter::Peekable<std::vec::IntoIter<Token>>, depth: usize) -> Vec<(String, Vdf)> {
    let mut items = Vec::new();
    while let Some(token) = tokens.next() {
        let key = match token {
            Token::Close => break,
            Token::Open => continue,
            Token::Text(key) => key,
        };
        match tokens.next() {
            Some(Token::Text(value)) => items.push((key, Vdf::Str(value))),
            Some(Token::Open) if depth < 64 => items.push((key, Vdf::Map(text_map(tokens, depth + 1)))),
            _ => break,
        }
    }
    items
}

/// Steam's text KeyValues (`.acf`, `libraryfolders.vdf`); never fails, a
/// broken file just yields less.
pub fn parse_text_vdf(text: &str) -> Vdf {
    let mut tokens = text_tokens(text).into_iter().peekable();
    Vdf::Map(text_map(&mut tokens, 0))
}

struct Binary<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl Binary<'_> {
    fn byte(&mut self) -> Option<u8> {
        let b = *self.bytes.get(self.at)?;
        self.at += 1;
        Some(b)
    }

    fn take(&mut self, n: usize) -> Option<&[u8]> {
        let slice = self.bytes.get(self.at..self.at.checked_add(n)?)?;
        self.at += n;
        Some(slice)
    }

    fn cstring(&mut self) -> Option<String> {
        let rest = self.bytes.get(self.at..)?;
        let end = rest.iter().position(|b| *b == 0)?;
        self.at += end + 1;
        Some(String::from_utf8_lossy(&rest[..end]).into_owned())
    }

    fn wide_string(&mut self) -> Option<String> {
        let mut units = Vec::new();
        loop {
            let pair = self.take(2)?;
            let unit = u16::from_le_bytes([pair[0], pair[1]]);
            if unit == 0 {
                break;
            }
            units.push(unit);
        }
        Some(String::from_utf16_lossy(&units))
    }

    fn map(&mut self, depth: usize) -> Option<Vec<(String, Vdf)>> {
        let mut items = Vec::new();
        loop {
            let kind = match self.byte() {
                Some(kind) => kind,
                // The outermost map may end with the file.
                None if depth == 0 => return Some(items),
                None => return None,
            };
            if kind == 0x08 || kind == 0x0b {
                return Some(items);
            }
            let key = self.cstring()?;
            let value = match kind {
                0x00 if depth < 64 => Vdf::Map(self.map(depth + 1)?),
                0x01 => Vdf::Str(self.cstring()?),
                0x02 | 0x04 | 0x06 => {
                    let b = self.take(4)?;
                    Vdf::Int(u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as u64)
                }
                0x03 => {
                    let b = self.take(4)?;
                    Vdf::Str(f32::from_le_bytes([b[0], b[1], b[2], b[3]]).to_string())
                }
                0x05 => Vdf::Str(self.wide_string()?),
                0x07 | 0x0a => {
                    let b = self.take(8)?;
                    Vdf::Int(u64::from_le_bytes(b.try_into().ok()?))
                }
                _ => return None,
            };
            items.push((key, value));
        }
    }
}

/// Steam's binary KeyValues (`shortcuts.vdf`). `None` when the data is broken.
pub fn parse_binary_vdf(bytes: &[u8]) -> Option<Vdf> {
    Binary { bytes, at: 0 }.map(0).map(Vdf::Map)
}

/// The binary KeyValues of `value` (a map): ints up to `u32::MAX` as int32,
/// larger ones as uint64. Test fixtures use it to write `shortcuts.vdf`.
pub fn binary_vdf(value: &Vdf) -> Vec<u8> {
    fn write_items(out: &mut Vec<u8>, items: &[(String, Vdf)]) {
        for (key, value) in items {
            let (kind, body): (u8, Vec<u8>) = match value {
                Vdf::Map(children) => {
                    let mut body = Vec::new();
                    write_items(&mut body, children);
                    (0x00, body)
                }
                Vdf::Str(text) => (0x01, [text.as_bytes(), &[0]].concat()),
                Vdf::Int(n) if *n <= u32::MAX as u64 => (0x02, (*n as u32).to_le_bytes().to_vec()),
                Vdf::Int(n) => (0x07, n.to_le_bytes().to_vec()),
            };
            out.push(kind);
            out.extend(key.as_bytes());
            out.push(0);
            out.extend(body);
        }
        out.push(0x08);
    }
    let mut out = Vec::new();
    write_items(&mut out, value.children());
    out
}

fn read_limited(path: &Path) -> Option<Vec<u8>> {
    let file = std::fs::File::open(path).ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(MAX_FILE).read_to_end(&mut bytes).ok()?;
    Some(bytes)
}

fn read_text_vdf(path: &Path) -> Option<Vdf> {
    read_limited(path).map(|bytes| parse_text_vdf(&String::from_utf8_lossy(&bytes)))
}

// ---- Steam ------------------------------------------------------------------

/// A non-Steam game added to Steam.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SteamShortcut {
    pub app_id: u32,
    pub name: String,
    pub exe: String,
    pub launch_options: String,
    pub icon: String,
    /// `userdata/<user>/config/grid` (custom artwork, `<appid>_icon.png`).
    pub grid: PathBuf,
}

impl SteamShortcut {
    /// Steam's 64-bit game id for this shortcut.
    pub fn game_id(&self) -> u64 {
        ((self.app_id as u64) << 32) | 0x0200_0000
    }

    fn runs(&self, exe: &str) -> bool {
        let exe = casefold(exe);
        let exe_matches = |token: &str| casefold(base_name(token)) == exe;
        exe_matches(self.exe.trim().trim_matches('"')) || command_tokens(&self.launch_options).any(exe_matches)
    }

    fn identity(&self, fallback: IconSource) -> Option<Identity> {
        let name = self.name.trim();
        if name.is_empty() {
            return None;
        }
        let icon = image_file(Path::new(self.icon.trim().trim_matches('"')))
            .or_else(|| {
                ["png", "jpg"].iter().map(|ext| self.grid.join(format!("{}_icon.{ext}", self.app_id))).find(|p| image_file(p).is_some())
            })
            .map(IconSource::File)
            .unwrap_or(fallback);
        Some(Identity { name: name.to_owned(), icon })
    }
}

fn image_file(path: &Path) -> Option<PathBuf> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    (path.is_absolute() && IMAGE_EXTENSIONS.contains(&ext.as_str()) && path.is_file()).then(|| path.to_path_buf())
}

/// The Steam folders found under one home directory.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SteamInstall {
    /// Steam installs (each has `steamapps/` or `userdata/`).
    pub roots: Vec<PathBuf>,
    /// Library folders of all installs, the installs first.
    pub libraries: Vec<PathBuf>,
    pub shortcuts: Vec<SteamShortcut>,
}

fn push_unique(list: &mut Vec<PathBuf>, path: PathBuf) {
    let path = path.canonicalize().unwrap_or(path);
    if !list.contains(&path) {
        list.push(path);
    }
}

fn sorted_dir(dir: &Path) -> Vec<PathBuf> {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(dir).map(|it| it.flatten().map(|e| e.path()).collect()).unwrap_or_default();
    entries.sort();
    entries
}

impl SteamInstall {
    /// Every Steam install under `home`: native and Flatpak.
    pub fn scan(home: &Path) -> Self {
        let mut candidates = vec![home.join(".local/share/Steam"), home.join(".steam/steam"), home.join(".steam/root")];
        for app in sorted_dir(&home.join(".var/app")) {
            let named_steam = app.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.to_ascii_lowercase().contains("steam"));
            if named_steam {
                candidates.extend([app.join(".local/share/Steam"), app.join(".steam/steam"), app.join("data/Steam")]);
            }
        }
        let mut install = SteamInstall::default();
        for candidate in candidates {
            if candidate.join("steamapps").is_dir() || candidate.join("userdata").is_dir() {
                push_unique(&mut install.roots, candidate);
            }
        }
        for root in install.roots.clone() {
            push_unique(&mut install.libraries, root.clone());
            for file in [root.join("steamapps/libraryfolders.vdf"), root.join("config/libraryfolders.vdf")] {
                let Some(vdf) = read_text_vdf(&file) else { continue };
                let Some(folders) = vdf.get("libraryfolders") else { continue };
                for (_, folder) in folders.children() {
                    let path = match folder {
                        Vdf::Str(path) => Some(path.as_str()),
                        Vdf::Map(_) => folder.text("path"),
                        Vdf::Int(_) => None,
                    };
                    if let Some(path) = path.map(PathBuf::from).filter(|p| p.is_absolute() && p.join("steamapps").is_dir()) {
                        push_unique(&mut install.libraries, path);
                    }
                }
            }
            for user in sorted_dir(&root.join("userdata")) {
                let config = user.join("config");
                let Some(vdf) = read_limited(&config.join("shortcuts.vdf")).and_then(|b| parse_binary_vdf(&b)) else { continue };
                let Some(list) = vdf.get("shortcuts") else { continue };
                for (_, entry) in list.children() {
                    let text = |key: &str| entry.text(key).unwrap_or("").to_owned();
                    install.shortcuts.push(SteamShortcut {
                        app_id: entry.int("appid").unwrap_or(0) as u32,
                        name: text("AppName"),
                        exe: text("Exe"),
                        launch_options: text("LaunchOptions"),
                        icon: text("icon"),
                        grid: config.join("grid"),
                    });
                }
            }
        }
        install
    }

    /// The name in `appmanifest_<id>.acf` of the first library that has it.
    pub fn game_name(&self, id: u64) -> Option<String> {
        self.libraries.iter().find_map(|library| {
            let manifest = read_text_vdf(&library.join(format!("steamapps/appmanifest_{id}.acf")))?;
            let name = manifest.get("AppState")?.text("name")?.trim().to_owned();
            (!name.is_empty()).then_some(name)
        })
    }

    /// Steam's cached library icon of a game, old (`<id>_icon.jpg`) or new
    /// layout (`<id>/<sha1>.jpg`).
    pub fn cached_icon(&self, id: u64) -> Option<PathBuf> {
        self.roots.iter().find_map(|root| {
            let cache = root.join("appcache/librarycache");
            if let Some(old) = image_file(&cache.join(format!("{id}_icon.jpg"))) {
                return Some(old);
            }
            sorted_dir(&cache.join(id.to_string())).into_iter().find(|path| {
                let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
                stem.len() == 40 && stem.bytes().all(|b| b.is_ascii_hexdigit()) && image_file(path).is_some()
            })
        })
    }

    pub fn shortcut_by_id(&self, id: u64) -> Option<&SteamShortcut> {
        self.shortcuts.iter().find(|s| s.app_id != 0 && (s.app_id as u64 == id || s.game_id() == id))
    }

    pub fn shortcut_for_exe(&self, exe: &str) -> Option<&SteamShortcut> {
        self.shortcuts.iter().find(|s| s.runs(exe))
    }
}

/// Whether an icon theme in `dirs` has an app icon named `name`
/// (`<dir>/<theme>/<size>/apps/<name>.png|svg`).
pub fn theme_has_icon(dirs: &[PathBuf], name: &str) -> bool {
    if name.is_empty() || name.contains('/') {
        return false;
    }
    dirs.iter().any(|dir| {
        sorted_dir(dir).iter().any(|theme| {
            sorted_dir(theme).iter().any(|size| {
                ["png", "svg"].iter().any(|ext| size.join("apps").join(format!("{name}.{ext}")).is_file())
            })
        })
    })
}

// ---- Cached lookups -----------------------------------------------------------

#[derive(Default)]
struct State {
    steam: Option<(Instant, SteamInstall)>,
    memo: HashMap<String, (Instant, Option<Identity>)>,
    /// Icons of Steam games without metadata.
    icons: HashMap<u64, (Instant, IconSource)>,
}

/// Remembered lookups for one catalog (main thread only).
pub struct Identities {
    home: PathBuf,
    icon_dirs: Vec<PathBuf>,
    state: RefCell<State>,
}

impl Default for Identities {
    fn default() -> Self {
        Self::new()
    }
}

impl Identities {
    /// The user's home and icon search path.
    pub fn new() -> Self {
        Self::with_paths(crate::paths::home(), crate::icon_theme::search_dirs())
    }

    pub fn with_paths(home: PathBuf, icon_dirs: Vec<PathBuf>) -> Self {
        Self { home, icon_dirs, state: RefCell::default() }
    }

    /// Forget everything (desktop entries changed).
    pub fn clear(&self) {
        *self.state.borrow_mut() = State::default();
    }

    fn steam<T>(&self, use_install: impl FnOnce(&SteamInstall) -> T) -> T {
        let mut state = self.state.borrow_mut();
        if state.steam.as_ref().is_none_or(|(when, _)| when.elapsed() >= RETRY) {
            state.steam = Some((Instant::now(), SteamInstall::scan(&self.home)));
        }
        use_install(&state.steam.as_ref().expect("scanned").1)
    }

    fn steam_icon(&self, install: &SteamInstall, id: u64) -> IconSource {
        let themed = format!("steam_icon_{id}");
        let fallback = fallback_icon(&format!("steam_app_{id}"));
        if theme_has_icon(&self.icon_dirs, &themed) {
            return fallback;
        }
        match install.cached_icon(id) {
            Some(file) => IconSource::File(file),
            None => IconSource::window_or(fallback),
        }
    }

    fn find(&self, app_id: &str) -> Option<Identity> {
        if let Some(id) = steam_app_id(app_id) {
            return self.steam(|install| {
                let icon = self.steam_icon(install, id);
                if let Some(name) = install.game_name(id) {
                    return Some(Identity { name, icon });
                }
                install.shortcut_by_id(id).and_then(|s| s.identity(icon))
            });
        }
        if let Some(exe) = windows_executable(app_id) {
            let guess = IconSource::window_or(fallback_icon(exe));
            return self.steam(|install| install.shortcut_for_exe(exe).and_then(|s| s.identity(guess)));
        }
        None
    }

    /// What Steam knows about `app_id` (`None` for other ids).
    pub fn lookup(&self, app_id: &str) -> Option<Identity> {
        let key = app_id.trim().to_owned();
        if steam_app_id(&key).is_none() && windows_executable(&key).is_none() {
            return None;
        }
        if let Some((when, found)) = self.state.borrow().memo.get(&key) {
            if found.is_some() || when.elapsed() < RETRY {
                return found.clone();
            }
        }
        let found = self.find(&key);
        self.state.borrow_mut().memo.insert(key, (Instant::now(), found.clone()));
        found
    }

    /// The name and icon to show for a window without a catalog entry.
    pub fn describe(&self, app_id: &str, title: &str) -> Identity {
        if let Some(found) = self.lookup(app_id) {
            return found;
        }
        let icon = match steam_app_id(app_id) {
            Some(id) => {
                let known = self.state.borrow().icons.get(&id).filter(|(when, _)| when.elapsed() < RETRY).map(|(_, icon)| icon.clone());
                known.unwrap_or_else(|| {
                    let icon = self.steam(|install| self.steam_icon(install, id));
                    self.state.borrow_mut().icons.insert(id, (Instant::now(), icon.clone()));
                    icon
                })
            }
            None => IconSource::window_or(fallback_icon(app_id)),
        };
        Identity { name: fallback_name(app_id, title), icon }
    }
}

#[cfg(test)]
#[path = "app_identity_tests.rs"]
mod tests;
