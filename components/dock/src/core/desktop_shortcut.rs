//! "Add Desktop Shortcut": a copy of an application's .desktop file in the
//! user's desktop folder, where Tessel's desktop shows it as a launcher.
//!
//! API: [`desktop_dir`] (the folder the desktop shows), [`source_file`] (the
//! entry's real .desktop file, or `None` for a window without one),
//! [`existing_copy`] (an identical copy already there), [`add_shortcut`]
//! (copy the contents, never a link, keeping the file name or the first free
//! `name-N.desktop`; mode 0755) and [`mark_trusted`] (GIO's
//! `metadata::trusted`, where GVFS keeps metadata).
//!
//! Tessel's desktop launches any `.desktop` file in the folder without asking
//! (components/shell/src/desktop/view.rs `open_path`), so nothing else is
//! needed there; the executable bit and the trust mark are what other file
//! managers (Nautilus, Nemo, Caja, desktop-icons) look for before they launch
//! a launcher without a prompt.

use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// The mode of a copied launcher: the owner may run it, as other desktops expect.
pub const SHORTCUT_MODE: u32 = 0o755;

/// The folder Tessel's desktop shows: `XDG_DESKTOP_DIR` from
/// `$XDG_CONFIG_HOME/user-dirs.dirs`, else `~/Desktop`. Read every time
/// (GLib's `g_get_user_special_dir` keeps the first answer for the life of
/// the process), with the same rules as the shell's `desktop::config::desktop_dir`.
pub fn desktop_dir() -> PathBuf {
    let home = tessel_core::paths::home();
    fs::read_to_string(tessel_core::paths::config_home().join("user-dirs.dirs")).ok()
        .and_then(|text| xdg_desktop_dir(&text, &home))
        .unwrap_or_else(|| home.join("Desktop"))
}

/// `XDG_DESKTOP_DIR` from the text of `user-dirs.dirs`: the last assignment
/// wins; a relative path, and the home folder itself (how xdg-user-dirs
/// writes "no desktop folder"), give `None`.
pub fn xdg_desktop_dir(text: &str, home: &Path) -> Option<PathBuf> {
    let value = text.lines().rev().find_map(|line| {
        let value = line.trim().strip_prefix("XDG_DESKTOP_DIR")?.trim_start().strip_prefix('=')?.trim();
        value.strip_prefix('"')?.strip_suffix('"')
    })?;
    let mut unescaped = String::new();
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        unescaped.push(if c == '\\' { chars.next()? } else { c });
    }
    let path = match unescaped.strip_prefix("$HOME") {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => home.join(rest.trim_start_matches('/')),
        _ => PathBuf::from(&unescaped),
    };
    let path: PathBuf = path.components().collect();
    (path.is_absolute() && path != home).then_some(path)
}

/// The application's .desktop file (`GDesktopAppInfo`'s filename, as the
/// catalog keeps it): a file whose name ends in `.desktop`. A link (Flatpak
/// and Snap exports) counts when its target is a file. `None` for an entry
/// without one (a window no desktop file matched).
pub fn source_file(filename: &str) -> Option<PathBuf> {
    let path = Path::new(filename);
    (path.is_absolute() && filename.ends_with(".desktop") && path.is_file()).then(|| path.to_path_buf())
}

/// The names a copy of `file_name` may take in turn: the name itself, then
/// `stem-2.desktop`, `stem-3.desktop`, …
fn candidate(file_name: &str, index: usize) -> String {
    if index <= 1 {
        return file_name.to_owned();
    }
    let stem = file_name.strip_suffix(".desktop").unwrap_or(file_name);
    format!("{stem}-{index}.desktop")
}

/// How many names [`add_shortcut`] tries before giving up.
const MAX_NAMES: usize = 1000;

/// Where `contents` already lies in `dir` under one of its names (up to the
/// first free one), or the first free name.
fn place(file_name: &str, contents: &[u8], dir: &Path) -> Result<(Option<PathBuf>, Option<PathBuf>), io::Error> {
    for index in 1..=MAX_NAMES {
        let path = dir.join(candidate(file_name, index));
        match fs::symlink_metadata(&path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok((None, Some(path))),
            Err(error) => return Err(error),
            Ok(_) => {
                if path.is_file() && fs::read(&path).is_ok_and(|existing| existing == contents) {
                    return Ok((Some(path), None));
                }
            }
        }
    }
    Ok((None, None))
}

/// A copy of `source` identical to it in `dir` (under its name or a
/// `name-N.desktop` before the first free one): the shortcut is already there.
pub fn existing_copy(source: &Path, dir: &Path) -> Option<PathBuf> {
    let file_name = source.file_name()?.to_str()?;
    let contents = fs::read(source).ok()?;
    place(file_name, &contents, dir).ok()?.0
}

/// What [`add_shortcut`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Added {
    /// A new copy at this path.
    Copied(PathBuf),
    /// An identical copy was already there; nothing was written.
    Present(PathBuf),
}

impl Added {
    pub fn path(&self) -> &Path {
        match self {
            Added::Copied(path) | Added::Present(path) => path,
        }
    }
}

