//! Redraw a process's icons when the files of its icon theme change on disk.
//!
//! The dock recolours Papirus folders after a wallpaper change: it repoints
//! symlinks inside `$XDG_DATA_HOME/icons/<theme>` and touches that directory. The
//! theme keeps its name, so no setting changes. GTK itself only compares the
//! directory times when something looks up an icon, at most every five seconds, so
//! a window nobody touches keeps the old icons (issue #92).
//!
//! [`IconThemeWatch`] puts inotify watches on the few directories that tell, and
//! flushes GTK's icon cache once per burst of changes. GTK then has every image
//! look up its icon again in place: no widget is rebuilt, so scroll positions,
//! selections and thumbnails stay.

use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use std::cell::{Cell, RefCell};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::time::Duration;

/// Recolouring replaces the icon cache and then touches the theme: one flush for both.
const SETTLE: Duration = Duration::from_millis(250);

/// A watched directory. `child`: only this entry of it matters; `None`: everything does.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Target {
    directory: PathBuf,
    child: Option<PathBuf>,
    /// A replaced directory needs a new watch.
    inode: (u64, u64),
}

fn inode(path: &Path) -> Option<(u64, u64)> {
    std::fs::metadata(path).ok().filter(|m| m.is_dir()).map(|m| (m.dev(), m.ino()))
}

/// What to watch for `theme` in `search_path`. `user`: the user's own icon directory,
/// which may not exist before the first recolouring.
fn targets(search_path: &[PathBuf], user: &Path, theme: &str) -> Vec<Target> {
    let mut found: Vec<Target> = Vec::new();
    let mut add = |directory: &Path, child: Option<PathBuf>| {
        if let Some(inode) = inode(directory) {
            let target = Target { directory: directory.to_owned(), child, inode };
            if !found.contains(&target) {
                found.push(target);
            }
        }
    };
    if !user.is_dir() {
        if let Some(parent) = user.parent() {
            add(parent, Some(user.to_owned()));
        }
    }
    for base in search_path {
        let entry = base.join(theme);
        add(base, Some(entry.clone()));
        // The theme may be a link to a directory that is replaced as a whole.
        let Ok(real) = entry.canonicalize() else { continue };
        if real != entry {
            if let Some(parent) = real.parent() {
                add(parent, Some(real.clone()));
            }
        }
        add(&real, None);
    }
    found
}

struct Inner {
    theme: gtk::IconTheme,
    user: PathBuf,
    watches: RefCell<Vec<(Target, gio::FileMonitor)>>,
    handler: RefCell<Option<glib::SignalHandlerId>>,
    pending: RefCell<Option<glib::SourceId>>,
    flushes: Cell<u32>,
}

/// Keeps the icons of one display current until it is dropped.
pub struct IconThemeWatch(Rc<Inner>);

impl IconThemeWatch {
    pub fn new(display: &gdk::Display) -> Self {
        let theme = gtk::IconTheme::for_display(display);
        let inner = Rc::new(Inner {
            theme, user: glib::user_data_dir().join("icons"), watches: RefCell::default(), handler: RefCell::default(),
            pending: RefCell::default(), flushes: Cell::new(0),
        });
        // Another theme was chosen, or GTK noticed a change by itself.
        let weak = Rc::downgrade(&inner);
        let handler = inner.theme.connect_changed(move |_| {
            if let Some(inner) = weak.upgrade() {
                inner.arm();
            }
        });
        inner.handler.replace(Some(handler));
        inner.arm();
        Self(inner)
    }

    /// How often the icon cache was flushed (tests).
    pub fn flushes(&self) -> u32 {
        self.0.flushes.get()
    }
}

impl Inner {
    /// Watch the directories that matter now, keeping the watches that still fit.
    fn arm(self: &Rc<Self>) {
        let wanted = targets(&self.theme.search_path(), &self.user, &self.theme.theme_name());
        let mut watches = self.watches.borrow_mut();
        watches.retain(|(target, monitor)| {
            let keep = wanted.contains(target);
            if !keep {
                monitor.cancel();
            }
            keep
        });
        for target in wanted {
            if watches.iter().any(|(have, _)| *have == target) {
                continue;
            }
            let Ok(monitor) = gio::File::for_path(&target.directory)
                .monitor_directory(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE) else { continue };
            let weak = Rc::downgrade(self);
            let child = target.child.clone();
            monitor.connect_changed(move |_, file, other, _| {
                let ours = child.is_none() || [Some(file), other].into_iter().flatten().any(|f| f.path() == child);
                if ours {
                    Self::schedule(&weak);
                }
            });
            watches.push((target, monitor));
        }
    }

    fn schedule(weak: &Weak<Self>) {
        let Some(inner) = weak.upgrade().filter(|i| i.pending.borrow().is_none()) else { return };
        let weak = weak.clone();
        let source = glib::timeout_add_local_once(SETTLE, move || {
            let Some(inner) = weak.upgrade() else { return };
            inner.pending.replace(None);
            // Watches first: what changes after this point is seen by them.
            inner.arm();
            inner.flushes.set(inner.flushes.get() + 1);
            // The setter drops GTK's icon cache even for the same paths.
            let paths = inner.theme.search_path();
            inner.theme.set_search_path(&paths.iter().map(PathBuf::as_path).collect::<Vec<_>>());
        });
        inner.pending.replace(Some(source));
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        if let Some(handler) = self.handler.take() {
            self.theme.disconnect(handler);
        }
        if let Some(source) = self.pending.take() {
            source.remove();
        }
        for (_, monitor) in self.watches.take() {
            monitor.cancel();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn watches_follow_the_theme_and_its_link() {
        let root = std::env::temp_dir().join(format!("tessel-icon-watch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (data, system) = (root.join("data"), root.join("system/icons"));
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(system.join("Papirus")).unwrap();
        let root = root.canonicalize().unwrap();
        let (data, system) = (root.join("data"), root.join("system/icons"));
        let user = data.join("icons");
        let search = [user.clone(), root.join("missing"), system.clone()];
        let list = |theme: &str| targets(&search, &user, theme).into_iter().map(|t| (t.directory, t.child)).collect::<Vec<_>>();
        // Before the first recolouring the user's icon directory is missing.
        assert_eq!(list("Papirus"), [(data.clone(), Some(user.clone())), (system.clone(), Some(system.join("Papirus"))),
                                     (system.join("Papirus"), None)]);
        // The dock's mirror: a link in the user's directory.
        let mirrors = data.join("mirrors");
        std::fs::create_dir_all(mirrors.join("theme-Papirus")).unwrap();
        std::fs::create_dir(&user).unwrap();
        std::os::unix::fs::symlink(mirrors.join("theme-Papirus"), user.join("Papirus")).unwrap();
        assert_eq!(list("Papirus")[..3], [(user.clone(), Some(user.join("Papirus"))), (mirrors.clone(), Some(mirrors.join("theme-Papirus"))),
                                          (mirrors.join("theme-Papirus"), None)]);
        // A replaced mirror is another target at the same path.
        let before = targets(&search, &user, "Papirus");
        std::fs::rename(mirrors.join("theme-Papirus"), mirrors.join("old")).unwrap();
        std::fs::create_dir(mirrors.join("theme-Papirus")).unwrap();
        let after = targets(&search, &user, "Papirus");
        assert_eq!(before.len(), after.len());
        assert_eq!(before.iter().filter(|t| !after.contains(t)).count(), 1);
        std::fs::remove_dir_all(&root).unwrap();
    }
}
