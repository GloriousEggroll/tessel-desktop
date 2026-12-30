//! Event sounds: XDG sound theme lookup and a detached `pw-play` player.
//!
//! Shared by Capture's screenshot sound (#116) and the notification service's
//! notification and device sounds (#99). No GTK here: callers pass the sound
//! theme name (`gtk-sound-theme-name`), see [`theme_or_fallback`].

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// The player program; `--media-role=Notification` puts it on the event volume.
pub const PLAYER: &str = "pw-play";
/// File extensions of theme sounds, in lookup order (XDG sound theme spec).
pub const EXTENSIONS: [&str; 3] = ["oga", "ogg", "wav"];
/// The theme every lookup ends with.
pub const FALLBACK_THEME: &str = "freedesktop";

/// Starts `program` with `args`, without waiting for it.
pub type Spawner = Rc<dyn Fn(&str, &[OsString]) -> std::io::Result<()>>;

/// `$XDG_DATA_HOME/sounds`, then each `$XDG_DATA_DIRS/sounds`.
pub fn sound_dirs() -> Vec<PathBuf> {
    let mut dirs = vec![crate::paths::data_home()];
    let system = std::env::var("XDG_DATA_DIRS").ok().filter(|v| !v.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    dirs.extend(system.split(':').filter(|d| !d.is_empty()).map(PathBuf::from));
    dirs.into_iter().map(|d| d.join("sounds")).collect()
}

/// A sound theme setting, else "freedesktop".
pub fn theme_or_fallback(setting: Option<String>) -> String {
    setting.filter(|n| !n.is_empty()).unwrap_or_else(|| FALLBACK_THEME.into())
}

/// `Inherits=` of the first `index.theme` of `theme` found in `dirs`.
fn inherits(theme: &str, dirs: &[PathBuf]) -> Vec<String> {
    for dir in dirs {
        let Ok(text) = std::fs::read_to_string(dir.join(theme).join("index.theme")) else { continue };
        let mut in_group = false;
        for line in text.lines().map(str::trim) {
            if line.starts_with('[') {
                in_group = line == "[Sound Theme]";
            } else if in_group {
                if let Some(value) = line.strip_prefix("Inherits").map(str::trim_start).and_then(|r| r.strip_prefix('=')) {
                    return value.split(',').map(|t| t.trim().to_string()).filter(|t| !t.is_empty()).collect();
                }
            }
        }
        return Vec::new();
    }
    Vec::new()
}

/// `theme`, its Inherits chain (breadth first, each theme once), then freedesktop.
pub fn theme_chain(theme: &str, dirs: &[PathBuf]) -> Vec<String> {
    let mut chain: Vec<String> = Vec::new();
    let mut queue = std::collections::VecDeque::from([theme.to_string()]);
    while let Some(next) = queue.pop_front() {
        // Names are folder names: never follow one out of the sounds folder.
        if next.is_empty() || next.contains('/') || next == "." || next == ".." || chain.contains(&next) {
            continue;
        }
        queue.extend(inherits(&next, dirs));
        chain.push(next);
        if chain.len() >= 32 {
            break;
        }
    }
    if !chain.iter().any(|t| t == FALLBACK_THEME) {
        chain.push(FALLBACK_THEME.into());
    }
    chain
}

/// Whether `name` can be a sound event name: a plain file name stem.
pub fn valid_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 128 && name != "." && name != ".."
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

/// The file of the first of `names` that `theme` (or its chain) has, stereo
/// only. Earlier names win over later ones in any theme of the chain.
pub fn find_named(theme: &str, names: &[&str], dirs: &[PathBuf]) -> Option<PathBuf> {
    let chain = theme_chain(theme, dirs);
    names.iter().filter(|name| valid_name(name)).find_map(|name| {
        chain.iter().find_map(|theme| dirs.iter().find_map(|dir| {
            EXTENSIONS.iter().map(|ext| dir.join(theme).join("stereo").join(format!("{name}.{ext}"))).find(|p| p.is_file())
        }))
    })
}

/// Every event sound name `theme` (with its chain) has, sorted, each once.
pub fn theme_sounds(theme: &str, dirs: &[PathBuf]) -> Vec<String> {
    let mut names = std::collections::BTreeSet::new();
    for theme in theme_chain(theme, dirs) {
        for dir in dirs {
            let Ok(entries) = std::fs::read_dir(dir.join(&theme).join("stereo")) else { continue };
            for entry in entries.flatten() {
                let path = entry.path();
                let (Some(stem), Some(ext)) = (path.file_stem().and_then(|s| s.to_str()), path.extension().and_then(|s| s.to_str())) else {
                    continue;
                };
                if EXTENSIONS.contains(&ext) && valid_name(stem) && path.is_file() {
                    names.insert(stem.to_string());
                }
            }
        }
    }
    names.into_iter().collect()
}

pub fn player_args(file: &Path) -> Vec<OsString> {
    vec!["--media-role=Notification".into(), file.as_os_str().to_owned()]
}

fn spawn(program: &str, args: &[OsString], playing: Option<Arc<AtomicBool>>) -> std::io::Result<()> {
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};
    let mut child = Command::new(program).args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null())
        .process_group(0).spawn()?;
    if let Some(flag) = &playing {
        flag.store(true, Ordering::SeqCst);
    }
    std::thread::spawn(move || {
        let _ = child.wait();
        if let Some(flag) = playing {
            flag.store(false, Ordering::SeqCst);
        }
    });
    Ok(())
}

