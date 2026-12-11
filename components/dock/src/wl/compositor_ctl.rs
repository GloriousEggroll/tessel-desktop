//! Owner-only requests to tessel-wc's control socket
//! (`$XDG_RUNTIME_DIR/tessel-tiling-$WAYLAND_DISPLAY.sock`), the same
//! datagram protocol and safety checks as tessel-tiling's `client::request`:
//! the socket must be this user's and a socket, the reply comes back on a
//! socket bound inside a private directory of the runtime directory, 1.5 s
//! timeouts both ways, replies up to 64 KiB, `{"version":1,"ready":true,
//! "error":""…}` or the request failed.
//!
//! [`request`] blocks: call it only from a worker thread
//! (`ui::window_move::SocketMover` does).

use serde_json::{Map, Value};
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::os::unix::net::UnixDatagram;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// tessel-wc creates the socket under this prefix (see tessel-tiling).
pub const SOCKET_PREFIX: &str = "tessel-tiling-";
/// The read and write deadline of one exchange.
pub const TIMEOUT: Duration = Duration::from_millis(1500);
/// The largest reply read.
pub const REPLY_LIMIT: usize = 65536;

pub type Reply = Map<String, Value>;

/// Why a request got no usable answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CtlError {
    /// No session display, no socket, or one that is not this user's socket.
    Unavailable,
    /// Nothing came back in time, or what came back was not JSON.
    NoReply,
    /// A reply of another protocol version, or not ready.
    Unsupported,
    /// The compositor refused: its `error` text (English).
    Refused(String),
}

fn runtime_dir() -> PathBuf {
    match std::env::var_os("XDG_RUNTIME_DIR") {
        Some(dir) if !dir.is_empty() => PathBuf::from(dir),
        _ => PathBuf::from(format!("/run/user/{}", unsafe { libc::getuid() })),
    }
}

/// The socket for a display name, `None` for an unusable one.
pub fn socket_path(runtime: &Path, display: &str) -> Option<PathBuf> {
    if display.is_empty() || display.contains('/') {
        return None;
    }
    Some(runtime.join(format!("{SOCKET_PREFIX}{display}.sock")))
}

/// Accepts a reply: a JSON object of version 1 that is ready and carries no
/// `error` text.
pub fn parse_reply(bytes: &[u8]) -> Result<Reply, CtlError> {
    let value: Value = serde_json::from_slice(bytes).map_err(|_| CtlError::NoReply)?;
    let Value::Object(reply) = value else { return Err(CtlError::Unsupported) };
    let version_ok = match reply.get("version") {
        Some(Value::Number(n)) => n.as_f64() == Some(1.0),
        Some(Value::Bool(true)) => true,
        _ => false,
    };
    if !version_ok || reply.get("ready") != Some(&Value::Bool(true)) {
        return Err(CtlError::Unsupported);
    }
    match reply.get("error") {
        None | Some(Value::Null) | Some(Value::Bool(false)) => {}
        Some(Value::String(text)) if text.is_empty() => {}
        Some(Value::String(text)) => return Err(CtlError::Refused(text.clone())),
        Some(other) => return Err(CtlError::Refused(other.to_string())),
    }
    Ok(reply)
}

/// The reply's `move_supported` capability (absent = unsupported).
pub fn move_supported(reply: &Reply) -> bool { reply.get("move_supported") == Some(&Value::Bool(true)) }

/// The reply's `send_output_supported` capability: the compositor has
/// `send-window-output <id> <output>` (absent = unsupported).
pub fn send_output_supported(reply: &Reply) -> bool { reply.get("send_output_supported") == Some(&Value::Bool(true)) }

/// The compositor's active window in a `windows` reply: `(id, app_id)`.
/// `None` unless exactly one entry is active and has an integer id.
pub fn active_window(reply: &Reply) -> Option<(i64, String)> {
    let windows = reply.get("windows")?.as_array()?;
    let mut active = windows.iter().filter(|w| w.get("active") == Some(&Value::Bool(true)));
    let first = active.next()?;
    if active.next().is_some() {
        return None;
    }
    let id = first.get("id")?.as_i64()?;
    let app_id = first.get("app_id").and_then(Value::as_str).unwrap_or_default().to_owned();
    Some((id, app_id))
}

