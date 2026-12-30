//! Notification and device sounds (issue #99).
//!
//! Every notification type has a sound: by default the sound theme's event
//! sound for it (XDG sound naming spec), else another theme sound, the user's
//! own file, or none. Device connected/disconnected sounds play without a
//! notification (see `devices.rs`). The choice is pure ([`resolve`]); the
//! [`SoundPlayer`] plays at most one sound at a time through `pw-play`.
//!
//! Settings (in the notification service's `state.json` `settings`):
//! * `sounds_enabled`: master switch, default true.
//! * `sounds`: type key → choice; a missing key is the theme sound.
//! * `app_sounds`: application key (see `model::app_key`) → choice.
//!
//! A choice is `""` (the theme sound), `"none"`, a theme sound name such as
//! `"bell"`, or an absolute path to an audio file.

use serde_json::{Map, Value};
use std::cell::{Cell, RefCell};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Sounds closer than this to the last one are dropped: a burst of
/// notifications gives one sound.
pub const MIN_INTERVAL: Duration = Duration::from_millis(1000);
/// A player still running after this long no longer blocks the next sound.
pub const MAX_PLAYING: Duration = Duration::from_secs(10);
pub const MAX_APP_SOUNDS: usize = 500;
pub const MAX_CHOICE_CHARS: usize = 4096;

/// The notification types shown in Settings, plus the two device events.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Default,
    Critical,
    Messages,
    Email,
    Devices,
    Network,
    Transfers,
    DeviceAdded,
    DeviceRemoved,
}

impl Kind {
    pub const ALL: [Kind; 9] = [Kind::Default, Kind::Critical, Kind::Messages, Kind::Email, Kind::Devices, Kind::Network,
                                Kind::Transfers, Kind::DeviceAdded, Kind::DeviceRemoved];

    /// The `sounds` settings key.
    pub fn key(self) -> &'static str {
        match self {
            Kind::Default => "default",
            Kind::Critical => "critical",
            Kind::Messages => "im",
            Kind::Email => "email",
            Kind::Devices => "device",
            Kind::Network => "network",
            Kind::Transfers => "transfer",
            Kind::DeviceAdded => "device-added",
            Kind::DeviceRemoved => "device-removed",
        }
    }

    pub fn from_key(key: &str) -> Option<Kind> {
        Kind::ALL.into_iter().find(|kind| kind.key() == key)
    }

    /// The English label (translated by the UI).
    pub fn label(self) -> &'static str {
        match self {
            Kind::Default => "Other notifications",
            Kind::Critical => "Critical notifications",
            Kind::Messages => "Messages",
            Kind::Email => "Email",
            Kind::Devices => "Device notifications",
            Kind::Network => "Network",
            Kind::Transfers => "Transfers and downloads",
            Kind::DeviceAdded => "Device connected",
            Kind::DeviceRemoved => "Device disconnected",
        }
    }

    /// Theme sound names when nothing more specific applies.
    pub fn theme_names(self) -> &'static [&'static str] {
        match self {
            Kind::Default => &["message", "dialog-information"],
            Kind::Critical => &["dialog-warning"],
            Kind::Messages => &["message-new-instant", "message"],
            Kind::Email => &["message-new-email", "message-new-instant", "message"],
            Kind::Devices => &["dialog-information", "message"],
            Kind::Network => &["dialog-information", "message"],
            Kind::Transfers => &["complete", "message"],
            Kind::DeviceAdded => &["device-added"],
            Kind::DeviceRemoved => &["device-removed"],
        }
    }
}

/// The type of a notification and its theme sound names (freedesktop
/// categories; critical urgency wins).
pub fn classify(category: &str, urgency: i64) -> (Kind, &'static [&'static str]) {
    if urgency >= 2 {
        return (Kind::Critical, Kind::Critical.theme_names());
    }
    let category = category.trim();
    let (class, detail) = category.split_once('.').unwrap_or((category, ""));
    match (class, detail) {
        ("im", _) => (Kind::Messages, Kind::Messages.theme_names()),
        ("email", _) => (Kind::Email, Kind::Email.theme_names()),
        ("device", "added") => (Kind::Devices, &["device-added"]),
        ("device", "removed") => (Kind::Devices, &["device-removed"]),
        ("device", "error") => (Kind::Devices, &["dialog-warning"]),
        ("device", _) => (Kind::Devices, Kind::Devices.theme_names()),
        ("network", "connected") => (Kind::Network, &["network-connectivity-established"]),
        ("network", "disconnected") => (Kind::Network, &["network-connectivity-lost"]),
        ("network", "error") => (Kind::Network, &["network-connectivity-error", "dialog-warning"]),
        ("network", _) => (Kind::Network, Kind::Network.theme_names()),
        ("transfer", "complete") => (Kind::Transfers, &["complete"]),
        ("transfer", "error") => (Kind::Transfers, &["dialog-error"]),
        ("transfer", _) => (Kind::Transfers, Kind::Transfers.theme_names()),
        _ => (Kind::Default, Kind::Default.theme_names()),
    }
}

