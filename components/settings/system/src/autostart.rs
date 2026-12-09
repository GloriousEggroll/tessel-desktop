//! Startup applications: the XDG autostart entries a Tessel session starts.
//!
//! Tessel starts `xdg-desktop-autostart.target`, whose services
//! `systemd-xdg-autostart-generator` makes from `$XDG_CONFIG_HOME/autostart`
//! and every `$XDG_CONFIG_DIRS/autostart` (the first directory holding a file
//! name wins). This module reads those files the way that generator does
//! (checked against the real binary by the oracle test below), decides which
//! entries start in a `Tessel:wlroots` session, and computes every change as
//! "new content of a file in the user's directory, or delete it". It never
//! touches a system directory. No GTK here.
//!
//! What the generator does (systemd 259), as modelled here:
//! - only regular `*.desktop` files (symlinks followed) not starting with a
//!   dot; a broken link or a directory does not hide a system file, but an
//!   empty, unreadable or unparsable user file does;
//! - lines are trimmed, `#`/`;` lines are comments, an odd trailing
//!   backslash joins the next line, a bad `[group` header or invalid UTF-8 in
//!   any assignment makes it ignore the whole file, keys of repeated groups merge;
//! - in `[Desktop Entry]` the first `Name`, `Exec`, `TryExec`, `Type`, … wins
//!   and must have valid escapes (`\s \n \t \r \\ \;`); `Hidden` and
//!   `X-systemd-skip` are booleans where the last one wins and a bad value makes
//!   it ignore the file;
//! - `Hidden`/`X-systemd-skip` true, `Type` other than `Application`, no or an
//!   empty `Exec`, a `TryExec` or an `Exec` program it cannot find (absolute
//!   path or `$PATH` only: no `~`, no relative paths) → no service;
//! - `Exec` words: quotes and backslashes as in the desktop entry spec (both
//!   quote kinds, a backslash takes the next character as it is), then each word
//!   is C-unescaped (an invalid escape such as a lone `\` → no service); field
//!   codes are dropped;
//! - `OnlyShowIn`/`NotShowIn` (any `X-GNOME-Autostart-Phase` adds GNOME to
//!   NotShowIn) become a condition checked at start against
//!   `XDG_CURRENT_DESKTOP`, name by name in order;
//! - `X-GNOME-Autostart-enabled`, `Terminal`, `AutostartCondition` and
//!   `X-KDE-autostart-condition` do not stop it (the conditions need helpers
//!   that succeed outside their own desktop).
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use tessel_core::tr;

/// Key in entries this page writes: `command` (Edit… is offered) or `application`.
pub const MARKER: &str = "X-Tessel-Autostart";
pub const GROUP: &str = "Desktop Entry";
/// `XDG_CURRENT_DESKTOP` of every Tessel session (session-startup's `session_desktop`).
pub const DESKTOPS: &[&str] = &["Tessel", "wlroots"];
/// Tessel's own session plumbing; never listed.
pub const PLUMBING_PREFIX: &str = "tessel-";

/// Keys the generator parses as strings: a bad escape in them rejects the file.
const STRING_KEYS: &[&str] = &["Name", "Exec", "Path", "TryExec", "Type", "OnlyShowIn", "NotShowIn", "AutostartCondition",
                               "X-KDE-autostart-condition", "X-GNOME-Autostart-Phase"];
const FIELD_CODES: &[&str] = &["%f", "%F", "%u", "%U", "%d", "%D", "%n", "%N", "%i", "%c", "%k", "%v", "%m"];
/// Keys an application's launcher keeps in its startup copy.
const APPLICATION_KEYS: &[&str] = &["Name", "Comment", "Icon", "Exec", "Path", "TryExec", "StartupWMClass"];

/// "Can the generator run this program?" (an absolute path or a name in `$PATH`).
pub type Exists = Arc<dyn Fn(&str) -> bool + Send + Sync>;

// ------------------------------------------------------------ file format

#[derive(Clone, Debug, PartialEq, Eq)]
enum Kind {
    /// Blank, comment, a line without `=`.
    Other,
    Group(String),
    Assign { key: String, value: String },
    /// Invalid UTF-8 or a bad group header: the generator ignores the file.
    Invalid,
}

/// One logical line (continuations joined) and its byte span, newline included.
#[derive(Clone, Debug)]
struct Line {
    start: usize,
    end: usize,
    kind: Kind,
    group: Option<usize>,
}

fn is_space(b: u8) -> bool { matches!(b, b' ' | b'\t' | b'\n' | b'\r' | b'\x0b' | b'\x0c') }

fn trim(data: &[u8]) -> &[u8] {
    let start = data.iter().position(|b| !is_space(*b)).unwrap_or(data.len());
    let end = data.iter().rposition(|b| !is_space(*b)).map(|i| i + 1).unwrap_or(start);
    &data[start..end.max(start)]
}

fn odd_backslashes(data: &[u8]) -> bool { data.iter().rev().take_while(|b| **b == b'\\').count() % 2 == 1 }

fn classify(content: &[u8]) -> Kind {
    let content = trim(content);
    if content.is_empty() {
        return Kind::Other;
    }
    let Ok(text) = std::str::from_utf8(content) else { return Kind::Invalid };
    if let Some(rest) = text.strip_prefix('[') {
        return match rest.strip_suffix(']') {
            Some(name) => Kind::Group(name.to_owned()),
            None => Kind::Invalid,
        };
    }
    match text.split_once('=') {
        Some((key, value)) => Kind::Assign { key: key.trim().to_owned(), value: value.trim_matches(|c: char| c.is_ascii_whitespace()).to_owned() },
        None => Kind::Other,
    }
}