/// A rectangle in output-layout (global logical) coordinates: x, y, width, height.
pub type Area = (i32, i32, i32, i32);

/// The windows of a `windows` reply that are on screen now (shown on the
/// current workspace, not minimized), as their [`Area`]s.
pub fn shown_window_areas(reply: &Reply) -> Vec<Area> {
    let Some(windows) = reply.get("windows").and_then(Value::as_array) else { return Vec::new() };
    let int = |window: &Value, key: &str| window.get(key).and_then(Value::as_i64).and_then(|n| i32::try_from(n).ok());
    windows.iter()
        .filter(|w| w.get("visible") == Some(&Value::Bool(true)) && w.get("minimized") != Some(&Value::Bool(true)))
        .filter_map(|w| Some((int(w, "x")?, int(w, "y")?, int(w, "width")?, int(w, "height")?)))
        .filter(|(_, _, width, height)| *width > 0 && *height > 0)
        .collect()
}

/// Whether two areas share at least one pixel (touching edges do not count).
pub fn overlaps(a: Area, b: Area) -> bool {
    let (a_right, a_bottom) = (a.0 as i64 + a.2 as i64, a.1 as i64 + a.3 as i64);
    let (b_right, b_bottom) = (b.0 as i64 + b.2 as i64, b.1 as i64 + b.3 as i64);
    a.2 > 0 && a.3 > 0 && b.2 > 0 && b.3 > 0
        && (a.0 as i64) < b_right && (b.0 as i64) < a_right && (a.1 as i64) < b_bottom && (b.1 as i64) < a_bottom
}

/// A `modifiers` reply says Shift is held on the seat's keyboard. Compositors
/// without the request refuse it, which reads as not held.
pub fn shift_held(reply: &Reply) -> bool {
    reply.get("modifiers").and_then(|m| m.get("shift")) == Some(&Value::Bool(true))
}

struct PrivateDirectory(PathBuf);

impl PrivateDirectory {
    /// A fresh 0700 directory inside `parent` (mkdtemp).
    fn new(parent: &Path) -> std::io::Result<Self> {
        use std::os::unix::ffi::OsStrExt;
        let mut template = parent.join("tdm-XXXXXXXX").as_os_str().as_bytes().to_vec();
        template.push(0);
        let result = unsafe { libc::mkdtemp(template.as_mut_ptr().cast()) };
        if result.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        template.pop();
        Ok(Self(PathBuf::from(std::ffi::OsStr::from_bytes(&template))))
    }
}

impl Drop for PrivateDirectory {
    fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); }
}

/// One exchange with the socket at `target`, replying through a private
/// directory created in `runtime`. Blocks for up to twice [`TIMEOUT`].
pub fn request_at(runtime: &Path, target: &Path, command: &str) -> Result<Reply, CtlError> {
    if command.is_empty() || command.len() > 255 {
        return Err(CtlError::Unavailable);
    }
    let metadata = std::fs::metadata(target).map_err(|_| CtlError::Unavailable)?;
    if metadata.uid() != unsafe { libc::getuid() } || !metadata.file_type().is_socket() {
        return Err(CtlError::Unavailable);
    }
    let folder = PrivateDirectory::new(runtime).map_err(|_| CtlError::Unavailable)?;
    let channel = UnixDatagram::bind(folder.0.join("reply")).map_err(|_| CtlError::Unavailable)?;
    channel.set_read_timeout(Some(TIMEOUT)).map_err(|_| CtlError::Unavailable)?;
    channel.set_write_timeout(Some(TIMEOUT)).map_err(|_| CtlError::Unavailable)?;
    channel.connect(target).map_err(|_| CtlError::Unavailable)?;
    channel.send(command.as_bytes()).map_err(|_| CtlError::NoReply)?;
    let mut buffer = vec![0u8; REPLY_LIMIT];
    let length = channel.recv(&mut buffer).map_err(|_| CtlError::NoReply)?;
    drop(channel);
    drop(folder);
    parse_reply(&buffer[..length])
}

