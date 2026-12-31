//! login_settings_helper.py: privileged, fixed-destination appearance writer.
//! Never controls services or PAM.
//!
//! Run by `pkexec` as root with a JSON request from the logged-in user on stdin:
//! `{"expected": <current appearance>, "appearance": <new appearance>}`. Every
//! field is validated, the session must be installed and the wallpaper must be
//! a system-readable image. The only file written is
//! `/etc/tessel/login/appearance.json` (atomic replace, 0644, Python `json.dump`
//! bytes).
//!
//! A request of exactly `{"displays": <layout>}` instead sets the login screen's
//! display layout: the layout is checked key by key (`login_displays::validate`:
//! only the cfg.yaml keys that arrange screens, never a command), and the checked
//! value is written to `/etc/tessel/login/displays.json` the same way.
//! `{"displays": null}` removes that file (automatic layout).
//!
//! `{"autologin": {"user": <name>, "session": <ident>}}` turns automatic sign-in
//! on: the user must be a local login account (`/etc/passwd`, uid >= 1000, a
//! login shell) and the session an installed one; `/etc/greetd/tessel-config.toml`
//! gets an `[initial_session]` with the greeter's command for that session.
//! `{"autologin": null}` removes the section. Every other line of the file stays.
//!
//! The `autologin` object may also carry `"keyring_unlock": <secret>`, the
//! unlock secret the user's own `tessel-keyring --auto-unlock-enable` printed
//! after checking their password: only for the user who runs pkexec
//! (`PKEXEC_UID`), it is sealed with `systemd-creds encrypt` into
//! `/var/lib/tessel/login/keyring-unlock-<user>.cred` (0600, directory 0700),
//! which pam_tessel_keyring opens at the automatic sign-in. Turning automatic
//! sign-in off, or to another user, removes the other users' sealed files
//! ([`login_keyring_unlock`]).
//!
//! This binary links only GLib/libc (no GTK) and has no environment or flag
//! overrides; tests inject paths through `cfg(test)` code only.
use std::ffi::OsStr;
use std::io::{Read, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};
use tessel_core::pyfmt::{json_dumps, JsonStyle};
use tessel_core::pyjson::py_repr_value;
// The shared crates/locking login model, compiled into this binary directly:
// linking the `suite_lock` crate (built with its `gtk` feature for the greeter)
// would pull GTK, media and TLS libraries into a root process.
#[path = "../../../../crates/locking/src/login_model.rs"]
#[allow(dead_code)]
mod login_model;
use login_model::{default_session_roots, sessions, Appearance, CONFIG};
#[path = "../../../../crates/locking/src/login_displays.rs"]
#[allow(dead_code)]
mod login_displays;
use login_displays::DISPLAYS;
#[path = "../../../../crates/locking/src/login_autologin.rs"]
#[allow(dead_code)]
mod login_autologin;
use login_autologin::{AutoLogin, GREETD_CONFIG, PASSWD};
#[path = "../../../../crates/locking/src/login_keyring_unlock.rs"]
#[allow(dead_code)]
mod login_keyring_unlock;

/// The fixed destinations and inputs of the helper's verbs (production: [`Paths::system`]).
struct Paths<'a> {
    config: &'a Path,
    displays: &'a Path,
    greetd: &'a Path,
    passwd: &'a Path,
    roots: &'a [PathBuf],
    /// The sealed keyring unlocks, and the `systemd-creds` that seals them.
    unlock_dir: &'a Path,
    creds: &'a Path,
    /// The uid that ran pkexec (`PKEXEC_UID`), if any.
    caller: Option<u32>,
}

const MAX_REQUEST: u64 = 32768;
const FIELDS: [&str; 8] = ["picture", "placement", "background_color", "blur_strength", "transparency", "idle_seconds",
                           "clock_24h", "default_session"];
const IMAGES: [&str; 6] = [".png", ".jpg", ".jpeg", ".webp", ".bmp", ".gif"];

/// `str(OSError(errno, strerror, filename))`.
fn os_error(code: i32, filename: &[u8]) -> String {
    let text = String::from_utf8_lossy(filename).into_owned();
    // SAFETY: strerror returns a valid C string.
    let message = unsafe { std::ffi::CStr::from_ptr(libc::strerror(code)) }.to_string_lossy().into_owned();
    format!("[Errno {code}] {message}: {}", py_repr_value(&Value::String(text)))
}

fn io_error(error: &std::io::Error, filename: &[u8]) -> String {
    match error.raw_os_error() {
        Some(code) => os_error(code, filename),
        None => error.to_string(),
    }
}

/// `os.path.realpath(path, strict=True)` of CPython 3.14 (posixpath), with its
/// exact error filenames: the failing component, ENOTDIR for a non-directory
/// with components left, ELOOP for a symlink loop.
fn realpath_strict(filename: &[u8]) -> Result<Vec<u8>, String> {
    enum Part {
        Name(Vec<u8>),
        Link(Vec<u8>),
    }
    let mut rest: Vec<Option<Part>> = filename.split(|b| *b == b'/').rev().map(|p| Some(Part::Name(p.to_vec()))).collect();
    let mut part_count = rest.len();
    let mut path: Vec<u8> = if filename.starts_with(b"/") {
        b"/".to_vec()
    } else {
        std::env::current_dir().map_err(|e| e.to_string())?.into_os_string().into_vec()
    };
    let mut seen: std::collections::HashMap<Vec<u8>, Option<Vec<u8>>> = Default::default();
    while part_count > 0 {
        let name = match rest.pop() {
            Some(Some(Part::Name(name))) => name,
            Some(None) => {
                // The marker: a symlink's target has been resolved.
                if let Some(Some(Part::Link(link))) = rest.pop() {
                    seen.insert(link, Some(path.clone()));
                }
                continue;
            }
            _ => break,
        };
        part_count -= 1;
        if name.is_empty() || name == b"." {
            continue;
        }
        if name == b".." {
            let cut = path.iter().rposition(|b| *b == b'/').unwrap_or(0);
            path.truncate(cut);
            if path.is_empty() {
                path = b"/".to_vec();
            }
            continue;
        }
        let mut newpath = path.clone();
        if path != b"/" {
            newpath.push(b'/');
        }
        newpath.extend_from_slice(&name);
        let metadata = std::fs::symlink_metadata(OsStr::from_bytes(&newpath)).map_err(|e| io_error(&e, &newpath))?;
        if !metadata.file_type().is_symlink() {
            if part_count > 0 && !metadata.is_dir() {
                return Err(os_error(libc::ENOTDIR, &newpath));
            }
            path = newpath;
            continue;
        }
        if let Some(cached) = seen.get(&newpath) {
            match cached {
                Some(resolved) => {
                    path = resolved.clone();
                    continue;
                }
                None => return Err(os_error(libc::ELOOP, &newpath)),
            }
        }
        let target = std::fs::read_link(OsStr::from_bytes(&newpath)).map_err(|e| io_error(&e, &newpath))?.into_os_string().into_vec();
        if target.starts_with(b"/") {
            path = b"/".to_vec();
        }
        seen.insert(newpath.clone(), None);
        rest.push(Some(Part::Link(newpath)));
        rest.push(None);
        let parts: Vec<&[u8]> = target.split(|b| *b == b'/').collect();
        part_count += parts.len();
        for part in parts.into_iter().rev() {
            rest.push(Some(Part::Name(part.to_vec())));
        }
    }
    Ok(path)
}

/// `PurePath(path).suffix` (os.path.splitext of the last component).
fn suffix(path: &[u8]) -> String {
    let name = path.rsplit(|b| *b == b'/').next().unwrap_or_default();
    let Some(dot) = name.iter().rposition(|b| *b == b'.') else { return String::new() };
    if name[..dot].iter().all(|b| *b == b'.') {
        return String::new();
    }
    String::from_utf8_lossy(&name[dot..]).into_owned()
}

/// `PurePath(path).parents` of an absolute, normalized path.
fn parents(path: &[u8]) -> Vec<Vec<u8>> {
    let mut result = Vec::new();
    let mut current = path.to_vec();
    while current != b"/" {
        let cut = current.iter().rposition(|b| *b == b'/').unwrap_or(0);
        current.truncate(cut.max(1));
        result.push(current.clone());
    }
    result
}

