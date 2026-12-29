//! Shell pieces the port keeps verbatim: the tessel-action dispatcher
//! (ActionScriptTests of test_configure_session.py) and the generated ENV/START blocks
//! (test_configure_xdg_autostart.py). All external commands are logging fakes on PATH.

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use common::*;
use tessel_session_startup::{session, xdg};

struct Action {
    root: PathBuf,
    bin: PathBuf,
    log: PathBuf,
    home: PathBuf,
}

fn action() -> Option<Action> {
    suite_root()?;
    let root = scratch("suite-action-test");
    let bin = root.join("bin");
    fs::create_dir_all(&bin).unwrap();
    let home = root.join("home");
    fs::create_dir_all(home.join(".config/waybar/scripts")).unwrap();
    Some(Action { log: root.join("log"), bin, home, root })
}

impl Action {
    fn tool(&self, name: &str) {
        let path = self.bin.join(name);
        fs::write(&path, format!("#!/bin/sh\necho \"{name} $*\" >> \"{}\"\n", self.log.display())).unwrap();
        chmod(&path, 0o755);
    }

    fn run(&self, args: &[&str], env: &[(&str, &str)]) -> Output {
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/bin/tessel-action");
        let mut command = Command::new("/bin/sh");
        command.arg(script).args(args).env_clear().env("HOME", &self.home).env("PATH", format!("{}:/usr/bin:/bin", self.bin.display()));
        for (key, value) in env {
            command.env(key, value);
        }
        command.output().unwrap()
    }

    fn log(&self) -> String {
        fs::read_to_string(&self.log).unwrap_or_default()
    }
}

#[test]
fn media_keys_use_playerctl() {
    let Some(t) = action() else { return };
    t.tool("playerctl");
    // The player comes from the session bus: list one that is playing.
    let gdbus = t.bin.join("gdbus");
    fs::write(&gdbus, "#!/bin/sh\ncase \"$*\" in\n  *ListNames*) echo \"(['org.freedesktop.DBus', 'org.mpris.MediaPlayer2.spotify'],)\" ;;\n  *PlaybackStatus*) echo \"(<'Playing'>,)\" ;;\nesac\n").unwrap();
    chmod(&gdbus, 0o755);
    t.run(&["next"], &[("XDG_RUNTIME_DIR", t.home.to_str().unwrap())]);
    assert_eq!(t.log(), "playerctl --player=spotify next\n");
}

#[test]
fn terminal_skips_a_missing_configured_terminal() {
    let Some(t) = action() else { return };
    t.tool("ptyxis");
    t.run(&["terminal"], &[("TERMINAL", "missing-terminal")]);
    assert_eq!(t.log(), "ptyxis \n");
}

#[test]
fn terminal_honours_configured_terminal_with_arguments() {
    let Some(t) = action() else { return };
    t.tool("footclient");
    t.run(&["terminal"], &[("TERMINAL", "footclient --title Shell")]);
    assert_eq!(t.log(), "footclient --title Shell\n");
}

#[test]
fn actions_run_the_installed_tessel_program() {
    let Some(t) = action() else { return };
    let lib = t.home.join(".local/lib/tessel");
    for name in ["tessel-session", "tessel-settings"] {
        write(&lib.join(name), &format!("#!/bin/sh\necho \"{name} $*\" >> \"{}\"\n", t.log.display()));
        chmod(&lib.join(name), 0o755);
    }
    t.run(&["session-menu"], &[]);
    t.run(&["shortcuts"], &[]);
    assert_eq!(t.log(), "tessel-session --menu\ntessel-settings --shortcuts\n");
    let _ = &t.root;
}

#[test]
fn files_opens_home_in_the_default_file_manager_else_tessel_files() {
    let Some(t) = action() else { return };
    t.tool("gio");
    t.run(&["files"], &[]);
    assert_eq!(t.log(), format!("gio open {}\n", t.home.display()));
    // No default app for folders (gio fails): Tessel Files.
    let _ = fs::remove_file(&t.log);
    write(&t.bin.join("gio"), &format!("#!/bin/sh\necho \"gio $*\" >> \"{}\"\nexit 1\n", t.log.display()));
    let lib = t.home.join(".local/lib/tessel");
    write(&lib.join("tessel-files"), &format!("#!/bin/sh\necho \"tessel-files $*\" >> \"{}\"\n", t.log.display()));
    chmod(&lib.join("tessel-files"), 0o755);
    let output = t.run(&["files"], &[]);
    assert_eq!(t.log(), format!("gio open {}\ntessel-files \n", t.home.display()), "{output:?}");
}