/// Copies the contents of `source` (following a link: the file itself, never
/// a link to it) into `dir`, made when missing, under its own file name; when
/// a different file has that name, under the first free `name-N.desktop`. An
/// identical copy already there is left as it is. The copy is mode 0755.
pub fn add_shortcut(source: &Path, dir: &Path) -> io::Result<Added> {
    let file_name = source.file_name().and_then(|n| n.to_str())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "the application has no file name"))?;
    let contents = fs::read(source)?;
    fs::create_dir_all(dir)?;
    // Another writer may take a name between the look and the write: try again.
    for _ in 0..8 {
        let (present, free) = place(file_name, &contents, dir)?;
        if let Some(path) = present {
            return Ok(Added::Present(path));
        }
        let path = free.ok_or_else(|| io::Error::new(io::ErrorKind::AlreadyExists, "no free file name on the desktop"))?;
        let mut file = match fs::OpenOptions::new().write(true).create_new(true).mode(SHORTCUT_MODE).open(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        };
        let written = file.write_all(&contents).and_then(|()| file.sync_all())
            // The umask may have taken bits from the mode asked for.
            .and_then(|()| fs::set_permissions(&path, fs::Permissions::from_mode(SHORTCUT_MODE)));
        if let Err(error) = written {
            drop(file);
            let _ = fs::remove_file(&path);
            return Err(error);
        }
        return Ok(Added::Copied(path));
    }
    Err(io::Error::new(io::ErrorKind::AlreadyExists, "the desktop kept changing"))
}

