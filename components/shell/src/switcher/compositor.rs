//! Moving a window to another display from the Activities overview, through
//! tessel-wc's control socket (`$XDG_RUNTIME_DIR/tessel-tiling-$WAYLAND_DISPLAY.sock`,
//! the datagram protocol of the dock's `wl::compositor_ctl`): the socket must
//! be this user's and a socket, replies come back on a socket bound in a
//! private 0700 directory of the runtime directory, 1.5 s timeouts both ways,
//! replies up to 64 KiB, `{"version":1,"ready":true,"error":""…}`.
//!
//! The overview knows windows by their foreign-toplevel ids, the socket by its
//! own integer ids. [`socket_window`] bridges the two from a `windows` reply
//! (application id, title, display and state); [`send_command`] builds
//! `send-window-output <id> <connector>`. A compositor without
//! `"send_output_supported":true` gets no drags.
//!
//! Everything that talks to the socket goes through [`Sender`]
//! ([`SocketSender`] in the shell, a private fake socket in tests); the
//! exchange runs on a GIO worker thread so the GTK main loop never blocks.

use super::backend::WinInfo;
use serde_json::{Map, Value};
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::os::unix::net::UnixDatagram;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tessel_core::tr;

pub const SOCKET_PREFIX: &str = "tessel-tiling-";
pub const TIMEOUT: Duration = Duration::from_millis(1500);
pub const REPLY_LIMIT: usize = 65536;

pub type Reply = Map<String, Value>;
pub type Done = Box<dyn FnOnce(Result<Reply, CtlError>)>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CtlError {
    /// No session display, no socket, or one that is not this user's socket.
    Unavailable,
    /// Nothing came back in time, or what came back was not JSON.
    NoReply,
    /// Another protocol version, or not ready.
    Unsupported,
    /// The compositor refused: its `error` text (English).
    Refused(String),
}

/// Why a foreign-toplevel window has no single control-socket id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Bridge {
    /// No entry of the reply is that window.
    NotFound,
    /// Several entries look exactly like it (same application, title,
    /// display and state); the ids of those entries.
    Ambiguous(Vec<i64>),
}

/// The socket for a display name, `None` for an unusable one.
pub fn socket_path(runtime: &Path, display: &str) -> Option<PathBuf> {
    if display.is_empty() || display.contains('/') {
        return None;
    }
    Some(runtime.join(format!("{SOCKET_PREFIX}{display}.sock")))
}

/// Accepts a ready version-1 JSON object without `error` text.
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
        None | Some(Value::Null) | Some(Value::Bool(false)) => Ok(reply),
        Some(Value::String(text)) if text.is_empty() => Ok(reply),
        Some(Value::String(text)) => Err(CtlError::Refused(text.clone())),
        Some(other) => Err(CtlError::Refused(other.to_string())),
    }
}

/// The reply's `send_output_supported` capability (absent = unsupported).
pub fn send_output_supported(reply: &Reply) -> bool {
    reply.get("send_output_supported") == Some(&Value::Bool(true))
}

/// `send-window-output <id> <connector>`, `None` for a connector the request
/// cannot carry (empty, spaces, control characters, too long).
pub fn send_command(id: i64, connector: &str) -> Option<String> {
    let usable = !connector.is_empty() && connector.len() <= 128 && !connector.chars().any(|c| c.is_whitespace() || c.is_control());
    (usable && id >= 0).then(|| format!("send-window-output {id} {connector}"))
}

fn entries(reply: &Reply) -> Vec<&Map<String, Value>> {
    reply.get("windows").and_then(Value::as_array).map(|w| w.iter().filter_map(Value::as_object).collect()).unwrap_or_default()
}

fn text<'a>(entry: &'a Map<String, Value>, key: &str) -> &'a str {
    entry.get(key).and_then(Value::as_str).unwrap_or_default()
}

fn flag(entry: &Map<String, Value>, key: &str) -> bool {
    entry.get(key) == Some(&Value::Bool(true))
}