#[test]
fn settings_opens_global_settings() {
    let Some(t) = action() else { return };
    let lib = t.home.join(".local/lib/tessel");
    write(&lib.join("tessel-settings"), &format!("#!/bin/sh\necho \"tessel-settings $*\" >> \"{}\"\n", t.log.display()));
    chmod(&lib.join("tessel-settings"), 0o755);
    t.run(&["settings"], &[]);
    assert_eq!(t.log(), "tessel-settings \n");
    // Not installed in a Tessel folder: the one on PATH.
    fs::remove_file(lib.join("tessel-settings")).unwrap();
    let _ = fs::remove_file(&t.log);
    t.tool("tessel-settings");
    t.run(&["settings"], &[]);
    assert_eq!(t.log(), "tessel-settings \n");
}

/// Super+Shift+T (issue #114): Global Settings' full-screen snap layout editor.
#[test]
fn snap_editor_opens_the_snap_layout_editor() {
    let Some(t) = action() else { return };
    let lib = t.home.join(".local/lib/tessel");
    write(&lib.join("tessel-settings"), &format!("#!/bin/sh\necho \"tessel-settings $*\" >> \"{}\"\n", t.log.display()));
    chmod(&lib.join("tessel-settings"), 0o755);
    let output = t.run(&["snap-editor"], &[]);
    assert_eq!(t.log(), "tessel-settings --snap-editor\n", "{output:?}");
    fs::remove_file(lib.join("tessel-settings")).unwrap();
    let _ = fs::remove_file(&t.log);
    t.tool("tessel-settings");
    t.run(&["snap-editor"], &[]);
    assert_eq!(t.log(), "tessel-settings --snap-editor\n");
}

#[test]
fn lock_starts_the_lock_unit() {
    let Some(t) = action() else { return };
    let output = t.run(&["lock"], &[]);
    // systemctl is called by absolute path in the lock launcher only; the action uses PATH.
    t.tool("systemctl");
    t.run(&["lock"], &[]);
    assert_eq!(t.log(), "systemctl --user start tessel-lock.service\n", "{output:?}");
}

#[test]
fn volume_keys_run_tessel_audio_else_wpctl() {
    let Some(t) = action() else { return };
    let lib = t.home.join(".local/lib/tessel");
    write(&lib.join("tessel-audio"), &format!("#!/bin/sh\necho \"tessel-audio $*\" >> \"{}\"\n", t.log.display()));
    chmod(&lib.join("tessel-audio"), 0o755);
    for name in ["volume-up", "volume-down", "fine-volume-up", "fine-volume-down", "toggle-mute"] {
        t.run(&[name], &[]);
    }
    assert_eq!(t.log(), "tessel-audio --volume-up\ntessel-audio --volume-down\ntessel-audio --fine-volume-up\n\
                         tessel-audio --fine-volume-down\ntessel-audio --toggle-mute\n");
    // Without Tessel Audio: wpctl, 1 % for the fine keys (Shift+volume keys, issue #72).
    fs::remove_file(lib.join("tessel-audio")).unwrap();
    let _ = fs::remove_file(&t.log);
    t.tool("wpctl");
    for name in ["volume-up", "fine-volume-up", "fine-volume-down"] {
        t.run(&[name], &[]);
    }
    assert_eq!(t.log(), "wpctl set-volume -l 1.0 @DEFAULT_AUDIO_SINK@ 5%+\nwpctl set-volume -l 1.0 @DEFAULT_AUDIO_SINK@ 1%+\n\
                         wpctl set-volume @DEFAULT_AUDIO_SINK@ 1%-\n");
}

#[test]
fn unknown_action_fails() {
    let Some(t) = action() else { return };
    let output = t.run(&["nonsense"], &[]);
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(String::from_utf8_lossy(&output.stderr), "usage: tessel-action ACTION\n");
}

fn stub(bin: &Path, name: &str, body: &str) {
    let path = bin.join(name);
    fs::write(&path, body).unwrap();
    chmod(&path, 0o755);
}