fn parse_lines(bytes: &[u8]) -> Vec<Line> {
    let mut lines = Vec::new();
    let mut pos = if bytes.starts_with(b"\xEF\xBB\xBF") { 3 } else { 0 };
    let mut pending: Option<(usize, Vec<u8>)> = None;
    while pos < bytes.len() {
        let end = bytes[pos..].iter().position(|b| *b == b'\n').map(|i| pos + i + 1).unwrap_or(bytes.len());
        let start = pos;
        pos = end;
        let content = trim(&bytes[start..end]);
        if content.first().is_some_and(|b| *b == b'#' || *b == b';') {
            // Comments never continue, and a continuation skips over them.
            if pending.is_none() {
                lines.push(Line { start, end, kind: Kind::Other, group: None });
            }
            continue;
        }
        let (first, mut text) = match pending.take() {
            Some((first, mut text)) => {
                text.extend_from_slice(content);
                (first, text)
            }
            None => (start, content.to_vec()),
        };
        if odd_backslashes(&text) {
            text.pop();
            text.push(b' ');
            pending = Some((first, text));
            continue;
        }
        lines.push(Line { start: first, end, kind: classify(&text), group: None });
    }
    if let Some((first, text)) = pending {
        lines.push(Line { start: first, end: bytes.len(), kind: classify(&text), group: None });
    }
    let mut group = None;
    for (index, line) in lines.iter_mut().enumerate() {
        if let Kind::Group(_) = line.kind {
            group = Some(index);
        }
        line.group = group;
    }
    lines
}

fn group_name(lines: &[Line], line: &Line) -> Option<String> {
    match &lines[line.group?].kind {
        Kind::Group(name) => Some(name.clone()),
        _ => None,
    }
}

fn in_entry(lines: &[Line], line: &Line) -> bool { group_name(lines, line).as_deref() == Some(GROUP) }

/// systemd's `parse_boolean`.
fn parse_bool(value: &str) -> Option<bool> {
    match value.to_ascii_lowercase().as_str() {
        "1" | "yes" | "y" | "true" | "t" | "on" => Some(true),
        "0" | "no" | "n" | "false" | "f" | "off" => Some(false),
        _ => None,
    }
}

/// The desktop entry string escapes; None for an escape the generator refuses (strict).
fn unescape(value: &str, strict: bool) -> Option<String> {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();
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
            Some(';') => out.push(';'),
            Some(other) if !strict => {
                out.push('\\');
                out.push(other);
            }
            None if !strict => out.push('\\'),
            _ => return None,
        }
    }
    Some(out)
}

/// `[Desktop Entry]` as the generator reads it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Fields {
    /// First value of each key (raw, still escaped).
    values: HashMap<String, String>,
    /// Keys in file order (first occurrences).
    order: Vec<String>,
    pub hidden: Option<bool>,
    pub skip: Option<bool>,
    pub has_group: bool,
}

impl Fields {
    pub fn raw(&self, key: &str) -> Option<&str> { self.values.get(key).map(String::as_str) }

    /// A string value with its escapes resolved (lenient: for display).
    pub fn string(&self, key: &str) -> Option<String> { self.raw(key).and_then(|v| unescape(v, false)) }

    fn list(&self, key: &str) -> Vec<String> {
        let Some(raw) = self.raw(key) else { return Vec::new() };
        let mut items = Vec::new();
        let mut current = String::new();
        let mut chars = raw.chars();
        while let Some(c) = chars.next() {
            match c {
                '\\' => match chars.next() {
                    Some(';') => current.push(';'),
                    Some(next) => {
                        current.push('\\');
                        current.push(next);
                    }
                    None => current.push('\\'),
                },
                ';' => items.push(std::mem::take(&mut current)),
                _ => current.push(c),
            }
        }
        items.push(current);
        items.into_iter().filter_map(|item| unescape(&item, false)).filter(|item| !item.is_empty()).collect()
    }

    /// The first `Name[lang]` for `languages`, else `Name`.
    pub fn localized(&self, key: &str, languages: &[String]) -> Option<String> {
        for language in languages {
            if let Some(value) = self.raw(&format!("{key}[{language}]")).and_then(|v| unescape(v, false)) {
                return Some(value);
            }
        }
        self.string(key)
    }
}

/// None when the generator would refuse the file.
fn read_fields(lines: &[Line]) -> Option<Fields> {
    let mut fields = Fields::default();
    for line in lines {
        match &line.kind {
            Kind::Invalid => return None,
            Kind::Group(name) if name == GROUP => fields.has_group = true,
            Kind::Assign { key, value } if in_entry(lines, line) => match key.as_str() {
                "Hidden" => fields.hidden = Some(parse_bool(value)?),
                "X-systemd-skip" => fields.skip = Some(parse_bool(value)?),
                _ => {
                    if STRING_KEYS.contains(&key.as_str()) && unescape(value, true).is_none() {
                        return None;
                    }
                    if !fields.values.contains_key(key) {
                        fields.values.insert(key.clone(), value.clone());
                        fields.order.push(key.clone());
                    }
                }
            },
            _ => {}
        }
    }
    Some(fields)
}

/// `[Desktop Entry]` of a file as the generator reads it; None when it refuses the file.
pub fn fields(bytes: &[u8]) -> Option<Fields> { read_fields(&parse_lines(bytes)) }

// ------------------------------------------------------------ Exec