/// One `sounds` / `app_sounds` value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Choice {
    Theme,
    None,
    Named(String),
    File(PathBuf),
}

impl Choice {
    /// Unknown or invalid values are the theme sound.
    pub fn parse(value: Option<&Value>) -> Choice {
        let Some(text) = value.and_then(Value::as_str) else { return Choice::Theme };
        if text.is_empty() {
            Choice::Theme
        } else if text == "none" {
            Choice::None
        } else if text.starts_with('/') {
            Choice::File(PathBuf::from(text))
        } else if tessel_core::sound::valid_name(text) {
            Choice::Named(text.to_owned())
        } else {
            Choice::Theme
        }
    }

    pub fn to_value(&self) -> Value {
        Value::String(match self {
            Choice::Theme => String::new(),
            Choice::None => "none".into(),
            Choice::Named(name) => name.clone(),
            Choice::File(path) => path.to_string_lossy().into_owned(),
        })
    }

    pub fn valid_text(text: &str) -> bool {
        text.chars().count() <= MAX_CHOICE_CHARS && !text.contains('\0')
            && (text.is_empty() || text == "none" || text.starts_with('/') || tessel_core::sound::valid_name(text))
    }
}

/// Validate the `sounds` setting.
pub fn valid_sounds(value: &Value) -> bool {
    value.as_object().is_some_and(|map| {
        map.iter().all(|(key, value)| Kind::from_key(key).is_some() && value.as_str().is_some_and(Choice::valid_text))
    })
}

/// Validate the `app_sounds` setting.
pub fn valid_app_sounds(value: &Value) -> bool {
    value.as_object().is_some_and(|map| {
        map.len() <= MAX_APP_SOUNDS && map.iter().all(|(key, value)| {
            let count = key.chars().count();
            count > 0 && count <= 256 && !key.contains('\0') && value.as_str().is_some_and(Choice::valid_text)
        })
    })
}

/// The sound hints of one notification (freedesktop spec).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Hints {
    pub file: String,
    pub name: String,
    pub suppress: bool,
}

impl Hints {
    pub fn is_empty(&self) -> bool { self.file.is_empty() && self.name.is_empty() && !self.suppress }
}

/// What one notification (or device event) asks for.
#[derive(Clone, Debug, PartialEq)]
pub struct Cue {
    pub kind: Kind,
    pub names: Vec<&'static str>,
    pub hints: Hints,
    /// `model::app_key`; empty for device events.
    pub app_key: String,
}

impl Cue {
    pub fn notification(category: &str, urgency: i64, hints: Hints, app_key: &str) -> Cue {
        let (kind, names) = classify(category, urgency);
        Cue { kind, names: names.to_vec(), hints, app_key: app_key.to_owned() }
    }

    pub fn device(kind: Kind) -> Cue {
        Cue { kind, names: kind.theme_names().to_vec(), hints: Hints::default(), app_key: String::new() }
    }
}

/// Whether a notification gets a sound at all: new notifications do, a
/// replacement or a progress update only when it brings new sound hints.
pub fn wants_sound(replaced: Option<&Hints>, progress: bool, hints: &Hints) -> bool {
    let fresh_hints = !hints.file.is_empty() || !hints.name.is_empty();
    match replaced {
        Some(old) => fresh_hints && (old.file != hints.file || old.name != hints.name),
        None => !progress || fresh_hints,
    }
}

/// One thing to try playing, in order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Candidate {
    File(PathBuf),
    Name(String),
}

/// What blocks every sound.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Quiet {
    pub do_not_disturb: bool,
    pub muted_app: bool,
}

