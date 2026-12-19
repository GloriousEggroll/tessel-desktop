//! Keys that applications use while another window has the focus (the GlobalShortcuts
//! portal): the store, its triggers and what may share a key. The file format is fixed by
//! contracts/global-shortcuts.md; the approval window and the Keyboard Shortcuts page
//! ([`crate::app_shortcuts_ui`]) are its only writers, the portal reads it.
use std::io;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};

use gtk::{gdk, gio};
use gtk::prelude::*;
use tessel_core::tr;

use crate::shortcuts_model::{normalize, Shortcut};

pub const HEADER: &str = "# tessel-global-shortcuts 1";
const HEADER_NAME: &str = "# tessel-global-shortcuts ";

/// One line of the store.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AppShortcut {
    pub app: String,
    pub id: String,
    /// The key in use, as a trigger ("" when turned off).
    pub trigger: String,
    /// The focused window also gets the key.
    pub pass: bool,
    /// What the application suggested when the user last answered, verbatim.
    pub suggested: String,
    pub description: String,
}

impl AppShortcut {
    /// The key in the form of the desktop's own shortcuts ("" when off or unusable).
    pub fn key(&self) -> String { trigger_to_key(&self.trigger).unwrap_or_default() }

    /// What the user reads: the description, else the ID.
    pub fn name(&self) -> String { shown_name(&self.description, &self.id) }

    fn is(&self, app: &str, id: &str) -> bool { self.app == app && self.id == id }
}

// ---- text ------------------------------------------------------------------

/// `text` from an application, made safe to show on one line: no control or
/// text-direction characters (they can make a name read as another), at most `limit` characters.
pub fn clean(text: &str, limit: usize) -> String {
    let hidden = |c: char| matches!(c, '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{61c}');
    let plain: String = text.chars().filter(|c| !hidden(*c)).map(|c| if c.is_control() { ' ' } else { c }).collect();
    let plain = plain.split_whitespace().collect::<Vec<_>>().join(" ");
    if plain.chars().count() <= limit {
        return plain;
    }
    plain.chars().take(limit.saturating_sub(1)).collect::<String>() + "…"
}

pub fn shown_name(description: &str, id: &str) -> String {
    let text = clean(description, 120);
    if text.is_empty() { clean(id, 120) } else { text }
}

/// The name and icon of an application from its desktop entry; the raw ID without one.
pub fn app_identity(app: &str) -> (String, Option<gio::Icon>) {
    let entry = (!app.contains('/')).then(|| tessel_core::glib_compat::desktop_app_info(&format!("{app}.desktop"))).flatten();
    let name = entry.as_ref().map(|e| clean(&e.display_name(), 80)).filter(|n| !n.is_empty()).unwrap_or_else(|| clean(app, 80));
    (name, entry.and_then(|e| e.icon()))
}

pub fn escape(field: &str) -> String {
    field.replace('\\', "\\\\").replace('\t', "\\t").replace('\n', "\\n").replace('\r', "\\r")
}

pub fn unescape(field: &str) -> String {
    let mut result = String::with_capacity(field.len());
    let mut chars = field.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            result.push(c);
            continue;
        }
        match chars.next() {
            Some('t') => result.push('\t'),
            Some('n') => result.push('\n'),
            Some('r') => result.push('\r'),
            Some('\\') | None => result.push('\\'),
            Some(other) => result.extend(['\\', other]),
        }
    }
    result
}

// ---- store -----------------------------------------------------------------

fn parse_line(line: &[u8]) -> Option<AppShortcut> {
    let line = std::str::from_utf8(line).ok().filter(|l| !l.is_empty() && !l.starts_with('#'))?;
    let fields: Vec<String> = line.split('\t').map(unescape).collect();
    let [app, id, trigger, pass, suggested, description] = <[String; 6]>::try_from(fields).ok()?;
    (!app.is_empty() && !id.is_empty()).then(|| AppShortcut { app, id, trigger, pass: pass == "1", suggested, description })
}