/// systemd's `cunescape` of one word.
fn cunescape(word: &str) -> Option<String> {
    let mut out = String::with_capacity(word.len());
    let chars: Vec<char> = word.chars().collect();
    let mut i = 0;
    let digits = |from: usize, count: usize, radix: u32| -> Option<u32> {
        if from + count > chars.len() {
            return None;
        }
        let text: String = chars[from..from + count].iter().collect();
        u32::from_str_radix(&text, radix).ok()
    };
    while i < chars.len() {
        let c = chars[i];
        i += 1;
        if c != '\\' {
            out.push(c);
            continue;
        }
        let next = *chars.get(i)?;
        i += 1;
        let value = match next {
            'a' => '\x07',
            'b' => '\x08',
            'f' => '\x0c',
            'n' => '\n',
            'r' => '\r',
            't' => '\t',
            'v' => '\x0b',
            '\\' | '"' | '\'' => next,
            's' => ' ',
            'x' => {
                let code = digits(i, 2, 16)?;
                i += 2;
                if code == 0 { return None; }
                char::from_u32(code)?
            }
            'u' | 'U' => {
                let count = if next == 'u' { 4 } else { 8 };
                let code = digits(i, count, 16)?;
                i += count;
                if code == 0 { return None; }
                char::from_u32(code)?
            }
            '0'..='7' => {
                let code = digits(i - 1, 3, 8)?;
                i += 2;
                if code == 0 { return None; }
                char::from_u32(code)?
            }
            _ => return None,
        };
        out.push(value);
    }
    Some(out)
}

/// Desktop entry Exec quoting as the generator splits it (`'` quotes too, a
/// backslash takes the next character as it is). Words not yet C-unescaped.
fn split_exec(exec: &str) -> Vec<String> {
    let chars: Vec<char> = exec.chars().collect();
    let mut words = Vec::new();
    let mut i = 0;
    let space = |c: char| matches!(c, ' ' | '\t' | '\n' | '\r');
    loop {
        while i < chars.len() && space(chars[i]) {
            i += 1;
        }
        if i >= chars.len() {
            break;
        }
        let mut word = String::new();
        let mut quote: Option<char> = None;
        while i < chars.len() {
            let c = chars[i];
            i += 1;
            match quote {
                Some(q) if c == q => quote = None,
                _ if c == '\\' => {
                    if let Some(next) = chars.get(i) {
                        word.push(*next);
                        i += 1;
                    }
                }
                Some(_) => word.push(c),
                None if space(c) => break,
                None if c == '"' || c == '\'' => quote = Some(c),
                None => word.push(c),
            }
        }
        words.push(word);
    }
    words
}

/// The words of an Exec value as the generator runs them (`%%` still doubled);
/// None when it cannot parse the line.
pub fn generator_words(exec_raw: &str) -> Option<Vec<String>> {
    let exec = unescape(exec_raw, true)?;
    let words: Option<Vec<String>> = split_exec(&exec).iter().map(|w| cunescape(w)).collect();
    let words = words?;
    if words.is_empty() {
        return None;
    }
    let mut result = vec![words[0].clone()];
    result.extend(words[1..].iter().filter(|w| !FIELD_CODES.contains(&w.as_str())).cloned());
    Some(result)
}

/// The program and arguments of an Exec value as a person reads them:
/// field codes and Flatpak's `@@` markers dropped, `%%` as `%` (lenient).
pub fn command_words(exec_raw: &str) -> Vec<String> {
    let exec = unescape(exec_raw, false).unwrap_or_default();
    split_exec(&exec).into_iter()
        .filter(|w| !FIELD_CODES.contains(&w.as_str()) && !matches!(w.as_str(), "@@" | "@@u" | "@@f"))
        .map(|w| w.replace("%%", "%"))
        .collect()
}

fn shell_safe(c: char) -> bool { c.is_alphanumeric() || "-_./:=@,+%^".contains(c) }

/// Words joined for a shell-like text field (`compat::shlex_split` reads it back).
pub fn shell_join(words: &[String]) -> String {
    words.iter().map(|word| {
        if !word.is_empty() && word.chars().all(shell_safe) {
            word.clone()
        } else {
            format!("'{}'", word.replace('\'', "'\\''"))
        }
    }).collect::<Vec<_>>().join(" ")
}

/// The command of an Exec value for display and for the edit dialog.
pub fn command_text(exec_raw: &str) -> String { shell_join(&command_words(exec_raw)) }

/// Desktop entry string escaping of a value.
fn escape_value(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for (index, c) in value.chars().enumerate() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            ' ' if index == 0 => out.push_str("\\s"),
            _ => out.push(c),
        }
    }
    out
}

/// An `Exec=` value running `argv` exactly (callers reject backslashes and
/// control characters first: the generator C-unescapes words a second time).
pub fn exec_value(argv: &[String]) -> String {
    const RESERVED: &str = " \t\n\"'\\><~|&;$*?#()`";
    let words: Vec<String> = argv.iter().map(|arg| {
        let word = if arg.is_empty() || arg.chars().any(|c| RESERVED.contains(c)) {
            let mut quoted = String::from("\"");
            for c in arg.chars() {
                if matches!(c, '"' | '`' | '$' | '\\') {
                    quoted.push('\\');
                }
                quoted.push(c);
            }
            quoted.push('"');
            quoted
        } else {
            arg.clone()
        };
        word.replace('%', "%%")
    }).collect();
    escape_value(&words.join(" "))
}

// ------------------------------------------------------------ entries

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    /// Only in the user's directory.
    User,
    /// The user's file replaces a system file of the same name.
    Override,
    /// A system directory's file.
    System,
}

