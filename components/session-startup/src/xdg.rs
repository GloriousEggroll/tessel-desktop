//! Port of `configure_xdg_autostart.py`: tessel-wc's systemd-backed XDG application autostart.

use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::{Captures, Regex};

use crate::cli::{Parsed, Parser};
use crate::fsops::{self, Snapshot};
use crate::pystr::rstrip;
use crate::session::Error;

pub const TARGET: &str = "tessel-xdg-autostart.target";
/// The target unit itself (`data/units/`).
pub const TARGET_UNIT: &str = include_str!("../../../data/units/tessel-xdg-autostart.target");
pub const ENV_BEGIN: &str = "# Begin tessel-wc XDG session environment";
pub const ENV_END: &str = "# End tessel-wc XDG session environment";
pub const START_BEGIN: &str = "# Begin tessel-wc XDG application autostart";
pub const START_END: &str = "# End tessel-wc XDG application autostart";
pub const STOP_BEGIN: &str = "# Begin tessel-wc XDG session cleanup";
pub const STOP_END: &str = "# End tessel-wc XDG session cleanup";

pub const ENV_BLOCK: &str = r#"# Begin tessel-wc XDG session environment
# The targets of an earlier session can still be active: its compositor crashed,
# or its sign-out did not finish. Services wanted by graphical-session.target or
# graphical-session-pre.target would then not start in this session, so stop
# what is left first. This is done only when no other session can own it: this
# compositor is the one of a login session (not a window in another desktop),
# and that is this user's only session on a screen. In doubt, nothing is stopped.
(
    tessel_targets="tessel-xdg-autostart.target tessel-wc-session.target graphical-session.target graphical-session-pre.target"
    tessel_active=
    for unit in graphical-session.target graphical-session-pre.target; do
        case "$(timeout 5 systemctl --user show --property=ActiveState --value "$unit" 2>/dev/null)" in
            active|activating|deactivating|reloading) tessel_active=1 ;;
        esac
    done
    [ -n "$tessel_active" ] && [ -n "${XDG_SESSION_ID:-}" ] && [ -n "${TESSEL_WC_PID:-}" ] || exit 0
    proc="/proc/$TESSEL_WC_PID"
    grep -q "/session-$XDG_SESSION_ID\.scope" "$proc/cgroup" 2>/dev/null || exit 0
    [ -r "$proc/environ" ] || exit 0
    if tr '\0' '\n' < "$proc/environ" | grep -qE '^(WAYLAND_DISPLAY|DISPLAY)=.'; then exit 0; fi
    sessions=$(timeout 5 loginctl show-user "$(id -u)" --property=Sessions --value 2>/dev/null)
    case " $sessions " in *" $XDG_SESSION_ID "*) ;; *) exit 0 ;; esac
    for session in $sessions; do
        [ "$session" = "$XDG_SESSION_ID" ] && continue
        # A session that has ended is gone, or "closing" while a program of it runs.
        # One started from a text console (Type=tty) has a seat; an SSH login has none.
        properties=$(timeout 5 loginctl show-session "$session" --property=Type --property=Seat --property=State 2>/dev/null)
        case "$properties" in *State=closing*) continue ;; esac
        case "$properties" in *Type=wayland*|*Type=x11*|*Type=mir*|*Seat=seat*) exit 0 ;; esac
    done
    echo "tessel: stopping what an earlier session left running" >&2
    timeout 10 systemctl --user stop --job-mode=replace-irreversibly $tessel_targets && exit 0
    # Something does not stop. A stop that is still waiting for it would refuse
    # to let this session's targets start: give it up.
    for unit in $tessel_targets; do
        job=$(timeout 5 systemctl --user show --property=Job --value "$unit" 2>/dev/null)
        case "$job" in ''|0|*[!0-9]*) ;; *) timeout 5 systemctl --user cancel "$job" ;; esac
    done
) </dev/null
# The portal chooses its backends by the first desktop name with a
# portals.conf, and GIO its default applications the same way: Tessel comes
# first. A name left by another desktop (KDE, GNOME) would send screen capture
# to that desktop's backend, which cannot capture here: such a value is replaced.
case "${XDG_CURRENT_DESKTOP:-}" in
    Tessel|Tessel:wlroots) ;;
    *) XDG_CURRENT_DESKTOP=Tessel:wlroots ;;
