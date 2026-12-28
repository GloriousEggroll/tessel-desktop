//! Tessel Login's model (ported from login_model.py): system-wide greeter appearance and the
//! installed Wayland desktop sessions. Shared by tessel-login and Global
//! Settings (moved from gs-desktop).
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};
use tessel_core::pyjson::casefold;

/// Tessel Login's system-wide configuration directory (root-owned).
pub const CONFIG_DIR: &str = "/etc/tessel/login";
/// The greeter appearance, written only by `tessel-login-helper`.
pub const CONFIG: &str = "/etc/tessel/login/appearance.json";

pub const PLACEMENTS: [&str; 4] = ["fill", "fit", "stretch", "center"];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Appearance {
    pub picture: String,
    pub placement: String,
    pub background_color: String,
    pub blur_strength: i64,
    pub transparency: i64,
    pub idle_seconds: i64,
    pub clock_24h: bool,
    pub default_session: String,
}

impl Default for Appearance {
    fn default() -> Self {
        Self {
            // The distribution's default wallpaper, else Slate.
            picture: tessel_core::wallpaper::login_picture().to_string_lossy().into_owned(), placement: "fill".into(),
            background_color: "#161820".into(), blur_strength: 50, transparency: 5, idle_seconds: 30, clock_24h: false,
            default_session: "tessel".into(),
        }
    }
}

const FIELDS: [&str; 8] = ["picture", "placement", "background_color", "blur_strength", "transparency", "idle_seconds",
                           "clock_24h", "default_session"];

fn is_int(value: &Value) -> bool {
    matches!(value, Value::Number(n) if n.is_i64() || n.is_u64())
}

impl Appearance {
    /// `asdict(appearance)` in field order.
    pub fn to_map(&self) -> Map<String, Value> {
        let mut map = Map::new();
        map.insert("picture".into(), self.picture.clone().into());
        map.insert("placement".into(), self.placement.clone().into());
        map.insert("background_color".into(), self.background_color.clone().into());
        map.insert("blur_strength".into(), self.blur_strength.into());
        map.insert("transparency".into(), self.transparency.into());
        map.insert("idle_seconds".into(), self.idle_seconds.into());
        map.insert("clock_24h".into(), self.clock_24h.into());
        map.insert("default_session".into(), self.default_session.clone().into());
        map
    }

