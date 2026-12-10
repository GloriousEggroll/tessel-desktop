//! The desktop's Trash icon: its reserved name, when it shows, its icon, and
//! the Trash it stands for (watching, counting and emptying it).
//!
//! The icon is not a file in the desktop folder. It is an item named
//! [`TRASH_KEY`], which is also its key in `desktop_icons.json`: the key holds
//! `/`, which no file name can, so it never meets a real file. Its "path"
//! is the URI [`TRASH_URI`], so nothing treats it as a file.
//!
//! With GVFS (`trash:///` supported) the Trash is watched and emptied through
//! GIO, which also covers the trash folders of other drives. Without it (no
//! gvfsd, or `GIO_USE_VFS=local` in tests) the home Trash folder
//! (`$XDG_DATA_HOME/Trash`, freedesktop.org Trash specification) is watched
//! and emptied directly.

use crate::fileops::mailbox::Mailbox;
use crate::fileops::{GioTrash, TrashBackend};
use gio::prelude::*;
use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// The Trash icon's item name and its key in `desktop_icons.json`. A file
/// name cannot hold `/`, so no file in the desktop folder can collide with it.
pub const TRASH_KEY: &str = "trash:///";
/// What opening the Trash icon opens (the default handler of `trash:`, else
/// the file manager), as the dock's Trash does.
pub const TRASH_URI: &str = "trash:///";

/// The Trash icon shows when the desktop icons are shown and Show Trash is on:
/// Hide Icons hides it whatever Show Trash says.
pub fn visible(hide_icons: bool, show_trash: bool) -> bool {
    !hide_icons && show_trash
}

/// The themed icon for a Trash holding `count` items (`None`: not known yet).
pub fn icon_name(count: Option<u32>) -> &'static str {
    if count.unwrap_or(0) > 0 {
        "user-trash-full"
    } else {
        "user-trash"
    }
}

/// The home Trash: `$XDG_DATA_HOME/Trash`.
pub fn home_trash() -> PathBuf {
    tessel_core::paths::data_home().join("Trash")
}

/// Whether GIO can reach `trash:///` (GVFS is installed and not turned off).
pub fn gvfs_trash() -> bool {
    gio::Vfs::default().supported_uri_schemes().iter().any(|scheme| scheme == "trash")
}

/// Make `files/` and `info/` (mode 0700, as the specification asks) so the
/// folder can be watched before anything was ever trashed.
pub fn ensure_dirs(root: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    for part in ["files", "info"] {
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(root.join(part))?;
    }
    Ok(())
}

/// Items in the Trash folder `root` (entries of `files/`).
pub fn local_count(root: &Path) -> u32 {
    std::fs::read_dir(root.join("files")).map(|entries| entries.count().min(u32::MAX as usize) as u32).unwrap_or(0)
}

/// Empty the Trash folder `root` as the specification describes: every item
/// in `files/` (folders with all they hold; links themselves, never what they
/// point to), then its `info/<name>.trashinfo`, then any `.trashinfo` left
/// without an item and the `directorysizes` cache. `files/` and `info/` stay.
/// Returns the last error, if any.
pub fn empty_local(root: &Path) -> Option<String> {
    let files = root.join("files");
    let info = root.join("info");
    for dir in [&files, &info] {
        if std::fs::symlink_metadata(dir).is_ok_and(|m| !m.is_dir()) {
            return Some(format!("{} is not a folder.", dir.display()));
        }
    }
    let mut error = None;
    let mut fail = |path: &Path, e: std::io::Error| {
        if e.kind() != std::io::ErrorKind::NotFound {
            error = Some(format!("{}: {e}", path.display()));
        }
    };
    if let Ok(entries) = std::fs::read_dir(&files) {
        for entry in entries.flatten() {
            let path = entry.path();
            let removed = match std::fs::symlink_metadata(&path) {
                Ok(meta) if meta.is_dir() => std::fs::remove_dir_all(&path),
                Ok(_) => std::fs::remove_file(&path),
                Err(e) => Err(e),
            };
            match removed {
                Ok(()) => {
                    let mut name = entry.file_name();
                    name.push(".trashinfo");
                    let record = info.join(name);
                    if let Err(e) = std::fs::remove_file(&record) {
                        fail(&record, e);
                    }
                }
                Err(e) => fail(&path, e),
            }
        }
    }
    // Records whose item is gone (a crash between the two steps, or another tool).
    if let Ok(entries) = std::fs::read_dir(&info) {
        for entry in entries.flatten() {
            use std::os::unix::ffi::{OsStrExt, OsStringExt};
            let name = entry.file_name();
            let Some(stem) = name.as_bytes().strip_suffix(b".trashinfo") else { continue };
            let item = files.join(std::ffi::OsString::from_vec(stem.to_vec()));
            if std::fs::symlink_metadata(&item).is_err() {
                if let Err(e) = std::fs::remove_file(entry.path()) {
                    fail(&entry.path(), e);
                }
            }
        }
    }
    let sizes = root.join("directorysizes");
    if let Err(e) = std::fs::remove_file(&sizes) {
        fail(&sizes, e);
    }
    error
}

