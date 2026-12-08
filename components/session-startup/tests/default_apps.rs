//! The packaged `tessel-mimeapps.list` (packaging/defaults/usr/share/applications/)
//! makes Tessel's own applications the defaults in the Tessel session (issue #37:
//! installing VSCodium made it open text files and folders, Filelight and Amberol
//! became the file manager). Checked with GLib itself (`gio mime`), with
//! `XDG_CURRENT_DESKTOP=Tessel:wlroots` as the session sets it.

mod common;

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use common::*;

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn packaged_list() -> String {
    fs::read_to_string(repo().join("packaging/defaults/usr/share/applications/tessel-mimeapps.list")).unwrap()
}

/// `type -> first application` of the list's `[Default Applications]`.
fn defaults(list: &str) -> Vec<(String, String)> {
    list.lines()
        .filter(|l| !l.starts_with('#') && !l.starts_with('['))
        .filter_map(|l| l.split_once('='))
        .map(|(mime, apps)| (mime.to_owned(), apps.split(';').next().unwrap().to_owned()))
        .collect()
}

fn declared(desktop: &str) -> Vec<String> {
    let text = fs::read_to_string(repo().join(desktop)).unwrap();
    text.lines().find_map(|l| l.strip_prefix("MimeType=")).unwrap().split(';').filter(|m| !m.is_empty()).map(str::to_owned).collect()
}

#[test]
fn folders_open_in_files_and_text_in_the_text_editor() {
    let defaults = defaults(&packaged_list());
    let types: Vec<&str> = defaults.iter().map(|(m, _)| m.as_str()).collect();
    let unique: BTreeSet<&str> = types.iter().copied().collect();
    assert_eq!(unique.len(), types.len(), "a type is listed twice");
    let app = |mime: &str| defaults.iter().find(|(m, _)| m == mime).map(|(_, a)| a.as_str());
    assert_eq!(app("inode/directory"), Some("org.tessel.Files.desktop"));
    assert!(declared("components/files/data/org.tessel.Files.desktop").contains(&"inode/directory".into()));
    // Every text type the editor declares, except the browser's, launchers and compiled translations.
    let skipped = ["text/html", "application/x-desktop", "application/x-gettext-translation"];
    let editor = declared("data/applications/org.tessel.TextEditor.desktop");
    for mime in &editor {
        let expected = if skipped.contains(&mime.as_str()) { None } else { Some("org.tessel.TextEditor.desktop") };
        assert_eq!(app(mime), expected, "{mime}");
    }
    let listed = defaults.iter().filter(|(_, a)| a == "org.tessel.TextEditor.desktop").count();
    assert_eq!(listed, editor.len() - skipped.len());
}

#[test]
fn rpms_install_with_the_app_center_and_source_rpms_open_as_archives() {
    // Nobara-Project/rpm-sources#666: double-clicking an .rpm opened an archive manager
    let list = packaged_list();
    let apps = |mime: &str| {
        list.lines().find_map(|l| l.strip_prefix(&format!("{mime}="))).map(str::to_owned)
    };
    for mime in ["application/x-rpm", "application/x-redhat-package-manager"] {
        assert_eq!(apps(mime).as_deref(), Some("org.dnf.AppCenter.desktop;org.tessel.ArchiveManager.desktop;"), "{mime}");
    }
    assert_eq!(apps("application/x-source-rpm").as_deref(), Some("org.tessel.ArchiveManager.desktop;"));
    // Every other archive type Archive Manager declares is still its own
    let rpms = ["application/x-rpm", "application/x-redhat-package-manager"];
    for mime in declared("components/archive/data/org.tessel.ArchiveManager.desktop") {
        if !rpms.contains(&mime.as_str()) {
            assert_eq!(apps(&mime).as_deref(), Some("org.tessel.ArchiveManager.desktop;"), "{mime}");
        }
    }
    let Some(gio) = gio() else {
        eprintln!("gio is not installed: skipped the GLib check");
        return;
    };
    let setup = Setup::new();
    let system = setup.root.join("system/applications");
    let entry = |id: &str, mime: &str| {
        write(&system.join(id), &format!("[Desktop Entry]\nType=Application\nName={id}\nExec=true %U\nMimeType={mime}\n"));
    };
    entry("org.tessel.ArchiveManager.desktop", "application/x-rpm;application/x-source-rpm;application/x-redhat-package-manager;application/zip;");
    entry("org.kde.ark.desktop", "application/x-rpm;application/x-source-rpm;");
    // Without App Center, .rpm falls back to Archive Manager
    assert_eq!(setup.default_for(&gio, "Tessel:wlroots", "application/x-rpm"), "org.tessel.ArchiveManager.desktop");
    entry("org.dnf.AppCenter.desktop", "application/x-rpm;application/x-redhat-package-manager;");
    assert_eq!(setup.default_for(&gio, "Tessel:wlroots", "application/x-rpm"), "org.dnf.AppCenter.desktop");
    assert_eq!(setup.default_for(&gio, "Tessel:wlroots", "application/x-source-rpm"), "org.tessel.ArchiveManager.desktop");
    let _ = fs::remove_dir_all(&setup.root);
}