    /// `Appearance.load(path=CONFIG)`.
    pub fn load(path: Option<&Path>) -> Result<Appearance, String> {
        let path = path.map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from(CONFIG));
        if !path.exists() {
            return Ok(Appearance::default());
        }
        let text = std::fs::read_to_string(&path).map_err(|e| tessel_core::pyerr::os_error_path(&e, &path))?;
        let value: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
        Appearance::from_dict(&value)
    }

    /// `Appearance.from_dict(data)`: unknown keys are ignored, values validated.
    pub fn from_dict(data: &Value) -> Result<Appearance, String> {
        let data = data.as_object().ok_or("Appearance settings must be an object")?;
        let mut values = Appearance::default().to_map();
        for key in FIELDS {
            if let Some(value) = data.get(key) {
                values.insert(key.into(), value.clone());
            }
        }
        for (key, low, high) in [("blur_strength", 0, 100), ("transparency", 0, 100), ("idle_seconds", 10, 3600)] {
            if !is_int(&values[key]) || !values[key].as_i64().is_some_and(|n| (low..=high).contains(&n)) {
                return Err(format!("Invalid {key}"));
            }
        }
        if !values["placement"].as_str().is_some_and(|p| PLACEMENTS.contains(&p)) {
            return Err("Invalid wallpaper placement".into());
        }
        match values["picture"].as_str() {
            Some(picture) if picture.is_empty() || picture.starts_with('/') => {}
            _ => return Err("Wallpaper must be an absolute, system-readable path".into()),
        }
        if !values["clock_24h"].is_boolean() || !values["default_session"].is_string() {
            return Err("Invalid clock or session setting".into());
        }
        let color: Vec<char> = values["background_color"].as_str().unwrap_or("").chars().collect();
        if color.len() != 7 || color[0] != '#' || color[1..].iter().any(|c| !c.is_ascii_hexdigit()) {
            return Err("Invalid background color".into());
        }
        let text = |key: &str| values[key].as_str().unwrap_or_default().to_owned();
        Ok(Appearance {
            picture: text("picture"), placement: text("placement"), background_color: text("background_color"),
            blur_strength: values["blur_strength"].as_i64().unwrap(), transparency: values["transparency"].as_i64().unwrap(),
            idle_seconds: values["idle_seconds"].as_i64().unwrap(), clock_24h: values["clock_24h"].as_bool().unwrap(),
            default_session: text("default_session"),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Session {
    pub ident: String,
    pub name: String,
    pub argv: Vec<String>,
    pub desktops: String,
}

/// POSIX `shlex.split` (no comments).
pub fn shlex_split(text: &str) -> Result<Vec<String>, String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut in_word = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            ' ' | '\t' | '\n' | '\r' => {
                if in_word {
                    words.push(std::mem::take(&mut word));
                    in_word = false;
                }
            }
            '\'' => {
                in_word = true;
                loop {
                    match chars.next() {
                        Some('\'') => break,
                        Some(c) => word.push(c),
                        None => return Err("No closing quotation".into()),
                    }
                }
            }
            '"' => {
                in_word = true;
                loop {
                    match chars.next() {
                        Some('"') => break,
                        // Python's posix shlex (unlike sh) escapes only the quote
                        // itself and the backslash inside double quotes.
                        Some('\\') => match chars.peek() {
                            Some('"') | Some('\\') => word.push(chars.next().unwrap()),
                            Some(_) => word.push('\\'),
                            None => return Err("No escaped character".into()),
                        },
                        Some(c) => word.push(c),
                        None => return Err("No closing quotation".into()),
                    }
                }
            }
            '\\' => {
                in_word = true;
                match chars.next() {
                    Some(c) => word.push(c),
                    None => return Err("No escaped character".into()),
                }
            }
            c => {
                in_word = true;
                word.push(c);
            }
        }
    }
    if in_word {
        words.push(word);
    }
    Ok(words)
}

/// Searched after `PATH`. greetd clears the environment and sets no PATH, and
/// the greeter's `/bin/sh` scripts do not export the one bash makes up, so the
/// login screen has none; the session itself gets one from /etc/profile
/// (tessel-start-session) before the command runs.
pub const STANDARD_PATH: &[&str] = &["/usr/local/sbin", "/usr/local/bin", "/usr/sbin", "/usr/bin", "/sbin", "/bin"];

/// `shutil.which(name)`, with the standard directories after `PATH` (#106:
/// `Exec=gamescope-session-plus steam` was hidden on the login screen).
pub fn which(name: &str) -> Option<PathBuf> {
    which_in(name, std::env::var_os("PATH").as_deref())
}

/// `which` with an explicit `PATH` value (`None`: unset).
pub fn which_in(name: &str, path: Option<&std::ffi::OsStr>) -> Option<PathBuf> {
    fn executable(path: &Path) -> bool {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path).is_ok_and(|m| !m.is_dir() && m.permissions().mode() & 0o111 != 0)
    }
    if name.is_empty() {
        return None;
    }
    if name.contains('/') {
        return executable(Path::new(name)).then(|| PathBuf::from(name));
    }
    let mut dirs: Vec<PathBuf> = path.map(|p| std::env::split_paths(p).filter(|d| d.is_absolute()).collect()).unwrap_or_default();
    for dir in STANDARD_PATH {
        if !dirs.iter().any(|d| d == Path::new(dir)) {
            dirs.push(PathBuf::from(dir));
        }
    }
    dirs.into_iter().map(|dir| dir.join(name)).find(|path| executable(path))
}