/// Why the generator makes no service.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Skip {
    Unreadable(String),
    /// Bad UTF-8, a bad group header, a bad escape or boolean.
    Invalid,
    /// `X-systemd-skip=true`.
    Skipped,
    NotApplication,
    NoCommand,
    BadCommand,
    ProgramMissing(String),
    TryExecMissing(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    Starts,
    /// `Hidden=true`.
    Off,
    /// Its OnlyShowIn/NotShowIn leave Tessel out.
    OtherDesktops,
    Skip(Skip),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Made {
    /// Written by "Enter a command…": Edit… is offered.
    Command,
    /// Written by "Choose an application…".
    Application,
    Other,
}

/// Where the page lists an entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    Yours,
    System,
    /// Not listed: Tessel's plumbing, other desktops' entries, entries that never start.
    Unlisted,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// The file name (desktop file id).
    pub id: String,
    /// The file the generator uses.
    pub path: PathBuf,
    pub origin: Origin,
    /// The first system file of this name (the one that starts without the user's file).
    pub system_path: Option<PathBuf>,
    pub name: String,
    pub comment: String,
    pub icon: Option<String>,
    pub command: String,
    pub status: Status,
    /// `Hidden=true` in the file used.
    pub hidden: bool,
    /// Type=Application and not X-systemd-skip.
    pub application: bool,
    /// Its desktop filters let it run in Tessel.
    pub for_tessel: bool,
    pub made: Made,
    /// The user's file only switches a system entry off (a Hidden copy or a stub without Exec).
    pub disable_override: bool,
    /// How the system file alone would do (Override only).
    pub system_status: Option<Status>,
}

impl Entry {
    pub fn group(&self) -> Group {
        if self.id.starts_with(PLUMBING_PREFIX) {
            return Group::Unlisted;
        }
        match self.origin {
            Origin::System => if self.status == Status::Starts { Group::System } else { Group::Unlisted },
            Origin::Override if self.disable_override => {
                if self.system_status == Some(Status::Starts) { Group::System } else { Group::Unlisted }
            }
            _ => match &self.status {
                Status::Skip(Skip::Unreadable(_) | Skip::Invalid) => Group::Yours,
                _ if !self.application || !self.for_tessel => Group::Unlisted,
                _ => Group::Yours,
            },
        }
    }

    /// The switch: on unless the entry is turned off (or the file cannot be read).
    pub fn enabled(&self) -> bool {
        match self.origin {
            Origin::Override if self.disable_override => false,
            _ => !self.hidden && !matches!(self.status, Status::Skip(Skip::Unreadable(_) | Skip::Invalid)),
        }
    }

    /// The switch can be used (a file the generator rejects cannot be changed here).
    pub fn switchable(&self) -> bool { !matches!(self.status, Status::Skip(Skip::Unreadable(_) | Skip::Invalid)) }
}

/// Where to look and how to judge; everything injected so tests never see the real dirs.
#[derive(Clone)]
pub struct Context {
    pub user: PathBuf,
    pub system: Vec<PathBuf>,
    pub desktops: Vec<String>,
    pub languages: Vec<String>,
    /// For a command starting with `~/`.
    pub home: Option<PathBuf>,
    pub exists: Exists,
}

/// The program lookup of the generator: an absolute path to an executable
/// file, or a name found in `$PATH`.
pub fn program_exists(program: &str) -> bool {
    use std::os::unix::fs::PermissionsExt;
    let executable = |path: &Path| std::fs::metadata(path).map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0).unwrap_or(false);
    if program.is_empty() {
        return false;
    }
    if program.contains('/') {
        return Path::new(program).is_absolute() && executable(Path::new(program));
    }
    std::env::var_os("PATH").map(|path| std::env::split_paths(&path).any(|dir| executable(&dir.join(program)))).unwrap_or(false)
}

impl Context {
    /// `$XDG_CONFIG_HOME/autostart` and every `$XDG_CONFIG_DIRS/autostart` (default /etc/xdg).
    pub fn session() -> Context {
        let dirs = std::env::var("XDG_CONFIG_DIRS").ok().filter(|v| !v.is_empty()).unwrap_or_else(|| "/etc/xdg".into());
        let languages = glib::language_names().iter().map(|l| l.to_string()).filter(|l| l != "C").collect();
        Context {
            user: crate::labwc_settings::config_home().join("autostart"),
            system: dirs.split(':').filter(|d| d.starts_with('/')).map(|d| Path::new(d).join("autostart")).collect(),
            desktops: DESKTOPS.iter().map(|d| d.to_string()).collect(),
            languages,
            home: Some(tessel_core::paths::home()),
            exists: Arc::new(program_exists),
        }
    }

    pub fn user_path(&self, id: &str) -> PathBuf { self.user.join(id) }
}

/// OnlyShowIn/NotShowIn as `systemd-xdg-autostart-condition` decides them.
pub fn shows_in(only: &[String], not: &[String], desktops: &[String]) -> bool {
    for desktop in desktops {
        if only.contains(desktop) {
            return true;
        }
        if not.contains(desktop) {
            return false;
        }
    }
    only.is_empty()
}

struct Judged {
    status: Status,
    hidden: bool,
    application: bool,
    for_tessel: bool,
    fields: Option<Fields>,
}

fn judge(bytes: &std::io::Result<Vec<u8>>, ctx: &Context) -> Judged {
    let bytes = match bytes {
        Ok(bytes) => bytes,
        Err(error) => return Judged { status: Status::Skip(Skip::Unreadable(error.to_string())), hidden: false, application: false,
                                      for_tessel: false, fields: None },
    };
    let Some(fields) = fields(bytes) else {
        return Judged { status: Status::Skip(Skip::Invalid), hidden: false, application: false, for_tessel: false, fields: None };
    };
    let hidden = fields.hidden == Some(true);
    let application = fields.raw("Type") == Some("Application") && fields.skip != Some(true);
    let only = fields.list("OnlyShowIn");
    let mut not = fields.list("NotShowIn");
    if fields.raw("X-GNOME-Autostart-Phase").is_some() {
        not.push("GNOME".into());
    }
    let for_tessel = shows_in(&only, &not, &ctx.desktops);
    let status = if hidden {
        Status::Off
    } else if fields.skip == Some(true) {
        Status::Skip(Skip::Skipped)
    } else if fields.raw("Type") != Some("Application") {
        Status::Skip(Skip::NotApplication)
    } else if fields.raw("Exec").is_none() {
        Status::Skip(Skip::NoCommand)
    } else if let Some(try_exec) = fields.raw("TryExec").map(|t| unescape(t, false).unwrap_or_default())
        .filter(|t| !(ctx.exists)(t)) {
        Status::Skip(Skip::TryExecMissing(try_exec))
    } else {
        match generator_words(fields.raw("Exec").unwrap_or_default()) {
            None => Status::Skip(Skip::BadCommand),
            Some(words) if !(ctx.exists)(&words[0]) => Status::Skip(Skip::ProgramMissing(words[0].clone())),
            Some(_) if !for_tessel => Status::OtherDesktops,
            Some(_) => Status::Starts,
        }
    };
    Judged { status, hidden, application, for_tessel, fields: Some(fields) }
}