/// Marks `path` trusted the way GNOME's file managers and desktop icons
/// check (`metadata::trusted` = "true"). Only GVFS keeps metadata; with
/// GIO's local VFS this does nothing and is not an error.
pub fn mark_trusted(path: &Path) {
    use gio::prelude::*;
    let file = gio::File::for_path(path);
    let supported = file.query_writable_namespaces(gio::Cancellable::NONE).ok()
        .is_some_and(|list| list.attributes().iter().any(|a| a.name() == "metadata"));
    if !supported {
        return;
    }
    if let Err(error) = file.set_attribute_string("metadata::trusted", "true", gio::FileQueryInfoFlags::NONE, gio::Cancellable::NONE) {
        eprintln!("tessel-dock: could not mark {} trusted: {error}", path.display());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fresh folder below the build's own target dir (never TMPDIR).
    fn scratch(name: &str) -> PathBuf {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/test-scratch/desktop-shortcut")
            .join(format!("{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    const ENTRY: &str = "[Desktop Entry]\nType=Application\nName=Example\nExec=example %U\nIcon=example\n";

    fn app(dir: &Path, name: &str, text: &str) -> PathBuf {
        let apps = dir.join("applications");
        fs::create_dir_all(&apps).unwrap();
        let path = apps.join(name);
        fs::write(&path, text).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        path
    }

    fn mode(path: &Path) -> u32 { fs::metadata(path).unwrap().permissions().mode() & 0o7777 }

    #[test]
    fn copies_into_a_missing_folder_with_its_name_and_exec_bits() {
        let root = scratch("missing");
        let source = app(&root, "org.example.App.desktop", ENTRY);
        let desktop = root.join("home/Schreibtisch");
        assert!(!desktop.exists());
        let added = add_shortcut(&source, &desktop).unwrap();
        assert_eq!(added, Added::Copied(desktop.join("org.example.App.desktop")));
        assert_eq!(fs::read_to_string(added.path()).unwrap(), ENTRY);
        assert!(!fs::symlink_metadata(added.path()).unwrap().file_type().is_symlink());
        assert_eq!(mode(added.path()), 0o755, "launchable by other file managers");
        assert_eq!(mode(&source), 0o644, "the source is never changed");
        assert_eq!(existing_copy(&source, &desktop), Some(desktop.join("org.example.App.desktop")));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn an_identical_copy_is_left_alone() {
        let root = scratch("identical");
        let source = app(&root, "a.desktop", ENTRY);
        let desktop = root.join("Desktop");
        fs::create_dir_all(&desktop).unwrap();
        fs::write(desktop.join("a.desktop"), ENTRY).unwrap();
        fs::set_permissions(desktop.join("a.desktop"), fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(add_shortcut(&source, &desktop).unwrap(), Added::Present(desktop.join("a.desktop")));
        assert_eq!(mode(&desktop.join("a.desktop")), 0o600, "nothing written");
        assert_eq!(fs::read_dir(&desktop).unwrap().count(), 1);
        // Twice in a row: still one copy.
        let other = app(&root, "b.desktop", ENTRY.replace("Example", "B").as_str());
        assert!(matches!(add_shortcut(&other, &desktop).unwrap(), Added::Copied(_)));
        assert!(matches!(add_shortcut(&other, &desktop).unwrap(), Added::Present(_)));
        assert_eq!(fs::read_dir(&desktop).unwrap().count(), 2);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_different_file_with_the_name_gives_the_next_free_name() {
        let root = scratch("clash");
        let source = app(&root, "org.example.App.desktop", ENTRY);
        let desktop = root.join("Desktop");
        fs::create_dir_all(desktop.join("org.example.App-2.desktop")).unwrap(); // a folder takes -2
        fs::write(desktop.join("org.example.App.desktop"), "[Desktop Entry]\nName=Mine\n").unwrap();
        assert_eq!(existing_copy(&source, &desktop), None);
        let added = add_shortcut(&source, &desktop).unwrap();
        assert_eq!(added, Added::Copied(desktop.join("org.example.App-3.desktop")));
        assert_eq!(fs::read_to_string(desktop.join("org.example.App.desktop")).unwrap(), "[Desktop Entry]\nName=Mine\n", "kept");
        assert_eq!(fs::read_to_string(added.path()).unwrap(), ENTRY);
        // The copy under the later name counts as present.
        assert_eq!(add_shortcut(&source, &desktop).unwrap(), Added::Present(desktop.join("org.example.App-3.desktop")));
        assert_eq!(candidate("x.desktop", 1), "x.desktop");
        assert_eq!(candidate("x.desktop", 12), "x-12.desktop");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_linked_export_is_copied_as_a_file() {
        // Flatpak and Snap export their entries as links into their own trees.
        let root = scratch("link");
        let real = app(&root, "real.desktop", ENTRY);
        let exports = root.join("exports/share/applications");
        fs::create_dir_all(&exports).unwrap();
        let link = exports.join("org.example.Flat.desktop");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let source = source_file(link.to_str().unwrap()).expect("a link to a file is an application file");
        let desktop = root.join("Desktop");
        let added = add_shortcut(&source, &desktop).unwrap();
        assert_eq!(added.path(), desktop.join("org.example.Flat.desktop"), "the export's name, not the target's");
        let meta = fs::symlink_metadata(added.path()).unwrap();
        assert!(meta.file_type().is_file(), "a real file");
        assert_eq!(fs::read_to_string(added.path()).unwrap(), ENTRY);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn only_real_desktop_files_are_sources() {
        let root = scratch("source");
        let good = app(&root, "good.desktop", ENTRY);
        let other = app(&root, "notes.txt", "x");
        assert_eq!(source_file(good.to_str().unwrap()), Some(good.clone()));
        assert_eq!(source_file(""), None, "a window without a desktop file");
        assert_eq!(source_file(other.to_str().unwrap()), None);
        assert_eq!(source_file(root.join("applications/gone.desktop").to_str().unwrap()), None);
        assert_eq!(source_file("good.desktop"), None, "relative");
        let dangling = root.join("applications/dangling.desktop");
        std::os::unix::fs::symlink(root.join("nowhere"), &dangling).unwrap();
        assert_eq!(source_file(dangling.to_str().unwrap()), None);
        fs::create_dir_all(root.join("applications/dir.desktop")).unwrap();
        assert_eq!(source_file(root.join("applications/dir.desktop").to_str().unwrap()), None);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn failures_are_errors_and_leave_nothing() {
        let root = scratch("fail");
        let source = app(&root, "a.desktop", ENTRY);
        // The desktop "folder" is a file.
        fs::write(root.join("Desktop"), "not a folder").unwrap();
        assert!(add_shortcut(&source, &root.join("Desktop")).is_err());
        assert!(add_shortcut(&root.join("gone.desktop"), &root.join("D2")).is_err());
        assert!(!root.join("D2").exists(), "no folder for a source that cannot be read");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn trust_mark_is_harmless_without_gvfs() {
        // Without GVFS (the build chroot) there is no metadata namespace:
        // the mark is skipped and the copy stays as written.
        let root = scratch("trust");
        let source = app(&root, "a.desktop", ENTRY);
        let added = add_shortcut(&source, &root.join("Desktop")).unwrap();
        mark_trusted(added.path());
        assert_eq!(mode(added.path()), 0o755);
        assert_eq!(fs::read_to_string(added.path()).unwrap(), ENTRY);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn desktop_folder_follows_user_dirs() {
        let home = Path::new("/home/u");
        assert_eq!(xdg_desktop_dir("XDG_DESKTOP_DIR=\"$HOME/Desktop\"\n", home), Some("/home/u/Desktop".into()));
        assert_eq!(xdg_desktop_dir("# c\nXDG_DESKTOP_DIR = \"$HOME/デスクトップ\"\n", home), Some("/home/u/デスクトップ".into()));
        assert_eq!(xdg_desktop_dir("XDG_DESKTOP_DIR=\"/data/My Desk\"\n", home), Some("/data/My Desk".into()));
        assert_eq!(xdg_desktop_dir("XDG_DESKTOP_DIR=\"$HOME/A\"\nXDG_DESKTOP_DIR=\"$HOME/B\"\n", home), Some("/home/u/B".into()));
        assert_eq!(xdg_desktop_dir("XDG_DESKTOP_DIR=\"$HOME/\"\n", home), None, "no desktop folder: ~/Desktop");
        assert_eq!(xdg_desktop_dir("XDG_DESKTOP_DIR=\"rel\"\n", home), None);
        assert_eq!(xdg_desktop_dir("XDG_DOWNLOAD_DIR=\"$HOME/D\"\n", home), None);
    }
}