#[test]
fn shell_imports_optional_xdg_paths_only_when_set_before_reload() {
    let root = scratch("tessel-wc-xdg-env");
    let bin = root.join("bin");
    fs::create_dir_all(&bin).unwrap();
    let log = root.join("commands.log");
    for name in ["dbus-update-activation-environment", "systemctl", "xdg-user-dirs-update"] {
        stub(&bin, name, &format!("#!/bin/sh\necho \"{name}|$*|$XDG_CURRENT_DESKTOP\" >> \"{}\"\n", log.display()));
    }
    for optional in [false, true] {
        let _ = fs::remove_file(&log);
        let mut command = Command::new("sh");
        command.arg("-c").arg(xdg::ENV_BLOCK).env_clear().env("PATH", format!("{}:/usr/bin:/bin", bin.display())).env("XDG_CURRENT_DESKTOP", "wlroots");
        // The X11 cookie file and the login session's identity, also only when set.
        let session = ["XAUTHORITY", "XDG_SESSION_ID", "XDG_SESSION_CLASS", "XDG_SESSION_DESKTOP", "XDG_SEAT", "XDG_VTNR", "DESKTOP_SESSION"];
        if optional {
            command.env("XDG_CONFIG_HOME", root.join("config")).env("XDG_CONFIG_DIRS", root.join("system"));
            for name in session {
                command.env(name, "value");
            }
        }
        let output = command.output().unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        // The fake manager has no target active: nothing is stopped.
        let calls: Vec<Vec<String>> = fs::read_to_string(&log).unwrap().lines().filter(|l| !l.starts_with(ACTIVE_STATE))
            .map(|l| l.split('|').map(str::to_owned).collect()).collect();
        assert_eq!(calls.iter().map(|c| c[0].as_str()).collect::<Vec<_>>(),
                   ["dbus-update-activation-environment", "systemctl", "xdg-user-dirs-update"]);
        assert_eq!(calls[0][2], "Tessel:wlroots");
        assert_eq!(calls[1][1], "--user daemon-reload");
        // The user folders are made in the session itself, with no arguments (issues #35, #91).
        assert_eq!(calls[2][1], "");
        for name in ["XDG_CONFIG_HOME", "XDG_CONFIG_DIRS"].into_iter().chain(session) {
            assert_eq!(calls[0][1].split(' ').any(|w| w == name), optional, "{name}");
        }
    }
}

/// The folders are made in this session's language, whether xdg-user-dirs.service is enabled
/// or not: the unit runs only when graphical-session-pre.target starts anew, and with the
/// systemd user manager's language (issue #91).
#[test]
fn shell_makes_user_folders_even_where_xdg_user_dirs_service_is_enabled() {
    let root = scratch("tessel-wc-xdg-user-dirs-unit");
    let bin = root.join("bin");
    fs::create_dir_all(&bin).unwrap();
    let log = root.join("commands.log");
    // Every query of the fake systemctl succeeds, is-enabled too.
    for name in ["dbus-update-activation-environment", "systemctl", "xdg-user-dirs-update"] {
        stub(&bin, name, &format!("#!/bin/sh\necho \"{name}|$*|$LANG\" >> \"{}\"\n", log.display()));
    }
    let output = Command::new("/bin/sh").arg("-c").arg(xdg::ENV_BLOCK).env_clear().env("PATH", &bin).env("LANG", "fr_FR.UTF-8").output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let log = fs::read_to_string(&log).unwrap();
    assert!(log.ends_with("\nsystemctl|--user daemon-reload|fr_FR.UTF-8\nxdg-user-dirs-update||fr_FR.UTF-8\n"), "{log}");
}

/// Without xdg-user-dirs installed the block still succeeds and runs nothing else.
#[test]
fn shell_runs_without_xdg_user_dirs() {
    let root = scratch("tessel-wc-xdg-no-user-dirs");
    let bin = root.join("bin");
    fs::create_dir_all(&bin).unwrap();
    let log = root.join("commands.log");
    for name in ["dbus-update-activation-environment", "systemctl"] {
        stub(&bin, name, &format!("#!/bin/sh\necho \"{name}\" >> \"{}\"\n", log.display()));
    }
    // Only the stubs on PATH: the real xdg-user-dirs-update (if any) is out of reach.
    let output = Command::new("/bin/sh").arg("-c").arg(xdg::ENV_BLOCK).env_clear().env("PATH", &bin).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert!(fs::read_to_string(&log).unwrap().ends_with("dbus-update-activation-environment\nsystemctl\n"));
}

/// How the block asks the (fake) systemctl whether an earlier session's target is active.
const ACTIVE_STATE: &str = "systemctl|--user show --property=ActiveState";
const TARGETS: &str = "tessel-xdg-autostart.target tessel-wc-session.target graphical-session.target graphical-session-pre.target";