fn format_line(item: &AppShortcut) -> String {
    [item.app.as_str(), &item.id, &item.trigger, if item.pass { "1" } else { "0" }, &item.suggested, &item.description]
        .map(escape).join("\t")
}

/// Every shortcut, in file order; the last line wins when one appears twice.
pub fn parse(data: &[u8]) -> Vec<AppShortcut> {
    let mut result: Vec<AppShortcut> = Vec::new();
    for item in data.split(|b| *b == b'\n').filter_map(parse_line) {
        match result.iter_mut().find(|i| i.is(&item.app, &item.id)) {
            Some(slot) => *slot = item,
            None => result.push(item),
        }
    }
    result
}

/// `data` with `edit` applied to its shortcuts. Lines of shortcuts that stay
/// the same, comments and lines this version cannot read are kept as they are.
fn rewrite(data: &[u8], edit: impl FnOnce(&mut Vec<AppShortcut>)) -> io::Result<Vec<u8>> {
    let first = data.split(|b| *b == b'\n').next().unwrap_or_default();
    if first.starts_with(HEADER_NAME.as_bytes()) && first != HEADER.as_bytes() {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "the file was written by another version of Tessel"));
    }
    let before = parse(data);
    let mut after = before.clone();
    edit(&mut after);
    if after == before {
        return Ok(data.to_vec());
    }
    let mut out: Vec<Vec<u8>> = vec![HEADER.into()];
    let mut written = vec![false; after.len()];
    let lines: Vec<&[u8]> = data.split(|b| *b == b'\n').collect();
    let lines = if lines.last().is_some_and(|l| l.is_empty()) { &lines[..lines.len() - 1] } else { &lines[..] };
    for (index, line) in lines.iter().enumerate() {
        if index == 0 && *line == HEADER.as_bytes() {
            continue;
        }
        let Some(item) = parse_line(line) else {
            out.push(line.to_vec());
            continue;
        };
        let Some(position) = after.iter().position(|i| i.is(&item.app, &item.id)) else { continue };
        if !std::mem::replace(&mut written[position], true) {
            out.push(if after[position] == item { line.to_vec() } else { format_line(&after[position]).into_bytes() });
        }
    }
    out.extend(after.iter().zip(&written).filter(|(_, written)| !**written).map(|(item, _)| format_line(item).into_bytes()));
    out.push(Vec::new());
    Ok(out.join(&b'\n'))
}

#[derive(Clone, Debug)]
pub struct AppShortcutStore {
    pub path: PathBuf,
}

impl Default for AppShortcutStore {
    fn default() -> Self { AppShortcutStore { path: crate::labwc_settings::config_home().join("tessel/global-shortcuts") } }
}

impl AppShortcutStore {
    pub fn new(path: &Path) -> Self { AppShortcutStore { path: path.to_path_buf() } }

    fn read(&self) -> io::Result<Vec<u8>> {
        match std::fs::read(&self.path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
            result => result,
        }
    }

    pub fn load(&self) -> io::Result<Vec<AppShortcut>> { Ok(parse(&self.read()?)) }

    /// Read, `edit` and replace the file while no other writer can: the edit
    /// always sees what another window saved meanwhile. True when it changed.
    pub fn update(&self, edit: impl FnOnce(&mut Vec<AppShortcut>)) -> io::Result<bool> {
        let folder = self.path.parent().unwrap_or(Path::new("."));
        std::fs::create_dir_all(folder)?;
        let _lock = lock(folder)?;
        let before = self.read()?;
        let after = rewrite(&before, edit)?;
        if after == before {
            return Ok(false);
        }
        tessel_core::clock::atomic_write(&self.path, &after, ".global-shortcuts.")?;
        Ok(true)
    }

    /// Change one shortcut as it is in the file now; false when it is gone.
    pub fn change(&self, app: &str, id: &str, edit: impl FnOnce(&mut AppShortcut)) -> io::Result<bool> {
        let mut found = false;
        self.update(|items| if let Some(item) = items.iter_mut().find(|i| i.is(app, id)) {
            edit(item);
            found = true;
        })?;
        Ok(found)
    }