/// Empty the Trash after the user confirmed it: through GVFS when it is
/// there, else the home Trash folder on a worker thread. `done(last error)`
/// runs on the main loop.
pub fn empty_async(done: impl FnOnce(Option<String>) + 'static) {
    if gvfs_trash() {
        return crate::fileops::empty_trash_async(None, done);
    }
    let mailbox = Mailbox::once(done);
    let root = home_trash();
    std::thread::Builder::new()
        .name("empty-trash".into())
        .spawn(move || mailbox.send(empty_local(&root)))
        .expect("spawn empty-trash");
}

/// The home Trash folder as a [`TrashBackend`]: `files/` is watched and its
/// entries counted.
pub struct LocalTrash {
    pub root: PathBuf,
}

impl TrashBackend for LocalTrash {
    fn monitor(&self, on_changed: Box<dyn Fn()>) -> Result<Box<dyn FnOnce()>, glib::Error> {
        if let Err(error) = ensure_dirs(&self.root) {
            return Err(glib::Error::new(gio::IOErrorEnum::Failed, &error.to_string()));
        }
        let monitor = gio::File::for_path(self.root.join("files")).monitor_directory(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE)?;
        let handler = monitor.connect_changed(move |_, _, _, _| on_changed());
        Ok(Box::new(move || {
            monitor.disconnect(handler);
            monitor.cancel();
        }))
    }

    fn query_count(&self, cancellable: &gio::Cancellable, done: Box<dyn FnOnce(Result<u32, glib::Error>)>) {
        let (root, cancellable) = (self.root.clone(), cancellable.clone());
        // Counting one folder's entries is quick; the idle keeps the answer asynchronous.
        glib::idle_add_local_once(move || {
            if cancellable.is_cancelled() {
                done(Err(glib::Error::new(gio::IOErrorEnum::Cancelled, "cancelled")));
            } else {
                done(Ok(local_count(&root)));
            }
        });
    }
}

/// The desktop's Trash: GIO's `trash:///` when GVFS can watch it, else the
/// home Trash folder. A failed GIO count falls back to the folder.
pub struct DesktopTrash {
    gio: Option<GioTrash>,
    local: Rc<LocalTrash>,
    use_gio: Rc<Cell<bool>>,
}

impl DesktopTrash {
    pub fn new() -> Self {
        Self::with(gvfs_trash(), home_trash())
    }

    /// `gvfs`: try `trash:///` first; `root`: the home Trash folder.
    pub fn with(gvfs: bool, root: PathBuf) -> Self {
        Self { gio: gvfs.then(GioTrash::default), local: Rc::new(LocalTrash { root }), use_gio: Rc::new(Cell::new(false)) }
    }

    /// Whether the count comes from GVFS (after `monitor`).
    pub fn uses_gvfs(&self) -> bool {
        self.use_gio.get()
    }
}

impl Default for DesktopTrash {
    fn default() -> Self {
        Self::new()
    }
}

impl TrashBackend for DesktopTrash {
    fn monitor(&self, on_changed: Box<dyn Fn()>) -> Result<Box<dyn FnOnce()>, glib::Error> {
        let on_changed: Rc<dyn Fn()> = Rc::from(on_changed);
        if let Some(gio) = &self.gio {
            let changed = on_changed.clone();
            if let Ok(stop) = gio.monitor(Box::new(move || changed())) {
                self.use_gio.set(true);
                return Ok(stop);
            }
        }
        self.use_gio.set(false);
        self.local.monitor(Box::new(move || on_changed()))
    }