esac
export XDG_CURRENT_DESKTOP
# Import the actual compositor session before regenerating autostart units.
# Services and the applications the dock starts get their environment from
# here, not from tessel-wc: the X11 cookie file (XAUTHORITY, set by tessel-wc when
# Xwayland has one) and the login session's identity are passed on when set.
dbus-update-activation-environment --systemd \
    DISPLAY WAYLAND_DISPLAY XDG_CURRENT_DESKTOP XDG_SESSION_TYPE PATH TESSEL_WC_PID \
    ${XDG_CONFIG_HOME+XDG_CONFIG_HOME} ${XDG_CONFIG_DIRS+XDG_CONFIG_DIRS} \
    ${XAUTHORITY+XAUTHORITY} ${XDG_SESSION_ID+XDG_SESSION_ID} \
    ${XDG_SESSION_CLASS+XDG_SESSION_CLASS} ${XDG_SESSION_DESKTOP+XDG_SESSION_DESKTOP} \
    ${XDG_SEAT+XDG_SEAT} ${XDG_VTNR+XDG_VTNR} ${DESKTOP_SESSION+DESKTOP_SESSION}
systemctl --user daemon-reload
# The user folders (Desktop, Documents, Downloads, Music, Pictures, ...), as
# GNOME and Plasma make them at sign-in. It is done here even where
# xdg-user-dirs.service is enabled (Fedora's presets enable it): that runs only
# when graphical-session-pre.target starts anew, and in the language of the
# systemd user manager, which can differ from this session's. When it runs after
# this, it finds the folders made. Existing folders are kept, and enabled=False
# in ~/.config/user-dirs.conf turns this off.
if command -v xdg-user-dirs-update >/dev/null 2>&1; then
    xdg-user-dirs-update >/dev/null 2>&1
fi
# End tessel-wc XDG session environment"#;
pub const START_BLOCK: &str = "# Begin tessel-wc XDG application autostart
# Wait for Tessel Dock's tray host before starting applications which only try
# to register their tray icon once. Type=notify makes this a readiness wait,
# even if Tessel Dock's start was already requested in the background above.
systemctl --user start tessel-dock.service
# The installed generator handles user overrides, Hidden, desktop filters,
# TryExec and Exec argument parsing. Active services are not launched twice.
systemctl --user --no-block start tessel-xdg-autostart.target
# End tessel-wc XDG application autostart";
pub const STOP_BLOCK: &str = r#"# Begin tessel-wc XDG session cleanup
# The list of open apps for the next sign-in is kept as it was before windows
# start to close.
systemctl --user stop tessel-session-apps.service >/dev/null 2>&1
# This session's X11 cookie and login identity must not reach the next one.
# Before the stop below, which can take long: the next session may have set its
# own by the time that ends.
systemctl --user unset-environment XAUTHORITY XDG_SESSION_ID XDG_SESSION_CLASS \
    XDG_SESSION_DESKTOP XDG_SEAT XDG_VTNR DESKTOP_SESSION
# Generated apps belong to graphical-session.target; stop them before the
# compositor exits so they do not carry over into the next desktop session.
# graphical-session-pre.target and tessel-wc-session.target end with it
# (systemd.special(7)), so the next session starts them again. tessel-wc keeps
# the display open until this is done, for a few seconds at most. The job mode
# keeps a program that asks for the desktop portal meanwhile from cancelling the
# stop: the portal's Requisite= on graphical-session.target would replace it, and
# the target would stay active into the next session.
systemctl --user stop --job-mode=replace-irreversibly tessel-xdg-autostart.target \
    tessel-wc-session.target graphical-session.target graphical-session-pre.target