    /// Forget an application: it has to ask again.
    pub fn remove_app(&self, app: &str) -> io::Result<bool> { self.update(|items| items.retain(|i| i.app != app)) }

    /// Put `answers` in, over what is stored for the same shortcuts.
    pub fn answer(&self, answers: &[AppShortcut]) -> io::Result<bool> {
        self.update(|items| for answer in answers {
            match items.iter_mut().find(|i| i.is(&answer.app, &answer.id)) {
                Some(slot) => *slot = answer.clone(),
                None => items.push(answer.clone()),
            }
        })
    }
}

/// An exclusive lock on the folder itself (no lock file: the portal watches the folder), released on drop.
fn lock(folder: &Path) -> io::Result<std::fs::File> {
    let file = std::fs::File::open(folder)?;
    for _ in 0..100 {
        // SAFETY: flock(2) on a descriptor that `file` keeps open.
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
            return Ok(file);
        }
        match io::Error::last_os_error().raw_os_error() {
            Some(libc::EWOULDBLOCK) | Some(libc::EINTR) => std::thread::sleep(std::time::Duration::from_millis(20)),
            _ => return Ok(file), // a file system without locks
        }
    }
    Err(io::Error::new(io::ErrorKind::TimedOut, "another program keeps the file locked"))
}

// ---- triggers --------------------------------------------------------------

/// Trigger modifiers and the letters of the desktop's own key form, in the order triggers are written.
const MODIFIERS: [(&str, &str); 4] = [("CTRL", "C"), ("ALT", "A"), ("SHIFT", "S"), ("LOGO", "W")];

/// Keypad keys without and with Num Lock: the same key.
const KEYPAD: [(&str, &str); 11] = [
    ("KP_Insert", "KP_0"), ("KP_End", "KP_1"), ("KP_Down", "KP_2"), ("KP_Page_Down", "KP_3"), ("KP_Left", "KP_4"), ("KP_Begin", "KP_5"),
    ("KP_Right", "KP_6"), ("KP_Home", "KP_7"), ("KP_Up", "KP_8"), ("KP_Page_Up", "KP_9"), ("KP_Delete", "KP_Decimal"),
];

/// A key that only modifies others (as tessel-wc sees it); the focused window always gets these too.
pub fn is_modifier(symbol: &str) -> bool {
    ["Shift_", "Control_", "Alt_", "Meta_", "Super_", "Hyper_", "ISO_Level3_", "ISO_Level5_"].iter().any(|p| symbol.starts_with(p))
        || ["Caps_Lock", "Num_Lock", "ISO_Lock", "Mode_switch"].contains(&symbol)
}

/// A keysym by name; also `f9` and `page_up`, as the portal takes them.
fn key_named(name: &str) -> Option<gdk::Key> {
    let title = name.split('_').map(|part| {
        let (first, rest) = part.split_at(part.chars().next().map_or(0, char::len_utf8));
        first.to_uppercase() + &rest.to_lowercase()
    }).collect::<Vec<_>>().join("_");
    [name.to_owned(), name.to_lowercase(), title, name.to_uppercase()].into_iter().find_map(gdk::Key::from_name)
}

