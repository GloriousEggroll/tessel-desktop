//! Read, edit and write freedesktop `.desktop` launchers (the Properties
//! dialog of desktop icons and application menu entries).
//!
//! [`DesktopEntry`] keeps the file as its lines: an edit replaces only the
//! lines of the keys it changes, so every other key, group (Desktop Action
//! sections), comment, blank line and localized key stays as it was.
//! [`Launcher`] reads the fields the dialog shows and applies the edited ones;
//! [`save_desktop_launcher`] and [`save_app_entry`] write atomically (a
//! temporary file renamed over the target in the same folder) and keep the
//! file's mode. Application menu entries are never written in place when they
//! are system files: [`AppEntryLocation`] names the user copy under
//! `$XDG_DATA_HOME/applications` with the same relative path, which wins over
//! the system entry of the same desktop ID.
//!
//! Nothing here uses GTK; paths and locales are explicit so tests use fakes.

use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};

/// The main group of a desktop entry.
pub const MAIN_GROUP: &str = "Desktop Entry";

/// A desktop entry file as its lines.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DesktopEntry {
    lines: Vec<String>,
    trailing_newline: bool,
}

fn group_name(line: &str) -> Option<&str> {
    let line = line.trim();
    line.strip_prefix('[').and_then(|l| l.strip_suffix(']'))
}

/// `(key, raw value)` of a `key=value` line; `None` for comments, blank lines
/// and group headers. Spaces around `=` are not part of the key or value.
fn key_value(line: &str) -> Option<(&str, &str)> {
    let trimmed = line.trim_start();
    if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with('[') {
        return None;
    }
    let (key, value) = trimmed.split_once('=')?;
    Some((key.trim_end(), value.trim_start()))
}

/// Escape a string value (Desktop Entry spec, "Possible value types"):
/// `\\`, `\n`, `\t`, `\r`, and `\s` for spaces at the start or end (which a
/// reader would otherwise drop).
pub fn escape(value: &str) -> String {
    let chars: Vec<char> = value.chars().collect();
    let lead = chars.iter().take_while(|c| **c == ' ').count();
    let trail = if lead == chars.len() { 0 } else { chars.iter().rev().take_while(|c| **c == ' ').count() };
    let mut out = String::with_capacity(value.len() + 4);
    for (index, c) in chars.iter().enumerate() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            ' ' if index < lead || index >= chars.len() - trail => out.push_str("\\s"),
            _ => out.push(*c),
        }
    }
    out
}

/// Undo [`escape`]. Other escapes (`\;` of lists) are kept as written.
pub fn unescape(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('s') => out.push(' '),
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('\\') => out.push('\\'),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}

/// The locale suffixes to look up, best first, from GLib-style language
/// names (`g_get_language_names`: `de_DE.UTF-8`, `de_DE`, `de`, `C`):
/// encodings and the C/POSIX locales are not used in desktop files.
pub fn locale_keys(language_names: &[String]) -> Vec<String> {
    let mut keys: Vec<String> = Vec::new();
    for name in language_names {
        if name.is_empty() || name.contains('.') || name == "C" || name == "POSIX" {
            continue;
        }
        if !keys.contains(name) {
            keys.push(name.clone());
        }
    }
    keys
}

impl DesktopEntry {
    pub fn parse(text: &str) -> Self {
        let trailing_newline = text.is_empty() || text.ends_with('\n');
        let lines = text.lines().map(str::to_owned).collect();
        Self { lines, trailing_newline }
    }

    pub fn to_text(&self) -> String {
        let mut text = self.lines.join("\n");
        if self.trailing_newline && !self.lines.is_empty() {
            text.push('\n');
        }
        text
    }

    /// Line range of the main group's body: `(header, end)`; `end` is the
    /// next group's header or the end of the file.
    fn main_range(&self) -> Option<(usize, usize)> {
        let header = self.lines.iter().position(|l| group_name(l) == Some(MAIN_GROUP))?;
        let end = self.lines[header + 1..].iter().position(|l| group_name(l).is_some()).map_or(self.lines.len(), |i| header + 1 + i);
        Some((header, end))
    }