# End tessel-wc XDG session cleanup"#;

/// Replace the managed block, or insert it before `before`, or append it.
pub fn block(text: &str, begin: &str, end: &str, content: &str, before: Option<&str>) -> Result<String, Error> {
    if text.contains(begin) || text.contains(end) {
        if text.matches(begin).count() != 1 || text.matches(end).count() != 1 {
            return Err(format!("Unexpected managed block: {begin}"));
        }
        if text.find(end) < text.find(begin) {
            return Err(format!("Reversed managed block: {begin}"));
        }
        let pattern = Regex::new(&format!("(?s){}.*?{}", regex::escape(begin), regex::escape(end))).unwrap();
        return Ok(pattern.replace_all(text, regex::NoExpand(content)).into_owned());
    }
    if let Some(before) = before.filter(|before| !before.is_empty() && text.contains(before)) {
        return Ok(text.replacen(before, &format!("{content}\n\n{before}"), 1));
    }
    Ok(format!("{}\n\n{content}\n", rstrip(text)))
}

static DESKTOP_LINE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)^XDG_CURRENT_DESKTOP=([^\n]*)").unwrap());

/// The desktop names of this session for a given `XDG_CURRENT_DESKTOP`:
/// `Tessel` first (the portal and GIO choose by the first name they know), then
/// `wlroots`. Any other value, such as another desktop's name, which would
/// select that desktop's portal backends, becomes `Tessel:wlroots`.
pub fn session_desktop(value: &str) -> String {
    if matches!(value, "Tessel" | "Tessel:wlroots") { value.to_owned() } else { "Tessel:wlroots".into() }
}

pub fn desktop_identity(text: &str) -> String {
    if DESKTOP_LINE.is_match(text) {
        return DESKTOP_LINE
            .replace_all(text, |caps: &Captures| {
                format!("XDG_CURRENT_DESKTOP={}", session_desktop(&caps[1]))
            })
            .into_owned();
    }
    format!("{}\nXDG_CURRENT_DESKTOP=Tessel:wlroots\n", rstrip(text))
}

static ENTRY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)^\[Desktop Entry\][ \t]*\n").unwrap());
static ONLY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)^OnlyShowIn=([^\n]*)").unwrap());
static ONLY_LINE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)^OnlyShowIn=[^\n]*\n?").unwrap());
static HIDDEN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)^Hidden=[^\n]*").unwrap());
static NOT_SHOW: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)^NotShowIn=([^\n]*)").unwrap());

/// End of the group body: the first line start holding `[`, else the end (`(?=^\[|\Z)`).
fn group_end(text: &str, start: usize) -> usize {
    let bytes = text.as_bytes();
    (start..text.len())
        .find(|&index| bytes[index] == b'[' && (index == 0 || bytes[index - 1] == b'\n'))
        .unwrap_or(text.len())
}

