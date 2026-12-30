//! The camera sound played when a screenshot is saved (issue #116).
//!
//! Tessel's notification service holds notifications back while a full-screen
//! app has the focus, so a player gets no sign that Print worked. The sound
//! theme's `screen-capture` event sound is played instead, through `pw-play`
//! as a detached child: it finishes even when Capture exits right after saving.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub use tessel_core::sound::{player_args, sound_dirs, spawn_detached, theme_chain, Spawner, FALLBACK_THEME, PLAYER};

/// XDG sound naming spec event, then the older name some themes still ship.
pub const NAMES: [&str; 2] = ["screen-capture", "camera-shutter"];
/// A press closer than this to the last sound gets none: no stacked sounds.
pub const MIN_INTERVAL: Duration = Duration::from_millis(150);

/// The GTK sound theme setting, else "freedesktop".
pub fn theme_name() -> String {
    tessel_core::sound::theme_or_fallback(gtk::Settings::default().and_then(|s| s.gtk_sound_theme_name()).map(|n| n.to_string()))
}

/// The screen-capture sound file of `theme` (XDG sound theme spec, stereo only).
pub fn find_sound(theme: &str, dirs: &[PathBuf]) -> Option<PathBuf> {
    tessel_core::sound::find_named(theme, &NAMES, dirs)
}

/// Plays the sound for each saved screenshot, at most one per MIN_INTERVAL.
pub struct Shutter {
    spawner: Spawner,
    last: Cell<Option<Instant>>,
    reported: Cell<bool>,
    pub min_interval: Cell<Duration>,
}

impl Shutter {
    pub fn new(spawner: Spawner) -> Self {
        Self { spawner, last: Cell::default(), reported: Cell::new(false), min_interval: Cell::new(MIN_INTERVAL) }
    }

    /// Play `file` unless the last sound started less than `min_interval` before `now`.
    /// Returns whether the player was started.
    pub fn play_at(&self, file: &Path, now: Instant) -> bool {
        if self.last.get().is_some_and(|last| now.saturating_duration_since(last) < self.min_interval.get()) {
            return false;
        }
        self.last.set(Some(now));
        match (self.spawner)(PLAYER, &player_args(file)) {
            Ok(()) => true,
            Err(error) => {
                if !self.reported.replace(true) {
                    glib::g_debug!("tessel-capture", "could not play the screenshot sound with {PLAYER}: {error}");
                }
                false
            }
        }
    }

    /// The current theme's screen-capture sound, if there is one.
    pub fn screenshot_saved(&self) -> bool {
        match find_sound(&theme_name(), &sound_dirs()) {
            Some(file) => self.play_at(&file, Instant::now()),
            None => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::ffi::OsString;
    use std::rc::Rc;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("capture-sound-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn touch(path: &Path) -> PathBuf {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, b"OggS").unwrap();
        path.to_path_buf()
    }

    #[test]
    fn lookup_follows_theme_inherits_freedesktop_and_fallback_name() {
        let base = scratch("lookup");
        let (home, system) = (base.join("home/sounds"), base.join("system/sounds"));
        let dirs = vec![home.clone(), system.clone()];
        assert_eq!(find_sound("freedesktop", &dirs), None, "nothing installed: no sound");
        // Only the older name: still found.
        let shutter = touch(&system.join("freedesktop/stereo/camera-shutter.oga"));
        assert_eq!(find_sound("freedesktop", &dirs), Some(shutter.clone()));
        // The spec name wins over the fallback name in any theme.
        let free = touch(&system.join("freedesktop/stereo/screen-capture.oga"));
        assert_eq!(find_sound("freedesktop", &dirs), Some(free.clone()));
        // An unknown theme falls back to freedesktop.
        assert_eq!(find_sound("missing", &dirs), Some(free.clone()));
        // Inherits chain: mine -> parent (system dir), checked before freedesktop.
        touch(&home.join("mine/index.theme"));
        std::fs::write(home.join("mine/index.theme"), "[Sound Theme]\nName=Mine\nInherits=parent, mine\n").unwrap();
        let parent = touch(&system.join("parent/stereo/screen-capture.wav"));
        assert_eq!(theme_chain("mine", &dirs), ["mine", "parent", "freedesktop"]);
        assert_eq!(find_sound("mine", &dirs), Some(parent));
        // The theme's own file, and $XDG_DATA_HOME before $XDG_DATA_DIRS.
        let own = touch(&system.join("mine/stereo/screen-capture.ogg"));
        assert_eq!(find_sound("mine", &dirs), Some(own));
        let user = touch(&home.join("mine/stereo/screen-capture.oga"));
        assert_eq!(find_sound("mine", &dirs), Some(user));
        // Names never leave the sounds folder.
        assert_eq!(theme_chain("../x", &dirs), ["freedesktop"]);
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn player_command_line_and_rate_limit() {
        let calls: Rc<RefCell<Vec<(String, Vec<OsString>)>>> = Rc::default();
        let sink = calls.clone();
        let shutter = Shutter::new(Rc::new(move |program, args| {
            sink.borrow_mut().push((program.to_string(), args.to_vec()));
            Ok(())
        }));
        let file = Path::new("/usr/share/sounds/freedesktop/stereo/screen-capture.oga");
        let start = Instant::now();
        assert!(shutter.play_at(file, start));
        assert_eq!(*calls.borrow(), [("pw-play".to_string(), vec![OsString::from("--media-role=Notification"), file.into()])]);
        // Ten presses within a few ms: no stacked sounds.
        for ms in 1..10 {
            assert!(!shutter.play_at(file, start + Duration::from_millis(ms)));
        }
        assert!(!shutter.play_at(file, start + Duration::from_millis(149)));
        assert!(shutter.play_at(file, start + Duration::from_millis(150)));
        assert!(shutter.play_at(file, start + Duration::from_millis(400)));
        assert_eq!(calls.borrow().len(), 3);
        shutter.min_interval.set(Duration::ZERO);
        assert!(shutter.play_at(file, start + Duration::from_millis(400)));
    }

    #[test]
    fn detached_spawn_reports_a_missing_program() {
        assert!(spawn_detached("true", &[]).is_ok());
        assert_eq!(spawn_detached("/nonexistent/pw-play", &[]).unwrap_err().kind(), std::io::ErrorKind::NotFound);
    }

    #[test]
    fn missing_player_is_not_an_error() {
        let tries = Rc::new(Cell::new(0));
        let count = tries.clone();
        let shutter = Shutter::new(Rc::new(move |_, _| {
            count.set(count.get() + 1);
            Err(std::io::Error::from(std::io::ErrorKind::NotFound))
        }));
        let now = Instant::now();
        assert!(!shutter.play_at(Path::new("/x.oga"), now));
        assert!(!shutter.play_at(Path::new("/x.oga"), now + Duration::from_secs(1)));
        assert_eq!(tries.get(), 2, "it keeps trying; only the log is once");
        assert!(shutter.reported.get());
    }
}