    fn query_count(&self, cancellable: &gio::Cancellable, done: Box<dyn FnOnce(Result<u32, glib::Error>)>) {
        match &self.gio {
            Some(gio) if self.use_gio.get() => {
                let local = self.local.clone();
                let token = cancellable.clone();
                gio.query_count(cancellable, Box::new(move |result| match result {
                    Err(error) if !error.matches(gio::IOErrorEnum::Cancelled) => local.query_count(&token, done),
                    other => done(other),
                }));
            }
            _ => self.local.query_count(cancellable, done),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    struct Temp(PathBuf);
    impl Temp {
        fn new(tag: &str) -> Self {
            let path = std::env::temp_dir().join(format!("tessel-desktop-trash-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap();
            Temp(path)
        }
    }
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn the_trash_shows_only_with_icons_shown_and_show_trash_on() {
        assert!(visible(false, true));
        assert!(!visible(false, false));
        assert!(!visible(true, true), "Hide Icons hides the Trash too");
        assert!(!visible(true, false));
        assert_eq!([icon_name(None), icon_name(Some(0)), icon_name(Some(3))], ["user-trash", "user-trash", "user-trash-full"]);
    }

    #[test]
    fn the_reserved_key_can_never_be_a_file_name() {
        assert!(TRASH_KEY.contains('/'), "no file in the desktop folder can be named like this");
        let joined = Path::new("/home/u/Desktop").join(TRASH_KEY);
        assert_ne!(joined.file_name().and_then(|n| n.to_str()), Some(TRASH_KEY));
        assert!(!Path::new(TRASH_URI).is_absolute(), "the Trash's 'path' is never a file path");
    }

    #[test]
    fn the_trash_icon_takes_part_in_placement_under_its_key() {
        use super::super::icon_layout::{inset, overlaps};
        use super::super::icon_store::{arrange, drop_icons, Screen, Store};
        use std::collections::HashSet;
        let screen = |id: &str, connector: &str, geometry| Screen { id: id.into(), connector: connector.into(), geometry, area: inset(geometry) };
        let screens = [screen("Left", "DP-1", (0, 0, 1280, 720)), screen("Right", "DP-2", (1280, 0, 1280, 720))];
        let names = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let set = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<HashSet<_>>();
        // A new user: the Trash (listed first) takes the first cell of the leftmost screen.
        let mut store = Store::default();
        store.set("Left", "DP-1", "a.txt", (140, 12));
        let shown = [TRASH_KEY, "a.txt", "b.txt"];
        let result = arrange(&store, &screens, &names(&shown), &set(&shown));
        assert_eq!(result.shown[TRASH_KEY], (0, (12, 12)));
        assert_eq!(result.store.find(TRASH_KEY), Some(("Left", (12, 12))), "saved under its reserved key");
        assert_eq!(result.shown["b.txt"], (0, (12, 140)), "new files go around it");
        // Saved where it was dragged; a file dropped on it goes next to it.
        let mut store = result.store.clone();
        drop_icons(&mut store, &screens, &[(TRASH_KEY.into(), 1, (268, 140))]);
        assert_eq!(store.find(TRASH_KEY), Some(("Right", (268, 140))));
        drop_icons(&mut store, &screens, &[("a.txt".into(), 1, (268, 140))]);
        assert_eq!(store.find(TRASH_KEY), Some(("Right", (268, 140))), "the Trash stays");
        assert_ne!(store.find("a.txt"), Some(("Right", (268, 140))));
        // Stacked in the file: spread out like any icon.
        let mut stacked = Store::default();
        stacked.set("Left", "DP-1", "a.txt", (12, 12));
        stacked.set("Left", "DP-1", TRASH_KEY, (12, 12));
        let result = arrange(&stacked, &screens, &names(&shown), &set(&shown));
        let points: Vec<_> = shown.iter().map(|n| result.shown[*n].1).collect();
        assert!(!overlaps(points[0], &points[1..]) && !overlaps(points[1], &points[2..]), "{points:?}");
        // Hidden (not listed, not present): its place is given back.
        let hidden = arrange(&result.store, &screens, &names(&["a.txt", "b.txt"]), &set(&["a.txt", "b.txt"]));
        assert!(!hidden.store.contains(TRASH_KEY) && !hidden.shown.contains_key(TRASH_KEY));
    }

    #[test]
    fn emptying_removes_items_and_their_records_only() {
        let temp = Temp::new("empty");
        let data = temp.0.join("data");
        let root = data.join("Trash");
        ensure_dirs(&root).unwrap();
        assert_eq!(std::fs::metadata(root.join("files")).unwrap().permissions().mode() & 0o777, 0o700);
        assert_eq!(local_count(&root), 0);
        // A file, a folder with contents, a link to a folder outside, an orphan record.
        let outside = temp.0.join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("keep.txt"), "keep").unwrap();
        std::fs::write(root.join("files/a.txt"), "a").unwrap();
        std::fs::create_dir_all(root.join("files/folder/sub")).unwrap();
        std::fs::write(root.join("files/folder/sub/x"), "x").unwrap();
        std::os::unix::fs::symlink(&outside, root.join("files/link")).unwrap();
        for name in ["a.txt", "folder", "link", "orphan"] {
            std::fs::write(root.join(format!("info/{name}.trashinfo")), "[Trash Info]\nPath=/x\nDeletionDate=2026-01-01T00:00:00\n").unwrap();
        }
        std::fs::write(root.join("info/notes.txt"), "not a record").unwrap();
        std::fs::write(root.join("directorysizes"), "1 2 folder\n").unwrap();
        assert_eq!(local_count(&root), 3);
        assert_eq!(empty_local(&root), None);
        assert_eq!(local_count(&root), 0);
        let left: Vec<String> = std::fs::read_dir(root.join("info")).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        assert_eq!(left, ["notes.txt"], "only records go");
        assert!(root.join("files").is_dir() && root.join("info").is_dir());
        assert!(!root.join("directorysizes").exists());
        assert_eq!(std::fs::read_to_string(outside.join("keep.txt")).unwrap(), "keep", "a link is removed, not followed");
        // Nothing to do is not an error; a missing Trash neither.
        assert_eq!(empty_local(&root), None);
        assert_eq!(empty_local(&temp.0.join("none")), None);
        // A files/ that is not a folder is left alone.
        let odd = temp.0.join("odd");
        std::fs::create_dir_all(odd.join("info")).unwrap();
        std::fs::write(odd.join("files"), "x").unwrap();
        assert!(empty_local(&odd).is_some());
        assert!(odd.join("files").is_file());
    }
}