/// `configparser` (interpolation=None, strict=False) `[Desktop Entry]` section.
fn desktop_entry(text: &str) -> Result<Option<Vec<(String, String)>>, String> {
    let mut sections: Vec<(String, Vec<(String, String)>)> = Vec::new();
    let mut last_key: Option<String> = None;
    for line in text.lines() {
        let stripped = line.trim();
        if stripped.is_empty() || stripped.starts_with('#') || stripped.starts_with(';') {
            last_key = None;
            continue;
        }
        let indented = line.starts_with([' ', '\t']);
        if indented && last_key.is_some() && !sections.is_empty() {
            let key = last_key.clone().unwrap();
            if let Some(entry) = sections.last_mut().unwrap().1.iter_mut().rev().find(|(k, _)| *k == key) {
                entry.1.push('\n');
                entry.1.push_str(stripped);
            }
            continue;
        }
        if stripped.starts_with('[') && stripped.ends_with(']') {
            let name = stripped[1..stripped.len() - 1].to_owned();
            if !sections.iter().any(|(n, _)| *n == name) {
                sections.push((name.clone(), Vec::new()));
            } else {
                let index = sections.iter().position(|(n, _)| *n == name).unwrap();
                let section = sections.remove(index);
                sections.push(section);
            }
            last_key = None;
            continue;
        }
        let Some(section) = sections.last_mut() else { return Err("File contains no section headers.".into()) };
        let Some(at) = stripped.find(['=', ':']) else { return Err("Source contains parsing errors".into()) };
        let key = stripped[..at].trim().to_lowercase();
        let value = stripped[at + 1..].trim().to_owned();
        section.1.retain(|(k, _)| *k != key);
        section.1.push((key.clone(), value));
        last_key = Some(key);
    }
    Ok(sections.into_iter().find(|(name, _)| name == "Desktop Entry").map(|(_, entries)| entries))
}

/// `entry.getboolean(key, fallback=False)`.
fn boolean(value: Option<&String>) -> Result<bool, String> {
    match value.map(|v| v.to_lowercase()) {
        None => Ok(false),
        Some(v) if ["1", "yes", "true", "on"].contains(&v.as_str()) => Ok(true),
        Some(v) if ["0", "no", "false", "off"].contains(&v.as_str()) => Ok(false),
        Some(v) => Err(format!("Not a boolean: {v}")),
    }
}

fn session_from(path: &Path, stem: &str, search: Option<&std::ffi::OsStr>) -> Result<Option<Session>, String> {
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    let Some(entry) = desktop_entry(&text)? else { return Err("Desktop Entry".into()) };
    let get = |key: &str| entry.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone());
    if boolean(get("hidden").as_ref())? || boolean(get("nodisplay").as_ref())? {
        return Ok(None);
    }
    if get("type").unwrap_or_else(|| "Application".into()) != "Application" {
        return Ok(None);
    }
    let exec = get("exec").ok_or("Exec")?;
    let argv = shlex_split(&exec)?;
    // Session entries must be launchable without file/URL parameters.
    if argv.is_empty() || argv.iter().any(|part| part.replace("%%", "").contains('%')) {
        return Ok(None);
    }
    let argv: Vec<String> = argv.into_iter().map(|part| part.replace("%%", "%")).collect();
    let try_exec = get("tryexec").unwrap_or_else(|| argv[0].clone());
    if which_in(&argv[0], search).is_none() || which_in(&try_exec, search).is_none() {
        return Ok(None);
    }
    let desktops = get("desktopnames").unwrap_or_else(|| stem.to_owned());
    let desktops = desktops.split(';').filter(|d| !d.is_empty()).collect::<Vec<_>>().join(":");
    Ok(Some(Session { ident: stem.into(), name: get("name").unwrap_or_else(|| stem.into()), argv, desktops }))
}