fn gio() -> Option<PathBuf> {
    ["/usr/bin/gio", "/bin/gio"].into_iter().map(PathBuf::from).find(|p| p.exists())
}

struct Setup {
    root: PathBuf,
}

impl Setup {
    /// A system data dir with the packaged list and the competing applications of issue #37.
    fn new() -> Setup {
        let root = scratch("tessel-default-apps");
        let apps = root.join("system/applications");
        write(&apps.join("tessel-mimeapps.list"), &packaged_list());
        let entry = |id: &str, mime: &str| {
            write(&apps.join(id), &format!("[Desktop Entry]\nType=Application\nName={id}\nExec=true %U\nMimeType={mime}\n"));
        };
        entry("org.tessel.Files.desktop", "inode/directory;");
        entry("org.tessel.TextEditor.desktop", "text/plain;text/x-python;text/x-rust;application/json;");
        entry("codium.desktop", "text/plain;inode/directory;application/x-codium-workspace;text/x-python;text/x-rust;application/json;");
        entry("org.kde.filelight.desktop", "inode/directory;");
        entry("io.bassi.Amberol.desktop", "audio/mpeg;inode/directory;");
        fs::create_dir_all(root.join("home/.config")).unwrap();
        fs::create_dir_all(root.join("home/.local/share")).unwrap();
        Setup { root }
    }

    fn default_for(&self, gio: &Path, desktop: &str, mime: &str) -> String {
        let home = self.root.join("home");
        let output = Command::new(gio)
            .args(["mime", mime])
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", &home)
            .env("XDG_CONFIG_HOME", home.join(".config"))
            .env("XDG_CONFIG_DIRS", self.root.join("etc"))
            .env("XDG_DATA_HOME", home.join(".local/share"))
            .env("XDG_DATA_DIRS", self.root.join("system"))
            .env("XDG_CURRENT_DESKTOP", desktop)
            .env("GIO_USE_VFS", "local")
            .env("LC_ALL", "C")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        // "Default application for 'TYPE': ID" (quotes vary with the locale).
        stdout.lines().find_map(|l| l.strip_prefix("Default application for ")).and_then(|l| l.rsplit_once(": "))
            .map(|(_, id)| id.trim().to_owned()).unwrap_or_default()
    }
}

#[test]
fn glib_picks_tessel_apps_and_a_users_choice_still_wins() {
    let Some(gio) = gio() else {
        eprintln!("gio is not installed: skipped");
        return;
    };
    let setup = Setup::new();
    // XDG_CURRENT_DESKTOP=Tessel:wlroots: GLib reads tessel-mimeapps.list (desktop names
    // lowercased), also for a type whose parent (text/plain) the editor has.
    for desktop in ["Tessel:wlroots", "Tessel"] {
        assert_eq!(setup.default_for(&gio, desktop, "inode/directory"), "org.tessel.Files.desktop", "{desktop}");
        for mime in ["text/plain", "text/x-python", "text/x-rust", "application/json"] {
            assert_eq!(setup.default_for(&gio, desktop, mime), "org.tessel.TextEditor.desktop", "{desktop} {mime}");
        }
    }
    // Another desktop does not read Tessel's list.
    write(&setup.root.join("system/applications/gnome-mimeapps.list"), "[Default Applications]\ninode/directory=org.kde.filelight.desktop;\n");
    assert_eq!(setup.default_for(&gio, "GNOME", "inode/directory"), "org.kde.filelight.desktop");
    // Added associations (Open With) do not replace a default.
    let user = setup.root.join("home/.config/mimeapps.list");
    write(&user, "[Added Associations]\ninode/directory=codium.desktop;\ntext/plain=codium.desktop;\n");
    assert_eq!(setup.default_for(&gio, "Tessel:wlroots", "inode/directory"), "org.tessel.Files.desktop");
    assert_eq!(setup.default_for(&gio, "Tessel:wlroots", "text/plain"), "org.tessel.TextEditor.desktop");
    // A user's own default (Global Settings > Default Apps, or "set as default") wins.
    write(&user, "[Default Applications]\ninode/directory=org.kde.filelight.desktop;\ntext/plain=codium.desktop;\n");
    assert_eq!(setup.default_for(&gio, "Tessel:wlroots", "inode/directory"), "org.kde.filelight.desktop");
    assert_eq!(setup.default_for(&gio, "Tessel:wlroots", "text/plain"), "codium.desktop");
    let _ = fs::remove_dir_all(&setup.root);
}