/// The control-socket id of `window` in a `windows` reply: the entries of the
/// same application id and title (a reply without titles, which tessel-wc
/// sends when the list is too long, matches any title), narrowed by the
/// window's display, minimized, fullscreen and active state wherever that
/// still leaves a candidate.
pub fn socket_window(reply: &Reply, window: &WinInfo) -> Result<i64, Bridge> {
    let mut candidates: Vec<&Map<String, Value>> = entries(reply).into_iter()
        .filter(|e| e.get("id").and_then(Value::as_i64).is_some())
        .filter(|e| text(e, "app_id") == window.app_id && (text(e, "title") == window.title || text(e, "title").is_empty()))
        .collect();
    // Exact titles beat a title-less reply's entries.
    if candidates.iter().any(|e| text(e, "title") == window.title && !window.title.is_empty()) {
        candidates.retain(|e| text(e, "title") == window.title);
    }
    let narrowers: [Box<dyn Fn(&Map<String, Value>) -> bool>; 4] = [
        Box::new(|e| window.outputs.is_empty() || window.outputs.iter().any(|o| o == text(e, "output_name"))),
        Box::new(|e| flag(e, "minimized") == window.minimized),
        Box::new(|e| flag(e, "fullscreen") == window.fullscreen),
        Box::new(|e| flag(e, "active") == window.activated),
    ];
    for narrower in narrowers {
        if candidates.len() > 1 {
            let narrowed: Vec<_> = candidates.iter().copied().filter(|e| narrower(e)).collect();
            if !narrowed.is_empty() {
                candidates = narrowed;
            }
        }
    }
    let ids: Vec<i64> = candidates.iter().filter_map(|e| e.get("id").and_then(Value::as_i64)).collect();
    match ids.as_slice() {
        [] => Err(Bridge::NotFound),
        [id] => Ok(*id),
        _ => Err(Bridge::Ambiguous(ids)),
    }
}

/// The compositor's single active entry `(id, app_id)` of a `windows` reply.
pub fn active_window(reply: &Reply) -> Option<(i64, String)> {
    let active: Vec<_> = entries(reply).into_iter().filter(|e| flag(e, "active")).collect();
    match active.as_slice() {
        [entry] => Some((entry.get("id")?.as_i64()?, text(entry, "app_id").to_owned())),
        _ => None,
    }
}

/// The display under a point (layout coordinates); `monitors` are
/// `(connector, x, y, width, height)`.
pub fn monitor_at(monitors: &[(String, i32, i32, i32, i32)], x: f64, y: f64) -> Option<String> {
    monitors.iter().find(|(_, mx, my, w, h)| {
        x >= *mx as f64 && y >= *my as f64 && x < (*mx + *w) as f64 && y < (*my + *h) as f64
    }).map(|(c, ..)| c.clone())
}

/// Whether dropping a window that shows on `outputs` onto `target` moves it:
/// not when it is already there and nowhere else.
pub fn moves_to(outputs: &[String], target: &str) -> bool {
    !(outputs.len() == 1 && outputs[0] == target)
}

/// The message for a failed move.
pub fn error_text(error: &CtlError) -> String {
    match error {
        CtlError::Refused(text) => match text.as_str() {
            "No such window." => tr!("This window is no longer available."),
            "No such output." => tr!("This display is no longer available."),
            "The session is locked." => tr!("The session is locked."),
            "Another window operation is in progress." => tr!("Another window operation is in progress."),
            _ => tr!("The window could not be moved to that display."),
        },
        CtlError::Unavailable => tr!("Moving windows is unavailable in this session."),
        CtlError::NoReply => tr!("The compositor did not respond."),
        CtlError::Unsupported => tr!("This compositor cannot move windows to another display."),
    }
}

struct PrivateDirectory(PathBuf);

impl PrivateDirectory {
    fn new(parent: &Path) -> std::io::Result<Self> {
        use std::os::unix::ffi::OsStrExt;
        let mut template = parent.join("tsm-XXXXXXXX").as_os_str().as_bytes().to_vec();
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
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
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
    parse_reply(&buffer[..length])
}

fn runtime_dir() -> PathBuf {
    match std::env::var_os("XDG_RUNTIME_DIR") {
        Some(dir) if !dir.is_empty() => PathBuf::from(dir),
        _ => PathBuf::from(format!("/run/user/{}", unsafe { libc::getuid() })),
    }
}

/// The compositor side of a move.
pub trait Sender {
    /// Sends `command` and calls `done` on the main loop with the reply.
    fn request(&self, command: String, done: Done);
}

/// The control socket, on a GIO worker thread: the session's
/// ([`SocketSender::session`]) or one at an explicit path (tests).
pub struct SocketSender {
    target: Option<PathBuf>,
}

impl SocketSender {
    pub fn session() -> Self {
        Self { target: None }
    }