    fn find(&self, key: &str) -> Vec<usize> {
        let Some((header, end)) = self.main_range() else { return Vec::new() };
        (header + 1..end).filter(|&i| key_value(&self.lines[i]).is_some_and(|(k, _)| k == key)).collect()
    }

    /// The raw (escaped) value of `key` in the main group. Later duplicates
    /// win, as in GLib.
    pub fn raw(&self, key: &str) -> Option<&str> {
        self.find(key).last().and_then(|&i| key_value(&self.lines[i])).map(|(_, v)| v)
    }

    /// The unescaped string value of `key` in the main group.
    pub fn get(&self, key: &str) -> Option<String> {
        self.raw(key).map(unescape)
    }

    /// The value of `key` for the first of `locales` that has one
    /// (`key[locale]`), else the unlocalized value; with the localized key
    /// that was used.
    pub fn get_localized(&self, key: &str, locales: &[String]) -> (Option<String>, Option<String>) {
        for locale in locales {
            let localized = format!("{key}[{locale}]");
            if let Some(value) = self.get(&localized) {
                return (Some(value), Some(localized));
            }
        }
        (self.get(key), None)
    }

    /// Set `key` in the main group to the escaped `value`: the existing line
    /// is replaced in place (duplicates removed), else the key is added after
    /// the group's last entry. A file without the group gets one first.
    pub fn set(&mut self, key: &str, value: &str) {
        let line = format!("{key}={}", escape(value));
        let found = self.find(key);
        if let Some((&first, rest)) = found.split_first() {
            self.lines[first] = line;
            for &index in rest.iter().rev() {
                self.lines.remove(index);
            }
            return;
        }
        let Some((header, end)) = self.main_range() else {
            self.lines.splice(0..0, [format!("[{MAIN_GROUP}]"), line]);
            if self.lines.len() > 2 && !self.lines[2].trim().is_empty() {
                self.lines.insert(2, String::new());
            }
            return;
        };
        // After the group's last entry: blank lines and comments before the
        // next group stay with that group.
        let at = (header + 1..end).rev().find(|&i| key_value(&self.lines[i]).is_some()).map_or(header + 1, |i| i + 1);
        self.lines.insert(at, line);
    }

    /// Remove every `key=` line of the main group.
    pub fn remove(&mut self, key: &str) {
        for index in self.find(key).into_iter().rev() {
            self.lines.remove(index);
        }
    }
}

/// What the Properties dialog shows and edits.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Fields {
    pub name: String,
    pub comment: String,
    /// `Exec=` of an application, `URL=` of a link.
    pub command: String,
    /// `Path=` (the working folder).
    pub path: String,
    pub terminal: bool,
    /// `Icon=`: a theme icon name or an absolute file path.
    pub icon: String,
}

/// A loaded launcher: its entry, type, shown fields and the localized keys
/// the shown Name and Comment came from.
#[derive(Clone, Debug)]
pub struct Launcher {
    pub entry: DesktopEntry,
    /// `Type=` (Application when missing).
    pub kind: String,
    pub fields: Fields,
    pub name_key: Option<String>,
    pub comment_key: Option<String>,
}

fn parse_bool(value: Option<String>) -> bool {
    value.is_some_and(|v| matches!(v.trim(), "true" | "1"))
}

impl Launcher {
    pub fn from_text(text: &str, locales: &[String]) -> Self {
        let entry = DesktopEntry::parse(text);
        let kind = entry.get("Type").filter(|t| !t.is_empty()).unwrap_or_else(|| "Application".into());
        let (name, name_key) = entry.get_localized("Name", locales);
        let (comment, comment_key) = entry.get_localized("Comment", locales);
        let fields = Fields {
            name: name.unwrap_or_default(),
            comment: comment.unwrap_or_default(),
            command: entry.get(if kind == "Link" { "URL" } else { "Exec" }).unwrap_or_default(),
            path: entry.get("Path").unwrap_or_default(),
            terminal: parse_bool(entry.get("Terminal")),
            icon: entry.get("Icon").unwrap_or_default(),
        };
        Self { entry, kind, fields, name_key, comment_key }
    }

    pub fn load(path: &Path, locales: &[String]) -> std::io::Result<Self> {
        Ok(Self::from_text(&std::fs::read_to_string(path)?, locales))
    }

    pub fn is_link(&self) -> bool {
        self.kind == "Link"
    }