/// Every effective entry (first directory wins), sorted by name; plus errors
/// reading the user's directory.
#[derive(Clone, Debug, Default)]
pub struct Scan {
    pub entries: Vec<Entry>,
    pub errors: Vec<String>,
}

impl Scan {
    pub fn get(&self, id: &str) -> Option<&Entry> { self.entries.iter().find(|e| e.id == id) }
    pub fn group(&self, group: Group) -> Vec<&Entry> { self.entries.iter().filter(|e| e.group() == group).collect() }
}

fn desktop_files(dir: &Path) -> std::io::Result<Vec<String>> {
    let mut names = Vec::new();
    for item in std::fs::read_dir(dir)? {
        let Ok(item) = item else { continue };
        let Ok(name) = item.file_name().into_string() else { continue };
        if !name.ends_with(".desktop") || name.starts_with('.') {
            continue;
        }
        // Followed links; a broken link or a directory hides nothing.
        if std::fs::metadata(item.path()).map(|m| m.is_file()).unwrap_or(false) {
            names.push(name);
        }
    }
    Ok(names)
}

/// Content with Hidden lines removed, for comparing an override with its system file.
fn without_hidden(bytes: &[u8]) -> Vec<u8> {
    let lines = parse_lines(bytes);
    remove_lines(bytes, &lines, |line| matches!(&line.kind, Kind::Assign { key, .. } if key == "Hidden") && in_entry(&lines, line))
}

pub fn scan(ctx: &Context) -> Scan {
    let mut scan = Scan::default();
    let mut first: HashMap<String, (usize, PathBuf)> = HashMap::new();
    let mut system_first: HashMap<String, PathBuf> = HashMap::new();
    let dirs: Vec<&PathBuf> = std::iter::once(&ctx.user).chain(ctx.system.iter()).collect();
    for (index, dir) in dirs.iter().enumerate() {
        let names = match desktop_files(dir) {
            Ok(names) => names,
            Err(error) => {
                if index == 0 && error.kind() != std::io::ErrorKind::NotFound {
                    scan.errors.push(tr!("Could not read {path}: {error}", path = dir.display().to_string(), error = error.to_string()));
                }
                continue;
            }
        };
        for name in names {
            let path = dir.join(&name);
            if index > 0 {
                system_first.entry(name.clone()).or_insert_with(|| path.clone());
            }
            first.entry(name).or_insert((index, path));
        }
    }
    for (id, (index, path)) in first {
        let bytes = std::fs::read(&path);
        let judged = judge(&bytes, ctx);
        let system_path = system_first.get(&id).cloned();
        let origin = match (index, &system_path) {
            (0, Some(_)) => Origin::Override,
            (0, None) => Origin::User,
            _ => Origin::System,
        };
        let (mut disable_override, mut system_status) = (false, None);
        if origin == Origin::Override {
            let system_bytes = std::fs::read(system_path.as_ref().unwrap());
            system_status = Some(judge(&system_bytes, ctx).status);
            if let (Ok(user), Ok(system), Some(fields)) = (&bytes, &system_bytes, &judged.fields) {
                let stub = fields.raw("Exec").is_none();
                disable_override = stub || (judged.hidden && without_hidden(user) == without_hidden(system));
            }
        }
        // A stub shows the system file's name, icon and command.
        let shown = if disable_override {
            system_path.as_ref().and_then(|p| std::fs::read(p).ok()).and_then(|b| fields(&b))
        } else {
            judged.fields.clone()
        };
        let stem = id.strip_suffix(".desktop").unwrap_or(&id).to_owned();
        let shown = shown.unwrap_or_default();
        let made = match shown.raw(MARKER) {
            Some("command") if !disable_override => Made::Command,
            Some("application") if !disable_override => Made::Application,
            _ => Made::Other,
        };
        scan.entries.push(Entry {
            name: shown.localized("Name", &ctx.languages).filter(|n| !n.trim().is_empty()).unwrap_or(stem),
            comment: shown.localized("Comment", &ctx.languages).unwrap_or_default(),
            icon: shown.string("Icon").filter(|i| !i.is_empty()),
            command: shown.raw("Exec").map(command_text).unwrap_or_default(),
            id, path, origin, system_path, status: judged.status, hidden: judged.hidden, application: judged.application,
            for_tessel: judged.for_tessel, made, disable_override, system_status,
        });
    }
    scan.entries.sort_by_key(|e| (crate::compat::casefold(&e.name), e.id.clone()));
    scan
}

// ------------------------------------------------------------ edits

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EditError {
    /// No `[Desktop Entry]` group.
    NoEntry,
    /// The generator would not read the file; it is left as it is.
    Invalid,
    NoCommand,
    Terminal,
}

impl EditError {
    pub fn message(&self) -> String {
        match self {
            EditError::NoEntry | EditError::Invalid => tr!("The startup file cannot be read, so it was left unchanged."),
            EditError::NoCommand => tr!("This application has no command to start."),
            EditError::Terminal => tr!("This application runs in a terminal and cannot be started when you sign in."),
        }
    }
}