/// Python `==` between JSON-decoded values (`0 == False`, `50 == 50.0`).
fn py_eq(a: &Value, b: &Value) -> bool {
    fn number(value: &Value) -> Option<Result<i128, f64>> {
        match value {
            Value::Bool(flag) => Some(Ok(*flag as i128)),
            Value::Number(n) => Some(match (n.as_i64(), n.as_u64()) {
                (Some(i), _) => Ok(i as i128),
                (_, Some(u)) => Ok(u as i128),
                _ => Err(n.as_f64().unwrap_or(f64::NAN)),
            }),
            _ => None,
        }
    }
    match (number(a), number(b)) {
        (Some(x), Some(y)) => {
            return match (x, y) {
                (Ok(x), Ok(y)) => x == y,
                (Err(x), Err(y)) => x == y,
                (Ok(i), Err(f)) | (Err(f), Ok(i)) => f.is_finite() && f.fract() == 0.0 && f.abs() < 1e38 && f as i128 == i,
            }
        }
        (Some(_), None) | (None, Some(_)) => return false,
        _ => {}
    }
    match (a, b) {
        (Value::Null, Value::Null) => true,
        (Value::String(x), Value::String(y)) => x == y,
        (Value::Array(x), Value::Array(y)) => x.len() == y.len() && x.iter().zip(y).all(|(x, y)| py_eq(x, y)),
        (Value::Object(x), Value::Object(y)) => x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| py_eq(v, w))),
        _ => false,
    }
}

fn same_keys(map: &Map<String, Value>, keys: &[&str]) -> bool {
    map.len() == keys.len() && keys.iter().all(|k| map.contains_key(*k))
}

/// `validate_request(data, current, available)`.
fn validate_request(data: &Value, current: &Appearance, available: &[String]) -> Result<Appearance, String> {
    let Some(data) = data.as_object().filter(|d| same_keys(d, &["expected", "appearance"])) else {
        return Err("Invalid appearance request".into());
    };
    if !py_eq(&data["expected"], &Value::Object(current.to_map())) {
        return Err("Login settings changed elsewhere. Reload the page and try again.".into());
    }
    let value = &data["appearance"];
    if !value.as_object().is_some_and(|v| same_keys(v, &FIELDS)) {
        return Err("Unknown appearance setting".into());
    }
    let appearance = Appearance::from_dict(value)?;
    if !available.contains(&appearance.default_session) {
        return Err("Choose an installed Wayland session".into());
    }
    if !appearance.picture.is_empty() {
        let path = realpath_strict(appearance.picture.as_bytes())?;
        if !IMAGES.contains(&suffix(&path).to_lowercase().as_str()) {
            return Err("Choose a wallpaper image; login backgrounds do not support video".into());
        }
        let info = std::fs::metadata(OsStr::from_bytes(&path)).map_err(|e| io_error(&e, &path))?;
        if !info.file_type().is_file() || info.mode() & libc::S_IROTH == 0 {
            return Err("Choose a system-readable wallpaper image".into());
        }
        for parent in parents(&path) {
            let info = std::fs::metadata(OsStr::from_bytes(&parent)).map_err(|e| io_error(&e, &parent))?;
            if info.mode() & libc::S_IXOTH == 0 {
                return Err("Wallpaper folders must be accessible to the login screen".into());
            }
        }
    }
    Ok(appearance)
}

/// `json.dump(asdict(appearance), stream, indent=2); stream.write('\n')`.
fn config_bytes(appearance: &Appearance) -> String {
    json_dumps(&Value::Object(appearance.to_map()), &JsonStyle { indent: Some(2), ..JsonStyle::DEFAULT }) + "\n"
}

/// `Path.mkdir(mode, parents=True, exist_ok=True)`.
fn mkdir_parents(path: &Path, mode: u32) -> Result<(), String> {
    use std::os::unix::fs::DirBuilderExt;
    let bytes = path.as_os_str().as_bytes();
    match std::fs::DirBuilder::new().mode(mode).create(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            if let Some(parent) = path.parent().filter(|p| *p != path && !p.as_os_str().is_empty()) {
                mkdir_parents(parent, 0o777)?;
            }
            match std::fs::DirBuilder::new().mode(mode).create(path) {
                Ok(()) => Ok(()),
                Err(_) if path.is_dir() => Ok(()),
                Err(error) => Err(io_error(&error, bytes)),
            }
        }
        Err(_) if path.is_dir() => Ok(()),
        Err(error) => Err(io_error(&error, bytes)),
    }
}

fn random_name() -> String {
    const CHARACTERS: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789_";
    let mut bytes = [0u8; 8];
    // SAFETY: getrandom into a local buffer of the given length.
    let filled = unsafe { libc::getrandom(bytes.as_mut_ptr().cast(), bytes.len(), 0) };
    if filled != bytes.len() as isize {
        let seed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0)
            ^ std::process::id() as u128;
        bytes = (seed as u64).to_le_bytes();
    }
    bytes.iter().map(|b| CHARACTERS[*b as usize % CHARACTERS.len()] as char).collect()
}

/// `tempfile.mkstemp(prefix=prefix, dir=directory)`: 0600,
/// O_EXCL | O_NOFOLLOW | O_CLOEXEC, retried on name collisions.
fn mkstemp(directory: &Path, prefix: &str) -> Result<(std::fs::File, PathBuf), String> {
    use std::os::unix::fs::OpenOptionsExt;
    let mut last = String::new();
    for _ in 0..10000 {
        let path = directory.join(format!("{prefix}{}", random_name()));
        match std::fs::OpenOptions::new().read(true).write(true).create_new(true).mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC).open(&path) {
            Ok(file) => return Ok((file, path)),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                last = io_error(&error, path.as_os_str().as_bytes());
            }
            Err(error) => return Err(io_error(&error, path.as_os_str().as_bytes())),
        }
    }
    Err(last)
}

/// Atomic replacement of `config`.
fn write_config(config: &Path, appearance: &Appearance) -> Result<(), String> {
    write_atomic(config, config_bytes(appearance).as_bytes(), ".appearance-")
}

/// Atomic replacement of `destination` with `bytes`, 0644.
fn write_atomic(config: &Path, bytes: &[u8], prefix: &str) -> Result<(), String> {
    write_atomic_mode(config, bytes, prefix, 0o644)
}

/// [`write_atomic`] with the final file mode.
fn write_atomic_mode(config: &Path, bytes: &[u8], prefix: &str, mode: u32) -> Result<(), String> {
    let directory = config.parent().ok_or("Invalid destination")?;
    mkdir_parents(directory, 0o755)?;
    let (mut file, temporary) = mkstemp(directory, prefix)?;
    let temporary_bytes = temporary.as_os_str().as_bytes().to_vec();
    let result = (|| {
        file.write_all(bytes).map_err(|e| io_error(&e, &temporary_bytes))?;
        file.flush().map_err(|e| io_error(&e, &temporary_bytes))?;
        file.sync_all().map_err(|e| io_error(&e, &temporary_bytes))?;
        // fchmod on the open descriptor: the mode without re-resolving the path.
        file.set_permissions(std::fs::Permissions::from_mode(mode)).map_err(|e| io_error(&e, &temporary_bytes))?;
        drop(file);
        std::fs::rename(&temporary, config).map_err(|error| match error.raw_os_error() {
            // str(OSError) with two filenames: "… 'src' -> 'dst'".
            Some(code) => format!("{} -> {}", os_error(code, &temporary_bytes),
                                  py_repr_value(&Value::String(config.to_string_lossy().into_owned()))),
            None => error.to_string(),
        })
    })();
    // `finally: if os.path.exists(temporary): os.unlink(temporary)`
    if std::fs::metadata(&temporary).is_ok() {
        let _ = std::fs::remove_file(&temporary);
    }
    result
}