/// A sign-in after a session whose targets were left active (issue #79).
struct Leftover {
    /// graphical-session.target's state.
    state: &'static str,
    /// The login session of this compositor, and the control group it runs in.
    session: &'static str,
    cgroup: &'static str,
    /// What the compositor was started with.
    environ: &'static str,
    /// loginctl's sessions of the user: (id, properties).
    sessions: &'static [(&'static str, &'static str)],
    /// The stop does not finish.
    stuck: bool,
}

const LEFTOVER: Leftover = Leftover {
    state: "active",
    session: "6",
    cgroup: "0::/user.slice/user-1000.slice/session-6.scope\n",
    environ: "HOME=/home/user\0XDG_SESSION_ID=6\0",
    sessions: &[("7", "Type=unspecified\nSeat=\nState=active"), ("6", "Type=wayland\nSeat=seat0\nState=active")],
    stuck: false,
};

/// The systemctl calls that change something before the session's environment is imported.
fn stopped_at_sign_in(case: &Leftover) -> Vec<String> {
    let root = scratch("tessel-wc-leftover-session");
    let bin = root.join("bin");
    fs::create_dir_all(&bin).unwrap();
    let log = root.join("commands.log");
    write(&root.join("proc/4242/cgroup"), case.cgroup);
    write(&root.join("proc/4242/environ"), case.environ);
    for (id, properties) in case.sessions {
        write(&root.join("sessions").join(id), &format!("{properties}\n"));
    }
    let ids = case.sessions.iter().map(|(id, _)| *id).collect::<Vec<_>>().join(" ");
    stub(&bin, "loginctl", &format!("#!/bin/sh\ncase $1 in show-user) echo '{ids}' ;; show-session) cat '{}/sessions/'\"$2\" ;; esac\n", root.display()));
    stub(&bin, "systemctl", &format!(
        "#!/bin/sh\necho \"systemctl|$*\" >> '{}'\ncase \"$*\" in *ActiveState*graphical-session.target) echo {} ;; *ActiveState*) echo inactive ;; *Job*pre.target) echo 0 ;; *Job*) echo 17 ;; *' stop '*) exit {} ;; esac\n",
        log.display(), case.state, if case.stuck { 124 } else { 0 }));
    stub(&bin, "dbus-update-activation-environment", &format!("#!/bin/sh\necho import >> '{}'\n", log.display()));
    stub(&bin, "xdg-user-dirs-update", "#!/bin/sh\n");
    let output = Command::new("/bin/sh").arg("-c").arg(xdg::ENV_BLOCK.replace("/proc/", &format!("{}/proc/", root.display())))
        .env_clear().env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .env("XDG_SESSION_ID", case.session).env("TESSEL_WC_PID", "4242").output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let log = fs::read_to_string(&log).unwrap();
    let (before, after) = log.split_once("import\n").expect("the environment is imported in every case");
    assert_eq!(after, "systemctl|--user daemon-reload\n");
    before.lines().filter(|l| !l.contains(" show ")).map(|l| l.trim_start_matches("systemctl|--user ").to_owned()).collect()
}

#[test]
fn sign_in_stops_the_targets_an_earlier_session_left_active() {
    let stop = format!("stop --job-mode=replace-irreversibly {TARGETS}");
    assert_eq!(stopped_at_sign_in(&LEFTOVER), [stop.clone()]);
    // Still stopping: wait for it.
    assert_eq!(stopped_at_sign_in(&Leftover { state: "deactivating", ..LEFTOVER }), [stop.clone()]);
    // Programs of the ended session still run; an SSH login.
    assert_eq!(stopped_at_sign_in(&Leftover {
        sessions: &[("3", "Type=wayland\nSeat=seat0\nState=closing"), ("4", "Type=tty\nSeat=\nState=active"), ("6", "Type=wayland\nSeat=seat0\nState=active")],
        ..LEFTOVER
    }), [stop.clone()]);
    // A program that does not stop: the targets' pending stops are given up, so that they can start.
    assert_eq!(stopped_at_sign_in(&Leftover { stuck: true, ..LEFTOVER }), [stop.as_str(), "cancel 17", "cancel 17", "cancel 17"]);
}

