//! The `ExecCondition=` of Tessel's user units that graphical-session.target wants
//! (tessel-clipboard, tessel-night-light): those units are enabled for every
//! session, so GNOME and Plasma reach them too, and the condition must skip them
//! there (issue #39). The condition runs here as systemd runs it: `$$` unescaped,
//! in the user manager's environment overlaid with the unit's `EnvironmentFile=`
//! (`~/.config/tessel-wc/environment`, which sets `XDG_CURRENT_DESKTOP=Tessel:wlroots`
//! in every session once Tessel ran).

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};

use common::*;

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Every user unit in the repository that `[Install]`s into graphical-session.target.
fn session_wanted_units() -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut dirs = vec![repo().join("data/units")];
    for component in fs::read_dir(repo().join("components")).unwrap() {
        let component = component.unwrap().path();
        dirs.push(component.clone());
        dirs.push(component.join("data"));
    }
    for dir in dirs {
        let Ok(entries) = fs::read_dir(&dir) else { continue };
        for entry in entries {
            let path = entry.unwrap().path();
            if path.extension().is_some_and(|e| e == "service") {
                let text = fs::read_to_string(&path).unwrap();
                if text.lines().any(|l| l.trim() == "WantedBy=graphical-session.target") {
                    found.push(path);
                }
            }
        }
    }
    found.sort();
    found
}

/// The shell script of a unit's `ExecCondition=/bin/sh -c '…'`, `$$` unescaped.
fn condition(unit: &Path) -> String {
    let text = fs::read_to_string(unit).unwrap();
    let lines: Vec<&str> = text.lines().filter_map(|l| l.strip_prefix("ExecCondition=")).collect();
    assert_eq!(lines.len(), 1, "{}: one ExecCondition", unit.display());
    let script = lines[0].strip_prefix("/bin/sh -c '").and_then(|s| s.strip_suffix('\'')).unwrap_or_else(|| panic!("{}", lines[0]));
    assert!(!script.contains('\''), "one quoted word");
    // systemd expands $NAME and ${NAME} itself: every $ the shell is to see is $$.
    assert!(!script.replace("$$", "").contains('$'), "unescaped $ in {}", unit.display());
    assert!(!script.contains('%'), "systemd specifier in {}", unit.display());
    script.replace("$$", "$")
}

/// `KEY=VALUE` lines of an environment file, as systemd's `EnvironmentFile=` reads them.
fn environment_file(text: &str) -> Vec<(String, String)> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#') && !l.starts_with(';'))
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.trim().to_owned(), v.trim().to_owned()))
        .collect()
}

/// A running process whose name (`/proc/PID/comm`) is `name`.
struct Process(Child);

impl Process {
    fn named(root: &Path, name: &str) -> Process {
        let sleep = ["/usr/bin/sleep", "/bin/sleep"].into_iter().map(Path::new).find(|p| p.exists()).unwrap();
        let link = root.join(name);
        std::os::unix::fs::symlink(sleep, &link).unwrap();
        let process = Process(Command::new(&link).arg("60").spawn().unwrap());
        let comm = fs::read_to_string(format!("/proc/{}/comm", process.pid())).unwrap();
        assert_eq!(comm.trim_end(), name);
        process
    }