fn remove_lines(bytes: &[u8], lines: &[Line], remove: impl Fn(&Line) -> bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut pos = 0;
    for line in lines.iter().filter(|l| remove(l)) {
        out.extend_from_slice(&bytes[pos..line.start]);
        pos = line.end;
    }
    out.extend_from_slice(&bytes[pos..]);
    out
}

fn eol_of(bytes: &[u8], line: &Line) -> &'static str {
    if bytes[line.start..line.end].ends_with(b"\r\n") { "\r\n" } else { "\n" }
}

/// Insert `text` (one line, no newline) right after the first `[Desktop Entry]` header.
fn insert_after_header(bytes: &[u8], lines: &[Line], text: &str) -> Result<Vec<u8>, EditError> {
    let header = lines.iter().find(|l| l.kind == Kind::Group(GROUP.into())).ok_or(EditError::NoEntry)?;
    let eol = eol_of(bytes, header);
    let mut out = bytes[..header.end].to_vec();
    if !out.ends_with(b"\n") {
        out.extend_from_slice(eol.as_bytes());
    }
    out.extend_from_slice(text.as_bytes());
    out.extend_from_slice(eol.as_bytes());
    out.extend_from_slice(&bytes[header.end..]);
    Ok(out)
}

fn checked(bytes: &[u8]) -> Result<(Vec<Line>, Fields), EditError> {
    let lines = parse_lines(bytes);
    let fields = read_fields(&lines).ok_or(EditError::Invalid)?;
    if !fields.has_group {
        return Err(EditError::NoEntry);
    }
    Ok((lines, fields))
}

/// The file switched off (`Hidden=true` after the `[Desktop Entry]` header) or
/// on (every Hidden line of `[Desktop Entry]` removed); nothing else changes.
pub fn set_hidden(bytes: &[u8], hidden: bool) -> Result<Vec<u8>, EditError> {
    let (lines, _) = checked(bytes)?;
    let mut out = remove_lines(bytes, &lines, |l| matches!(&l.kind, Kind::Assign { key, .. } if key == "Hidden") && in_entry(&lines, l));
    if hidden {
        let lines = parse_lines(&out);
        out = insert_after_header(&out, &lines, "Hidden=true")?;
    }
    match fields(&out) {
        Some(f) if (f.hidden == Some(true)) == hidden => Ok(out),
        _ => Err(EditError::Invalid),
    }
}

/// Turning a system entry back on: delete the user's override when it only
/// switched it off (a stub, or the system file plus Hidden), else drop its Hidden lines.
pub fn system_on(user: &[u8], system: &[u8]) -> Result<Option<Vec<u8>>, EditError> {
    let (_, fields) = match checked(user) {
        Ok(found) => found,
        // A stub without a [Desktop Entry] group (an empty file) hides the system entry too.
        Err(EditError::NoEntry) => return Ok(None),
        Err(error) => return Err(error),
    };
    if fields.raw("Exec").is_none() || without_hidden(user) == without_hidden(system) {
        return Ok(None);
    }
    set_hidden(user, false).map(Some)
}

/// Replace the first `key=` line of `[Desktop Entry]` (or add it after the header).
fn set_key(bytes: &[u8], key: &str, value: &str) -> Result<Vec<u8>, EditError> {
    let (lines, _) = checked(bytes)?;
    let text = format!("{key}={value}");
    match lines.iter().find(|l| matches!(&l.kind, Kind::Assign { key: k, .. } if k == key) && in_entry(&lines, l)) {
        Some(line) => {
            let mut out = bytes[..line.start].to_vec();
            out.extend_from_slice(text.as_bytes());
            if bytes[line.start..line.end].ends_with(b"\n") {
                out.extend_from_slice(eol_of(bytes, line).as_bytes());
            }
            out.extend_from_slice(&bytes[line.end..]);
            Ok(out)
        }
        None => insert_after_header(bytes, &lines, &text),
    }
}

/// Whether a launcher says `Terminal=true`.
pub fn is_terminal(source: &[u8]) -> bool {
    fields(source).and_then(|f| f.raw("Terminal").and_then(parse_bool)).unwrap_or(false)
}

/// A startup copy of an application's launcher: its name (with translations),
/// comment, icon and command, without what keeps a launcher from starting at
/// login (Hidden, NoDisplay, desktop filters, D-Bus activation, actions…).
/// Field codes and Flatpak's `@@` markers stay: the generator drops the codes.
pub fn application_entry(source: &[u8]) -> Result<Vec<u8>, EditError> {
    let (_, fields) = checked(source)?;
    if is_terminal(source) {
        return Err(EditError::Terminal);
    }
    fields.raw("Exec").filter(|e| generator_words(e).is_some()).ok_or(EditError::NoCommand)?;
    let mut out = String::from("[Desktop Entry]\nType=Application\n");
    for key in &fields.order {
        let base = key.split('[').next().unwrap_or(key);
        let localized = key.len() > base.len() && key.ends_with(']');
        let keep = APPLICATION_KEYS.contains(&key.as_str()) || (localized && matches!(base, "Name" | "Comment"));
        if keep {
            out.push_str(&format!("{key}={}\n", fields.raw(key).unwrap_or_default()));
        }
    }
    out.push_str(&format!("{MARKER}=application\n"));
    Ok(out.into_bytes())
}

/// A name for a desktop entry value: one line, trimmed.
fn clean_name(name: &str) -> String {
    let single: String = name.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    single.trim().to_owned()
}