/// The candidates to play for `cue`, best first; `None` is silence.
///
/// Order: master switch, Do Not Disturb and muted apps, the `suppress-sound`
/// hint (the app plays its own), the user's per-app choice, the user's choice
/// for the type, then the app's `sound-file` and `sound-name` hints, then the
/// type's theme sounds. A user choice that cannot be played falls back to the
/// theme sounds; "none" is silence.
pub fn resolve(cue: &Cue, settings: &Map<String, Value>, quiet: Quiet) -> Option<Vec<Candidate>> {
    if !settings.get("sounds_enabled").map_or(true, tessel_core::pyjson::truthy) || quiet.do_not_disturb || quiet.muted_app {
        return None;
    }
    if cue.hints.suppress {
        return None;
    }
    let theme: Vec<Candidate> = cue.names.iter().map(|n| Candidate::Name((*n).to_owned())).collect();
    let user = |choice: Choice| -> Option<Option<Vec<Candidate>>> {
        match choice {
            Choice::Theme => None,
            Choice::None => Some(None),
            Choice::Named(name) => Some(Some([vec![Candidate::Name(name)], theme.clone()].concat())),
            Choice::File(path) => Some(Some([vec![Candidate::File(path)], theme.clone()].concat())),
        }
    };
    if !cue.app_key.is_empty() {
        let app = settings.get("app_sounds").and_then(|a| a.get(&cue.app_key));
        if let Some(result) = user(Choice::parse(app)) {
            return result;
        }
    }
    if let Some(result) = user(Choice::parse(settings.get("sounds").and_then(|s| s.get(cue.kind.key())))) {
        return result;
    }
    let mut candidates = Vec::new();
    // sound-file is a path or a file:// URI; only local absolute files.
    let file = cue.hints.file.strip_prefix("file://").unwrap_or(&cue.hints.file);
    if file.starts_with('/') {
        candidates.push(Candidate::File(PathBuf::from(file)));
    }
    if tessel_core::sound::valid_name(&cue.hints.name) {
        candidates.push(Candidate::Name(cue.hints.name.clone()));
    }
    candidates.extend(theme);
    Some(candidates)
}

/// A regular file of at most 64 MiB: no devices, fifos or folders.
pub fn playable_file(path: &Path) -> bool {
    path.is_absolute() && std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() <= 64 * 1024 * 1024)
}

/// The first candidate that exists in `theme` (searched in `dirs`).
pub fn first_file(candidates: &[Candidate], theme: &str, dirs: &[PathBuf]) -> Option<PathBuf> {
    candidates.iter().find_map(|candidate| match candidate {
        Candidate::File(path) => playable_file(path).then(|| path.clone()),
        Candidate::Name(name) => tessel_core::sound::find_named(theme, &[name.as_str()], dirs),
    })
}

/// Starts the player; it sets the flag to false once the player has exited.
pub type Launcher = Rc<dyn Fn(&str, &[OsString], Arc<AtomicBool>) -> std::io::Result<()>>;

pub fn default_launcher() -> Launcher {
    Rc::new(tessel_core::sound::spawn_tracked)
}

/// One sound at a time, at most one per `min_interval`.
pub struct SoundPlayer {
    launcher: Launcher,
    /// The newest player's flag only.
    playing: RefCell<Arc<AtomicBool>>,
    started: Cell<Option<Instant>>,
    reported: Cell<bool>,
    pub min_interval: Cell<Duration>,
}

impl SoundPlayer {
    pub fn new(launcher: Launcher) -> Self {
        Self { launcher, playing: RefCell::new(Arc::new(AtomicBool::new(false))), started: Cell::new(None), reported: Cell::new(false),
               min_interval: Cell::new(MIN_INTERVAL) }
    }

    /// Whether a sound started at `now` would play.
    pub fn ready_at(&self, now: Instant) -> bool {
        let Some(started) = self.started.get() else { return true };
        let age = now.saturating_duration_since(started);
        age >= self.min_interval.get() && (!self.playing.borrow().load(Ordering::SeqCst) || age >= MAX_PLAYING)
    }

    /// Play `file` unless another sound is playing or started too recently.
    pub fn play_at(&self, file: &Path, now: Instant) -> bool {
        if !self.ready_at(now) {
            return false;
        }
        self.started.set(Some(now));
        // A fresh flag per sound: a stale player exiting late never clears a newer one.
        let playing = Arc::new(AtomicBool::new(true));
        match (self.launcher)(tessel_core::sound::PLAYER, &tessel_core::sound::player_args(file), playing.clone()) {
            Ok(()) => {
                self.playing.replace(playing);
                true
            }
            Err(error) => {
                if !self.reported.replace(true) {
                    glib::g_debug!("tessel-notifications", "could not play a notification sound with {}: {error}",
                                   tessel_core::sound::PLAYER);
                }
                false
            }
        }
    }

