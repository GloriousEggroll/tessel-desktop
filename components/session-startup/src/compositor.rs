//! The move from labwc to tessel-wc, Tessel's own compositor: once, before the
//! compositor starts (`tessel-migrate --compositor`, run by `tessel-session-launch`
//! and `tools/install.py`).
//!
//! tessel-wc never reads labwc's files. A user who ran Tessel on labwc has the
//! session's settings (keys, snap layouts, adaptive sync, HDR) in `~/.config/labwc`:
//! they are copied to `~/.config/tessel-wc`, with the old names inside the copies
//! replaced. The portal's chooser configuration and the desktop's own default
//! applications are copied the same way. The old files are never changed or read
//! again, so a plain labwc session keeps its own setup; a `tessel-wc` directory
//! that already exists is left alone.

use std::fs;
use std::io;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};

/// Larger files are copied as they are.
const REWRITE_LIMIT: u64 = 4 * 1024 * 1024;

fn word(byte: Option<u8>) -> bool {
    byte.is_some_and(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// `text` as tessel-wc and Tessel's portal backend read it: the programs, the
/// configuration directory, the environment variables, the autostart target and
/// the desktop name. `labwc_config`, the root element of rc.xml, stays.
pub fn replace_names(text: &str) -> String {
    let mut out = text.to_owned();
    for (old, new) in [("labwc-xdg-autostart", "tessel-xdg-autostart"), ("labwc-mimeapps.list", "tessel-mimeapps.list"),
                       ("xdg-desktop-portal-wlr", "xdg-desktop-portal-tessel"), ("lab-sensible-terminal", "tessel-wc-terminal"),
                       ("wlroots:labwc", "Tessel:wlroots"), ("labwc:wlroots", "Tessel:wlroots")] {
        out = out.replace(old, new);
    }
    let bytes = out.as_bytes();
    let mut result = String::with_capacity(out.len() + 64);
    let mut index = 0;
    let mut copied = 0;
    while index < bytes.len() {
        let before = index.checked_sub(1).map(|i| bytes[i]);
        let rest = &bytes[index..];
        let replacement = if !word(before) && rest.starts_with(b"LABWC_") && rest.get(6).is_some_and(u8::is_ascii_uppercase) {
            Some((6, "TESSEL_WC_"))
        } else if !word(before) && rest.starts_with(b"labnag") && !word(rest.get(6).copied()) {
            Some((6, "tessel-wc-nag"))
        } else if !word(before) && rest.starts_with(b"labwc") && !word(rest.get(5).copied()) {
            Some((5, "tessel-wc"))
        } else {
            None
        };
        match replacement {
            Some((length, new)) => {
                result.push_str(&out[copied..index]);
                result.push_str(new);
                index += length;
                copied = index;
            }
            None => index += 1,
        }
    }
    result.push_str(&out[copied..]);
    result
}

fn copy_tree(from: &Path, to: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(from)?;
    if meta.file_type().is_symlink() {
        symlink(fs::read_link(from)?, to)?;
    } else if meta.is_dir() {
        fs::create_dir_all(to)?;
        fs::set_permissions(to, fs::Permissions::from_mode(meta.permissions().mode() & 0o7777))?;
        let mut entries: Vec<_> = fs::read_dir(from)?.filter_map(Result::ok).collect();
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            copy_tree(&entry.path(), &to.join(entry.file_name()))?;
        }
    } else if meta.is_file() {
        let data = fs::read(from)?;
        let data = match String::from_utf8(data) {
            Ok(text) if meta.len() <= REWRITE_LIMIT => replace_names(&text).into_bytes(),
            Ok(text) => text.into_bytes(),
            Err(error) => error.into_bytes(),
        };
        fs::write(to, data)?;
        fs::set_permissions(to, fs::Permissions::from_mode(meta.permissions().mode() & 0o7777))?;
    }
    Ok(())
}

/// Copy `from` to `to` unless `to` exists; a copy that fails half way is removed,
/// so the next login tries again instead of keeping half a configuration.
fn copy_once(from: &Path, to: &Path, created: &mut Vec<PathBuf>) -> io::Result<()> {
    if fs::symlink_metadata(to).is_ok() || fs::symlink_metadata(from).is_err() {
        return Ok(());
    }
    let name = to.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let partial = to.with_file_name(format!(".{name}.tessel-migrate"));
    let _ = if partial.is_dir() { fs::remove_dir_all(&partial) } else { fs::remove_file(&partial) };
    let result = copy_tree(from, &partial).and_then(|()| fs::rename(&partial, to));
    if result.is_err() {
        let _ = if partial.is_dir() { fs::remove_dir_all(&partial) } else { fs::remove_file(&partial) };
    }
    result.map(|()| created.push(to.to_owned()))
}

/// Copy labwc's configuration to tessel-wc's where tessel-wc has none yet.
/// Returns what was created. Never changes or removes an old file.
pub fn migrate(config: &Path) -> io::Result<Vec<PathBuf>> {
    let mut created = Vec::new();
    copy_once(&config.join("labwc"), &config.join("tessel-wc"), &mut created)?;
    copy_once(&config.join("labwc-mimeapps.list"), &config.join("tessel-mimeapps.list"), &mut created)?;
    let (old, new) = (config.join("xdg-desktop-portal-wlr"), config.join("xdg-desktop-portal-tessel"));
    if fs::symlink_metadata(&new).is_err() && old.is_dir() {
        copy_once(&old, &new, &mut created)?;
        // The backend reads the file named after the desktop: labwc is now Tessel.
        let (old_name, new_name) = (new.join("labwc"), new.join("Tessel"));
        if old_name.is_file() && fs::symlink_metadata(&new_name).is_err() {
            fs::rename(&old_name, &new_name)?;
        }
    }
    Ok(created)
}

/// `tessel-migrate --compositor`: always exits 0, so a login never stops here.
pub fn main() -> i32 {
    match migrate(&tessel_core::paths::config_home()) {
        Ok(created) => {
            for path in created {
                println!("tessel-migrate: created {} from the labwc configuration", path.display());
            }
        }
        Err(error) => eprintln!("tessel-migrate: {error}"),
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        // Inside the workspace's target/ (unit tests must not depend on TMPDIR).
        let dir = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../target/test-tmp")).join(format!("compositor-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    #[test]
    fn names_are_replaced_but_the_file_format_is_not() {
        let rc = "<labwc_config>\n<action name=\"Execute\" command=\"lab-sensible-terminal\"/>\n<action name=\"Execute\" command=\"labwc --reconfigure\"/>\n<promptCommand>labnag -m x</promptCommand>\n</labwc_config>\n";
        assert_eq!(replace_names(rc), "<labwc_config>\n<action name=\"Execute\" command=\"tessel-wc-terminal\"/>\n<action name=\"Execute\" command=\"tessel-wc --reconfigure\"/>\n<promptCommand>tessel-wc-nag -m x</promptCommand>\n</labwc_config>\n");
        let autostart = "# Begin labwc XDG session environment\nXDG_CURRENT_DESKTOP=wlroots:labwc\nkill -s HUP $LABWC_PID\nsystemctl --user start labwc-xdg-autostart.target\n. ~/.config/labwc/autostart.local\n";
        assert_eq!(replace_names(autostart), "# Begin tessel-wc XDG session environment\nXDG_CURRENT_DESKTOP=Tessel:wlroots\nkill -s HUP $TESSEL_WC_PID\nsystemctl --user start tessel-xdg-autostart.target\n. ~/.config/tessel-wc/autostart.local\n");
        for kept in ["mylabwc", "labwc_theme", "LABWC_", "LABWC_x", "labwcfg", "<labwc_config/>", "relabnag"] {
            assert_eq!(replace_names(kept), kept);
        }
        assert_eq!(replace_names("labwc"), "tessel-wc");
        assert_eq!(replace_names("é labwc é"), "é tessel-wc é");
    }

    #[test]
    fn the_labwc_configuration_is_copied_once_and_left_alone() {
        let config = temp("copy");
        write(&config.join("labwc/rc.xml"), "<labwc_config><core><gap>7</gap></core></labwc_config>\n");
        write(&config.join("labwc/autostart"), "labwc --reconfigure\n");
        write(&config.join("labwc/environment.d/90-local.env"), "TERMINAL=lab-sensible-terminal\n");
        fs::set_permissions(config.join("labwc/autostart"), fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(config.join("labwc/image.bin"), [0xff, 0xfe, b'l', b'a', b'b', b'w', b'c']).unwrap();
        write(&config.join("labwc-mimeapps.list"), "[Default Applications]\nimage/png=a.desktop;\n");
        write(&config.join("xdg-desktop-portal-wlr/labwc"), "[screencast]\nchooser_cmd=exec /usr/bin/tessel-capture-picker\n");
        write(&config.join("xdg-desktop-portal-wlr/wlroots"), "[screencast]\nmax_fps=72\n");
        let created = migrate(&config).unwrap();
        assert_eq!(created, [config.join("tessel-wc"), config.join("tessel-mimeapps.list"), config.join("xdg-desktop-portal-tessel")]);
        let read = |path: &str| fs::read_to_string(config.join(path)).unwrap();
        assert_eq!(read("tessel-wc/rc.xml"), "<labwc_config><core><gap>7</gap></core></labwc_config>\n");
        assert_eq!(read("tessel-wc/autostart"), "tessel-wc --reconfigure\n");
        assert_eq!(fs::metadata(config.join("tessel-wc/autostart")).unwrap().permissions().mode() & 0o777, 0o755);
        assert_eq!(read("tessel-wc/environment.d/90-local.env"), "TERMINAL=tessel-wc-terminal\n");
        assert_eq!(fs::read(config.join("tessel-wc/image.bin")).unwrap(), [0xff, 0xfe, b'l', b'a', b'b', b'w', b'c'], "not text: copied as it is");
        assert_eq!(read("tessel-mimeapps.list"), "[Default Applications]\nimage/png=a.desktop;\n");
        assert!(read("xdg-desktop-portal-tessel/Tessel").contains("tessel-capture-picker"));
        assert!(!config.join("xdg-desktop-portal-tessel/labwc").exists());
        assert_eq!(read("xdg-desktop-portal-tessel/wlroots"), "[screencast]\nmax_fps=72\n");
        // labwc's own files are as they were.
        assert_eq!(read("labwc/autostart"), "labwc --reconfigure\n");
        assert_eq!(read("labwc/environment.d/90-local.env"), "TERMINAL=lab-sensible-terminal\n");
        assert!(config.join("xdg-desktop-portal-wlr/labwc").is_file());
        // A second run, and later changes to labwc's files, change nothing.
        write(&config.join("labwc/rc.xml"), "<labwc_config/>\n");
        write(&config.join("tessel-wc/rc.xml"), "mine\n");
        assert!(migrate(&config).unwrap().is_empty());
        assert_eq!(read("tessel-wc/rc.xml"), "mine\n");
        fs::remove_dir_all(&config).unwrap();
    }

    #[test]
    fn nothing_to_copy_and_an_existing_configuration_are_both_left_alone() {
        let config = temp("none");
        assert!(migrate(&config).unwrap().is_empty());
        assert!(!config.join("tessel-wc").exists());
        write(&config.join("labwc/rc.xml"), "old\n");
        write(&config.join("tessel-wc/menu.xml"), "new\n");
        assert!(migrate(&config).unwrap().is_empty());
        assert!(!config.join("tessel-wc/rc.xml").exists(), "an existing tessel-wc directory gains nothing");
        fs::remove_dir_all(&config).unwrap();
    }
}