/// Spawn with no shell, in its own process group so it outlives the caller; a
/// thread reaps it so it never stays a zombie.
pub fn spawn_detached(program: &str, args: &[OsString]) -> std::io::Result<()> {
    spawn(program, args, None)
}

/// [`spawn_detached`], with `playing` true from the start until the player exits.
pub fn spawn_tracked(program: &str, args: &[OsString], playing: Arc<AtomicBool>) -> std::io::Result<()> {
    spawn(program, args, Some(playing))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        // Under the build tree, not TMPDIR (unit tests must not need it).
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/test-scratch")
            .join(format!("core-sound-{}-{name}", std::process::id()));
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
    fn names_follow_order_then_chain_and_listing_merges_the_chain() {
        let base = scratch("names");
        let (home, system) = (base.join("home/sounds"), base.join("system/sounds"));
        let dirs = vec![home.clone(), system.clone()];
        let message = touch(&system.join("freedesktop/stereo/message.oga"));
        let instant = touch(&system.join("freedesktop/stereo/message-new-instant.oga"));
        touch(&system.join("freedesktop/stereo/readme.txt"));
        // The first name any theme of the chain has wins.
        assert_eq!(find_named("freedesktop", &["message-new-email", "message-new-instant", "message"], &dirs), Some(instant.clone()));
        assert_eq!(find_named("freedesktop", &["message-new-email", "message"], &dirs), Some(message));
        assert_eq!(find_named("freedesktop", &["nothing"], &dirs), None);
        // Names never leave the theme folder.
        assert_eq!(find_named("freedesktop", &["../stereo/message", ""], &dirs), None);
        std::fs::create_dir_all(home.join("mine")).unwrap();
        std::fs::write(home.join("mine/index.theme"), "[Sound Theme]\nInherits=freedesktop\n").unwrap();
        let mine = touch(&home.join("mine/stereo/bell.ogg"));
        assert_eq!(find_named("mine", &["bell", "message"], &dirs), Some(mine));
        assert_eq!(find_named("mine", &["message-new-instant"], &dirs), Some(instant));
        assert_eq!(theme_sounds("mine", &dirs), ["bell", "message", "message-new-instant"]);
        assert_eq!(theme_sounds("freedesktop", &dirs), ["message", "message-new-instant"]);
        assert_eq!(theme_or_fallback(None), "freedesktop");
        assert_eq!(theme_or_fallback(Some(String::new())), "freedesktop");
        assert_eq!(theme_or_fallback(Some("ocean".into())), "ocean");
        assert!(valid_name("device-added") && !valid_name("a/b") && !valid_name("..") && !valid_name("a b"));
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn tracked_spawn_clears_the_flag_when_the_player_exits() {
        let playing = Arc::new(AtomicBool::new(false));
        spawn_tracked("true", &[], playing.clone()).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while playing.load(Ordering::SeqCst) && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(!playing.load(Ordering::SeqCst));
        assert!(spawn_tracked("/nonexistent/pw-play", &[], playing.clone()).is_err());
        assert!(!playing.load(Ordering::SeqCst), "never set for a player that did not start");
    }
}