#[test]
fn sign_in_stops_nothing_that_another_session_may_own() {
    let own = ("6", "Type=wayland\nSeat=seat0\nState=active");
    let cases = [
        ("a clean start", Leftover { state: "inactive", ..LEFTOVER }),
        ("the manager does not answer", Leftover { state: "", ..LEFTOVER }),
        ("a window in another desktop", Leftover { environ: "HOME=/home/user\0WAYLAND_DISPLAY=wayland-0\0", ..LEFTOVER }),
        ("a window in an X11 desktop", Leftover { environ: "DISPLAY=:0\0", ..LEFTOVER }),
        ("started from a desktop's terminal", Leftover { cgroup: "0::/user.slice/user-1000.slice/user@1000.service/app.slice/app-foot.scope\n", ..LEFTOVER }),
        ("another session's number", Leftover { cgroup: "0::/user.slice/user-1000.slice/session-61.scope\n", ..LEFTOVER }),
        ("no login session", Leftover { session: "", ..LEFTOVER }),
        ("logind does not know the session", Leftover { sessions: &[], ..LEFTOVER }),
    ];
    for (name, case) in cases {
        assert_eq!(stopped_at_sign_in(&case), [] as [String; 0], "{name}");
    }
    let others: [&'static [(&str, &str)]; 4] = [
        &[("3", "Type=wayland\nSeat=seat0\nState=online"), ("6", "Type=wayland\nSeat=seat0\nState=active")],
        &[("3", "Type=x11\nSeat=seat0\nState=online"), ("6", "Type=wayland\nSeat=seat0\nState=active")],
        // Remote desktop: no seat.
        &[("6", "Type=wayland\nSeat=seat0\nState=active"), ("9", "Type=wayland\nSeat=\nState=active")],
        // A compositor started from a text console.
        &[("3", "Type=tty\nSeat=seat0\nState=online"), ("6", "Type=wayland\nSeat=seat0\nState=active")],
    ];
    for sessions in others {
        assert!(sessions.contains(&own));
        assert_eq!(stopped_at_sign_in(&Leftover { sessions, ..LEFTOVER }), [] as [String; 0], "{sessions:?}");
    }
}

/// Sign-out: the app list is frozen first; the login identity is gone before the stop, which can
/// end when the next session has set its own; the stop cannot be cancelled (issue #79).
#[test]
fn sign_out_stops_the_session_irreversibly_and_last() {
    let root = scratch("tessel-wc-xdg-stop");
    let bin = root.join("bin");
    fs::create_dir_all(&bin).unwrap();
    let log = root.join("commands.log");
    stub(&bin, "systemctl", &format!("#!/bin/sh\necho \"$*\" >> \"{}\"\n", log.display()));
    let output = Command::new("/bin/sh").arg("-c").arg(xdg::STOP_BLOCK).env_clear().env("PATH", &bin).output().unwrap();
    assert!(output.status.success() && output.stderr.is_empty(), "{output:?}");
    assert_eq!(fs::read_to_string(&log).unwrap().lines().collect::<Vec<_>>(), [
        "--user stop tessel-session-apps.service",
        "--user unset-environment XAUTHORITY XDG_SESSION_ID XDG_SESSION_CLASS XDG_SESSION_DESKTOP XDG_SEAT XDG_VTNR DESKTOP_SESSION",
        &format!("--user stop --job-mode=replace-irreversibly {TARGETS}"),
    ]);
}