    pub fn at(target: PathBuf) -> Self {
        Self { target: Some(target) }
    }
}

impl Sender for SocketSender {
    fn request(&self, command: String, done: Done) {
        let target = self.target.clone();
        glib::spawn_future_local(async move {
            let reply = gio::spawn_blocking(move || {
                match target {
                    // The reply directory lives next to an explicit (test) socket.
                    Some(target) => request_at(target.parent().unwrap_or(Path::new("/")), &target, &command),
                    None => {
                        let runtime = runtime_dir();
                        let display = std::env::var("WAYLAND_DISPLAY").unwrap_or_default();
                        let target = socket_path(&runtime, &display).ok_or(CtlError::Unavailable)?;
                        request_at(&runtime, &target, &command)
                    }
                }
            }).await;
            done(reply.unwrap_or(Err(CtlError::NoReply)));
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(text: &str) -> Reply {
        parse_reply(text.as_bytes()).expect("reply")
    }

    fn window(app_id: &str, title: &str, outputs: &[&str]) -> WinInfo {
        WinInfo { id: "1:1".into(), app_id: app_id.into(), title: title.into(), outputs: outputs.iter().map(|o| o.to_string()).collect(), ..Default::default() }
    }

    const WINDOWS: &str = r#"{"version":1,"ready":true,"error":"","send_output_supported":true,"windows":[
        {"id":3,"active":false,"app_id":"files","title":"Downloads","minimized":false,"fullscreen":false,"output_name":"DP-1"},
        {"id":9,"active":true,"app_id":"game","title":"Game","minimized":false,"fullscreen":true,"output_name":"DP-1"},
        {"id":11,"active":false,"app_id":"term","title":"~","minimized":false,"fullscreen":false,"output_name":"DP-1"},
        {"id":12,"active":false,"app_id":"term","title":"~","minimized":false,"fullscreen":false,"output_name":"HDMI-A-1"},
        {"id":13,"active":false,"app_id":"term","title":"~","minimized":true,"fullscreen":false,"output_name":"HDMI-A-1"},
        {"id":14,"active":false,"app_id":"term","title":"~","minimized":true,"fullscreen":false,"output_name":"HDMI-A-1"}]}"#;

    #[test]
    fn the_send_output_capability_is_an_explicit_true_flag() {
        assert!(send_output_supported(&reply(WINDOWS)));
        assert!(!send_output_supported(&reply(r#"{"version":1,"ready":true,"error":"","send_output_supported":1}"#)));
        assert!(!send_output_supported(&reply(r#"{"version":1,"ready":true,"error":"","send_window_supported":true}"#)));
        assert_eq!(parse_reply(br#"{"version":1,"ready":true,"error":"No such output."}"#), Err(CtlError::Refused("No such output.".into())));
        assert_eq!(parse_reply(br#"{"version":2,"ready":true,"error":""}"#), Err(CtlError::Unsupported));
        assert_eq!(parse_reply(b"nope"), Err(CtlError::NoReply));
    }

    #[test]
    fn the_command_names_the_socket_id_and_a_connector() {
        assert_eq!(send_command(9, "HDMI-A-1").as_deref(), Some("send-window-output 9 HDMI-A-1"));
        assert_eq!(send_command(9, ""), None);
        assert_eq!(send_command(9, "DP 1"), None);
        assert_eq!(send_command(9, "DP-1\n"), None);
        assert_eq!(send_command(-1, "DP-1"), None);
        assert_eq!(send_command(9, &"X".repeat(129)), None);
    }

    #[test]
    fn windows_are_matched_by_application_title_display_and_state() {
        let all = reply(WINDOWS);
        assert_eq!(socket_window(&all, &window("files", "Downloads", &["DP-1"])), Ok(3));
        // The display decides between equal titles.
        assert_eq!(socket_window(&all, &window("term", "~", &["DP-1"])), Ok(11));
        let mut fullscreen = window("game", "Game", &["DP-1"]);
        fullscreen.fullscreen = true;
        fullscreen.activated = true;
        assert_eq!(socket_window(&all, &fullscreen), Ok(9));
        // Then the minimized state; two identical minimized windows stay ambiguous.
        assert_eq!(socket_window(&all, &window("term", "~", &["HDMI-A-1"])), Ok(12));
        let mut minimized = window("term", "~", &[]);
        minimized.minimized = true;
        assert_eq!(socket_window(&all, &minimized), Err(Bridge::Ambiguous(vec![13, 14])));
        assert_eq!(socket_window(&all, &window("term", "other", &["DP-1"])), Err(Bridge::NotFound));
        assert_eq!(socket_window(&all, &window("nothing", "Downloads", &["DP-1"])), Err(Bridge::NotFound));
        // A reply without titles (too long a list) still matches by application.
        let untitled = reply(r#"{"version":1,"ready":true,"error":"","windows":[{"id":5,"app_id":"files","title":"","output_name":"DP-1"},{"id":"6","app_id":"files","title":""}]}"#);
        assert_eq!(socket_window(&untitled, &window("files", "Downloads", &["DP-1"])), Ok(5));
        assert_eq!(socket_window(&reply(r#"{"version":1,"ready":true,"error":""}"#), &window("files", "x", &[])), Err(Bridge::NotFound));
    }

    #[test]
    fn the_active_entry_must_be_single() {
        assert_eq!(active_window(&reply(WINDOWS)), Some((9, "game".into())));
        let two = reply(r#"{"version":1,"ready":true,"error":"","windows":[{"id":3,"active":true,"app_id":"a"},{"id":4,"active":true,"app_id":"b"}]}"#);
        assert_eq!(active_window(&two), None);
    }

    #[test]
    fn drop_targets_follow_the_pointer_and_skip_the_window_s_own_display() {
        let monitors = vec![("DP-1".to_string(), 0, 0, 1920, 1080), ("HDMI-A-1".to_string(), 1920, 0, 1280, 720)];
        assert_eq!(monitor_at(&monitors, 10., 10.).as_deref(), Some("DP-1"));
        assert_eq!(monitor_at(&monitors, 1920., 0.).as_deref(), Some("HDMI-A-1"));
        assert_eq!(monitor_at(&monitors, 2000., 900.), None);
        assert_eq!(monitor_at(&monitors, -1., 5.), None);
        assert!(!moves_to(&["DP-1".into()], "DP-1"));
        assert!(moves_to(&["DP-1".into()], "HDMI-A-1"));
        assert!(moves_to(&["DP-1".into(), "HDMI-A-1".into()], "DP-1"));
        assert!(moves_to(&[], "DP-1"));
    }

    #[test]
    fn refusals_are_explained() {
        assert_eq!(error_text(&CtlError::Refused("No such output.".into())), "This display is no longer available.");
        assert_eq!(error_text(&CtlError::Refused("No such window.".into())), "This window is no longer available.");
        assert_eq!(error_text(&CtlError::Refused("Something new.".into())), "The window could not be moved to that display.");
    }

    /// A private fake socket (never the session's).
    #[test]
    fn request_at_talks_to_a_private_fake_socket() {
        let base = std::env::temp_dir().join(format!("tsm-unit-{}", std::process::id()));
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
                let answer = if command.starts_with("send-window-output 7 ") {
                    r#"{"version":1,"ready":true,"error":"No such output.","send_output_supported":true}"#
                } else {
                    r#"{"version":1,"ready":true,"error":"","send_output_supported":true}"#
                };
                server.send_to(answer.as_bytes(), peer.as_pathname().unwrap()).unwrap();
                seen.push(command);
            }
            seen
        });
        assert!(send_output_supported(&request_at(&base, &target, "status").unwrap()));
        assert_eq!(request_at(&base, &target, "send-window-output 7 DP-9"), Err(CtlError::Refused("No such output.".into())));
        assert_eq!(worker.join().unwrap(), ["status", "send-window-output 7 DP-9"]);
        let left: Vec<_> = std::fs::read_dir(&base).unwrap().filter_map(|e| e.ok()).map(|e| e.file_name()).collect();
        assert_eq!(left, [std::ffi::OsString::from("ctl.sock")]);
        assert_eq!(request_at(&base, &base.join("missing"), "status"), Err(CtlError::Unavailable));
        let _ = std::fs::remove_dir_all(&base);
    }
}