    /// Resolve and play `cue` in the current sound theme.
    pub fn play(&self, cue: &Cue, settings: &Map<String, Value>, quiet: Quiet, theme: &str) -> bool {
        let now = Instant::now();
        if !self.ready_at(now) {
            return false;
        }
        let Some(candidates) = resolve(cue, settings, quiet) else { return false };
        match first_file(&candidates, theme, &tessel_core::sound::sound_dirs()) {
            Some(file) => self.play_at(&file, now),
            None => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn names(kind: (Kind, &[&str])) -> (Kind, Vec<String>) { (kind.0, kind.1.iter().map(|s| s.to_string()).collect()) }

    #[test]
    fn categories_map_to_shipped_theme_sounds() {
        let k = |c: &str, u| names(classify(c, u));
        assert_eq!(k("im.received", 1), (Kind::Messages, vec!["message-new-instant".into(), "message".into()]));
        assert_eq!(k("im", 0).0, Kind::Messages);
        assert_eq!(k("email.arrived", 1), (Kind::Email, vec!["message-new-email".into(), "message-new-instant".into(), "message".into()]));
        assert_eq!(k("device.added", 1), (Kind::Devices, vec!["device-added".into()]));
        assert_eq!(k("device.removed", 1), (Kind::Devices, vec!["device-removed".into()]));
        assert_eq!(k("device.error", 1), (Kind::Devices, vec!["dialog-warning".into()]));
        assert_eq!(k("network.connected", 1), (Kind::Network, vec!["network-connectivity-established".into()]));
        assert_eq!(k("network.disconnected", 1), (Kind::Network, vec!["network-connectivity-lost".into()]));
        assert_eq!(k("transfer.complete", 1), (Kind::Transfers, vec!["complete".into()]));
        assert_eq!(k("transfer.error", 1).1, ["dialog-error"]);
        assert_eq!(k("transfer", 1).0, Kind::Transfers);
        assert_eq!(k("", 1), (Kind::Default, vec!["message".into(), "dialog-information".into()]));
        assert_eq!(k("x-gnome.music", 1).0, Kind::Default);
        assert_eq!(k("imaginary", 1).0, Kind::Default, "the class is the part before the dot");
        // Critical urgency wins over the category.
        assert_eq!(k("im.received", 2), (Kind::Critical, vec!["dialog-warning".into()]));
        // Every first-choice name except the XDG-only email/error ones is in sound-theme-freedesktop.
        let shipped = ["message", "dialog-information", "dialog-warning", "dialog-error", "message-new-instant", "device-added",
                       "device-removed", "network-connectivity-established", "network-connectivity-lost", "complete"];
        for kind in Kind::ALL {
            assert!(kind.theme_names().iter().any(|n| shipped.contains(n)), "{kind:?} falls back to a shipped sound");
            assert_eq!(Kind::from_key(kind.key()), Some(kind));
        }
    }

    fn cue(category: &str, urgency: i64, hints: Hints, app: &str) -> Cue { Cue::notification(category, urgency, hints, app) }

    fn settings(patch: Value) -> Map<String, Value> {
        let mut map = crate::model::default_settings();
        map.extend(patch.as_object().unwrap().clone());
        map
    }

    fn file(path: &str) -> Candidate { Candidate::File(path.into()) }
    fn name(name: &str) -> Candidate { Candidate::Name(name.into()) }

    #[test]
    fn hint_and_setting_precedence() {
        let loud = Quiet::default();
        let plain = cue("im.received", 1, Hints::default(), "chat.desktop");
        let defaults = settings(json!({}));
        assert_eq!(resolve(&plain, &defaults, loud), Some(vec![name("message-new-instant"), name("message")]), "on by default");
        // Master switch, DND and a muted app silence everything.
        assert_eq!(resolve(&plain, &settings(json!({"sounds_enabled": false})), loud), None);
        assert_eq!(resolve(&plain, &defaults, Quiet { do_not_disturb: true, muted_app: false }), None);
        assert_eq!(resolve(&plain, &defaults, Quiet { do_not_disturb: false, muted_app: true }), None);
        // App hints: sound-file before sound-name before the theme sounds.
        let hinted = cue("im.received", 1, Hints { file: "file:///opt/chat/ping.wav".into(), name: "bell".into(), suppress: false }, "chat.desktop");
        assert_eq!(resolve(&hinted, &defaults, loud),
                   Some(vec![file("/opt/chat/ping.wav"), name("bell"), name("message-new-instant"), name("message")]));
        let relative = cue("", 1, Hints { file: "ping.wav".into(), name: "../x".into(), suppress: false }, "a");
        assert_eq!(resolve(&relative, &defaults, loud), Some(vec![name("message"), name("dialog-information")]), "bad hints ignored");
        // suppress-sound: the app plays its own, even over the user's choices.
        let suppressed = cue("im", 1, Hints { suppress: true, ..hinted.hints.clone() }, "chat.desktop");
        assert_eq!(resolve(&suppressed, &settings(json!({"sounds": {"im": "/home/u/wilhelm.ogg"}})), loud), None);
        // The user's type choice beats the app's hints.
        let wilhelm = settings(json!({"sounds": {"im": "/home/u/wilhelm.ogg"}}));
        assert_eq!(resolve(&hinted, &wilhelm, loud), Some(vec![file("/home/u/wilhelm.ogg"), name("message-new-instant"), name("message")]));
        assert_eq!(resolve(&hinted, &settings(json!({"sounds": {"im": "none"}})), loud), None);
        assert_eq!(resolve(&plain, &settings(json!({"sounds": {"im": "bell"}})), loud),
                   Some(vec![name("bell"), name("message-new-instant"), name("message")]));
        // Another type's choice does not apply.
        assert_eq!(resolve(&plain, &settings(json!({"sounds": {"email": "none"}})), loud).unwrap()[0], name("message-new-instant"));
        // The per-app choice beats the type choice; "" there means "as the type".
        let app = settings(json!({"sounds": {"im": "none"}, "app_sounds": {"chat.desktop": "complete"}}));
        assert_eq!(resolve(&plain, &app, loud).unwrap()[0], name("complete"));
        let app = settings(json!({"sounds": {"im": "bell"}, "app_sounds": {"chat.desktop": ""}}));
        assert_eq!(resolve(&plain, &app, loud).unwrap()[0], name("bell"));
        let app = settings(json!({"app_sounds": {"chat.desktop": "none"}}));
        assert_eq!(resolve(&plain, &app, loud), None);
        assert!(resolve(&cue("im", 1, Hints::default(), "other"), &app, loud).is_some());
        // Critical notifications use the critical type.
        assert_eq!(resolve(&cue("im", 2, Hints::default(), "a"), &settings(json!({"sounds": {"critical": "none"}})), loud), None);
        // Device events: no app, their own types.
        let added = Cue::device(Kind::DeviceAdded);
        assert_eq!(resolve(&added, &defaults, loud), Some(vec![name("device-added")]));
        assert_eq!(resolve(&added, &settings(json!({"sounds": {"device-added": "/w.ogg"}})), loud),
                   Some(vec![file("/w.ogg"), name("device-added")]));
        assert_eq!(resolve(&added, &defaults, Quiet { do_not_disturb: true, muted_app: false }), None);
    }

    #[test]
    fn replacements_and_progress_stay_silent_without_new_hints() {
        let none = Hints::default();
        let bell = Hints { name: "bell".into(), ..Hints::default() };
        assert!(wants_sound(None, false, &none), "a new notification");
        assert!(!wants_sound(None, true, &none), "a new progress notification");
        assert!(wants_sound(None, true, &bell), "progress with its own sound");
        assert!(!wants_sound(Some(&none), false, &none), "an updated notification");
        assert!(!wants_sound(Some(&bell), true, &bell), "the same hints again");
        assert!(wants_sound(Some(&none), true, &bell), "new hints");
        assert!(!wants_sound(Some(&bell), false, &Hints { suppress: true, ..Hints::default() }));
    }

    #[test]
    fn choices_parse_and_validate() {
        assert_eq!(Choice::parse(None), Choice::Theme);
        assert_eq!(Choice::parse(Some(&json!(""))), Choice::Theme);
        assert_eq!(Choice::parse(Some(&json!(3))), Choice::Theme);
        assert_eq!(Choice::parse(Some(&json!("none"))), Choice::None);
        assert_eq!(Choice::parse(Some(&json!("bell"))), Choice::Named("bell".into()));
        assert_eq!(Choice::parse(Some(&json!("/a/b.ogg"))), Choice::File("/a/b.ogg".into()));
        assert_eq!(Choice::parse(Some(&json!("a/b"))), Choice::Theme);
        for choice in [Choice::Theme, Choice::None, Choice::Named("bell".into()), Choice::File("/x y.wav".into())] {
            assert_eq!(Choice::parse(Some(&choice.to_value())), choice);
        }
        assert!(valid_sounds(&json!({"im": "none", "device-added": "/x.ogg", "default": ""})));
        assert!(!valid_sounds(&json!({"chat": "none"})));
        assert!(!valid_sounds(&json!({"im": "a/b"})));
        assert!(!valid_sounds(&json!({"im": 1})));
        assert!(!valid_sounds(&json!([])));
        assert!(valid_app_sounds(&json!({"org.app.desktop": "bell"})));
        assert!(!valid_app_sounds(&json!({"": "bell"})));
        assert!(!valid_app_sounds(&json!({"a": "\u{0}"})));
    }

    type Calls = Rc<RefCell<Vec<(String, Vec<OsString>, Arc<AtomicBool>)>>>;

    fn recorder() -> (SoundPlayer, Calls) {
        let calls: Calls = Rc::default();
        let sink = calls.clone();
        (SoundPlayer::new(Rc::new(move |program, args, flag| {
            sink.borrow_mut().push((program.to_string(), args.to_vec(), flag));
            Ok(())
        })), calls)
    }

    #[test]
    fn one_sound_at_a_time_and_bursts_collapse() {
        let (player, calls) = recorder();
        let file = Path::new("/usr/share/sounds/freedesktop/stereo/message.oga");
        let start = Instant::now();
        assert!(player.play_at(file, start));
        assert_eq!(calls.borrow()[0].0, "pw-play");
        assert_eq!(calls.borrow()[0].1, [OsString::from("--media-role=Notification"), file.into()]);
        // A burst of twenty notifications in half a second: one sound.
        for ms in (1..500).step_by(25) {
            assert!(!player.play_at(file, start + Duration::from_millis(ms)));
        }
        // Past the interval but the first sound still plays: none.
        assert!(!player.play_at(file, start + Duration::from_millis(1500)));
        calls.borrow()[0].2.store(false, Ordering::SeqCst);
        assert!(player.play_at(file, start + Duration::from_millis(1500)));
        // A player that hangs blocks for MAX_PLAYING at most.
        let later = start + Duration::from_millis(1500);
        assert!(!player.play_at(file, later + MAX_PLAYING - Duration::from_millis(1)));
        assert!(player.play_at(file, later + MAX_PLAYING));
        assert_eq!(calls.borrow().len(), 3);
        // The old player exiting late does not unblock the newest one.
        calls.borrow()[1].2.store(false, Ordering::SeqCst);
        assert!(!player.play_at(file, later + MAX_PLAYING + Duration::from_secs(2)));
    }

    #[test]
    fn missing_player_or_sound_is_quiet() {
        let tries = Rc::new(Cell::new(0));
        let count = tries.clone();
        let player = SoundPlayer::new(Rc::new(move |_, _, _| {
            count.set(count.get() + 1);
            Err(std::io::Error::from(std::io::ErrorKind::NotFound))
        }));
        let now = Instant::now();
        assert!(!player.play_at(Path::new("/x.oga"), now));
        assert!(player.ready_at(now + MIN_INTERVAL), "a failed start does not count as playing");
        assert_eq!(tries.get(), 1);
        assert_eq!(first_file(&[file("/nonexistent/x.ogg"), file("/dev/null")], "freedesktop", &[]), None, "no devices");
    }

    #[test]
    fn first_file_falls_back_to_the_theme() {
        let base = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/test-scratch")
            .join(format!("notify-sound-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let stereo = base.join("sounds/freedesktop/stereo");
        std::fs::create_dir_all(&stereo).unwrap();
        std::fs::write(stereo.join("message.oga"), b"OggS").unwrap();
        let custom = base.join("wilhelm.ogg");
        let dirs = vec![base.join("sounds")];
        let candidates = vec![file(custom.to_str().unwrap()), name("bell"), name("message")];
        assert_eq!(first_file(&candidates, "freedesktop", &dirs), Some(stereo.join("message.oga")), "deleted custom file");
        std::fs::write(&custom, b"OggS").unwrap();
        assert_eq!(first_file(&candidates, "freedesktop", &dirs), Some(custom));
        let _ = std::fs::remove_dir_all(base);
    }
}