/// Python's `main()`, with the destination and session roots as parameters.
/// Production passes the fixed `/etc/tessel/login/appearance.json`, the system
/// session roots and the real effective UID; only `cfg(test)` code passes others.
fn run(paths: &Paths, euid: u32, argc: usize, stdin: &mut dyn Read) -> Result<(), String> {
    let (config, displays, roots) = (paths.config, paths.displays, paths.roots);
    if euid != 0 || argc != 1 {
        return Err("Administrator authorization is required".into());
    }
    let mut raw = Vec::new();
    stdin.take(MAX_REQUEST + 1).read_to_end(&mut raw).map_err(|e| e.to_string())?;
    if raw.len() as u64 > MAX_REQUEST {
        return Err("Appearance request is too large".into());
    }
    if let Ok(Value::Object(data)) = serde_json::from_slice::<Value>(&raw) {
        if data.contains_key("displays") {
            return set_displays(displays, &data);
        }
        if data.contains_key("autologin") {
            return set_autologin(paths, &data);
        }
    }
    if std::fs::symlink_metadata(config).is_ok_and(|m| m.file_type().is_symlink()) {
        return Err("Refusing to replace a symbolic link".into());
    }
    let data: Value = serde_json::from_slice(&raw).map_err(|e| e.to_string())?;
    let current = Appearance::load(Some(config))?;
    let available: Vec<String> = sessions(roots).into_iter().map(|s| s.ident).collect();
    let appearance = validate_request(&data, &current, &available)?;
    write_config(config, &appearance)
}

/// `{"displays": <layout> | null}`: validate and write, or remove, the login
/// screen's display layout. Nothing of the request but the checked layout is written.
fn validate_displays_request(data: &Map<String, Value>) -> Result<Option<Map<String, Value>>, String> {
    if data.len() != 1 {
        return Err("Invalid display layout request".into());
    }
    match &data["displays"] {
        Value::Null => Ok(None),
        layout => login_displays::validate(layout).map(Some),
    }
}

fn set_displays(destination: &Path, data: &Map<String, Value>) -> Result<(), String> {
    let layout = validate_displays_request(data)?;
    let bytes = destination.as_os_str().as_bytes();
    match std::fs::symlink_metadata(destination) {
        Ok(info) if info.file_type().is_symlink() => return Err("Refusing to replace a symbolic link".into()),
        Ok(info) if !info.file_type().is_file() => return Err(os_error(libc::EISDIR, bytes)),
        _ => {}
    }
    match layout {
        Some(layout) => write_atomic(destination, login_displays::file_text(&layout).as_bytes(), ".displays-"),
        None => match std::fs::remove_file(destination) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(io_error(&error, bytes)),
        },
    }
}

/// `{"autologin": {"user", "session"[, "keyring_unlock"]} | null}`: the checked
/// `[initial_session]` for greetd and the unlock secret, or none.
fn validate_autologin_unlock(data: &Map<String, Value>, users: &[login_model::User], available: &[login_model::Session])
    -> Result<Option<(AutoLogin, Option<String>)>, String> {
    if data.len() != 1 {
        return Err("Invalid automatic sign-in request".into());
    }
    let request = match &data["autologin"] {
        Value::Null => return Ok(None),
        Value::Object(request) if same_keys(request, &["user", "session"]) || same_keys(request, &["user", "session", "keyring_unlock"]) => request,
        _ => return Err("Invalid automatic sign-in request".into()),
    };
    let unlock = match request.get("keyring_unlock") {
        None => None,
        Some(Value::String(secret)) if login_keyring_unlock::valid_secret(secret) => Some(secret.clone()),
        Some(_) => return Err("Invalid automatic sign-in request".into()),
    };
    let (Some(user), Some(session)) = (request["user"].as_str(), request["session"].as_str()) else {
        return Err("Invalid automatic sign-in request".into());
    };
    if !login_autologin::valid_username(user) || !users.iter().any(|u| u.username == user) {
        return Err("Choose a local user account for automatic sign-in".into());
    }
    let Some(session) = available.iter().find(|s| s.ident == session) else {
        return Err("Choose an installed Wayland session".into());
    };
    Ok(Some((AutoLogin { user: user.to_owned(), command: login_autologin::session_command(session) }, unlock)))
}

/// Read a root-owned text file of at most `limit` bytes (never through a symlink).
fn read_limited(path: &Path, limit: u64) -> Result<String, String> {
    use std::os::unix::fs::OpenOptionsExt;
    let bytes = path.as_os_str().as_bytes();
    let file = std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC).open(path)
        .map_err(|e| io_error(&e, bytes))?;
    let mut raw = Vec::new();
    file.take(limit + 1).read_to_end(&mut raw).map_err(|e| io_error(&e, bytes))?;
    if raw.len() as u64 > limit {
        return Err(format!("{} is too large", path.display()));
    }
    String::from_utf8(raw).map_err(|_| format!("{} is not UTF-8 text", path.display()))
}

/// The uid of `user` in a passwd file's text.
fn passwd_uid(passwd: &str, user: &str) -> Option<u32> {
    passwd.lines().map(|line| line.split(':').collect::<Vec<_>>()).find(|fields| fields.len() == 7 && fields[0] == user)
        .and_then(|fields| fields[2].parse().ok())
}

/// `systemd-creds encrypt --name=tessel-keyring-unlock - -` of `plain`: TPM2
/// when there is one, else the host key (`--with-key=auto`).
fn seal_unlock(creds: &Path, plain: &[u8]) -> Result<Vec<u8>, String> {
    use std::process::{Command, Stdio};
    let failed = |detail: String| format!("Could not seal the keyring unlock with systemd-creds: {detail}");
    let mut child = Command::new(creds)
        .args(["encrypt", "--with-key=auto", &format!("--name={}", login_keyring_unlock::CREDENTIAL_NAME), "-", "-"])
        .env_clear().env("PATH", "/usr/bin:/bin").current_dir("/")
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()
        .map_err(|e| failed(io_error(&e, creds.as_os_str().as_bytes())))?;
    let written = child.stdin.take().map(|mut stdin| stdin.write_all(plain));
    let output = child.wait_with_output().map_err(|e| failed(e.to_string()))?;
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
    if !output.status.success() || !matches!(written, Some(Ok(()))) || output.stdout.is_empty() {
        return Err(failed(if stderr.is_empty() { output.status.to_string() } else { stderr }));
    }
    if output.stdout.len() as u64 > login_keyring_unlock::MAX_SEALED {
        return Err(failed("the sealed data is too large".into()));
    }
    Ok(output.stdout)
}

/// The sealed-unlock directory, made 0700 if missing; never a symlink.
fn unlock_directory(directory: &Path) -> Result<(), String> {
    let bytes = directory.as_os_str().as_bytes();
    match std::fs::symlink_metadata(directory) {
        Ok(info) if info.file_type().is_symlink() => return Err("Refusing to replace a symbolic link".into()),
        Ok(info) if !info.is_dir() => return Err(os_error(libc::ENOTDIR, bytes)),
        Ok(_) => {}
        Err(_) => mkdir_parents(directory, 0o700)?,
    }
    std::fs::set_permissions(directory, std::fs::Permissions::from_mode(0o700)).map_err(|e| io_error(&e, bytes))
}

/// Remove every sealed unlock but `keep`'s (a missing directory has none).
fn remove_unlocks(directory: &Path, keep: Option<&str>) -> Result<(), String> {
    if std::fs::symlink_metadata(directory).is_ok_and(|info| info.file_type().is_symlink()) {
        return Err("Refusing to replace a symbolic link".into());
    }
    let entries = match std::fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(io_error(&error, directory.as_os_str().as_bytes())),
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(user) = name.to_str().and_then(login_keyring_unlock::file_user) else { continue };
        if Some(user) != keep {
            std::fs::remove_file(entry.path()).map_err(|e| io_error(&e, entry.path().as_os_str().as_bytes()))?;
        }
    }
    Ok(())
}