/// The post-PAM launcher greetd runs for every session. The greeter's programs
/// are fixed system-scope paths (not `tessel_core::paths::program`): greetd and
/// the greeter run as other users than the one logging in.
pub const START_SESSION: &str = tessel_core::system_program!("tessel-start-session");
/// tessel-wc's one-shot desktop fade (`--startup` command).
pub const SESSION_TRANSITION: &str = tessel_core::system_program!("tessel-session-transition");

/// The packaged session's wrapper around tessel-wc (data/session): it passes its
/// arguments on to tessel-wc, so `--startup` works the same.
const SESSION_LAUNCH: &str = "tessel-session-launch";

impl Session {
    /// `Session.request()`: greetd's `start_session` request. greetd joins `cmd`
    /// with spaces and runs `/bin/sh -c`, so the single command is `shlex.join`ed
    /// (every argument quoted) rather than letting desktop-file punctuation
    /// become shell syntax.
    pub fn request(&self) -> Map<String, Value> {
        self.request_with(SESSION_TRANSITION)
    }

    /// `request()` with another tessel-wc `--startup` command (the Rust swap).
    pub fn request_with(&self, transition: &str) -> Map<String, Value> {
        let mut argv = self.argv.clone();
        let is_labwc = argv.first().is_some_and(|first| Path::new(first).file_name().is_some_and(|name| name == "tessel-wc" || name == "labwc" || name == SESSION_LAUNCH));
        if is_labwc && !argv.iter().any(|arg| arg == "-s" || arg == "--startup" || arg.starts_with("--startup=")) {
            argv.push("--startup".into());
            argv.push(transition.into());
        }
        let mut command = vec![START_SESSION.to_owned()];
        command.extend(argv);
        let mut request = Map::new();
        request.insert("type".into(), "start_session".into());
        request.insert("cmd".into(), Value::Array(vec![tessel_core::shell::shell_join(&command).into()]));
        request.insert("env".into(), Value::Array(vec![
            "XDG_SESSION_TYPE=wayland".into(), format!("XDG_SESSION_DESKTOP={}", self.ident).into(),
            format!("XDG_CURRENT_DESKTOP={}", self.desktops).into(), format!("DESKTOP_SESSION={}", self.ident).into(),
        ]));
        request
    }
}

pub fn default_session_roots() -> Vec<PathBuf> {
    vec![PathBuf::from("/usr/local/share/wayland-sessions"), PathBuf::from("/usr/share/wayland-sessions")]
}

/// `sessions(roots)`: launchable Wayland sessions, first root wins per id.
pub fn sessions(roots: &[PathBuf]) -> Vec<Session> {
    sessions_in(roots, std::env::var_os("PATH").as_deref())
}

/// `sessions` with an explicit `PATH` value for the `Exec=`/`TryExec=` lookup.
pub fn sessions_in(roots: &[PathBuf], search: Option<&std::ffi::OsStr>) -> Vec<Session> {
    let mut result = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    for root in roots {
        let mut paths: Vec<PathBuf> = std::fs::read_dir(root).map(|entries| entries.filter_map(|e| e.ok()).map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x == "desktop")).collect()).unwrap_or_default();
        paths.sort();
        for path in paths {
            let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            if seen.contains(&stem) {
                continue;
            }
            seen.push(stem.clone());
            if let Ok(Some(session)) = session_from(&path, &stem, search) {
                result.push(session);
            }
        }
    }
    result.sort_by_key(|item| casefold(&item.name));
    result
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct User {
    pub username: String,
    pub name: String,
}

/// One `pwd.struct_passwd` (only the fields `users()` reads).
#[derive(Clone, Debug)]
pub struct PasswdEntry {
    pub name: String,
    pub uid: u32,
    pub gecos: String,
    pub shell: String,
}