/// A desktop name left by another desktop would choose that desktop's portal
/// backends (issue #20: KDE's, which cannot capture the screen under tessel-wc).
#[test]
fn shell_replaces_another_desktops_name() {
    let root = scratch("tessel-wc-xdg-desktop-name");
    let bin = root.join("bin");
    fs::create_dir_all(&bin).unwrap();
    let log = root.join("commands.log");
    for name in ["dbus-update-activation-environment", "systemctl", "xdg-user-dirs-update"] {
        stub(&bin, name, &format!("#!/bin/sh\necho \"{name}|$XDG_CURRENT_DESKTOP|${{IFS+set}}\" >> \"{}\"\n", log.display()));
    }
    for (before, after) in [(Some("KDE"), "Tessel:wlroots"), (Some("KDE:Tessel"), "Tessel:wlroots"), (Some("Tessel:GNOME"), "Tessel:wlroots"),
                            (Some("Tessel:wlroots"), "Tessel:wlroots"), (Some("wlroots:labwc"), "Tessel:wlroots"), (Some("Tessel"), "Tessel"),
                            (Some("wlroots"), "Tessel:wlroots"), (Some(""), "Tessel:wlroots"), (None, "Tessel:wlroots")] {
        let _ = fs::remove_file(&log);
        let mut command = Command::new("sh");
        // The block is sourced by tessel-wc's autostart: it must leave IFS and its own variables alone.
        command.arg("-c").arg(format!("{}\necho \"end|${{tessel_foreign_desktop-}}${{tessel_saved_ifs-}}${{tessel_desktop_name-}}|$(printf 'a b' | wc -w)\"", xdg::ENV_BLOCK))
            .env_clear().env("PATH", format!("{}:/usr/bin:/bin", bin.display()));
        if let Some(before) = before {
            command.env("XDG_CURRENT_DESKTOP", before);
        }
        let output = command.output().unwrap();
        assert!(output.status.success(), "{before:?}: {}", String::from_utf8_lossy(&output.stderr));
        let first = fs::read_to_string(&log).unwrap().lines().find(|l| l.starts_with("dbus-update")).unwrap().to_owned();
        assert_eq!(first.split('|').nth(1), Some(after), "{before:?}");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let mut words = "a b";
        let _ = &mut words;
        assert_eq!(stdout.trim().split('|').nth(1), Some(""), "{before:?}: helper variables are unset");
        let split: Vec<String> = Command::new("sh").arg("-c").arg(format!("{}\nset -- $TESSEL_WORDS; echo $#", xdg::ENV_BLOCK))
            .env_clear().env("PATH", format!("{}:/usr/bin:/bin", bin.display())).env("TESSEL_WORDS", "a b:c")
            .output().map(|o| String::from_utf8_lossy(&o.stdout).lines().map(str::to_owned).collect()).unwrap();
        assert_eq!(split.last().map(String::as_str), Some("2"), "word splitting is back to normal");
    }
}

#[test]
fn app_autostart_waits_for_dock_start_to_finish() {
    // Model a slow cold-start readiness handshake: a background start would let XDG apps
    // observe the missing tray watcher before the marker is written.
    let root = scratch("tessel-wc-xdg-start");
    let bin = root.join("bin");
    fs::create_dir_all(&bin).unwrap();
    let (ready, started) = (root.join("tray-ready"), root.join("apps-started"));
    stub(
        &bin,
        "systemctl",
        &format!(
            "#!/bin/sh\nfor last; do :; done\nif [ \"$last\" = tessel-dock.service ]; then sleep 0.15; touch \"{r}\"; else [ -e \"{r}\" ] || {{ echo 'Autostart raced the tray' >&2; exit 1; }}; touch \"{s}\"; fi\n",
            r = ready.display(),
            s = started.display()
        ),
    );
    let output = Command::new("sh").arg("-c").arg(xdg::START_BLOCK).env("PATH", format!("{}:/usr/bin:/bin", bin.display())).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert!(started.exists());
}

fn xdg_home(root: &Path) -> (PathBuf, PathBuf) {
    let home = root.join("home");
    let system = root.join("system");
    let labwc = home.join(".config/tessel-wc");
    write(&labwc.join("autostart"), "#!/bin/sh\n# Keep systemd's graphical session active for desktop portals.\nsystemctl --user start existing-session-helper.service\n");
    write(&labwc.join("shutdown"), "#!/bin/sh\nsystemctl --user stop existing-session-helper.service\n");
    write(&labwc.join("environment"), "XDG_CURRENT_DESKTOP=wlroots\nUNCHANGED=value\n");
    for name in ["nm-applet", "blueman"] {
        write(&system.join(format!("autostart/{name}.desktop")), &format!("[Desktop Entry]\nType=Application\nName={name}\nExec={name}\nNotShowIn=KDE;\n"));
    }
    (home, system)
}

fn invoke_xdg(home: &Path, system: &Path, bin: &Path, apply: bool) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_tessel-xdg-autostart"));
    if apply {
        command.arg("--apply");
    }
    command
        .env_clear()
        .env("HOME", home)
        .env("XDG_CONFIG_DIRS", system)
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .env("DESKTOP_SUITE_SOURCE", suite_root().unwrap())
        .output()
        .unwrap()
}