/// One spelling for each key: a known keysym name, letters in lower case, the digit of a keypad key.
fn symbol_name(name: &str) -> Option<String> {
    let mut chars = name.chars();
    let single = chars.next().filter(|c| chars.next().is_none() && !c.is_ascii_alphanumeric());
    let key = match single {
        Some(c) if !c.is_control() && c != ' ' => {
            // SAFETY: a plain table lookup.
            let keyval = unsafe { gdk::ffi::gdk_unicode_to_keyval(c as u32) };
            unsafe { gtk::glib::translate::from_glib(keyval) }
        }
        Some(_) => return None,
        None => key_named(name)?,
    };
    let key = key.to_lower();
    let mut name = key.name()?.to_string();
    // GDK calls some media keys AudioMicMute, not XF86AudioMicMute.
    let value: u32 = gtk::glib::translate::IntoGlib::into_glib(key);
    if (0x1008_0000..=0x1008_ffff).contains(&value) && !name.starts_with("XF86") {
        name.insert_str(0, "XF86");
    }
    if name == "NoSymbol" || name == "VoidSymbol" || name.is_empty() {
        return None;
    }
    // GDK writes U+20AC where xkbcommon has U20AC.
    let name = name.strip_prefix("U+").map(|code| format!("U{code}")).unwrap_or(name);
    Some(KEYPAD.iter().find(|(plain, _)| *plain == name).map_or(name, |(_, digit)| digit.to_string()))
}

/// `CTRL+ALT+v` → `C-A-v`; `None` for anything that is not a usable trigger.
pub fn trigger_to_key(trigger: &str) -> Option<String> {
    let mut parts: Vec<&str> = trigger.trim().split('+').map(str::trim).collect();
    let symbol = symbol_name(parts.pop().filter(|s| !s.is_empty())?)?;
    let mut letters = Vec::new();
    for part in parts {
        let part = part.to_ascii_uppercase();
        if part != "NUM" {
            letters.push(MODIFIERS.iter().find(|(name, _)| *name == part)?.1);
        }
    }
    join_key(&letters, &symbol)
}

/// In the order the desktop's own shortcuts are written (W-C-A-S).
fn join_key(letters: &[&str], symbol: &str) -> Option<String> {
    if is_modifier(symbol) && !letters.is_empty() {
        return None;
    }
    let mut key: String = ["W", "C", "A", "S"].iter().filter(|l| letters.contains(l)).map(|l| format!("{l}-")).collect();
    key.push_str(symbol);
    Some(key)
}

/// A key as the desktop's own shortcuts write it, spelled the way triggers are
/// (`c-A-V` → `C-A-v`); `None` when no trigger can say it.
pub fn usable_key(key: &str) -> Option<String> {
    let key = crate::compat::strip(key);
    let (modifiers, symbol) = match key.strip_suffix("--") {
        Some(modifiers) => (modifiers, "-"),
        None if key == "-" => ("", "-"),
        None => key.rsplit_once('-').unwrap_or(("", key)),
    };
    let mut letters = Vec::new();
    for part in modifiers.split('-').filter(|_| !modifiers.is_empty()) {
        letters.push(MODIFIERS.iter().find(|(_, letter)| part.eq_ignore_ascii_case(letter))?.1);
    }
    join_key(&letters, &symbol_name(symbol)?)
}

/// `C-A-v` → `CTRL+ALT+v` ("" for no key or one that is not usable).
pub fn key_to_trigger(key: &str) -> String {
    let Some(key) = usable_key(key) else { return String::new() };
    let parts: Vec<&str> = key.split('-').collect();
    let (symbol, letters) = parts.split_last().expect("split gives at least one part");
    MODIFIERS.iter().filter(|(_, letter)| letters.contains(letter)).map(|(name, _)| format!("{name}+")).collect::<String>() + symbol
}

/// A modifier key alone.
pub fn lone_modifier(key: &str) -> bool { is_modifier(key) }

/// Whether the focused window also gets a newly chosen `key`: yes for a key
/// without Ctrl, Alt or Super (it could not be typed any more otherwise).
pub fn default_pass(key: &str) -> bool {
    let letters: Vec<&str> = key.split('-').collect();
    !letters[..letters.len() - 1].iter().any(|l| ["C", "A", "W"].contains(l))
}

/// `key` in a form that compares equal for the same key, however it is spelled.
fn canonical(key: &str) -> String {
    let normal = normalize(key);
    let symbol = normal.rsplit('-').next().unwrap_or_default();
    let spelled = usable_key(key).map(|k| normalize(&k))
        // rc.xml may spell a keypad key in any letter case.
        .or_else(|| KEYPAD.iter().find(|(plain, _)| plain.eq_ignore_ascii_case(symbol))
            .map(|(_, digit)| normalize(&format!("{}{digit}", &normal[..normal.len() - symbol.len()]))));
    spelled.unwrap_or(normal)
}