fn set_autologin(paths: &Paths, data: &Map<String, Value>) -> Result<(), String> {
    let destination = paths.greetd;
    if data.len() != 1 {
        return Err("Invalid automatic sign-in request".into());
    }
    let passwd = if data["autologin"].is_null() { String::new() } else { read_limited(paths.passwd, 4 << 20)? };
    let users = login_autologin::local_users(&passwd);
    let request = validate_autologin_unlock(data, &users, &sessions(paths.roots))?;
    let (value, unlock) = match request {
        Some((value, unlock)) => (Some(value), unlock),
        None => (None, None),
    };
    // Sealed before anything changes: a failure leaves every file as it was.
    let sealed = match (&value, unlock) {
        (Some(value), Some(secret)) => {
            if paths.caller.is_none() || paths.caller != passwd_uid(&passwd, &value.user) {
                return Err("Only the user who is signed in automatically can unlock their own keyring with it".into());
            }
            let plain = zeroize::Zeroizing::new(login_keyring_unlock::plaintext(&value.user, &secret)
                .ok_or("Invalid automatic sign-in request")?);
            Some(seal_unlock(paths.creds, plain.as_bytes())?)
        }
        _ => None,
    };
    let bytes = destination.as_os_str().as_bytes();
    match std::fs::symlink_metadata(destination) {
        Ok(info) if info.file_type().is_symlink() => return Err("Refusing to replace a symbolic link".into()),
        Ok(info) if !info.file_type().is_file() => return Err(os_error(libc::EISDIR, bytes)),
        Ok(_) => {}
        // Tessel Login's greetd configuration is installed by its package; never made up here.
        Err(error) => return Err(io_error(&error, bytes)),
    }
    let text = read_limited(destination, login_autologin::MAX_BYTES)?;
    let updated = login_autologin::with_autologin(&text, value.as_ref())?;
    if updated != text {
        write_atomic(destination, updated.as_bytes(), ".tessel-config-")?;
    }
    // Only the automatic sign-in user's sealed unlock may stay.
    remove_unlocks(paths.unlock_dir, value.as_ref().map(|value| value.user.as_str()))?;
    if let (Some(value), Some(sealed)) = (&value, sealed) {
        unlock_directory(paths.unlock_dir)?;
        let name = login_keyring_unlock::file_name(&value.user).ok_or("Invalid automatic sign-in request")?;
        write_atomic_mode(&paths.unlock_dir.join(name), &sealed, ".keyring-unlock-", 0o600)
            .map_err(|e| format!("Automatic sign-in is on, but the keyring unlock was not saved: {e}"))?;
    }
    Ok(())
}