    fn pid(&self) -> String {
        self.0.id().to_string()
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// A process ID nothing runs under any more.
fn ended_pid() -> String {
    let mut child = Command::new("/bin/sh").arg("-c").arg("exit 0").spawn().unwrap();
    let pid = child.id().to_string();
    child.wait().unwrap();
    pid
}

/// Whether the condition lets the unit run, for this manager environment.
fn passes(script: &str, manager: &[(&str, &str)]) -> bool {
    let mut command = Command::new("/bin/sh");
    command.arg("-c").arg(script).env_clear().env("PATH", "/usr/bin:/bin");
    for (key, value) in manager {
        command.env(key, value);
    }
    for (key, value) in environment_file(&data("live-environment")) {
        command.env(key, value);
    }
    let output = command.output().unwrap();
    assert!(output.stderr.is_empty(), "{}", String::from_utf8_lossy(&output.stderr));
    match output.status.code() {
        Some(0) => true,
        // 1-254 skip the unit without marking it failed; 255 or a signal would fail it.
        Some(1..=254) => false,
        other => panic!("condition ended with {other:?}"),
    }
}

#[test]
fn every_unit_other_desktops_reach_has_the_same_condition() {
    let units = session_wanted_units();
    let names: Vec<String> = units.iter().map(|p| p.strip_prefix(repo()).unwrap().display().to_string()).collect();
    for expected in ["components/clipboard/tessel-clipboard.service", "data/units/tessel-clipboard.service", "data/units/tessel-night-light.service"] {
        assert!(names.iter().any(|n| n.ends_with(expected)), "{expected} in {names:?}");
    }
    let first = condition(&units[0]);
    for unit in &units {
        assert_eq!(condition(unit), first, "{}", unit.display());
        // The condition must not rely on what the environment file sets.
        assert!(!first.contains("XDG_CURRENT_DESKTOP"));
    }
}

#[test]
fn units_run_in_tessel_and_are_skipped_in_gnome_and_plasma() {
    let units = session_wanted_units();
    let script = condition(&units[0]);
    assert!(environment_file(&data("live-environment")).contains(&("XDG_CURRENT_DESKTOP".into(), "Tessel:wlroots".into())));
    let root = scratch("tessel-unit-conditions");
    let compositor = Process::named(&root, "tessel-wc");
    let other = Process::named(&root, "gnome-shell");
    let (tessel_pid, other_pid, ended) = (compositor.pid(), other.pid(), ended_pid());

    // Tessel through gdm: the session file's name is XDG_SESSION_DESKTOP; tessel-wc and
    // the session's autostart export TESSEL_WC_PID and the desktop names.
    assert!(passes(&script, &[("XDG_CURRENT_DESKTOP", "Tessel:wlroots"), ("XDG_SESSION_DESKTOP", "tessel"),
                              ("DESKTOP_SESSION", "tessel"), ("WAYLAND_DISPLAY", "wayland-1"), ("TESSEL_WC_PID", &tessel_pid)]));
    // Tessel through Tessel Login (greetd): the greeter sets XDG_SESSION_DESKTOP to the
    // session file's name too, and XDG_CURRENT_DESKTOP from DesktopNames.
    assert!(passes(&script, &[("XDG_CURRENT_DESKTOP", "Tessel:wlroots"), ("XDG_SESSION_DESKTOP", "tessel"),
                              ("XDG_SESSION_TYPE", "wayland"), ("TESSEL_WC_PID", &tessel_pid)]));
    // A display manager that names the session differently (sddm uses DesktopNames).
    assert!(passes(&script, &[("XDG_SESSION_DESKTOP", "Tessel:wlroots"), ("TESSEL_WC_PID", &tessel_pid)]));
    // No session name at all (started from a console).
    assert!(passes(&script, &[("TESSEL_WC_PID", &tessel_pid)]));

    // GNOME after a Tessel login: tessel-wc unset TESSEL_WC_PID when it exited, but
    // the environment file still says Tessel:wlroots.
    let gnome = [("XDG_CURRENT_DESKTOP", "GNOME"), ("XDG_SESSION_DESKTOP", "gnome"), ("DESKTOP_SESSION", "gnome"), ("WAYLAND_DISPLAY", "wayland-0")];
    assert!(!passes(&script, &gnome));
    // ... after a Tessel session that crashed: the PID left behind has ended, or is
    // now another program's.
    for stale in [&ended, &other_pid] {
        let mut manager = gnome.to_vec();
        manager.push(("TESSEL_WC_PID", stale));
        assert!(!passes(&script, &manager), "{stale}");
    }
    // Plasma (sddm), also after a Tessel login.
    let plasma = [("XDG_CURRENT_DESKTOP", "KDE"), ("XDG_SESSION_DESKTOP", "KDE"), ("DESKTOP_SESSION", "plasma"), ("KDE_FULL_SESSION", "true")];
    assert!(!passes(&script, &plasma));
    let mut crashed = plasma.to_vec();
    crashed.push(("TESSEL_WC_PID", &ended));
    assert!(!passes(&script, &crashed));
    // Values that are not a process ID are never used in a path.
    for odd in ["", "self", "../1", "1/../self", " 1", "-1"] {
        assert!(!passes(&script, &[("TESSEL_WC_PID", odd)]), "{odd:?}");
    }
    drop((compositor, other));
    let _ = fs::remove_dir_all(&root);
}