    /// Whether `edited` differs from what was loaded.
    pub fn changed(&self, edited: &Fields) -> bool {
        let mut edited = edited.clone();
        if self.is_link() {
            // Links have no working folder or terminal to change.
            edited.path = self.fields.path.clone();
            edited.terminal = self.fields.terminal;
        }
        edited != self.fields
    }

    /// Save is possible: something changed and the command (or URL) is set.
    pub fn can_save(&self, edited: &Fields) -> bool {
        self.changed(edited) && !edited.command.trim().is_empty()
    }

    /// The entry with the changed fields written; unchanged fields keep
    /// their lines byte for byte. Name and Comment set the unlocalized key
    /// and, when the shown value was localized, that localized key too.
    pub fn apply(&self, edited: &Fields) -> DesktopEntry {
        let mut entry = self.entry.clone();
        let old = &self.fields;
        let mut text = |key: &str, localized: Option<&String>, value: &str| {
            let keys = std::iter::once(key.to_owned()).chain(localized.cloned());
            for key in keys {
                if value.is_empty() && key != "Name" {
                    entry.remove(&key);
                } else {
                    entry.set(&key, value);
                }
            }
        };
        if edited.name != old.name {
            text("Name", self.name_key.as_ref(), &edited.name);
        }
        if edited.comment != old.comment {
            text("Comment", self.comment_key.as_ref(), &edited.comment);
        }
        if edited.command != old.command {
            text(if self.is_link() { "URL" } else { "Exec" }, None, &edited.command);
        }
        if edited.icon != old.icon {
            text("Icon", None, &edited.icon);
        }
        if !self.is_link() {
            if edited.path != old.path {
                text("Path", None, &edited.path);
            }
            if edited.terminal != old.terminal {
                entry.set("Terminal", if edited.terminal { "true" } else { "false" });
            }
        }
        entry
    }
}

/// Write `text` to `path` atomically: a temporary file in the same folder,
/// flushed, given `mode`, then renamed over `path` (which replaces a
/// symlink at `path` itself, never the file it points to).
pub fn write_atomic(path: &Path, text: &str, mode: u32) -> std::io::Result<()> {
    let dir = path.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "entry".into());
    static COUNTER: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let serial = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let temporary = dir.join(format!(".{name}.{}-{serial}.tmp", std::process::id()));
    let result = (|| {
        let mut file = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&temporary)?;
        file.write_all(text.as_bytes())?;
        file.set_permissions(std::fs::Permissions::from_mode(mode & 0o7777))?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&temporary, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    result
}

/// The mode a rewritten file gets: the old file's (through a symlink: its
/// target's), always readable and writable by its owner; 0644 when unknown.
pub fn kept_mode(path: &Path) -> u32 {
    std::fs::metadata(path).map(|m| m.permissions().mode() & 0o7777).unwrap_or(0o644) | 0o600
}

/// Save a launcher on the desktop at `path` (its place in the desktop
/// folder). A symlink or a file the user may not write is replaced by a
/// regular file there with the edits; the mode (the executable bit some
/// file managers require to trust a launcher) is kept.
pub fn save_desktop_launcher(path: &Path, text: &str) -> std::io::Result<PathBuf> {
    write_atomic(path, text, kept_mode(path))?;
    Ok(path.to_path_buf())
}

/// Where an application menu entry lives and where its user copy goes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppEntryLocation {
    /// Path below an `applications` folder (the desktop ID's source).
    pub relative: PathBuf,
    /// `$XDG_DATA_HOME/applications/<relative>`: the only file ever written.
    pub user_file: PathBuf,
    /// The same entry in a system data folder (what Restore Defaults brings back).
    pub system_file: Option<PathBuf>,
}

fn plain_relative(path: &Path) -> Option<PathBuf> {
    let normal = path.components().all(|c| matches!(c, Component::Normal(_)));
    (normal && path.components().next().is_some()).then(|| path.to_path_buf())
}