fn main() {
    // SAFETY: geteuid has no preconditions.
    let euid = unsafe { libc::geteuid() };
    let argc = std::env::args_os().count();
    let roots = default_session_roots();
    // pkexec sets PKEXEC_UID to the uid that ran it (and clears the rest of the environment).
    let caller = std::env::var("PKEXEC_UID").ok().and_then(|uid| uid.parse().ok());
    let paths = Paths { config: Path::new(CONFIG), displays: Path::new(DISPLAYS), greetd: Path::new(GREETD_CONFIG),
                        passwd: Path::new(PASSWD), roots: &roots, unlock_dir: Path::new(login_keyring_unlock::DIR),
                        creds: Path::new(login_keyring_unlock::SYSTEMD_CREDS), caller };
    if let Err(message) = run(&paths, euid, argc, &mut std::io::stdin().lock()) {
        let _ = writeln!(std::io::stderr(), "{message}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    struct Fixture {
        root: PathBuf,
        config: PathBuf,
        displays: PathBuf,
        greetd: PathBuf,
        passwd: PathBuf,
        roots: Vec<PathBuf>,
        unlock_dir: PathBuf,
        creds: PathBuf,
        caller: Option<u32>,
    }

    impl Fixture {
        fn new(name: &str) -> Fixture {
            let root = std::env::temp_dir().join(format!("wl-helper-{}-{name}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            let sessions = root.join("sessions");
            std::fs::create_dir_all(&sessions).unwrap();
            std::fs::write(sessions.join("tessel.desktop"), "[Desktop Entry]\nName=tessel\nExec=sh\n").unwrap();
            Fixture { config: root.join("etc/tessel/login/appearance.json"), displays: root.join("etc/tessel/login/displays.json"),
                      greetd: root.join("etc/greetd/tessel-config.toml"), passwd: root.join("passwd"), roots: vec![sessions],
                      unlock_dir: root.join("var/lib/tessel/login"), creds: root.join("systemd-creds"), caller: None, root }
        }

        fn paths(&self) -> Paths<'_> {
            Paths { config: &self.config, displays: &self.displays, greetd: &self.greetd, passwd: &self.passwd, roots: &self.roots,
                    unlock_dir: &self.unlock_dir, creds: &self.creds, caller: self.caller }
        }

        /// The write path with an injected euid of 0 — this test process is
        /// unprivileged and only ever writes inside its own temporary directory.
        fn run(&self, request: &[u8]) -> Result<(), String> {
            run(&self.paths(), 0, 1, &mut &request[..])
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    fn current() -> Appearance {
        Appearance { picture: String::new(), ..Appearance::default() }
    }

    fn request(appearance: Value) -> Value {
        json!({"expected": Value::Object(Appearance::default().to_map()), "appearance": appearance})
    }

    fn sessions() -> Vec<String> {
        vec!["tessel".into()]
    }

    /// Python: `json.dumps(asdict(Appearance(...)), indent=2) + "\n"` (CPython 3.14).
    const PY_CONFIG: &str = "{\n  \"picture\": \"/usr/share/backgrounds/caf\\u00e9 \\ud83d\\ude00.png\",\n  \"placement\": \"center\",\n  \"background_color\": \"#ABCdef\",\n  \"blur_strength\": 70,\n  \"transparency\": 20,\n  \"idle_seconds\": 60,\n  \"clock_24h\": true,\n  \"default_session\": \"tessel\"\n}\n";
    const PY_DEFAULT: &str = "{\n  \"picture\": \"/usr/share/wallpapers/tessel/slate-3840x2160.png\",\n  \"placement\": \"fill\",\n  \"background_color\": \"#161820\",\n  \"blur_strength\": 50,\n  \"transparency\": 5,\n  \"idle_seconds\": 30,\n  \"clock_24h\": false,\n  \"default_session\": \"tessel\"\n}\n";

    #[test]
    fn config_bytes_match_python_json_dump() {
        // The packaged default picture depends on the installed wallpapers; Slate's is the built-in one.
        assert_eq!(config_bytes(&Appearance { picture: tessel_core::wallpaper::LOGIN_PICTURE.into(), ..Appearance::default() }), PY_DEFAULT);
        let appearance = Appearance { picture: "/usr/share/backgrounds/café 😀.png".into(), placement: "center".into(),
            background_color: "#ABCdef".into(), blur_strength: 70, transparency: 20, idle_seconds: 60, clock_24h: true,
            default_session: "tessel".into() };
        assert_eq!(config_bytes(&appearance), PY_CONFIG);
    }

    #[test]
    fn allowed_appearance_roundtrip() {
        let mut data = json!({"expected": Value::Object(current().to_map()), "appearance": Value::Object(current().to_map())});
        for (key, value) in [("blur_strength", json!(70)), ("transparency", json!(20)), ("idle_seconds", json!(60)), ("clock_24h", json!(true))] {
            data["appearance"][key] = value;
        }
        let value = validate_request(&data, &current(), &sessions()).unwrap();
        assert_eq!((value.blur_strength, value.transparency, value.idle_seconds, value.clock_24h), (70, 20, 60, true));
        // Python equality for `expected`: 0 == False, 50 == 50.0.
        let mut loose = data.clone();
        loose["expected"]["clock_24h"] = json!(0);
        loose["expected"]["blur_strength"] = json!(50.0);
        assert!(validate_request(&loose, &current(), &sessions()).is_ok());
    }

    #[test]
    fn rejects_unknown_fields_concurrent_edits_and_invalid_values() {
        let base = Value::Object(current().to_map());
        for (key, value, message) in [
            ("autologin", json!(true), "Unknown appearance setting"),
            ("blur_strength", json!(-1), "Invalid blur_strength"),
            ("transparency", json!(true), "Invalid transparency"),
            ("idle_seconds", json!(0), "Invalid idle_seconds"),
            ("clock_24h", json!("true"), "Invalid clock or session setting"),
            ("default_session", json!("/bin/sh"), "Choose an installed Wayland session"),
            ("background_color", json!("url(file:///etc/passwd)"), "Invalid background color"),
            ("placement", json!("other"), "Invalid wallpaper placement"),
            ("blur_strength", json!(50.0), "Invalid blur_strength"),
        ] {
            let mut appearance = base.clone();
            appearance[key] = value;
            let data = json!({"expected": base.clone(), "appearance": appearance});
            assert_eq!(validate_request(&data, &current(), &sessions()).unwrap_err(), message, "{key}");
        }
        let data = json!({"expected": base.clone(), "appearance": base.clone()});
        assert_eq!(validate_request(&data, &Appearance { idle_seconds: 80, ..current() }, &sessions()).unwrap_err(),
                   "Login settings changed elsewhere. Reload the page and try again.");
        let mut missing = base.clone();
        missing.as_object_mut().unwrap().remove("picture");
        for (data, message) in [
            (json!([]), "Invalid appearance request"),
            (json!({"expected": base.clone()}), "Invalid appearance request"),
            (json!({"expected": base.clone(), "appearance": base.clone(), "x": 1}), "Invalid appearance request"),
            (json!({"expected": [], "appearance": base.clone()}), "Login settings changed elsewhere. Reload the page and try again."),
            (json!({"expected": base.clone(), "appearance": []}), "Unknown appearance setting"),
            (json!({"expected": base.clone(), "appearance": missing}), "Unknown appearance setting"),
        ] {
            assert_eq!(validate_request(&data, &current(), &sessions()).unwrap_err(), message);
        }
    }

    #[test]
    fn rejects_private_or_non_image_wallpapers() {
        let fixture = Fixture::new("pictures");
        let private = fixture.root.join("private");
        std::fs::create_dir_all(&private).unwrap();
        std::fs::set_permissions(&private, std::fs::Permissions::from_mode(0o700)).unwrap();
        let picture = private.join("image.jpg");
        std::fs::write(&picture, b"fixture").unwrap();
        std::fs::set_permissions(&picture, std::fs::Permissions::from_mode(0o644)).unwrap();
        let public = fixture.root.join("public");
        std::fs::create_dir_all(&public).unwrap();
        std::fs::set_permissions(&public, std::fs::Permissions::from_mode(0o755)).unwrap();
        let unreadable = public.join("secret.png");
        std::fs::write(&unreadable, b"x").unwrap();
        std::fs::set_permissions(&unreadable, std::fs::Permissions::from_mode(0o640)).unwrap();
        let video = public.join("clip.webm");
        std::fs::write(&video, b"x").unwrap();
        std::os::unix::fs::symlink(&video, public.join("disguised.png")).unwrap();
        std::os::unix::fs::symlink(public.join("loop2.png"), public.join("loop1.png")).unwrap();
        std::os::unix::fs::symlink(public.join("loop1.png"), public.join("loop2.png")).unwrap();
        std::fs::create_dir_all(public.join("folder.png")).unwrap();
        let check = |picture: String| {
            let mut appearance = Value::Object(current().to_map());
            appearance["picture"] = picture.into();
            validate_request(&json!({"expected": Value::Object(current().to_map()), "appearance": appearance}), &current(), &sessions())
        };
        let text = |p: &Path| p.to_string_lossy().into_owned();
        assert_eq!(check(text(&picture)).unwrap_err(), "Wallpaper folders must be accessible to the login screen");
        assert_eq!(check("/etc/passwd".into()).unwrap_err(), "Choose a wallpaper image; login backgrounds do not support video");
        assert_eq!(check(text(&unreadable)).unwrap_err(), "Choose a system-readable wallpaper image");
        assert_eq!(check(text(&public.join("disguised.png"))).unwrap_err(),
                   "Choose a wallpaper image; login backgrounds do not support video");
        assert_eq!(check(text(&public.join("folder.png"))).unwrap_err(), "Choose a system-readable wallpaper image");
        assert_eq!(check("/nonexistent-tessel-login/x.png".into()).unwrap_err(), "[Errno 2] No such file or directory: '/nonexistent-tessel-login'");
        assert_eq!(check("/etc/passwd/x.png".into()).unwrap_err(), "[Errno 20] Not a directory: '/etc/passwd'");
        assert_eq!(check(text(&public.join("loop1.png"))).unwrap_err(),
                   format!("[Errno 40] Too many levels of symbolic links: '{}'", text(&public.join("loop1.png"))));
        assert_eq!(check("relative.png".into()).unwrap_err(), "Wallpaper must be an absolute, system-readable path");
        assert_eq!(check(String::new()).unwrap().picture, "");
    }

    #[test]
    fn python_path_rules() {
        for (name, expected) in [("a.", "."), ("a.PNG", ".PNG"), (".png", ""), ("..png", ""), ("a..png", ".png"), ("a.tar.gz", ".gz"),
                                 ("a", ""), (".a.png", ".png")] {
            assert_eq!(suffix(format!("/x/{name}").as_bytes()), expected, "{name}");
        }
        assert_eq!(parents(b"/usr/share/a.png"), [b"/usr/share".to_vec(), b"/usr".to_vec(), b"/".to_vec()]);
        assert_eq!(realpath_strict(b"/usr/./bin/../bin//").unwrap(), b"/usr/bin");
    }

    #[test]
    fn refuses_without_root_or_with_arguments() {
        let fixture = Fixture::new("refuse");
        let body = serde_json::to_vec(&request(Value::Object(Appearance::default().to_map()))).unwrap();
        for (euid, argc) in [(1000, 1), (0, 2), (1000, 2), (0, 0)] {
            assert_eq!(run(&fixture.paths(), euid, argc, &mut &body[..]).unwrap_err(),
                       "Administrator authorization is required");
        }
        let layout = br#"{"displays": {"PRIMARY": "DP-1"}}"#;
        for (euid, argc) in [(1000, 1), (0, 2)] {
            assert_eq!(run(&fixture.paths(), euid, argc, &mut &layout[..]).unwrap_err(),
                       "Administrator authorization is required");
        }
        let autologin = br#"{"autologin": null}"#;
        for (euid, argc) in [(1000, 1), (0, 2)] {
            assert_eq!(run(&fixture.paths(), euid, argc, &mut &autologin[..]).unwrap_err(), "Administrator authorization is required");
        }
        assert!(!fixture.config.parent().unwrap().exists());
    }

    fn umask() -> u32 {
        // SAFETY: read and restore the process umask.
        unsafe {
            let mask = libc::umask(0o022);
            libc::umask(mask);
            mask
        }
    }

    #[test]
    fn writes_atomically_with_python_bytes_and_mode() {
        let fixture = Fixture::new("write");
        let mut appearance = Appearance::default().to_map();
        appearance.insert("picture".into(), "".into());
        appearance.insert("idle_seconds".into(), 45.into());
        fixture.run(&serde_json::to_vec(&request(Value::Object(appearance))).unwrap()).unwrap();
        let written = std::fs::read_to_string(&fixture.config).unwrap();
        assert_eq!(written, PY_DEFAULT.replace("/usr/share/wallpapers/tessel/slate-3840x2160.png", "").replace("30", "45"));
        assert_eq!(std::fs::metadata(&fixture.config).unwrap().mode() & 0o777, 0o644);
        let directory = fixture.config.parent().unwrap();
        assert_eq!(std::fs::metadata(directory).unwrap().mode() & 0o777, 0o755 & !umask());
        assert_eq!(std::fs::read_dir(directory).unwrap().count(), 1, "no temporary left behind");
        // A second edit must name the new state as `expected`.
        let stale = serde_json::to_vec(&request(Value::Object(Appearance::default().to_map()))).unwrap();
        assert_eq!(fixture.run(&stale).unwrap_err(), "Login settings changed elsewhere. Reload the page and try again.");
    }

    #[test]
    fn size_limit_symlink_and_json_errors() {
        let fixture = Fixture::new("limits");
        assert_eq!(fixture.run(&vec![b' '; 32769]).unwrap_err(), "Appearance request is too large");
        // Exactly 32768 bytes is read, parsed and written.
        let mut appearance = Appearance::default().to_map();
        appearance.insert("picture".into(), "".into());
        let mut body = serde_json::to_vec(&request(Value::Object(appearance))).unwrap();
        body.resize(32768, b' ');
        fixture.run(&body).unwrap();
        assert!(fixture.run(b"{").is_err());
        assert!(fixture.run(b"\xff").is_err());
        std::fs::remove_file(&fixture.config).unwrap();
        let target = fixture.root.join("elsewhere.json");
        std::os::unix::fs::symlink(&target, &fixture.config).unwrap();
        assert_eq!(fixture.run(&body).unwrap_err(), "Refusing to replace a symbolic link");
        assert!(!target.exists());
        // A corrupt current file is reported and never overwritten.
        std::fs::remove_file(&fixture.config).unwrap();
        std::fs::write(&fixture.config, "{\"blur_strength\": 500}").unwrap();
        assert_eq!(fixture.run(&body).unwrap_err(), "Invalid blur_strength");
        assert_eq!(std::fs::read_to_string(&fixture.config).unwrap(), "{\"blur_strength\": 500}");
        // A directory squatting on the destination (Python: read_text's IsADirectoryError).
        std::fs::remove_file(&fixture.config).unwrap();
        std::fs::create_dir_all(&fixture.config).unwrap();
        assert_eq!(fixture.run(&body).unwrap_err(), format!("[Errno 21] Is a directory: '{}'", fixture.config.display()));
    }

    fn layout_request() -> Value {
        json!({"displays": {"PRIMARY": "DP-2", "ARRANGE": "ROW", "ALIGN": "TOP", "ORDER": ["Dell Inc. AW3225QF (DP-2)", "HDMI-A-1"],
                            "SCALE": {"DP-2": 1.25}, "TRANSFORM": {"HDMI-A-1": "90"}, "MODE": {"DP-2": {"WIDTH": 3840, "HEIGHT": 2160, "HZ": 240.0}},
                            "DISABLED": null}})
    }

    #[test]
    fn displays_layout_is_validated_written_atomically_and_reset() {
        let fixture = Fixture::new("displays");
        let request = layout_request();
        fixture.run(&serde_json::to_vec(&request).unwrap()).unwrap();
        let written = std::fs::read_to_string(&fixture.displays).unwrap();
        assert_eq!(written, login_displays::file_text(request["displays"].as_object().unwrap()));
        let parsed: Value = serde_json::from_str(&written).unwrap();
        assert_eq!(parsed, request["displays"]);
        assert_eq!(std::fs::metadata(&fixture.displays).unwrap().mode() & 0o777, 0o644);
        assert_eq!(login_displays::primary(&fixture.displays).as_deref(), Some("DP-2"));
        let directory = fixture.displays.parent().unwrap();
        assert_eq!(std::fs::read_dir(directory).unwrap().count(), 1, "no temporary left behind");
        assert!(!fixture.config.exists(), "the appearance file is not touched");
        // Replaced as a whole.
        fixture.run(br#"{"displays": {"ARRANGE": "COLUMN"}}"#).unwrap();
        assert_eq!(std::fs::read_to_string(&fixture.displays).unwrap(), "{\n  \"ARRANGE\": \"COLUMN\"\n}\n");
        // Reset removes it; a second reset is fine.
        fixture.run(br#"{"displays": null}"#).unwrap();
        assert!(!fixture.displays.exists());
        fixture.run(br#"{"displays": null}"#).unwrap();
        assert_eq!(std::fs::read_dir(directory).unwrap().count(), 0);
    }

    #[test]
    fn displays_requests_that_are_refused_write_nothing() {
        let fixture = Fixture::new("displays-refused");
        for (body, message) in [
            (json!({"displays": {"CALLBACK_CMD": "touch /tmp/owned"}}), "Unknown display setting: CALLBACK_CMD"),
            (json!({"displays": {"VRR_ALWAYS": ["DP-1"]}}), "Unknown display setting: VRR_ALWAYS"),
            (json!({"displays": {"PRIMARY": "DP-1; reboot"}}), "Invalid PRIMARY"),
            (json!({"displays": {"TRANSFORM": {"DP-1": "45"}}}), "Invalid TRANSFORM"),
            (json!({"displays": {"ORDER": ["a\nb"]}}), "Invalid ORDER"),
            (json!({"displays": []}), "Invalid display layout"),
            (json!({"displays": "DP-1"}), "Invalid display layout"),
            (json!({"displays": {}, "appearance": {}}), "Invalid display layout request"),
            (json!({"displays": null, "expected": {}}), "Invalid display layout request"),
        ] {
            assert_eq!(fixture.run(&serde_json::to_vec(&body).unwrap()).unwrap_err(), message, "{body}");
        }
        assert!(!fixture.root.join("etc").exists(), "nothing was created");
        // The same size limit as appearance requests.
        let mut big = serde_json::to_vec(&layout_request()).unwrap();
        big.resize(32769, b' ');
        assert_eq!(fixture.run(&big).unwrap_err(), "Appearance request is too large");
        // A symbolic link or a directory at the destination is never replaced or removed.
        std::fs::create_dir_all(fixture.displays.parent().unwrap()).unwrap();
        let target = fixture.root.join("elsewhere.json");
        std::fs::write(&target, "keep").unwrap();
        std::os::unix::fs::symlink(&target, &fixture.displays).unwrap();
        for body in [serde_json::to_vec(&layout_request()).unwrap(), br#"{"displays": null}"#.to_vec()] {
            assert_eq!(fixture.run(&body).unwrap_err(), "Refusing to replace a symbolic link");
        }
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "keep");
        std::fs::remove_file(&fixture.displays).unwrap();
        std::fs::create_dir_all(fixture.displays.join("busy")).unwrap();
        for body in [serde_json::to_vec(&layout_request()).unwrap(), br#"{"displays": null}"#.to_vec()] {
            assert_eq!(fixture.run(&body).unwrap_err(), format!("[Errno 21] Is a directory: '{}'", fixture.displays.display()));
        }
        assert!(fixture.displays.join("busy").is_dir());
    }

    #[test]
    fn appearance_requests_still_go_to_the_appearance_file() {
        let fixture = Fixture::new("displays-appearance");
        let mut appearance = Appearance::default().to_map();
        appearance.insert("picture".into(), "".into());
        fixture.run(&serde_json::to_vec(&request(Value::Object(appearance))).unwrap()).unwrap();
        assert!(fixture.config.is_file());
        assert!(!fixture.displays.exists());
        // An appearance-shaped request with a stray "displays" key is a displays request, and refused.
        let body = json!({"expected": {}, "appearance": {}, "displays": null});
        assert_eq!(fixture.run(&serde_json::to_vec(&body).unwrap()).unwrap_err(), "Invalid display layout request");
    }

    const GREETD: &str = include_str!("../../../../packaging/defaults/etc/greetd/tessel-config.toml");
    const PASSWD_TEXT: &str = "root:x:0:0:root:/root:/bin/bash\nbin:x:1:1:bin:/bin:/sbin/nologin\n\
anna:x:1000:1000:Anna:/home/anna:/bin/bash\nsvc:x:1001:1001::/var/svc:/usr/sbin/nologin\nlow:x:999:999::/:/bin/bash\n\
nf:x:1002:1002::/:/bin/false\nnobody:x:65534:65534::/:/bin/bash\n";

    impl Fixture {
        fn autologin(name: &str) -> Fixture {
            let fixture = Fixture::new(name);
            std::fs::create_dir_all(fixture.greetd.parent().unwrap()).unwrap();
            std::fs::write(&fixture.greetd, GREETD).unwrap();
            std::fs::set_permissions(&fixture.greetd, std::fs::Permissions::from_mode(0o644)).unwrap();
            std::fs::write(&fixture.passwd, PASSWD_TEXT).unwrap();
            fixture
        }

        fn autologin_run(&self, request: Value) -> Result<(), String> {
            self.run(&serde_json::to_vec(&request).unwrap())
        }
    }

    fn tessel_command() -> String {
        format!("/usr/bin/env XDG_SESSION_TYPE=wayland XDG_SESSION_DESKTOP=tessel XDG_CURRENT_DESKTOP=tessel DESKTOP_SESSION=tessel {} sh",
                login_model::START_SESSION)
    }

    #[test]
    fn autologin_on_and_off_keeps_the_rest_of_the_file() {
        let fixture = Fixture::autologin("autologin");
        fixture.autologin_run(json!({"autologin": {"user": "anna", "session": "tessel"}})).unwrap();
        let written = std::fs::read_to_string(&fixture.greetd).unwrap();
        assert_eq!(written, format!("{GREETD}\n[initial_session]\ncommand = \"{}\"\nuser = \"anna\"\n", tessel_command()));
        assert_eq!(login_autologin::read(&written).unwrap(), Some(AutoLogin { user: "anna".into(), command: tessel_command() }));
        assert_eq!(std::fs::metadata(&fixture.greetd).unwrap().mode() & 0o777, 0o644);
        let directory = fixture.greetd.parent().unwrap();
        assert_eq!(std::fs::read_dir(directory).unwrap().count(), 1, "no temporary left behind");
        assert!(!fixture.config.exists() && !fixture.displays.exists(), "the appearance and displays files are not touched");
        // Set again: nothing changes.
        fixture.autologin_run(json!({"autologin": {"user": "anna", "session": "tessel"}})).unwrap();
        assert_eq!(std::fs::read_to_string(&fixture.greetd).unwrap(), written);
        // Off gives back the packaged file byte for byte; a second off is fine.
        fixture.autologin_run(json!({"autologin": null})).unwrap();
        assert_eq!(std::fs::read_to_string(&fixture.greetd).unwrap(), GREETD);
        fixture.autologin_run(json!({"autologin": null})).unwrap();
        assert_eq!(std::fs::read_to_string(&fixture.greetd).unwrap(), GREETD);
        assert_eq!(std::fs::metadata(&fixture.greetd).unwrap().mode() & 0o777, 0o644);
        // An edited file keeps its comments and other settings.
        let edited = format!("# kept\n{GREETD}\n# also kept\n[initial_session]\nservice = \"tessel-login\"\ncommand = \"sway\"\nuser = \"anna\"\n");
        std::fs::write(&fixture.greetd, &edited).unwrap();
        fixture.autologin_run(json!({"autologin": {"user": "anna", "session": "tessel"}})).unwrap();
        assert_eq!(std::fs::read_to_string(&fixture.greetd).unwrap(),
                   format!("# kept\n{GREETD}\n# also kept\n[initial_session]\ncommand = \"{}\"\nuser = \"anna\"\nservice = \"tessel-login\"\n", tessel_command()));
        fixture.autologin_run(json!({"autologin": null})).unwrap();
        assert_eq!(std::fs::read_to_string(&fixture.greetd).unwrap(), format!("# kept\n{GREETD}\n# also kept\n"));
    }

    #[test]
    fn autologin_refuses_other_users_sessions_and_requests() {
        let fixture = Fixture::autologin("autologin-refused");
        for (body, message) in [
            (json!({"autologin": {"user": "root", "session": "tessel"}}), "Choose a local user account for automatic sign-in"),
            (json!({"autologin": {"user": "bin", "session": "tessel"}}), "Choose a local user account for automatic sign-in"),
            (json!({"autologin": {"user": "svc", "session": "tessel"}}), "Choose a local user account for automatic sign-in"),
            (json!({"autologin": {"user": "nf", "session": "tessel"}}), "Choose a local user account for automatic sign-in"),
            (json!({"autologin": {"user": "low", "session": "tessel"}}), "Choose a local user account for automatic sign-in"),
            (json!({"autologin": {"user": "nobody", "session": "tessel"}}), "Choose a local user account for automatic sign-in"),
            (json!({"autologin": {"user": "greetd", "session": "tessel"}}), "Choose a local user account for automatic sign-in"),
            (json!({"autologin": {"user": "", "session": "tessel"}}), "Choose a local user account for automatic sign-in"),
            (json!({"autologin": {"user": "anna\"\ncommand = \"sh", "session": "tessel"}}), "Choose a local user account for automatic sign-in"),
            (json!({"autologin": {"user": "anna\nuser = root", "session": "tessel"}}), "Choose a local user account for automatic sign-in"),
            (json!({"autologin": {"user": "$(id)", "session": "tessel"}}), "Choose a local user account for automatic sign-in"),
            (json!({"autologin": {"user": "anna", "session": "/bin/sh"}}), "Choose an installed Wayland session"),
            (json!({"autologin": {"user": "anna", "session": "../sessions/tessel"}}), "Choose an installed Wayland session"),
            (json!({"autologin": {"user": "anna", "session": "plasma"}}), "Choose an installed Wayland session"),
            (json!({"autologin": {"user": "anna", "session": "tessel; reboot"}}), "Choose an installed Wayland session"),
            (json!({"autologin": {"user": "anna"}}), "Invalid automatic sign-in request"),
            (json!({"autologin": {"user": "anna", "session": "tessel", "command": "sh"}}), "Invalid automatic sign-in request"),
            (json!({"autologin": {"user": 1000, "session": "tessel"}}), "Invalid automatic sign-in request"),
            (json!({"autologin": true}), "Invalid automatic sign-in request"),
            (json!({"autologin": "anna"}), "Invalid automatic sign-in request"),
            (json!({"autologin": null, "user": "anna"}), "Invalid automatic sign-in request"),
        ] {
            assert_eq!(fixture.autologin_run(body.clone()).unwrap_err(), message, "{body}");
            assert_eq!(std::fs::read_to_string(&fixture.greetd).unwrap(), GREETD, "{body}");
        }
        // No passwd: nobody can be chosen.
        std::fs::remove_file(&fixture.passwd).unwrap();
        assert!(fixture.autologin_run(json!({"autologin": {"user": "anna", "session": "tessel"}})).unwrap_err().starts_with("[Errno 2]"));
        std::fs::write(&fixture.passwd, PASSWD_TEXT).unwrap();
        // A symbolic link, a directory or a missing file is never replaced or made up.
        let target = fixture.root.join("elsewhere.toml");
        std::fs::write(&target, GREETD).unwrap();
        std::fs::remove_file(&fixture.greetd).unwrap();
        std::os::unix::fs::symlink(&target, &fixture.greetd).unwrap();
        for body in [json!({"autologin": {"user": "anna", "session": "tessel"}}), json!({"autologin": null})] {
            assert_eq!(fixture.autologin_run(body).unwrap_err(), "Refusing to replace a symbolic link");
        }
        assert_eq!(std::fs::read_to_string(&target).unwrap(), GREETD);
        std::fs::remove_file(&fixture.greetd).unwrap();
        assert_eq!(fixture.autologin_run(json!({"autologin": {"user": "anna", "session": "tessel"}})).unwrap_err(),
                   format!("[Errno 2] No such file or directory: '{}'", fixture.greetd.display()));
        assert!(!fixture.greetd.exists());
        std::fs::create_dir_all(fixture.greetd.join("busy")).unwrap();
        assert_eq!(fixture.autologin_run(json!({"autologin": null})).unwrap_err(),
                   format!("[Errno 21] Is a directory: '{}'", fixture.greetd.display()));
        // A file it cannot edit safely is left alone.
        std::fs::remove_dir_all(&fixture.greetd).unwrap();
        let twice = format!("{GREETD}[initial_session]\ncommand = \"a\"\nuser = \"anna\"\n[initial_session]\ncommand = \"a\"\nuser = \"anna\"\n");
        std::fs::write(&fixture.greetd, &twice).unwrap();
        assert!(fixture.autologin_run(json!({"autologin": null})).unwrap_err().contains("more than one [initial_session]"));
        assert_eq!(std::fs::read_to_string(&fixture.greetd).unwrap(), twice);
    }

    const SECRET: &str = "q83vEjRWeJC6zN7wESIzRFVmd4iZqrvM3e7/ABEiM0Q=";

    impl Fixture {
        /// A fake `systemd-creds`: "sealed" is "SEALED\n" + the plaintext; it records its arguments.
        fn fake_creds(&self) {
            std::fs::write(&self.creds, format!("#!/bin/sh\necho \"$*\" >> '{0}/creds-args'\n\
[ -e '{0}/creds-fail' ] && {{ echo 'No TPM2 device and no host key' >&2; exit 1; }}\nprintf 'SEALED\\n'\ncat\n",
                                                self.root.display())).unwrap();
            std::fs::set_permissions(&self.creds, std::fs::Permissions::from_mode(0o755)).unwrap();
            std::fs::write(&self.passwd, format!("{PASSWD_TEXT}zed:x:1003:1003:Zed:/home/zed:/bin/zsh\n")).unwrap();
        }

        fn sealed(&self, user: &str) -> PathBuf {
            self.unlock_dir.join(format!("keyring-unlock-{user}.cred"))
        }
    }

    #[test]
    fn autologin_seals_the_keyring_unlock_for_the_signed_in_user_only() {
        let mut fixture = Fixture::autologin("autologin-unlock");
        fixture.fake_creds();
        let on = |unlock: Option<&str>, user: &str| match unlock {
            Some(secret) => json!({"autologin": {"user": user, "session": "tessel", "keyring_unlock": secret}}),
            None => json!({"autologin": {"user": user, "session": "tessel"}}),
        };
        // Not the account being signed in automatically (or no pkexec caller): refused, nothing changes.
        for caller in [None, Some(1003), Some(0)] {
            fixture.caller = caller;
            assert_eq!(fixture.autologin_run(on(Some(SECRET), "anna")).unwrap_err(),
                       "Only the user who is signed in automatically can unlock their own keyring with it", "{caller:?}");
        }
        fixture.caller = Some(1000);
        for bad in [json!("x"), json!(""), json!(1), json!(null), json!(format!("{SECRET}\n")), json!(&SECRET[1..]), json!("AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAB=")] {
            assert_eq!(fixture.autologin_run(json!({"autologin": {"user": "anna", "session": "tessel", "keyring_unlock": bad}})).unwrap_err(),
                       "Invalid automatic sign-in request");
        }
        assert_eq!(std::fs::read_to_string(&fixture.greetd).unwrap(), GREETD);
        assert!(!fixture.unlock_dir.exists() && !fixture.root.join("creds-args").exists());
        // systemd-creds failing (no TPM2 and no host key): its message, and nothing changes.
        std::fs::write(fixture.root.join("creds-fail"), "").unwrap();
        assert_eq!(fixture.autologin_run(on(Some(SECRET), "anna")).unwrap_err(),
                   "Could not seal the keyring unlock with systemd-creds: No TPM2 device and no host key");
        assert_eq!(std::fs::read_to_string(&fixture.greetd).unwrap(), GREETD);
        assert!(!fixture.unlock_dir.exists());
        std::fs::remove_file(fixture.root.join("creds-fail")).unwrap();
        std::fs::remove_file(fixture.root.join("creds-args")).unwrap();
        // On with the unlock: greetd's section, and the sealed secret (root-only).
        fixture.autologin_run(on(Some(SECRET), "anna")).unwrap();
        assert_eq!(login_autologin::read(&std::fs::read_to_string(&fixture.greetd).unwrap()).unwrap().unwrap().user, "anna");
        assert_eq!(std::fs::read_to_string(fixture.root.join("creds-args")).unwrap(),
                   "encrypt --with-key=auto --name=tessel-keyring-unlock - -\n");
        let sealed = fixture.sealed("anna");
        assert_eq!(std::fs::read_to_string(&sealed).unwrap(), format!("SEALED\ntessel-keyring-unlock 1\nanna\n{SECRET}\n"));
        assert_eq!(std::fs::metadata(&sealed).unwrap().mode() & 0o777, 0o600);
        assert_eq!(std::fs::metadata(&fixture.unlock_dir).unwrap().mode() & 0o777, 0o700);
        assert_eq!(std::fs::read_dir(&fixture.unlock_dir).unwrap().count(), 1, "no temporary left behind");
        // Applying again without a new secret (another session, the same user) keeps it.
        fixture.autologin_run(on(None, "anna")).unwrap();
        assert!(sealed.exists());
        // A new secret replaces it.
        let second = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";
        fixture.autologin_run(on(Some(second), "anna")).unwrap();
        assert!(std::fs::read_to_string(&sealed).unwrap().ends_with(&format!("\n{second}\n")));
        // Another user signed in automatically: anna's unlock goes (zed sets up their own from their account).
        fixture.caller = Some(1003);
        fixture.autologin_run(on(None, "zed")).unwrap();
        assert!(!sealed.exists());
        fixture.autologin_run(on(Some(SECRET), "zed")).unwrap();
        assert!(fixture.sealed("zed").exists());
        // Off removes every sealed unlock; other files in the directory stay.
        std::fs::write(fixture.unlock_dir.join("other"), "x").unwrap();
        fixture.caller = Some(1000);
        fixture.autologin_run(json!({"autologin": null})).unwrap();
        assert_eq!(std::fs::read_to_string(&fixture.greetd).unwrap(), GREETD);
        assert_eq!(std::fs::read_dir(&fixture.unlock_dir).unwrap().flatten().map(|e| e.file_name()).collect::<Vec<_>>(), ["other"]);
        // Off with no directory at all is fine.
        std::fs::remove_dir_all(&fixture.unlock_dir).unwrap();
        fixture.autologin_run(json!({"autologin": null})).unwrap();
        // A symlinked directory is never written through.
        let elsewhere = fixture.root.join("elsewhere");
        std::fs::create_dir_all(&elsewhere).unwrap();
        std::os::unix::fs::symlink(&elsewhere, &fixture.unlock_dir).unwrap();
        assert_eq!(fixture.autologin_run(on(Some(SECRET), "anna")).unwrap_err(),
                   "Refusing to replace a symbolic link");
        assert_eq!(std::fs::read_dir(&elsewhere).unwrap().count(), 0);
    }

    #[test]
    fn autologin_session_commands_cannot_inject() {
        let fixture = Fixture::autologin("autologin-inject");
        // Desktop-file punctuation stays literal words for greetd's sh -c, and TOML quoting holds.
        std::fs::write(fixture.roots[0].join("odd.desktop"),
                       "[Desktop Entry]\nName=Odd\nExec=sh -c 'touch /nonexistent/owned; id' \"a\\\"b\" $(id) `id` x\\;y\nDesktopNames=K\"D;E\n").unwrap();
        fixture.autologin_run(json!({"autologin": {"user": "anna", "session": "odd"}})).unwrap();
        let written = std::fs::read_to_string(&fixture.greetd).unwrap();
        let value = login_autologin::read(&written).unwrap().unwrap();
        assert_eq!(value.user, "anna");
        let words = login_model::shlex_split(&value.command).unwrap();
        assert_eq!(words, ["/usr/bin/env", "XDG_SESSION_TYPE=wayland", "XDG_SESSION_DESKTOP=odd", "XDG_CURRENT_DESKTOP=K\"D:E",
                           "DESKTOP_SESSION=odd", login_model::START_SESSION, "sh", "-c", "touch /nonexistent/owned; id", "a\"b",
                           "$(id)", "`id`", "x;y"]);
        assert_eq!(written.lines().filter(|l| l.starts_with("user = ")).count(), 2, "only the greeter's and the initial session's");
        assert_eq!(written.lines().filter(|l| l.starts_with('[')).count(), 4);
        // The command really is literal for sh: run it with sh's own word splitting, stopping before anything executes.
        let probe = value.command.replacen("/usr/bin/env", "printf '%s\\n'", 1);
        let output = std::process::Command::new("/bin/sh").args(["-c", &probe]).output().unwrap();
        assert_eq!(String::from_utf8(output.stdout).unwrap().lines().collect::<Vec<_>>(), words[1..]);
        assert!(!Path::new("/nonexistent/owned").exists());
    }

    #[test]
    fn failed_replace_removes_the_temporary() {
        let fixture = Fixture::new("replace");
        std::fs::create_dir_all(fixture.config.join("busy")).unwrap();
        let error = write_config(&fixture.config, &Appearance::default()).unwrap_err();
        assert!(error.starts_with("[Errno 21] Is a directory: '") || error.starts_with("[Errno 39] Directory not empty: '"), "{error}");
        assert!(error.ends_with(&format!(" -> '{}'", fixture.config.display())), "{error}");
        assert_eq!(std::fs::read_dir(fixture.config.parent().unwrap()).unwrap().count(), 1);
    }
}