pub fn same_key(a: &str, b: &str) -> bool { !a.is_empty() && !b.is_empty() && canonical(a) == canonical(b) }

// ---- who else uses a key ---------------------------------------------------

/// `(allowed, message, css class)`, as [`crate::shortcuts_page::check_key`] gives it.
pub type Checked = (bool, String, Option<&'static str>);

/// Whether an application's shortcut may use `key`. Not one of the desktop's
/// own (they win), nor one of `siblings`: `(name, key)` of the same
/// application's other shortcuts. A key of another application is only noted.
pub fn check_app_key(key: &str, desktop: &[Shortcut], siblings: &[(String, String)], others: &[AppShortcut]) -> Checked {
    if key.is_empty() {
        return (true, String::new(), None);
    }
    let Some(key) = usable_key(key) else { return (false, tr!("This is not a valid shortcut."), Some("error")) };
    let found: Vec<&Shortcut> = desktop.iter().filter(|s| same_key(&s.key, &key)).collect();
    if let Some(blocking) = found.iter().find(|s| s.active || s.shadowed) {
        return (false, tr!("Already used by “{value1}”.", value1 = blocking.translated()), Some("error"));
    }
    if let Some((name, _)) = siblings.iter().find(|(_, other)| same_key(other, &key)) {
        return (false, tr!("Already used by “{value1}”.", value1 = name.as_str()), Some("error"));
    }
    if let Some(text) = app_note(others, &key) {
        return (true, text, None);
    }
    if let Some(tiling) = found.iter().find(|s| s.source == "tiling") {
        return (true, tr!("Conflicts with “{value1}” when tiling is turned on.", value1 = tiling.translated()), Some("warning"));
    }
    (true, String::new(), None)
}

/// Which application uses `key`, if one does.
pub fn app_note(apps: &[AppShortcut], key: &str) -> Option<String> {
    let user = apps.iter().find(|i| same_key(&i.key(), key))?;
    Some(tr!("{value1} also uses this key.", value1 = app_identity(&user.app).0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::scratch;

    fn item(app: &str, id: &str, trigger: &str) -> AppShortcut {
        AppShortcut { app: app.into(), id: id.into(), trigger: trigger.into(), pass: true, suggested: trigger.into(), description: format!("{id} text") }
    }

    #[test]
    fn fields_are_escaped_and_bad_lines_are_ignored() {
        for text in ["", "plain", "a\tb\nc\rd\\e", "\\t", "\\", "ü \\\\n"] {
            let escaped = escape(text);
            assert!(!escaped.contains(['\t', '\n', '\r']), "{escaped:?}");
            assert_eq!(unescape(&escaped), text);
        }
        assert_eq!(unescape("a\\xb\\"), "a\\xb\\");
        let data = b"# tessel-global-shortcuts 1\n\n# note\na\tx\tF9\t1\tF8\tTalk\\tnow\nb\ty\tF9\t1\tF8\n\ty\tF9\t1\tF8\td\na\t\tF9\t1\tF8\td\n\
                     bad\xff\tx\tF9\t1\tF8\td\na\tx\t\t0\tF8\tOff\na\tz\tF1\t0\t\t";
        let items = parse(data);
        assert_eq!(items, [AppShortcut { app: "a".into(), id: "x".into(), trigger: String::new(), pass: false, suggested: "F8".into(), description: "Off".into() },
                           AppShortcut { app: "a".into(), id: "z".into(), trigger: "F1".into(), ..Default::default() }]);
    }

    #[test]
    fn updates_keep_every_other_line_and_replace_the_file_privately() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let root = scratch("app-shortcuts-update");
        let store = AppShortcutStore::new(&root.join("tessel/global-shortcuts"));
        assert_eq!(store.load().unwrap(), []);
        assert!(!store.remove_app("a").unwrap() && !store.path.exists(), "nothing to write");
        assert!(store.answer(&[item("a", "x", "F9")]).unwrap());
        assert_eq!(std::fs::read_to_string(&store.path).unwrap(), "# tessel-global-shortcuts 1\na\tx\tF9\t1\tF9\tx text\n");
        let before = std::fs::metadata(&store.path).unwrap();
        assert_eq!(before.permissions().mode() & 0o777, 0o600);
        // Another writer's lines, a comment, a duplicate and a line of a later version.
        std::fs::write(&store.path, "# tessel-global-shortcuts 1\n# mine\nb\tq\\\\\tF1\t1\t\t\na\tx\tF8\t1\tF9\told\na\tx\tF9\t1\tF9\tx text\nc\tone\ttwo\n").unwrap();
        assert!(store.change("a", "x", |i| i.trigger = "F7".into()).unwrap());
        assert_eq!(std::fs::read_to_string(&store.path).unwrap(),
                   "# tessel-global-shortcuts 1\n# mine\nb\tq\\\\\tF1\t1\t\t\na\tx\tF7\t1\tF9\tx text\nc\tone\ttwo\n");
        assert!(!store.change("a", "gone", |i| i.trigger = "F7".into()).unwrap());
        assert!(!store.answer(&store.load().unwrap()).unwrap(), "the same answer writes nothing");
        assert!(store.remove_app("a").unwrap());
        assert_eq!(std::fs::read_to_string(&store.path).unwrap(), "# tessel-global-shortcuts 1\n# mine\nb\tq\\\\\tF1\t1\t\t\nc\tone\ttwo\n");
        assert_ne!(std::fs::metadata(&store.path).unwrap().ino(), before.ino());
        assert_eq!(std::fs::read_dir(root.join("tessel")).unwrap().count(), 1, "no temporary or lock file stays");
        // A file of another version is left alone.
        std::fs::write(&store.path, "# tessel-global-shortcuts 2\nnew\n").unwrap();
        assert!(store.answer(&[item("a", "x", "F9")]).is_err());
        assert_eq!(std::fs::read_to_string(&store.path).unwrap(), "# tessel-global-shortcuts 2\nnew\n");
    }

    #[test]
    fn writers_at_the_same_time_lose_nothing() {
        let store = AppShortcutStore::new(&scratch("app-shortcuts-race").join("global-shortcuts"));
        let threads: Vec<_> = (0..4).map(|n| {
            let store = store.clone();
            std::thread::spawn(move || for i in 0..10 { store.answer(&[item(&format!("app{n}"), &format!("id{i}"), "F9")]).unwrap(); })
        }).collect();
        threads.into_iter().for_each(|t| t.join().unwrap());
        assert_eq!(store.load().unwrap().len(), 40);
    }

    #[test]
    fn triggers_convert_both_ways() {
        for (trigger, key, written) in [
            ("CTRL+ALT+v", "C-A-v", "CTRL+ALT+v"), ("logo+Shift+V", "W-S-v", "SHIFT+LOGO+v"), ("F9", "F9", "F9"), ("v", "v", "v"), ("V", "v", "v"),
            ("Control_R", "Control_R", "Control_R"), ("Alt_L", "Alt_L", "Alt_L"), ("NUM+CTRL+F1", "C-F1", "CTRL+F1"),
            ("SHIFT+LOGO+Page_Up", "W-S-Page_Up", "SHIFT+LOGO+Page_Up"), ("KP_1", "KP_1", "KP_1"), ("KP_End", "KP_1", "KP_1"), ("KP_Add", "KP_Add", "KP_Add"),
            ("XF86AudioMicMute", "XF86AudioMicMute", "XF86AudioMicMute"), ("XF86AudioPlay", "XF86AudioPlay", "XF86AudioPlay"),
            ("CTRL+minus", "C-minus", "CTRL+minus"), ("plus", "plus", "plus"), ("Adiaeresis", "adiaeresis", "adiaeresis"), ("Caps_Lock", "Caps_Lock", "Caps_Lock"),
            ("space", "space", "space"),
        ] {
            assert_eq!(trigger_to_key(trigger).as_deref(), Some(key), "{trigger}");
            assert_eq!(key_to_trigger(key), written, "{key}");
            assert_eq!(trigger_to_key(written).as_deref(), Some(key));
        }
        for (trigger, key) in [("f9", "F9"), ("ctrl+page_up", "C-Page_Up"), ("control_r", "Control_R"), ("SPACE", "space"), ("return", "Return")] {
            assert_eq!(trigger_to_key(trigger).as_deref(), Some(key), "{trigger}");
        }
        for bad in ["", "  ", "CTRL+", "+v", "CTRL++", "HYPER+v", "CTRL+NoSuchKey", "CTRL+ALT", "CTRL+Alt_L", "v+CTRL", "<Control>v", "two words"] {
            assert_eq!(trigger_to_key(bad), None, "{bad}");
        }
        for (typed, key) in [("c-v", Some("C-v")), ("W--", Some("W-minus")), ("-", Some("minus")), ("C-/", Some("C-slash")), ("S-W-E", Some("W-S-e")),
                             ("H-a", None), ("C-", None), ("", None), ("nonsense", None), ("C-Control_R", None)] {
            assert_eq!(usable_key(typed).as_deref(), key, "{typed}");
        }
    }

    #[test]
    fn the_focused_window_keeps_plain_keys_by_default() {
        for (key, pass) in [("v", true), ("F9", true), ("S-v", true), ("Control_R", true), ("C-v", false), ("A-F1", false), ("W-S-v", false), ("minus", true)] {
            assert_eq!(default_pass(key), pass, "{key}");
        }
        assert!(lone_modifier("Control_R") && lone_modifier("Caps_Lock") && lone_modifier("ISO_Level3_Shift") && !lone_modifier("C-v") && !lone_modifier("v"));
    }

    #[test]
    fn desktop_shortcuts_and_siblings_block_a_key_and_other_applications_only_note_it() {
        let own = |key: &str, source: &str, active: bool| Shortcut { key: key.into(), name: format!("{source} {key}"), source: source.into(), active, ..Default::default() };
        let desktop = [own("W-l", "user", true), own("A-Tab", "default", true), own("W-t", "tiling", false), own("C-kp_end", "user", true), own("F3", "user", false)];
        let siblings = [("Mute".to_owned(), "F9".to_owned()), ("Nothing".to_owned(), String::new())];
        let others = [item("org.other.App", "x", "F8")];
        let check = |key: &str| check_app_key(key, &desktop, &siblings, &others);
        assert_eq!(check("W-L").1, "Already used by “user W-l”.");
        assert!(!check("A-Tab").0 && !check("C-KP_1").0 && !check("F9").0 && !check("C-nonsense").0);
        assert_eq!(check("F9").1, "Already used by “Mute”.");
        assert_eq!(check("F8"), (true, "org.other.App also uses this key.".into(), None));
        assert_eq!(check("W-t"), (true, "Conflicts with “tiling W-t” when tiling is turned on.".into(), Some("warning")));
        for free in ["", "v", "F3", "Control_R"] {
            assert_eq!(check(free), (true, String::new(), None), "{free}");
        }
    }

    #[test]
    fn names_from_applications_cannot_hide_anything() {
        assert_eq!(clean("a\n\tb\u{202e}c\u{200b}  <b>d</b>\0", 80), "a bc <b>d</b>");
        assert_eq!(clean(&"x".repeat(200), 10), "xxxxxxxxx…");
        assert_eq!((shown_name(" \n", "ptt"), shown_name("Talk", "ptt")), ("ptt".into(), "Talk".into()));
        assert_eq!(app_identity("no.such.App.for.tests").0, "no.such.App.for.tests");
        assert_eq!(app_identity("../../etc/x").0, "../../etc/x");
    }
}