#[test]
fn xdg_preview_and_install_are_idempotent_and_do_not_activate_services() {
    if suite_root().is_none() {
        return;
    }
    let root = scratch("tessel-wc-xdg-config");
    let (home, system) = xdg_home(&root);
    let log = root.join("commands.log");
    let bin = fake_bin(&root, &["systemctl", "dbus-update-activation-environment", "tessel-wc"], &log);
    let before = tree(&home);
    let output = invoke_xdg(&home, &system, &bin, false);
    assert!(String::from_utf8_lossy(&output.stdout).contains("6 files prepared"));
    assert_eq!(tree(&home), before);
    let output = invoke_xdg(&home, &system, &bin, true);
    assert!(String::from_utf8_lossy(&output.stdout).contains("Installed."), "{}", String::from_utf8_lossy(&output.stderr));
    let installed = tree(&home);
    let output = invoke_xdg(&home, &system, &bin, true);
    assert!(String::from_utf8_lossy(&output.stdout).contains("0 files prepared"));
    assert_eq!(tree(&home), installed);
    assert!(!log.exists(), "no service command may run");
    let target = fs::read_to_string(home.join(".config/systemd/user/tessel-xdg-autostart.target")).unwrap();
    assert!(!target.contains("[Install]"));
    let startup = fs::read_to_string(home.join(".config/tessel-wc/autostart")).unwrap();
    assert!(startup.find("daemon-reload").unwrap() < startup.find("existing-session-helper.service").unwrap());
    assert!(startup.find("existing-session-helper.service").unwrap() < startup.find(xdg::START_BEGIN).unwrap());
    let shutdown = fs::read_to_string(home.join(".config/tessel-wc/shutdown")).unwrap();
    assert!(shutdown.find("existing-session-helper.service").unwrap() < shutdown.find(xdg::STOP_BEGIN).unwrap());
    assert!(shutdown.contains("stop --job-mode=replace-irreversibly tessel-xdg-autostart.target \\\n    tessel-wc-session.target graphical-session.target graphical-session-pre.target\n"));
    // The app list for the next sign-in is frozen before any window closes (issue #50).
    assert!(shutdown.find("stop tessel-session-apps.service").unwrap() < shutdown.find("stop --job-mode=").unwrap());
    assert!(shutdown.contains("unset-environment XAUTHORITY XDG_SESSION_ID"));
}

#[test]
fn xdg_failed_validation_restores_files_and_removes_new_target() {
    if suite_root().is_none() {
        return;
    }
    let root = scratch("tessel-wc-xdg-fail");
    let (home, system) = xdg_home(&root);
    // `sh -n` fails for every script, like the Python test's CalledProcessError.
    let bin = root.join("bin");
    fs::create_dir_all(&bin).unwrap();
    stub(&bin, "sh", "#!/bin/bash\nexit 2\n");
    let before = tree(&home);
    let output = invoke_xdg(&home, &system, &bin, true);
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stderr).contains("returned non-zero exit status 2."));
    let restored: std::collections::BTreeMap<_, _> =
        tree(&home).into_iter().filter(|(path, _)| !path.starts_with(".local/state/tessel/backups")).collect();
    assert_eq!(restored, before);
}

// ---- broken profiles ----------------------------------------------------------

/// A home whose ~/.profile sources a file that is gone, the way a leftover rustup line does,
/// and a stand-in for /etc/profile (the real one is not read).
fn broken_profile_home(root: &Path) -> (PathBuf, PathBuf) {
    let home = root.join("home");
    fs::create_dir_all(&home).unwrap();
    fs::write(home.join(".profile"), "export BEFORE_BROKEN=1\n. \"$HOME/.cargo/env\"\nexport AFTER_BROKEN=1\n").unwrap();
    let etc_profile = root.join("etc-profile");
    fs::write(&etc_profile, "export FROM_ETC=1\n").unwrap();
    (home, etc_profile)
}

fn profile_line(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).lines().find(|line| line.starts_with("profile ")).unwrap_or_default().to_owned()
}