/// `UID_MIN` of a login.defs text: default 1000, the last valid line wins and
/// a line Python's `int()` rejects stops the scan (the ValueError ends the loop).
pub fn uid_minimum(login_defs: Option<&str>) -> i64 {
    let mut minimum = 1000;
    for line in login_defs.unwrap_or_default().lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() >= 2 && parts[0] == "UID_MIN" {
            match tessel_core::pyjson::py_int(Some(&Value::String(parts[1].to_owned()))).or_else(|| saturated_int(parts[1])) {
                Some(value) => minimum = value,
                None => break,
            }
        }
    }
    minimum
}

/// A syntactically valid Python `int()` literal too large for i64, saturated:
/// Python's unbounded `int` then hides every account (or, negative, admits all),
/// so an oversized `UID_MIN` must not fall back to the default of 1000.
fn saturated_int(text: &str) -> Option<i64> {
    let text = tessel_core::pyjson::py_strip(text);
    let (negative, digits) = match text.as_bytes().first()? {
        b'+' => (false, &text[1..]),
        b'-' => (true, &text[1..]),
        _ => (false, text),
    };
    let valid = !digits.is_empty() && !digits.starts_with('_') && !digits.ends_with('_') && !digits.contains("__")
        && digits.chars().all(|c| c == '_' || c.is_ascii_digit());
    valid.then_some(if negative { i64::MIN } else { i64::MAX })
}

/// `users()` over explicit passwd entries (NSS order) and login.defs text.
pub fn users_from(entries: &[PasswdEntry], login_defs: Option<&str>) -> Vec<User> {
    let minimum = uid_minimum(login_defs);
    let mut result: Vec<User> = entries.iter()
        .filter(|user| minimum <= user.uid as i64 && user.uid < 65534
                && !["", "/sbin/nologin", "/usr/sbin/nologin", "/bin/false"].contains(&user.shell.as_str()))
        .map(|user| {
            let name = tessel_core::pyjson::py_strip(user.gecos.split(',').next().unwrap_or_default());
            User { username: user.name.clone(), name: if name.is_empty() { user.name.clone() } else { name.to_owned() } }
        })
        .collect();
    result.sort_by_key(|user| casefold(&user.name)); // stable, like sorted()
    result
}

#[repr(C)]
struct Passwd {
    pw_name: *mut std::os::raw::c_char,
    pw_passwd: *mut std::os::raw::c_char,
    pw_uid: u32,
    pw_gid: u32,
    pw_gecos: *mut std::os::raw::c_char,
    pw_dir: *mut std::os::raw::c_char,
    pw_shell: *mut std::os::raw::c_char,
}

extern "C" {
    fn setpwent();
    fn getpwent() -> *mut Passwd;
    fn endpwent();
}

/// `pwd.getpwall()` (NSS: files, systemd-userdb, sssd, …).
pub fn passwd_entries() -> Vec<PasswdEntry> {
    fn text(pointer: *const std::os::raw::c_char) -> String {
        if pointer.is_null() {
            return String::new();
        }
        // SAFETY: getpwent returns NUL-terminated strings valid until the next call.
        unsafe { std::ffi::CStr::from_ptr(pointer) }.to_string_lossy().into_owned()
    }
    let mut entries = Vec::new();
    // SAFETY: the glibc passwd iteration API, used from one thread at a time
    // (callers are the greeter's main thread); fields are copied immediately.
    unsafe {
        setpwent();
        loop {
            let entry = getpwent();
            if entry.is_null() {
                break;
            }
            let entry = &*entry;
            entries.push(PasswdEntry { name: text(entry.pw_name), uid: entry.pw_uid, gecos: text(entry.pw_gecos),
                                       shell: text(entry.pw_shell) });
        }
        endpwent();
    }
    entries
}