/// Keep a replaced app's autostart entry available in other desktops.
pub fn exclude_labwc(text: &str) -> Result<String, Error> {
    let header = ENTRY.find(text).ok_or("Missing Desktop Entry group")?;
    let (start, end) = (header.end(), group_end(text, header.end()));
    let mut group = text[start..end].to_owned();
    if let Some(caps) = ONLY.captures(&group) {
        // OnlyShowIn and NotShowIn may not coexist. Remove only Tessel from
        // an allowlist. An empty allowlist is treated as unfiltered by some
        // launchers, so use Hidden when Tessel was its sole allowed desktop.
        let allowed = caps[1].to_owned();
        let existing: Vec<&str> = allowed.split(';').filter(|x| !x.is_empty()).collect();
        let values: Vec<&str> = existing.iter().copied().filter(|x| *x != "Tessel").collect();
        if values.contains(&"wlroots") {
            return Err("Review OnlyShowIn=wlroots: it also matches the Tessel session".into());
        }
        if !values.is_empty() {
            let line = format!("OnlyShowIn={};", values.join(";"));
            group = Regex::new(r"(?m)^OnlyShowIn=[^\n]*").unwrap().replace_all(&group, regex::NoExpand(&line)).into_owned();
        } else if !existing.is_empty() {
            group = ONLY_LINE.replace_all(&group, "").into_owned();
            if HIDDEN.is_match(&group) {
                group = HIDDEN.replace_all(&group, "Hidden=true").into_owned();
            } else {
                group = format!("{}\nHidden=true\n", rstrip(&group));
            }
        } else {
            group = ONLY_LINE.replace_all(&group, "").into_owned();
            group = format!("{}\nNotShowIn=Tessel;\n", rstrip(&group));
        }
    } else if NOT_SHOW.is_match(&group) {
        group = NOT_SHOW
            .replace_all(&group, |caps: &Captures| {
                let mut values: Vec<&str> = caps.get(1).unwrap().as_str().split(';').filter(|x| !x.is_empty()).collect();
                if !values.contains(&"Tessel") {
                    values.push("Tessel");
                }
                format!("NotShowIn={};", values.join(";"))
            })
            .into_owned();
    } else {
        group = format!("{}\nNotShowIn=Tessel;\n", rstrip(&group));
    }
    Ok(format!("{}{group}{}", &text[..start], &text[end..]))
}

pub type FileEntry = (PathBuf, Vec<u8>, u32);

pub fn plan(home: &Path, config_dirs: Option<Vec<PathBuf>>) -> Result<Vec<FileEntry>, Error> {
    let config = home.join(".config");
    let startup = config.join("tessel-wc/autostart");
    let mut text = fsops::read_text(&startup)?;
    let anchor = "# Keep systemd's graphical session active for desktop portals.";
    if !text.contains(ENV_BEGIN) && !text.contains(anchor) {
        return Err("Review the startup script: expected session anchor was not found".into());
    }
    text = block(&text, ENV_BEGIN, ENV_END, ENV_BLOCK, Some(anchor))?;
    text = block(&text, START_BEGIN, START_END, START_BLOCK, None)?;
    let shutdown = config.join("tessel-wc/shutdown");
    let environment = config.join("tessel-wc/environment");
    let mut changes = vec![(startup, text.into_bytes(), 0o755)];
    // A new user has neither of these yet.
    let read_if_exists = |path: &Path| if path.exists() { fsops::read_text(path) } else { Ok(String::new()) };
    let shutdown_text = block(&read_if_exists(&shutdown)?, STOP_BEGIN, STOP_END, STOP_BLOCK, None)?;
    changes.push((shutdown, shutdown_text.into_bytes(), 0o755));
    let environment_text = desktop_identity(&read_if_exists(&environment)?);
    changes.push((environment, environment_text.into_bytes(), 0o644));
    changes.push((config.join("systemd/user").join(TARGET), TARGET_UNIT.as_bytes().to_vec(), 0o644));
    let config_dirs = config_dirs.unwrap_or_else(|| {
        std::env::var("XDG_CONFIG_DIRS")
            .unwrap_or_else(|_| "/etc/xdg".into())
            .split(':')
            .filter(|p| !p.is_empty())
            .map(PathBuf::from)
            .collect()
    });
    for name in ["nm-applet.desktop", "blueman.desktop"] {
        let destination = config.join("autostart").join(name);
        let found = std::iter::once(config.clone())
            .chain(config_dirs.iter().cloned())
            .map(|dir| dir.join("autostart").join(name))
            .find(|path| path.is_file());
        if let Some(found) = found {
            changes.push((destination, exclude_labwc(&fsops::read_text(&found)?)?.into_bytes(), 0o644));
        }
    }
    Ok(changes)
}