impl AppEntryLocation {
    /// `filename` is the entry the menu shows (a user copy when one exists);
    /// `user_data_dir` is `$XDG_DATA_HOME`, `data_dirs` `$XDG_DATA_DIRS`.
    pub fn new(filename: &Path, desktop_id: &str, user_data_dir: &Path, data_dirs: &[PathBuf]) -> Self {
        let user_apps = user_data_dir.join("applications");
        let mut roots = vec![user_apps.clone()];
        roots.extend(data_dirs.iter().map(|d| d.join("applications")));
        let relative = roots.iter()
            .find_map(|apps| filename.strip_prefix(apps).ok().and_then(plain_relative))
            .or_else(|| plain_relative(Path::new(desktop_id)))
            .or_else(|| filename.file_name().map(PathBuf::from))
            .unwrap_or_else(|| PathBuf::from("launcher.desktop"));
        let system_file = data_dirs.iter()
            .filter(|d| d.as_path() != user_data_dir)
            .map(|d| d.join("applications").join(&relative))
            .find(|p| p.is_file() && !p.starts_with(&user_apps));
        Self { user_file: user_apps.join(&relative), relative, system_file }
    }

    /// A user copy is in place over a system entry: Restore Defaults applies.
    pub fn has_override(&self) -> bool {
        self.system_file.is_some() && self.user_file.is_file()
    }

    /// Delete the user copy so the system entry shows again. Refused when
    /// there is no system entry (the user's own launcher would be lost).
    pub fn restore_defaults(&self) -> std::io::Result<()> {
        if self.system_file.is_none() {
            return Err(std::io::Error::new(std::io::ErrorKind::NotFound, "no system entry to restore"));
        }
        std::fs::remove_file(&self.user_file)
    }
}