/// `users()`: human accounts for the greeter's user selector.
pub fn users() -> Vec<User> {
    users_from(&passwd_entries(), std::fs::read_to_string("/etc/login.defs").ok().as_deref())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_default_login_picture_is_the_default_wallpaper() {
        assert_eq!(Appearance::default().picture, tessel_core::wallpaper::login_picture().to_string_lossy());
        // The packaged file names no picture, so the greeter shows the
        // distribution's default (else Slate) and never nothing.
        let packaged = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packaging/defaults/etc/tessel/login/appearance.json");
        let loaded = Appearance::load(Some(&packaged)).unwrap();
        assert_eq!(loaded, Appearance::default());
        let text: Value = serde_json::from_str(&std::fs::read_to_string(&packaged).unwrap()).unwrap();
        assert!(text.get("picture").is_none());
        // A missing file is the defaults too.
        assert_eq!(Appearance::load(Some(Path::new("/nonexistent-tessel-login/appearance.json"))).unwrap(), Appearance::default());
    }

    #[test]
    fn appearance_validation_matches_python_messages() {
        assert_eq!(Appearance::from_dict(&json!({})).unwrap(), Appearance::default());
        assert_eq!(Appearance::from_dict(&json!({"picture": "", "extra": 1})).unwrap().picture, "");
        for (data, message) in [
            (json!([]), "Appearance settings must be an object"),
            (json!({"blur_strength": -1}), "Invalid blur_strength"),
            (json!({"transparency": true}), "Invalid transparency"),
            (json!({"idle_seconds": 0}), "Invalid idle_seconds"),
            (json!({"placement": "other"}), "Invalid wallpaper placement"),
            (json!({"picture": "relative.png"}), "Wallpaper must be an absolute, system-readable path"),
            (json!({"clock_24h": "true"}), "Invalid clock or session setting"),
            (json!({"default_session": 3}), "Invalid clock or session setting"),
            (json!({"background_color": "url(file:///etc/passwd)"}), "Invalid background color"),
        ] {
            assert_eq!(Appearance::from_dict(&data).unwrap_err(), message, "{data}");
        }
    }

    #[test]
    fn sessions_follow_python_rules() {
        let root = std::env::temp_dir().join(format!("gs-login-{}", std::process::id()));
        let (a, b) = (root.join("a"), root.join("b"));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        std::fs::write(a.join("tessel-wc.desktop"), "[Desktop Entry]\nName=tessel-wc\nExec=sh -c 'tessel-wc'\nDesktopNames=wlroots;tessel-wc;\n").unwrap();
        std::fs::write(b.join("tessel-wc.desktop"), "[Desktop Entry]\nName=Shadowed\nExec=sh\n").unwrap();
        std::fs::write(a.join("files.desktop"), "[Desktop Entry]\nName=Files\nExec=sh %f\n").unwrap();
        std::fs::write(a.join("hidden.desktop"), "[Desktop Entry]\nName=Hidden\nExec=sh\nHidden=true\n").unwrap();
        std::fs::write(a.join("missing.desktop"), "[Desktop Entry]\nName=Missing\nExec=/nonexistent/bin\n").unwrap();
        std::fs::write(b.join("alpha.desktop"), "[Desktop Entry]\nName=alpha\nExec=sh 100%%\nTryExec=sh\n").unwrap();
        let found = sessions(&[a.clone(), b.clone()]);
        assert_eq!(found.iter().map(|s| s.ident.as_str()).collect::<Vec<_>>(), ["alpha", "tessel-wc"]);
        assert_eq!(found[1].argv, ["sh", "-c", "tessel-wc"]);
        assert_eq!(found[1].desktops, "wlroots:tessel-wc");
        assert_eq!(found[0].argv, ["sh", "100%"]);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// #106: a bare `Exec=` name is found with no PATH at all (the greeter
    /// under greetd) or a PATH without the standard directories.
    #[test]
    fn which_falls_back_to_standard_dirs() {
        let sh = which_in("sh", None).expect("sh in a standard directory");
        assert!(STANDARD_PATH.iter().any(|dir| sh.parent() == Some(Path::new(dir))), "{sh:?}");
        assert!(which_in("sh", Some(std::ffi::OsStr::new(""))).is_some());
        assert!(which_in("sh", Some(std::ffi::OsStr::new("/nonexistent:relative/dir"))).is_some());
        assert_eq!(which_in("tessel-no-such-program-106", None), None);
        assert_eq!(which_in("", None), None);
        let root = std::env::temp_dir().join(format!("gs-which-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let tool = root.join("sh");
        std::fs::write(&tool, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&tool, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        // PATH comes first.
        assert_eq!(which_in("sh", Some(root.as_os_str())), Some(tool.clone()));
        std::fs::set_permissions(&tool, std::os::unix::fs::PermissionsExt::from_mode(0o644)).unwrap();
        assert_ne!(which_in("sh", Some(root.as_os_str())), Some(tool));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// #106: gamescope-session-steam.desktop (`Exec=gamescope-session-plus
    /// steam`) is listed when the greeter has no PATH.
    #[test]
    fn bare_exec_listed_without_path() {
        let root = std::env::temp_dir().join(format!("gs-login-bare-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("steam.desktop"), "[Desktop Entry]\nEncoding=UTF-8\nName=Steam Deck Mode\nExec=sh steam\nType=Application\nDesktopNames=gamescope\n").unwrap();
        std::fs::write(root.join("gone.desktop"), "[Desktop Entry]\nName=Gone\nExec=tessel-no-such-program-106\n").unwrap();
        for search in [None, Some(std::ffi::OsStr::new("")), Some(std::ffi::OsStr::new("/nonexistent"))] {
            let found = sessions_in(std::slice::from_ref(&root), search);
            assert_eq!(found.iter().map(|s| s.ident.as_str()).collect::<Vec<_>>(), ["steam"], "{search:?}");
            assert_eq!(found[0].argv, ["sh", "steam"]);
            assert_eq!(found[0].desktops, "gamescope");
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn shlex_matches_python() {
        assert_eq!(shlex_split(r#"a "b c" 'd e' f\ g "h\"i""#).unwrap(), ["a", "b c", "d e", "f g", "h\"i"]);
        assert!(shlex_split("'open").is_err());
    }

    /// Python: shlex.split(r'sh -c "echo \$HOME \`id\` \\ \""') keeps the
    /// backslash before `$`, `` ` `` and newline inside double quotes.
    #[test]
    fn shlex_double_quote_escapes_match_python() {
        assert_eq!(shlex_split(r#"sh -c "echo \$HOME \`id\` \\ \"""#).unwrap(), ["sh", "-c", r#"echo \$HOME \`id\` \ ""#]);
        assert_eq!(shlex_split("\"a\\\nb\"").unwrap(), ["a\\\nb"]);
        assert_eq!(shlex_split("\"x\\").unwrap_err(), "No escaped character");
    }

    #[test]
    fn session_request_quotes_for_greetd_shell() {
        let session = Session { ident: "test".into(), name: "Test".into(),
            argv: ["/bin/echo", "a b", "$(touch /tmp/NEVER)", ";false", "it's literal"].map(String::from).to_vec(), desktops: "Test".into() };
        let request = session.request();
        let cmd = request["cmd"][0].as_str().unwrap();
        assert_eq!(cmd, r#"/usr/local/lib/tessel/tessel-start-session /bin/echo 'a b' '$(touch /tmp/NEVER)' ';false' 'it'"'"'s literal'"#);
        assert_eq!(shlex_split(cmd).unwrap()[1..], session.argv[..]);
        assert_eq!(request["env"], serde_json::json!(["XDG_SESSION_TYPE=wayland", "XDG_SESSION_DESKTOP=test",
                                                      "XDG_CURRENT_DESKTOP=Test", "DESKTOP_SESSION=test"]));
        assert_eq!(request.keys().collect::<Vec<_>>(), ["type", "cmd", "env"]);
        let labwc = Session { ident: "tessel-wc".into(), name: "tessel-wc".into(), argv: vec!["tessel-wc".into()], desktops: "tessel-wc".into() };
        assert_eq!(labwc.request()["cmd"][0], "/usr/local/lib/tessel/tessel-start-session tessel-wc --startup /usr/local/lib/tessel/tessel-session-transition");
        // The packaged session's wrapper passes --startup on to tessel-wc.
        let launch = Session { ident: "tessel".into(), name: "Tessel".into(), argv: vec!["/usr/lib/tessel/tessel-session-launch".into()], desktops: "tessel-wc".into() };
        assert_eq!(launch.request()["cmd"][0], "/usr/local/lib/tessel/tessel-start-session /usr/lib/tessel/tessel-session-launch --startup /usr/local/lib/tessel/tessel-session-transition");
        for argv in [vec!["/usr/bin/tessel-wc", "--startup", "existing command"], vec!["tessel-wc", "-s", "x"], vec!["tessel-wc", "--startup=x"],
                     vec!["startplasma-wayland"]] {
            let session = Session { ident: "t".into(), name: "T".into(), argv: argv.iter().map(|s| s.to_string()).collect(), desktops: "T".into() };
            assert_eq!(shlex_split(session.request()["cmd"][0].as_str().unwrap()).unwrap()[1..], session.argv[..]);
        }
    }

    #[test]
    fn users_follow_python_rules() {
        let entry = |name: &str, uid: u32, gecos: &str, shell: &str| PasswdEntry { name: name.into(), uid, gecos: gecos.into(), shell: shell.into() };
        let entries = [entry("root", 0, "root", "/bin/bash"), entry("zed", 1000, "Zed Last,,,", "/bin/bash"),
                       entry("anna", 1001, "  ", "/bin/zsh"), entry("svc", 1002, "Svc", "/sbin/nologin"),
                       entry("nobody", 65534, "Nobody", "/bin/bash"), entry("ghost", 1003, "Ghost", ""),
                       entry("Bob", 1500, "bob", "/bin/sh"), entry("bob2", 1501, "Bob", "/bin/sh")];
        let names = |users: Vec<User>| users.into_iter().map(|u| (u.username, u.name)).collect::<Vec<_>>();
        assert_eq!(names(users_from(&entries, None)), [("anna".into(), "anna".into()), ("Bob".into(), "bob".into()),
                   ("bob2".into(), "Bob".into()), ("zed".into(), "Zed Last".into())]);
        assert_eq!(uid_minimum(Some("# x\nUID_MIN\t 1500\nUID_MAX 60000\n")), 1500);
        assert_eq!(uid_minimum(Some("UID_MIN 1_200\nUID_MIN bad\nUID_MIN 900\n")), 1200);
        assert_eq!(names(users_from(&entries, Some("UID_MIN 1500"))).len(), 2);
    }

    /// Python's unbounded int(): an oversized UID_MIN hides everyone instead of
    /// falling back to 1000; an oversized negative one admits every uid.
    #[test]
    fn oversized_uid_min_saturates_like_python() {
        let entry = PasswdEntry { name: "zed".into(), uid: 1000, gecos: "Zed".into(), shell: "/bin/bash".into() };
        assert!(users_from(std::slice::from_ref(&entry), Some("UID_MIN 99999999999999999999999")).is_empty());
        assert_eq!(uid_minimum(Some("UID_MIN 1_000\nUID_MIN 99999999999999999999999\nUID_MIN x\nUID_MIN 5\n")), i64::MAX);
        assert_eq!(uid_minimum(Some("UID_MIN -99999999999999999999999")), i64::MIN);
        assert_eq!(uid_minimum(Some("UID_MIN 9_9_")), 1000);
        let _ = passwd_entries(); // NSS enumeration must not crash
    }
}