/// One exchange with this session's compositor. Blocking: worker threads only.
pub fn request(command: &str) -> Result<Reply, CtlError> {
    let runtime = runtime_dir();
    let display = std::env::var("WAYLAND_DISPLAY").unwrap_or_default();
    let target = socket_path(&runtime, &display).ok_or(CtlError::Unavailable)?;
    request_at(&runtime, &target, command)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(text: &str) -> Reply { parse_reply(text.as_bytes()).expect("reply") }

    #[test]
    fn the_socket_is_the_one_tessel_wc_creates() {
        assert_eq!(socket_path(Path::new("/run/user/7"), "wayland-1"), Some(PathBuf::from("/run/user/7/tessel-tiling-wayland-1.sock")));
        assert_eq!(socket_path(Path::new("/run/user/7"), ""), None);
        assert_eq!(socket_path(Path::new("/run/user/7"), "../x"), None);
    }

    #[test]
    fn replies_must_be_ready_version_one_objects_without_an_error() {
        assert!(parse_reply(br#"{"version":1,"ready":true,"error":""}"#).is_ok());
        assert!(parse_reply(br#"{"version":1,"ready":true}"#).is_ok());
        assert_eq!(parse_reply(b"not json"), Err(CtlError::NoReply));
        assert_eq!(parse_reply(b"[1]"), Err(CtlError::Unsupported));
        assert_eq!(parse_reply(br#"{"version":2,"ready":true,"error":""}"#), Err(CtlError::Unsupported));
        assert_eq!(parse_reply(br#"{"version":1,"ready":false,"error":""}"#), Err(CtlError::Unsupported));
        assert_eq!(parse_reply(br#"{"version":1,"ready":true,"error":"The session is locked."}"#),
                   Err(CtlError::Refused("The session is locked.".into())));
    }

    #[test]
    fn shown_windows_are_the_visible_unminimized_ones_with_a_size() {
        let r = reply(r#"{"version":1,"ready":true,"error":"","windows":[
            {"id":1,"visible":true,"minimized":false,"x":0,"y":600,"width":800,"height":200},
            {"id":2,"visible":false,"minimized":false,"x":0,"y":0,"width":1280,"height":720},
            {"id":3,"visible":true,"minimized":true,"x":0,"y":0,"width":1280,"height":720},
            {"id":4,"visible":true,"minimized":false,"x":10,"y":10,"width":0,"height":5},
            {"id":5,"visible":true,"x":"1","y":0,"width":5,"height":5},
            {"id":6,"visible":true,"x":1280,"y":-30,"width":640,"height":480}]}"#);
        assert_eq!(shown_window_areas(&r), vec![(0, 600, 800, 200), (1280, -30, 640, 480)]);
        assert!(shown_window_areas(&reply(r#"{"version":1,"ready":true,"error":"","windows":[]}"#)).is_empty());
        assert!(shown_window_areas(&reply(r#"{"version":1,"ready":true}"#)).is_empty());
    }

    #[test]
    fn areas_overlap_only_when_they_share_pixels() {
        let dock = (440, 660, 400, 60);
        assert!(overlaps((0, 0, 1280, 720), dock), "a maximized window");
        assert!(overlaps((800, 700, 100, 100), dock), "a corner");
        assert!(!overlaps((0, 0, 1280, 660), dock), "a window ending where the dock starts");
        assert!(!overlaps((840, 660, 100, 60), dock), "beside it");
        assert!(!overlaps((1280, 0, 1280, 720), dock), "on the other output");
        assert!(!overlaps((0, 0, 0, 720), dock) && !overlaps(dock, (500, 600, 10, 0)), "empty areas");
    }

    #[test]
    fn shift_is_held_only_when_the_reply_says_so() {
        assert!(shift_held(&reply(r#"{"version":1,"ready":true,"error":"","modifiers":{"shift":true,"ctrl":false}}"#)));
        assert!(!shift_held(&reply(r#"{"version":1,"ready":true,"error":"","modifiers":{"shift":false}}"#)));
        assert!(!shift_held(&reply(r#"{"version":1,"ready":true,"error":"","modifiers":null}"#)));
        assert!(!shift_held(&reply(r#"{"version":1,"ready":true,"error":""}"#)));
    }

    #[test]
    fn move_support_is_an_explicit_true_flag() {
        assert!(move_supported(&reply(r#"{"version":1,"ready":true,"error":"","move_supported":true}"#)));
        assert!(!move_supported(&reply(r#"{"version":1,"ready":true,"error":"","move_supported":false}"#)));
        assert!(!move_supported(&reply(r#"{"version":1,"ready":true,"error":"","move_supported":1}"#)));
        assert!(!move_supported(&reply(r#"{"version":1,"ready":true,"error":""}"#)));
        assert!(send_output_supported(&reply(r#"{"version":1,"ready":true,"error":"","send_output_supported":true}"#)));
        assert!(!send_output_supported(&reply(r#"{"version":1,"ready":true,"error":"","send_output_supported":"yes"}"#)));
        assert!(!send_output_supported(&reply(r#"{"version":1,"ready":true,"error":"","move_supported":true}"#)));
    }

    #[test]
    fn the_active_window_is_the_single_active_entry() {
        let windows = r#"{"version":1,"ready":true,"error":"","windows":[
            {"id":3,"active":false,"app_id":"files","title":"Downloads","minimized":false,"fullscreen":false,"output_name":"DP-1"},
            {"id":9,"active":true,"app_id":"browser","title":"Mail","minimized":false,"fullscreen":false,"output_name":"DP-2"}]}"#;
        assert_eq!(active_window(&reply(windows)), Some((9, "browser".into())));
        let none = r#"{"version":1,"ready":true,"error":"","windows":[{"id":3,"active":false,"app_id":"files"}]}"#;
        assert_eq!(active_window(&reply(none)), None);
        let two = r#"{"version":1,"ready":true,"error":"","windows":[{"id":3,"active":true,"app_id":"a"},{"id":4,"active":true,"app_id":"b"}]}"#;
        assert_eq!(active_window(&reply(two)), None);
        let bad_id = r#"{"version":1,"ready":true,"error":"","windows":[{"id":"3","active":true,"app_id":"a"}]}"#;
        assert_eq!(active_window(&reply(bad_id)), None);
        assert_eq!(active_window(&reply(r#"{"version":1,"ready":true,"error":""}"#)), None);
    }

    /// A private fake socket (never the session's): the exchange, the
    /// ownership/type checks and the timeout.
    #[test]
    fn request_at_talks_to_a_private_fake_socket() {
        let base = std::env::temp_dir().join(format!("tdm-unit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let target = base.join("ctl.sock");
        let server = UnixDatagram::bind(&target).unwrap();
        let worker = std::thread::spawn(move || {
            let mut buffer = [0u8; 512];
            let mut seen = Vec::new();
            for _ in 0..2 {
                let (length, peer) = server.recv_from(&mut buffer).unwrap();
                let command = String::from_utf8_lossy(&buffer[..length]).into_owned();
                let answer = if command == "move-window 7" {
                    r#"{"version":1,"ready":true,"error":"Another window operation is in progress.","move_supported":true}"#
                } else {
                    r#"{"version":1,"ready":true,"error":"","move_supported":true}"#
                };
                server.send_to(answer.as_bytes(), peer.as_pathname().unwrap()).unwrap();
                seen.push(command);
            }
            seen
        });
        assert!(move_supported(&request_at(&base, &target, "status").unwrap()));
        assert_eq!(request_at(&base, &target, "move-window 7"),
                   Err(CtlError::Refused("Another window operation is in progress.".into())));
        assert_eq!(worker.join().unwrap(), ["status", "move-window 7"]);
        // The private reply directories are gone again.
        let left: Vec<_> = std::fs::read_dir(&base).unwrap().filter_map(|e| e.ok()).map(|e| e.file_name()).collect();
        assert_eq!(left, [std::ffi::OsString::from("ctl.sock")]);
        // Not a socket, missing, silent.
        std::fs::write(base.join("plain"), b"").unwrap();
        assert_eq!(request_at(&base, &base.join("plain"), "status"), Err(CtlError::Unavailable));
        assert_eq!(request_at(&base, &base.join("missing"), "status"), Err(CtlError::Unavailable));
        let silent = base.join("silent.sock");
        let _quiet = UnixDatagram::bind(&silent).unwrap();
        let started = std::time::Instant::now();
        assert_eq!(request_at(&base, &silent, "status"), Err(CtlError::NoReply));
        assert!(started.elapsed() >= Duration::from_millis(1400), "{:?}", started.elapsed());
        let _ = std::fs::remove_dir_all(&base);
    }
}