/// Save an application menu entry read from `source`: always to
/// `location.user_file` (folders made as needed), with `source`'s mode.
pub fn save_app_entry(source: &Path, text: &str, location: &AppEntryLocation) -> std::io::Result<PathBuf> {
    if let Some(parent) = location.user_file.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mode = kept_mode(source) & 0o777;
    write_atomic(&location.user_file, text, mode)?;
    Ok(location.user_file.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("tessel-desktop-entry-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    const SAMPLE: &str = "# A comment kept as is\n\
[Desktop Entry]\n\
Type=Application\n\
Name=Files\n\
Name[de]=Dateien\n\
Comment=Browse files\n\
Comment[de]=Dateien durchsuchen\n\
Exec=nautilus --new-window %U\n\
Icon=org.gnome.Nautilus\n\
X-Custom-Key=kept\n\
Actions=new-window;\n\
\n\
# Before the action\n\
[Desktop Action new-window]\n\
Name=New Window\n\
Exec=nautilus --new-window\n";

    fn de() -> Vec<String> {
        locale_keys(&["de_DE.UTF-8".into(), "de_DE".into(), "de.UTF-8".into(), "de".into(), "C".into()])
    }

    #[test]
    fn escaping_round_trips() {
        assert_eq!(escape("a\\b\nc\td\re"), "a\\\\b\\nc\\td\\re");
        assert_eq!(escape("  two  words "), "\\s\\stwo  words\\s");
        assert_eq!(escape("   "), "\\s\\s\\s");
        assert_eq!(unescape("\\s\\stwo\\n\\t\\r\\\\x\\;y"), "  two\n\t\r\\x\\;y");
        for value in ["sh -c \"echo \\\"hi\\\"\"", " lead", "trail ", "tab\there", "back\\slash", "multi\nline", ""] {
            assert_eq!(unescape(&escape(value)), value, "{value:?}");
        }
    }

    #[test]
    fn locale_keys_skip_encodings_and_c() {
        assert_eq!(de(), ["de_DE", "de"]);
        assert_eq!(locale_keys(&["sr_RS@latin".into(), "sr@latin".into(), "sr".into(), "POSIX".into()]), ["sr_RS@latin", "sr@latin", "sr"]);
    }

    #[test]
    fn unchanged_round_trip_is_byte_exact() {
        let launcher = Launcher::from_text(SAMPLE, &de());
        assert_eq!(launcher.apply(&launcher.fields.clone()).to_text(), SAMPLE);
        assert!(!launcher.changed(&launcher.fields));
        let no_newline = "[Desktop Entry]\nName=X\nExec=x";
        assert_eq!(DesktopEntry::parse(no_newline).to_text(), no_newline);
    }

    #[test]
    fn reads_localized_fields() {
        let launcher = Launcher::from_text(SAMPLE, &de());
        assert_eq!(launcher.fields.name, "Dateien");
        assert_eq!(launcher.name_key.as_deref(), Some("Name[de]"));
        assert_eq!(launcher.fields.comment, "Dateien durchsuchen");
        assert_eq!(launcher.fields.command, "nautilus --new-window %U");
        assert!(!launcher.fields.terminal);
        let english = Launcher::from_text(SAMPLE, &[]);
        assert_eq!((english.fields.name.as_str(), english.name_key.clone()), ("Files", None));
    }

    #[test]
    fn edits_keep_unknown_keys_comments_actions_and_locales() {
        let launcher = Launcher::from_text(SAMPLE, &de());
        let mut edited = launcher.fields.clone();
        edited.name = "Meine Dateien".into();
        edited.icon = "/home/u/icons/files.png".into();
        edited.terminal = true;
        edited.path = " /srv/data".into();
        assert!(launcher.can_save(&edited));
        let text = launcher.apply(&edited).to_text();
        assert_eq!(text, "# A comment kept as is\n\
[Desktop Entry]\n\
Type=Application\n\
Name=Meine Dateien\n\
Name[de]=Meine Dateien\n\
Comment=Browse files\n\
Comment[de]=Dateien durchsuchen\n\
Exec=nautilus --new-window %U\n\
Icon=/home/u/icons/files.png\n\
X-Custom-Key=kept\n\
Actions=new-window;\n\
Path=\\s/srv/data\n\
Terminal=true\n\
\n\
# Before the action\n\
[Desktop Action new-window]\n\
Name=New Window\n\
Exec=nautilus --new-window\n");
        // Read back: the edits, and the action's own Name is untouched.
        let again = Launcher::from_text(&text, &de());
        assert_eq!(again.fields, edited);
        assert_eq!(Launcher::from_text(&text, &[]).fields.name, "Meine Dateien");
    }

    #[test]
    fn unlocalized_name_only_sets_name_and_empty_values_remove_keys() {
        let launcher = Launcher::from_text("[Desktop Entry]\nName=App\nComment=Old\nExec=app\nPath=/tmp\n", &de());
        let mut edited = launcher.fields.clone();
        edited.name = "New".into();
        edited.comment.clear();
        edited.path.clear();
        edited.command = "app --flag \"quoted arg\" 'x'".into();
        assert_eq!(launcher.apply(&edited).to_text(), "[Desktop Entry]\nName=New\nExec=app --flag \"quoted arg\" 'x'\n");
        edited.command = "  ".into();
        assert!(!launcher.can_save(&edited), "an empty command cannot be saved");
    }

    #[test]
    fn links_edit_url_and_ignore_terminal() {
        let launcher = Launcher::from_text("[Desktop Entry]\nType=Link\nName=Site\nURL=https://a.example/\n", &[]);
        assert!(launcher.is_link());
        assert_eq!(launcher.fields.command, "https://a.example/");
        let mut edited = launcher.fields.clone();
        edited.terminal = true;
        assert!(!launcher.changed(&edited));
        edited.command = "https://b.example/".into();
        assert_eq!(launcher.apply(&edited).to_text(), "[Desktop Entry]\nType=Link\nName=Site\nURL=https://b.example/\n");
    }

    #[test]
    fn set_adds_a_missing_group_and_removes_duplicates() {
        let mut entry = DesktopEntry::parse("# only a comment\n");
        entry.set("Name", "X");
        assert_eq!(entry.to_text(), "[Desktop Entry]\nName=X\n\n# only a comment\n");
        let mut entry = DesktopEntry::parse("[Desktop Entry]\nIcon=a\nIcon = b\n[Other]\nIcon=c\n");
        assert_eq!(entry.get("Icon").as_deref(), Some("b"), "the last duplicate wins");
        entry.set("Icon", "d");
        assert_eq!(entry.to_text(), "[Desktop Entry]\nIcon=d\n[Other]\nIcon=c\n");
    }

    #[test]
    fn desktop_launcher_keeps_mode_and_replaces_symlinks() {
        let dir = scratch("desktop");
        let path = dir.join("app.desktop");
        std::fs::write(&path, SAMPLE).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        let launcher = Launcher::load(&path, &[]).unwrap();
        let mut edited = launcher.fields.clone();
        edited.name = "Renamed".into();
        save_desktop_launcher(&path, &launcher.apply(&edited).to_text()).unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o7777, 0o755, "the executable bit stays");
        assert_eq!(Launcher::load(&path, &[]).unwrap().fields.name, "Renamed");
        let leftovers: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(leftovers.len(), 1, "no temporary files: {leftovers:?}");

        // A symlink to a file the user may not write becomes a regular copy.
        let system = dir.join("system");
        std::fs::create_dir_all(&system).unwrap();
        let target = system.join("tool.desktop");
        std::fs::write(&target, "[Desktop Entry]\nName=Tool\nExec=tool\n").unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o444)).unwrap();
        let link = dir.join("tool.desktop");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let launcher = Launcher::load(&link, &[]).unwrap();
        let mut edited = launcher.fields.clone();
        edited.icon = "utilities-terminal".into();
        save_desktop_launcher(&link, &launcher.apply(&edited).to_text()).unwrap();
        let meta = std::fs::symlink_metadata(&link).unwrap();
        assert!(meta.file_type().is_file(), "no longer a symlink");
        assert_eq!(meta.permissions().mode() & 0o777, 0o644, "readable copy the owner may edit");
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "[Desktop Entry]\nName=Tool\nExec=tool\n", "the target is untouched");
        assert_eq!(std::fs::read_to_string(&link).unwrap(), "[Desktop Entry]\nName=Tool\nExec=tool\nIcon=utilities-terminal\n");
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o644)).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn app_entries_are_saved_as_user_copies() {
        let dir = scratch("apps");
        let (user, sys1, sys2) = (dir.join("home/.local/share"), dir.join("usr/local/share"), dir.join("usr/share"));
        let system = sys2.join("applications/kde4/okular.desktop");
        std::fs::create_dir_all(system.parent().unwrap()).unwrap();
        std::fs::write(&system, SAMPLE).unwrap();
        let dirs = vec![sys1.clone(), sys2.clone()];
        let location = AppEntryLocation::new(&system, "kde4-okular.desktop", &user, &dirs);
        assert_eq!(location.relative, Path::new("kde4/okular.desktop"));
        assert_eq!(location.user_file, user.join("applications/kde4/okular.desktop"));
        assert_eq!(location.system_file.as_deref(), Some(system.as_path()));
        assert!(!location.has_override());
        let launcher = Launcher::load(&system, &[]).unwrap();
        let mut edited = launcher.fields.clone();
        edited.name = "Reader".into();
        let saved = save_app_entry(&system, &launcher.apply(&edited).to_text(), &location).unwrap();
        assert_eq!(saved, location.user_file);
        assert_eq!(std::fs::read_to_string(&system).unwrap(), SAMPLE, "the system file is never written");
        let copy = std::fs::read_to_string(&saved).unwrap();
        assert!(copy.contains("Name=Reader\n") && copy.contains("[Desktop Action new-window]") && copy.contains("X-Custom-Key=kept"));
        assert_eq!(std::fs::metadata(&saved).unwrap().permissions().mode() & 0o777, 0o644);
        // Read from the user copy now: same location, Restore Defaults applies.
        let again = AppEntryLocation::new(&saved, "kde4-okular.desktop", &user, &dirs);
        assert_eq!(again, location);
        assert!(again.has_override());
        again.restore_defaults().unwrap();
        assert!(!saved.exists() && system.exists());

        // The user's own entry: saved in place, nothing to restore.
        let own = user.join("applications/mine.desktop");
        std::fs::write(&own, "[Desktop Entry]\nName=Mine\nExec=mine\n").unwrap();
        let location = AppEntryLocation::new(&own, "mine.desktop", &user, &dirs);
        assert_eq!((location.user_file.clone(), location.system_file.clone()), (own.clone(), None));
        assert!(!location.has_override());
        assert!(location.restore_defaults().is_err());
        assert!(own.exists());
        // Unknown origin: the desktop ID names the copy; never a path outside.
        let odd = AppEntryLocation::new(Path::new("/opt/x/y.desktop"), "../evil.desktop", &user, &dirs);
        assert_eq!(odd.user_file, user.join("applications/y.desktop"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