/// The entry "Enter a command…" writes.
pub fn command_entry(name: &str, argv: &[String]) -> Vec<u8> {
    format!("[Desktop Entry]\nType=Application\nName={}\nExec={}\n{MARKER}=command\n", escape_value(&clean_name(name)), exec_value(argv))
        .into_bytes()
}

/// A command entry with a new name and command; the rest of the file is kept.
pub fn edit_command(bytes: &[u8], name: &str, argv: &[String]) -> Result<Vec<u8>, EditError> {
    let (_, fields) = checked(bytes)?;
    let name = clean_name(name);
    let mut out = bytes.to_vec();
    if fields.string("Name").as_deref() != Some(name.as_str()) {
        out = set_key(&out, "Name", &escape_value(&name))?;
        // Translations of the old name would still show.
        let lines = parse_lines(&out);
        out = remove_lines(&out, &lines, |l| matches!(&l.kind, Kind::Assign { key, .. } if key.starts_with("Name[")) && in_entry(&lines, l));
    }
    let exec = exec_value(argv);
    if fields.raw("Exec") != Some(exec.as_str()) {
        out = set_key(&out, "Exec", &exec)?;
    }
    Ok(out)
}

/// A file name for a new entry from its name: lower-case letters, digits and
/// dashes, never one of Tessel's own, and not taken in any autostart directory.
pub fn unique_id(name: &str, taken: &dyn Fn(&str) -> bool) -> String {
    let mut slug = String::new();
    for c in name.chars().flat_map(char::to_lowercase) {
        if c.is_ascii_alphanumeric() {
            slug.push(c);
        } else if !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let mut slug: String = slug.trim_matches('-').chars().take(48).collect();
    slug = slug.trim_end_matches('-').to_owned();
    if slug.is_empty() {
        slug = "startup-command".into();
    }
    if slug.starts_with(PLUMBING_PREFIX) || slug == "tessel" {
        slug = format!("my-{slug}");
    }
    let mut id = format!("{slug}.desktop");
    let mut number = 2;
    while taken(&id) {
        id = format!("{slug}-{number}.desktop");
        number += 1;
    }
    id
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommandError {
    EmptyName,
    EmptyCommand,
    Quote,
    Backslash,
    Control,
    Relative(String),
    NotFound(String),
}

impl CommandError {
    pub fn message(&self) -> String {
        match self {
            CommandError::EmptyName => tr!("Enter a name."),
            CommandError::EmptyCommand => tr!("Enter a command."),
            CommandError::Quote => tr!("The command has a quotation mark that is not closed."),
            CommandError::Backslash => tr!("A startup command cannot contain a backslash. Put the command in a script and enter the script instead."),
            CommandError::Control => tr!("The command contains a character that cannot be used."),
            CommandError::Relative(program) => tr!("Enter the full path of “{program}”, starting with /.", program = program.as_str()),
            CommandError::NotFound(program) => tr!("“{program}” was not found. Enter the full path of a program, or the name of one that is installed.", program = program.as_str()),
        }
    }
}

/// Check a name and a shell-like command line; the words to run.
pub fn parse_command(name: &str, text: &str, ctx: &Context) -> Result<Vec<String>, CommandError> {
    if clean_name(name).is_empty() {
        return Err(CommandError::EmptyName);
    }
    if text.trim().is_empty() {
        return Err(CommandError::EmptyCommand);
    }
    let mut argv = crate::compat::shlex_split(text).map_err(|_| CommandError::Quote)?;
    if argv.is_empty() {
        return Err(CommandError::EmptyCommand);
    }
    if argv.iter().any(|a| a.contains('\\')) {
        return Err(CommandError::Backslash);
    }
    if argv.iter().any(|a| a.chars().any(char::is_control)) {
        return Err(CommandError::Control);
    }
    if let (Some(rest), Some(home)) = (argv[0].strip_prefix("~/"), &ctx.home) {
        argv[0] = home.join(rest).to_string_lossy().into_owned();
    }
    let program = argv[0].clone();
    if program.contains('/') && !program.starts_with('/') {
        return Err(CommandError::Relative(program));
    }
    if program.contains('\\') || !(ctx.exists)(&program) {
        return Err(CommandError::NotFound(program));
    }
    Ok(argv)
}

// ------------------------------------------------------------ applying

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    SetEnabled { id: String, on: bool },
    /// An installed application: its desktop file id and launcher file.
    AddApplication { id: String, name: String, source: PathBuf },
    AddCommand { name: String, argv: Vec<String> },
    EditCommand { id: String, name: String, argv: Vec<String> },
    Remove { id: String },
}

/// What one action does to the user's directory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    Write { id: String, content: Vec<u8> },
    Delete { id: String },
    Nothing { id: String },
}

impl Change {
    pub fn id(&self) -> &str {
        match self {
            Change::Write { id, .. } | Change::Delete { id } | Change::Nothing { id } => id,
        }
    }
}

fn read(path: &Path) -> Result<Vec<u8>, String> {
    std::fs::read(path).map_err(|error| tr!("Could not read {path}: {error}", path = path.display().to_string(), error = error.to_string()))
}

fn taken(ctx: &Context, id: &str) -> bool {
    std::iter::once(&ctx.user).chain(ctx.system.iter()).any(|dir| std::fs::symlink_metadata(dir.join(id)).is_ok())
}

fn safe_id(id: &str) -> bool { id.ends_with(".desktop") && !id.starts_with('.') && !id.contains('/') && id.len() > ".desktop".len() }

fn not_found() -> String { tr!("This startup app is no longer there. The list has been updated.") }