#[test]
fn autostart_goes_on_after_a_broken_profile() {
    let root = scratch("broken-profile-autostart");
    let (home, etc_profile) = broken_profile_home(&root);
    let template = session::AUTOSTART_TEMPLATE.as_str();
    let end = template.find("tessel_source_profile \"$HOME/.profile\"\n").expect("the template reads ~/.profile");
    let script = template[..end].replace("/etc/profile", etc_profile.to_str().unwrap())
        + "tessel_source_profile \"$HOME/.profile\"\necho \"profile ${FROM_ETC:-} ${BEFORE_BROKEN:-} ${AFTER_BROKEN:-}\"\n";
    let output = Command::new("/bin/sh").arg("-c").arg(&script).env("HOME", &home).output().unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(profile_line(&output), "profile 1 1 1");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn the_old_direct_profile_lines_are_not_moved_to_autostart_local() {
    for line in session::OLD_PROFILE_LINES {
        assert!(session::is_legacy_statement(line), "{line}");
    }
    let old = "# Import /etc/profile(.d) settings\ntest -f /etc/profile && . /etc/profile\n\n\
               # Source user-specific profiles\ntest -f \"$HOME/.profile\" && . \"$HOME/.profile\"\n";
    let (_, additions) = session::split_autostart(old, "");
    assert_eq!(additions, "");
}

#[test]
fn start_session_starts_the_session_after_a_broken_profile() {
    let root = scratch("broken-profile-start-session");
    let (home, etc_profile) = broken_profile_home(&root);
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/login/tessel-start-session");
    let script = root.join("tessel-start-session");
    fs::write(&script, fs::read_to_string(source).unwrap().replace("/etc/profile", etc_profile.to_str().unwrap())).unwrap();
    // A user bus socket, so the script runs the session directly (no dbus-run-session).
    let runtime = root.join("runtime");
    fs::create_dir_all(&runtime).unwrap();
    let _bus = std::os::unix::net::UnixListener::bind(runtime.join("bus")).unwrap();
    let output = Command::new("timeout")
        .args(["20", "/bin/sh"]).arg(&script)
        .args(["/bin/sh", "-c", "echo \"profile ${FROM_ETC:-} ${BEFORE_BROKEN:-} ${AFTER_BROKEN:-}\""])
        .env("HOME", &home).env("XDG_RUNTIME_DIR", &runtime)
        // The console, not the real journal.
        .env("TESSEL_SESSION_CONSOLE", "1")
        .output().unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(profile_line(&output), "profile 1 1 1");
    assert!(String::from_utf8_lossy(&output.stderr).contains(".cargo/env"), "the broken line is reported");
    let _ = fs::remove_dir_all(&root);
}

// ---- portal configuration (issue #61) -------------------------------------------

/// Runs data/session/tessel-session-launch with its system paths moved into `root`
/// and `true` in place of the compositor; returns ~/.config/xdg-desktop-portal.
fn launch_with_portal_files(root: &Path, files: &[(&str, &str)]) -> PathBuf {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/session/tessel-session-launch");
    let system = root.join("tessel-portals.conf");
    fs::write(&system, "[preferred]\ndefault=tessel;*\n").unwrap();
    let config = root.join("config");
    fs::create_dir_all(config.join("tessel-wc")).unwrap();
    let portals = config.join("xdg-desktop-portal");
    fs::create_dir_all(&portals).unwrap();
    for (name, text) in files {
        fs::write(portals.join(name), text).unwrap();
    }
    let script = fs::read_to_string(source).unwrap()
        .replace("/usr/share/xdg-desktop-portal/tessel-portals.conf", system.to_str().unwrap())
        .replace("libdir=/usr/lib/tessel", &format!("libdir={}", root.join("lib").display()))
        .replace("exec /usr/bin/tessel-wc \"$@\"", "exit 0");
    let output = Command::new("timeout").args(["20", "/bin/sh", "-c", &script])
        .env("HOME", root.join("home")).env("XDG_CONFIG_HOME", &config).env("XDG_STATE_HOME", root.join("state"))
        .output().unwrap();
    assert!(output.status.success(), "{output:?}");
    portals
}

#[test]
fn launch_puts_tessels_portal_config_before_another_desktops() {
    for other in ["portals.conf", "wlroots-portals.conf"] {
        let root = scratch("launch-portals-other");
        let portals = launch_with_portal_files(&root, &[(other, "[preferred]\ndefault=kde\n")]);
        let link = portals.join("tessel-portals.conf");
        assert_eq!(fs::read_link(&link).unwrap(), root.join("tessel-portals.conf"), "{other}");
        assert_eq!(fs::read_to_string(portals.join(other)).unwrap(), "[preferred]\ndefault=kde\n");
        let _ = fs::remove_dir_all(&root);
    }
}

#[test]
fn launch_leaves_portal_config_alone_without_another_desktops_or_with_the_users_own() {
    let root = scratch("launch-portals-none");
    let portals = launch_with_portal_files(&root, &[]);
    assert!(fs::read_dir(&portals).unwrap().next().is_none());
    let _ = fs::remove_dir_all(&root);

    let root = scratch("launch-portals-own");
    let own = "[preferred]\ndefault=tessel;gtk\n";
    let portals = launch_with_portal_files(&root, &[("portals.conf", "[preferred]\ndefault=kde\n"), ("tessel-portals.conf", own)]);
    let link = portals.join("tessel-portals.conf");
    assert!(!fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
    assert_eq!(fs::read_to_string(link).unwrap(), own);
    let _ = fs::remove_dir_all(&root);
}