pub fn parser(prog: &str) -> Parser {
    let usage = format!("usage: {prog} [-h] [--apply]");
    let help = format!(
        "{usage}\n\nPreview or install tessel-wc's systemd-backed XDG application autostart.\n\noptions:\n  -h, --help  show this help message and exit\n  --apply\n"
    );
    Parser { usage, help, flags: &["--apply"], exclusive: false }
}

pub fn main(args: &[String], prog: &str, home: &Path) -> Result<i32, Error> {
    let apply = match parser(prog).parse(prog, args) {
        Parsed::Exit(code) => return Ok(code),
        Parsed::Flags(flags) => flags.contains("--apply"),
    };
    let mut changes: Vec<(PathBuf, Vec<u8>, u32, Snapshot)> = Vec::new();
    for (path, data, mut mode) in plan(home, None)? {
        let original = fsops::snapshot(&path)?;
        if let Some((_, original_mode)) = &original {
            mode = *original_mode;
        }
        if original.as_ref() == Some(&(data.clone(), mode)) {
            continue;
        }
        let old = match &original {
            Some((bytes, _)) => crate::pystr::decode(bytes)?,
            None => String::new(),
        };
        let new = crate::pystr::decode(&data)?;
        print!("{}", crate::difflib::file_diff(&old, &new, &path.display().to_string()));
        changes.push((path, data, mode, original));
    }
    println!("{} files prepared; applies on the next tessel-wc login.", changes.len());
    if !apply || changes.is_empty() {
        return Ok(0);
    }
    let backup = home.join(".local/state/tessel/backups").join(fsops::timestamp("xdg-autostart-"));
    let mut written: Vec<(PathBuf, Snapshot)> = Vec::new();
    let result = (|| -> Result<(), Error> {
        for (path, data, mode, original) in &changes {
            if &fsops::snapshot(path)? != original {
                return Err(format!("File changed during installation: {}", path.display()));
            }
            if let Some((bytes, original_mode)) = original {
                fsops::atomic_write(&backup.join(fsops::relative_to(path, home)?), bytes, *original_mode)?;
            }
            fsops::atomic_write(path, data, *mode)?;
            written.push((path.clone(), original.clone()));
        }
        for name in ["autostart", "shutdown"] {
            fsops::run(&["sh", "-n", &home.join(".config/tessel-wc").join(name).display().to_string()], true, None)?;
        }
        for (path, data, _, _) in &changes {
            if &fsops::read_bytes(path)? != data {
                return Err("Installed file verification failed".into());
            }
        }
        Ok(())
    })();
    if let Err(error) = result {
        for (path, original) in written.iter().rev() {
            match original {
                Some((data, mode)) => fsops::atomic_write(path, data, *mode)?,
                None => fsops::unlink_missing_ok(path)?,
            }
        }
        return Err(error);
    }
    println!("Installed. No running applications were started or stopped.");
    println!("Backup: {}", backup.display());
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_identity_preserves_portal_priority_and_is_idempotent() {
        let before = "# Session\nXDG_CURRENT_DESKTOP=wlroots\nOTHER=unchanged\n";
        let after = desktop_identity(before);
        assert!(after.contains("XDG_CURRENT_DESKTOP=Tessel:wlroots\n"));
        assert!(after.contains("OTHER=unchanged\n"));
        assert_eq!(desktop_identity(&after), after);
        assert_eq!(desktop_identity("A=1\n\n"), "A=1\nXDG_CURRENT_DESKTOP=Tessel:wlroots\n");
        // Another desktop's name would choose that desktop's portal backends, and so
        // would wlroots or labwc ahead of Tessel (the values of earlier releases).
        for foreign in ["KDE", "KDE:Tessel", "Tessel:KDE", "GNOME:Tessel:wlroots", "sway", "wlroots:labwc", "wlroots:Tessel", "labwc", ""] {
            assert_eq!(session_desktop(foreign), "Tessel:wlroots", "{foreign}");
        }
        for own in ["Tessel:wlroots", "Tessel"] {
            assert_eq!(session_desktop(own), own);
        }
        assert_eq!(desktop_identity("XDG_CURRENT_DESKTOP=KDE\n"), "XDG_CURRENT_DESKTOP=Tessel:wlroots\n");
    }

    #[test]
    fn invalid_managed_block_is_not_silently_overwritten() {
        for text in [ENV_BEGIN.to_owned(), ENV_END.to_owned(), format!("{ENV_END}\n{ENV_BEGIN}")] {
            assert!(block(&text, ENV_BEGIN, ENV_END, ENV_BLOCK, None).is_err(), "{text}");
        }
    }

    #[test]
    fn a_new_user_without_shutdown_or_environment_files_is_planned() {
        let home = std::env::temp_dir().join(format!("tessel-xdg-new-user-{}", std::process::id()));
        std::fs::create_dir_all(home.join(".config/tessel-wc")).unwrap();
        std::fs::write(home.join(".config/tessel-wc/autostart"), "# Keep systemd's graphical session active for desktop portals.\n").unwrap();
        let planned = plan(&home, Some(Vec::new()));
        std::fs::remove_dir_all(&home).unwrap();
        let shutdown = home.join(".config/tessel-wc/shutdown");
        let planned = planned.unwrap();
        let (_, text, _) = planned.iter().find(|(path, _, _)| *path == shutdown).unwrap();
        assert!(String::from_utf8_lossy(text).contains(STOP_BEGIN));
    }

    #[test]
    fn block_replaces_inserts_before_anchor_or_appends() {
        let text = format!("a\n{ENV_BEGIN}\nold\n{ENV_END}\nb\n");
        assert_eq!(block(&text, ENV_BEGIN, ENV_END, "NEW $1 \\", None).unwrap(), "a\nNEW $1 \\\nb\n");
        assert_eq!(block("x\nANCHOR\n", ENV_BEGIN, ENV_END, "C", Some("ANCHOR")).unwrap(), "x\nC\n\nANCHOR\n");
        assert_eq!(block("x\n\n", ENV_BEGIN, ENV_END, "C", None).unwrap(), "x\n\nC\n");
    }

    #[test]
    fn app_exclusion_preserves_other_desktops_and_action_groups() {
        let original = "[Desktop Entry]\nType=Application\nName=Example\nExec=example\nNotShowIn=KDE;GNOME;\n\n[Desktop Action Open]\nName=Open\nExec=example --open\n";
        let updated = exclude_labwc(original).unwrap();
        assert!(updated.contains("NotShowIn=KDE;GNOME;Tessel;\n"));
        assert!(updated.ends_with("[Desktop Action Open]\nName=Open\nExec=example --open\n"));
        assert_eq!(exclude_labwc(&updated).unwrap(), updated);
        let restricted = exclude_labwc("[Desktop Entry]\nOnlyShowIn=Tessel;KDE;\n").unwrap();
        assert!(restricted.contains("OnlyShowIn=KDE;\n"));
        assert!(!restricted.contains("NotShowIn="));
        let labwc_only = exclude_labwc("[Desktop Entry]\nOnlyShowIn=Tessel;\n").unwrap();
        assert!(labwc_only.contains("Hidden=true\n"));
        assert!(!labwc_only.contains("OnlyShowIn="));
        let unfiltered = exclude_labwc("[Desktop Entry]\nOnlyShowIn=;\n").unwrap();
        assert!(unfiltered.contains("NotShowIn=Tessel;\n"));
        assert!(!unfiltered.contains("Hidden=true"));
        assert!(exclude_labwc("[Desktop Entry]\nOnlyShowIn=wlroots;\n").is_err());
        assert!(exclude_labwc("Name=x\n").is_err());
    }
}