/// The change an action makes, from the files as they are now.
pub fn plan(ctx: &Context, scan: &Scan, action: &Action) -> Result<Change, String> {
    let edit = |e: EditError| e.message();
    match action {
        Action::SetEnabled { id, on } => {
            let entry = scan.get(id).ok_or_else(not_found)?;
            match (entry.group(), entry.origin) {
                (Group::Yours, _) => {
                    let content = set_hidden(&read(&entry.path)?, !on).map_err(edit)?;
                    Ok(Change::Write { id: id.clone(), content })
                }
                (Group::System, Origin::System) if !on => {
                    let content = set_hidden(&read(&entry.path)?, true).map_err(edit)?;
                    Ok(Change::Write { id: id.clone(), content })
                }
                (Group::System, Origin::Override) if *on => {
                    let system = read(entry.system_path.as_ref().ok_or_else(not_found)?)?;
                    match system_on(&read(&entry.path)?, &system).map_err(edit)? {
                        None => Ok(Change::Delete { id: id.clone() }),
                        Some(content) => Ok(Change::Write { id: id.clone(), content }),
                    }
                }
                (Group::System, _) => Ok(Change::Nothing { id: id.clone() }),
                (Group::Unlisted, _) => Err(not_found()),
            }
        }
        Action::AddApplication { id, name, source } => {
            if let Some(entry) = scan.get(id).filter(|e| safe_id(id) && e.group() != Group::Unlisted) {
                // Already there: turn it on.
                return if entry.enabled() {
                    Ok(Change::Nothing { id: id.clone() })
                } else {
                    plan(ctx, scan, &Action::SetEnabled { id: id.clone(), on: true })
                };
            }
            let content = application_entry(&read(source)?).map_err(edit)?;
            let id = if safe_id(id) && !id.starts_with(PLUMBING_PREFIX) && !taken(ctx, id) {
                id.clone()
            } else {
                unique_id(name, &|candidate| taken(ctx, candidate))
            };
            Ok(Change::Write { id, content })
        }
        Action::AddCommand { name, argv } => {
            let id = unique_id(name, &|candidate| taken(ctx, candidate));
            Ok(Change::Write { id, content: command_entry(name, argv) })
        }
        Action::EditCommand { id, name, argv } => {
            let entry = scan.get(id).filter(|e| e.made == Made::Command && e.origin != Origin::System).ok_or_else(not_found)?;
            let content = edit_command(&read(&entry.path)?, name, argv).map_err(edit)?;
            Ok(Change::Write { id: id.clone(), content })
        }
        Action::Remove { id } => {
            scan.get(id).filter(|e| e.group() == Group::Yours).ok_or_else(not_found)?;
            Ok(Change::Delete { id: id.clone() })
        }
    }
}

/// Carry out a change in the user's directory only: atomic writes that keep
/// an existing file's mode (a link is replaced, never written through).
pub fn commit(ctx: &Context, change: &Change) -> Result<(), String> {
    let id = change.id();
    if !safe_id(id) {
        return Err(not_found());
    }
    let path = ctx.user_path(id);
    match change {
        Change::Nothing { .. } => Ok(()),
        Change::Delete { .. } => match std::fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(tr!("Could not remove {path}: {error}", path = path.display().to_string(), error = error.to_string())),
        },
        Change::Write { content, .. } => {
            use std::os::unix::fs::PermissionsExt;
            std::fs::create_dir_all(&ctx.user)
                .map_err(|error| tr!("Could not create {path}: {error}", path = ctx.user.display().to_string(), error = error.to_string()))?;
            let mode = std::fs::symlink_metadata(&path).ok().filter(|m| m.is_file()).map(|m| m.permissions().mode() & 0o7777).unwrap_or(0o644);
            tessel_tiling::compat::atomic_write(&path, content, mode)
                .map_err(|error| tr!("Could not save {path}: {error}", path = path.display().to_string(), error = error.to_string()))
        }
    }
}

/// Plan and commit an action against the files as they are now; the id of the entry it concerns.
pub fn apply(ctx: &Context, action: &Action) -> Result<String, String> {
    let change = plan(ctx, &scan(ctx), action)?;
    commit(ctx, &change)?;
    Ok(change.id().to_owned())
}

// ------------------------------------------------------------ apps of the last session

/// `$XDG_CONFIG_HOME/tessel/session-restore.json`: `{"restore": "apps"}` reopens
/// the apps of the last session at sign-in (`tessel-session --session-apps`,
/// components/session/src/apps.rs, issue #50); no file or `{"restore": "none"}`
/// does not. The default is off.
pub const RESTORE_FILE: &str = "tessel/session-restore.json";
pub const RESTORE_APPS: &str = "apps";
pub const RESTORE_NONE: &str = "none";

impl Context {
    /// Beside the autostart directory: both live in `$XDG_CONFIG_HOME`.
    pub fn restore_file(&self) -> PathBuf {
        self.user.parent().unwrap_or(Path::new(".")).join(RESTORE_FILE)
    }
}

/// Whether the apps of the last session come back at sign-in.
pub fn restore_apps(path: &Path) -> bool {
    std::fs::read_to_string(path).ok().and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .is_some_and(|value| value.get("restore").and_then(serde_json::Value::as_str) == Some(RESTORE_APPS))
}

/// Save the choice; other keys in the file are kept.
pub fn set_restore_apps(path: &Path, on: bool) -> Result<(), String> {
    let mut value = std::fs::read_to_string(path).ok().and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .filter(serde_json::Value::is_object).unwrap_or_else(|| serde_json::json!({}));
    value["restore"] = serde_json::Value::from(if on { RESTORE_APPS } else { RESTORE_NONE });
    let text = serde_json::to_string_pretty(&value).unwrap_or_default() + "\n";
    tessel_tiling::compat::atomic_write(path, text.as_bytes(), 0o644)
        .map_err(|error| tr!("Could not save {path}: {error}", path = path.display().to_string(), error = error.to_string()))
}

#[cfg(test)]
#[path = "autostart_tests.rs"]
mod tests;
