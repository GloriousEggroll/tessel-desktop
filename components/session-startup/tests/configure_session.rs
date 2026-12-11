//! test_configure_session.py, ported: LiveMigrationTests, KeybindingTests, CommandLineTests.
//! Homes are copies under $TMPDIR; nothing touches the live session or the real home.

mod common;

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use common::*;
use tessel_session_startup::fsops;
use tessel_session_startup::session::{self, Kind};
use tessel_session_startup::xml;

struct Live {
    home: PathBuf,
    labwc: PathBuf,
}

fn live() -> Option<Live> {
    suite_root()?;
    let home = scratch("tessel-wc-session-test").join("home");
    live_home(&home);
    Some(Live { labwc: home.join(".config/tessel-wc"), home })
}

impl Live {
    fn install(&self) -> Vec<String> {
        let (files, notes) = session::plan(&self.home).unwrap();
        for (path, data, mode) in files {
            fsops::atomic_write(&path, &data, mode).unwrap();
        }
        notes
    }

    fn read(&self, path: &Path) -> String {
        fs::read_to_string(path).unwrap()
    }
}

/// Effective variables as tessel-wc reads them: environment, then environment.d/*.env.
fn labwc_environment(labwc: &Path) -> HashMap<String, String> {
    let mut values: HashMap<String, String> =
        session::environment_values(&fs::read_to_string(labwc.join("environment")).unwrap()).into_iter().collect();
    let directory = labwc.join("environment.d");
    if directory.is_dir() {
        let mut paths: Vec<_> = fs::read_dir(&directory).unwrap().map(|e| e.unwrap().path()).filter(|p| p.extension().is_some_and(|e| e == "env")).collect();
        paths.sort();
        for path in paths {
            values.extend(session::environment_values(&fs::read_to_string(path).unwrap()));
        }
    }
    values
}

#[test]
fn personal_startup_moves_to_local_file_and_still_runs() {
    let Some(t) = live() else { return };
    let before = t.read(&t.labwc.join("autostart"));
    t.install();
    let startup = t.read(&t.labwc.join("autostart"));
    let local = t.read(&t.labwc.join("autostart.local"));
    assert_eq!(startup, *session::AUTOSTART_TEMPLATE);
    assert!(!startup.contains("nordpass"));
    assert!(local.contains("# password manager\nsystemctl --user start nordpass.service >/dev/null 2>&1 &\n"));
    assert!(startup.contains(". \"$local_autostart\""));
    let combined = format!("{startup}{local}");
    let keys: Vec<_> = session::shell_statements(&combined).into_iter().filter(|(k, _)| *k == Kind::Code).map(|(_, t)| session::statement_key(&t)).collect();
    for (kind, text) in session::shell_statements(&before) {
        if kind == Kind::Code && !session::is_legacy_statement(&text) {
            assert!(keys.contains(&session::statement_key(&text)), "{text}");
        }
    }
    for name in ["autostart", "autostart.local"] {
        assert!(Command::new("sh").arg("-n").arg(t.labwc.join(name)).status().unwrap().success());
    }
    assert_eq!(fsops::mode(&t.labwc.join("autostart")).unwrap(), 0o755);
}

#[test]
fn pre_tessel_suite_services_never_become_personal() {
    // An install before this fix copied the old suite's services into autostart.local,
    // so they started beside their tessel-* replacements.
    let old = "# Personal tessel-wc startup commands. tessel-wc's autostart sources this file last;\n\
# desktop suite installers never overwrite it.\n\n# password manager\n\
systemctl --user start nordpass.service >/dev/null 2>&1 &\n\n# Network and Bluetooth managers\n\
systemctl --user start netman.service >/dev/null 2>&1 &\n\n# Desktop notifications (org.freedesktop.Notifications)\n\
systemctl --user start notifications.service >/dev/null 2>&1 &\n\n# Authentication agent\n\
systemctl --user restart polkitman.service >/dev/null 2>&1 &\n\n\
\"$HOME/.local/bin/waytile\" --restore >/dev/null 2>&1 &\n\nmy-extra-command &\n";
    let cleaned = session::clean_local_autostart(old);
    assert_eq!(cleaned, "# Personal tessel-wc startup commands. tessel-wc's autostart sources this file last;\n\
# desktop suite installers never overwrite it.\n\n# password manager\n\
systemctl --user start nordpass.service >/dev/null 2>&1 &\n\nmy-extra-command &\n");
    assert_eq!(session::clean_local_autostart(&cleaned), cleaned);
    let (_, additions) = session::split_autostart("systemctl --user start wayshell.service >/dev/null 2>&1 &\n", "");
    assert_eq!(additions, "");
}

#[test]
fn environment_effective_values_are_unchanged() {
    let Some(t) = live() else { return };
    let before = labwc_environment(&t.labwc);
    t.install();
    assert_eq!(labwc_environment(&t.labwc), before);
    let generic = t.read(&t.labwc.join("environment"));
    let local = t.read(&t.labwc.join(session::LOCAL_ENVIRONMENT));
    // The user's own Qt platform theme stays in effect over the template's portal theme.
    assert!(generic.contains("\nQT_QPA_PLATFORMTHEME=xdgdesktopportal\n"));
    for personal in ["WLR_NO_HARDWARE_CURSORS=1", "WLR_RENDERER=vulkan", "XDPW_FORCE_XFER=pq", "TERMINAL=ghostty", "XCURSOR_THEME=Adwaita:dark", "OBS_VKCAPTURE=1", "QT_QPA_PLATFORMTHEME=qt5ct"] {
        assert!(!generic.contains(personal), "{personal}");
        assert!(local.contains(&format!("{personal}\n")), "{personal}");
    }
    assert!(generic.contains("# tessel-displays primary output environment begin\nSDL_VIDEO_DISPLAY_PRIORITY=HDMI-A-1\n"));
    assert!(generic.contains("# Tessel language — managed by Language Settings\n"));
    assert!(generic.contains("XKB_DEFAULT_OPTIONS=grp:alt_shift_toggle\n"));
    assert!(!local.contains("HDMI-A-1"));
}

#[test]
fn reinstall_is_idempotent_and_keeps_local_files() {
    let Some(t) = live() else { return };
    t.install();
    let local = t.labwc.join("autostart.local");
    fs::write(&local, t.read(&local) + "my-extra-command &\n").unwrap();
    let env_local = t.labwc.join(session::LOCAL_ENVIRONMENT);
    fs::write(&env_local, t.read(&env_local) + "MY_VARIABLE=1\n").unwrap();
    let snapshot = tree(&t.home);
    let (changes, _) = session::changes_for(&t.home).unwrap();
    assert!(changes.is_empty(), "{:?}", changes.iter().map(|c| &c.path).collect::<Vec<_>>());
    assert_eq!(tree(&t.home), snapshot);
}

#[test]
fn new_personal_lines_are_appended_without_rewriting_local_files() {
    let Some(t) = live() else { return };
    t.install();
    let local = t.labwc.join("autostart.local");
    let original = t.read(&local);
    let startup = t.labwc.join("autostart");
    fs::write(&startup, t.read(&startup) + "\n# chat\nsystemctl --user start chat.service >/dev/null 2>&1 &\n").unwrap();
    t.install();
    let now = t.read(&local);
    assert!(now.starts_with(&original));
    assert!(now.contains("# chat\nsystemctl --user start chat.service"));
    assert_eq!(now.matches("nordpass").count(), 1);
}

#[test]
fn keybindings_are_portable_and_replace_waybar_commands() {
    let Some(t) = live() else { return };
    t.install();
    let text = t.read(&t.labwc.join("rc.xml"));
    let document = xml::parse(&text).unwrap();
    assert!(!text.contains(&t.home.display().to_string()));
    assert!(!text.contains("audio_manager.py --volume-down"));
    let root = document.root_element();
    let keyboard = xml::findall(root, "keyboard").next().unwrap();
    let mut binds: HashMap<String, Vec<xml::Node>> = HashMap::new();
    for keybind in xml::findall(keyboard, "keybind") {
        binds.entry(xml::get(keybind, "key").unwrap().to_owned()).or_default().push(keybind);
    }
    for key in ["W-l", "C-A-Delete", "W-Return", "W-slash", "XF86PowerOff", "XF86AudioPlay", "XF86AudioLowerVolume", "XF86MonBrightnessUp", "W-1", "W-S-4", "W-C-Left", "C-A-Right"] {
        assert_eq!(binds[key].len(), 1, "{key}");
    }
    let action = |key: &str| xml::findall(binds[key][0], "action").next().unwrap();
    assert_eq!(xml::get(action("W-l"), "command"), Some("~/.local/bin/tessel-shell-lock"));
    assert_eq!(xml::sorted_attributes(action("W-4")), [("name".into(), "GoToDesktop".into()), ("to".into(), "4".into())]);
    assert_eq!(xml::sorted_attributes(action("W-S-2")), [("name".into(), "SendToDesktop".into()), ("to".into(), "2".into())]);
    assert_eq!(xml::get(action("Super_L"), "command"), Some("~/.local/bin/tessel-dock --menu-hotkey"));
    assert_eq!(xml::get(action("W-F4"), "name"), Some("None"));
    assert!(text.contains("/usr/local/bin/tessel-capture --capture area"));
    let core = xml::findall(root, "core").next().unwrap();
    assert!(xml::findtext(core, "promptCommand").unwrap().starts_with("exec \"$HOME\"/.local/bin/tessel-prompt --message-stdin"));
    assert_eq!(xml::findtext(core, "errorCommand").unwrap(), "sh -c 'exec \"$HOME\"/.local/bin/tessel-prompt --error'");
    assert!(text.find("<default/>").unwrap() < text.find(session::BLOCK_BEGIN).unwrap());
}

#[test]
fn menu_opens_configured_terminal() {
    let Some(t) = live() else { return };
    t.install();
    let text = t.read(&t.labwc.join("menu.xml"));
    assert!(text.contains("command=\"~/.local/bin/tessel-action terminal\""));
    assert!(text.contains("command=\"~/.local/bin/tessel-dock --menu\""));
    assert!(!text.contains("ghostty"));
}

// ---- KeybindingTests ------------------------------------------------------------

const HOME: &str = "/home/example";

fn rc(keyboard: &str) -> String {
    format!("<?xml version=\"1.0\"?>\n<labwc_config>\n  <keyboard>\n    <default/>\n{keyboard}  </keyboard>\n</labwc_config>\n")
}

fn edit(text: &str) -> (String, Vec<String>) {
    session::edit_rc(text, Path::new(HOME)).unwrap()
}

#[test]
fn global_settings_rebind_is_kept() {
    let (text, _) = edit(&rc(""));
    let text = text.replace("<keybind key=\"W-l\">", "<keybind key=\"W-x\">");
    let (again, _) = edit(&text);
    assert_eq!(again, text);
    assert!(!again.contains("key=\"W-l\""));
}

#[test]
fn users_own_binding_is_never_replaced() {
    let (text, skipped) = edit(&rc("    <keybind key=\"W-Return\"><action name=\"Execute\" command=\"foot\"/></keybind>\n"));
    assert_eq!(skipped, ["W-Return"]);
    assert!(text.contains("command=\"foot\""));
    assert_eq!(text.matches("key=\"W-Return\"").count(), 1);
}

#[test]
fn old_suite_bindings_after_defaults_are_replaced() {
    let (text, skipped) = edit(&rc(&format!(
        "    <keybind key=\"XF86AudioMute\"><action name=\"Execute\" command=\"{HOME}/.config/waybar/scripts/tessel-audio/audio_manager.py --toggle-mute\"/></keybind>\n    <keybind key=\"W-2\"><action name=\"GoToDesktop\" to=\"2\"/></keybind>\n"
    )));
    assert!(skipped.is_empty());
    assert!(!text.contains("audio_manager.py"));
    assert_eq!(text.matches("key=\"W-2\"").count(), 1);
    assert_eq!(text.matches("key=\"XF86AudioMute\"").count(), 1);
}

#[test]
fn tiling_block_keeps_precedence_and_is_untouched() {
    let tiling = "    <!-- Tessel Tiling keyboard begin -->\n    <keybind key=\"W-C-Left\"><action name=\"Tiling\" command=\"group-prev\"/></keybind>\n    <!-- Tessel Tiling keyboard end -->\n";
    let (text, skipped) = edit(&rc(tiling));
    assert!(skipped.is_empty());
    assert!(text.contains(tiling));
    assert!(text.find(session::BLOCK_END).unwrap() < text.find("Tessel Tiling keyboard begin").unwrap());
}

#[test]
fn missing_keyboard_section_keeps_labwc_defaults() {
    let (text, _) = edit("<labwc_config>\n</labwc_config>\n");
    assert!(text.find("<default/>").unwrap() < text.find(session::BLOCK_BEGIN).unwrap());
    xml::parse(&text).unwrap();
    let (text, _) = edit("<labwc_config>\n  <keyboard/>\n</labwc_config>\n");
    assert!(text.find("<default/>").unwrap() < text.find(session::BLOCK_BEGIN).unwrap());
}

#[test]
fn commented_bindings_and_bindings_before_defaults_are_left_alone() {
    let text = "<labwc_config><keyboard>\n<keybind key=\"W-l\"><action name=\"Execute\" command=\"early\"/></keybind>\n<!-- <keybind key=\"W-Return\"><action name=\"Execute\" command=\"x\"/></keybind> -->\n<default/>\n</keyboard></labwc_config>\n";
    let (result, skipped) = edit(text);
    assert!(skipped.is_empty());
    assert!(result.contains("command=\"early\""));
    assert!(result.contains("<!-- <keybind key=\"W-Return\">"));
}

#[test]
fn invalid_documents_are_rejected() {
    let home = Path::new(HOME);
    for (text, message) in [
        ("<!DOCTYPE x><labwc_config/>", "tessel-wc XML document types and entities are not supported."),
        ("<openbox_config/>", "Expected a labwc_config document."),
        ("<labwc_config><keyboard/><keyboard/></labwc_config>", "Multiple tessel-wc keyboard sections are not supported."),
        ("<labwc_config><keyboard><default/></keyboard><!-- Tessel keybindings begin --></labwc_config>", "Repair the markers of the tessel-wc keybinding block: <!-- Tessel keybindings begin"),
        ("<labwc_config><keyboard><default/><!-- Tessel keybindings end --><!-- Tessel keybindings begin --></keyboard></labwc_config>", "Reversed tessel-wc keybinding block: <!-- Tessel keybindings begin"),
        ("<labwc_config><keyboard><default/></keyboard><!-- Tessel Tiling keyboard begin --><!-- Tessel Tiling keyboard end --></labwc_config>", "A managed keybinding block is outside the keyboard section."),
    ] {
        assert_eq!(session::edit_rc(text, home).unwrap_err(), message);
    }
    assert!(session::edit_rc("<labwc_config>", home).is_err());
}

#[test]
fn theme_has_matching_title_fonts_the_desktops_corners_and_no_dead_colors() {
    if suite_root().is_none() {
        return;
    }
    let live = data("live-rc.xml").replace("@HOME@", HOME);
    let (result, _) = edit(&live);
    let check = |text: &str, f: &dyn Fn(xml::Node)| {
        let document = xml::parse(text).unwrap();
        let theme = xml::findall(document.root_element(), "theme").next().unwrap();
        f(theme);
    };
    check(&result, &|theme| {
        assert_eq!(xml::findtext(theme, "cornerRadius").as_deref(), Some("8"));
        assert!(xml::findall(theme, "active").next().is_none());
        assert!(xml::findall(theme, "inactive").next().is_none());
        let fonts: HashMap<String, Vec<String>> = xml::findall(theme, "font")
            .map(|f| (xml::get(f, "place").unwrap().to_owned(), ["name", "size", "weight"].iter().map(|k| xml::findtext(f, k).unwrap()).collect()))
            .collect();
        assert_eq!(fonts["ActiveWindow"], ["Sans", "10", "SemiBold"]);
        assert_eq!(fonts["InactiveWindow"], fonts["ActiveWindow"]);
        let titlebar = xml::findall(theme, "titlebar").next().unwrap();
        assert_eq!(xml::findtext(titlebar, "layout").as_deref(), Some("icon:iconify,max,close"));
    });
    assert!(!result.contains("#282a36"));
    assert_eq!(edit(&result).0, result);
    for text in ["<labwc_config>\n</labwc_config>\n", "<labwc_config>\n  <theme/>\n</labwc_config>\n"] {
        check(&edit(text).0, &|theme| {
            assert_eq!(xml::findtext(theme, "cornerRadius").as_deref(), Some("8"));
            assert_eq!(xml::findall(theme, "font").count(), 2);
        });
    }
    let custom = "<labwc_config><theme><font place=\"ActiveWindow\"><name>Inter</name><size>11</size></font><active><something/></active></theme></labwc_config>\n";
    check(&edit(custom).0, &|theme| {
        let fonts: Vec<String> = xml::findall(theme, "font").map(|f| xml::findtext(f, "name").unwrap() + &xml::findtext(f, "size").unwrap()).collect();
        assert_eq!(fonts, ["Inter11", "Inter11"]);
        assert!(xml::findall(theme, "active").next().is_some());
    });
}

// ---- touchpad gestures ----------------------------------------------------------

/// (type, fingers, direction, action name, action attributes) of every gesture in rc.xml.
fn gestures(text: &str) -> Vec<(String, String, String, String, Vec<(String, String)>)> {
    let document = xml::parse(text).unwrap();
    xml::findall(document.root_element(), "touchpad")
        .flat_map(|section| xml::findall(section, "gesture").collect::<Vec<_>>())
        .map(|gesture| {
            let action = xml::findall(gesture, "action").next().unwrap();
            let get = |key: &str| xml::get(gesture, key).unwrap_or("").to_owned();
            let attributes = xml::sorted_attributes(action).into_iter().filter(|(k, _)| k != "name").collect();
            (get("type"), get("fingers"), get("direction"), xml::get(action, "name").unwrap().to_owned(), attributes)
        })
        .collect()
}

#[test]
fn a_config_without_gestures_gets_tessels_swipes_once() {
    let (text, _) = edit(&rc(""));
    let found = gestures(&text);
    assert_eq!(found.len(), 8, "{text}");
    let pairs = |items: &[(&str, &str)]| items.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect::<Vec<_>>();
    for fingers in ["3", "4"] {
        let of = |direction: &str| found.iter().find(|g| g.0 == "swipe" && g.1 == fingers && g.2 == direction).unwrap().clone();
        assert_eq!((of("left").3, of("left").4), ("GoToDesktop".into(), pairs(&[("to", "right"), ("wrap", "no")])));
        assert_eq!((of("right").3, of("right").4), ("GoToDesktop".into(), pairs(&[("to", "left"), ("wrap", "no")])));
        assert_eq!((of("up").3, of("up").4), ("Execute".into(), pairs(&[("command", format!("{} show-activities", tessel_core::session_keys::SHELL_CLI).as_str())])));
        assert_eq!((of("down").3, of("down").4), ("ToggleShowDesktop".into(), vec![]));
    }
    assert!(found.iter().all(|g| g.0 == "swipe"), "pinches are left to applications");
    assert!(text.contains("\n  <touchpad>\n    <gesture type=\"swipe\" fingers=\"3\" direction=\"left\"><action name=\"GoToDesktop\" to=\"right\" wrap=\"no\"/></gesture>\n"), "{text}");
    assert!(text.contains("ToggleShowDesktop\"/></gesture>\n  </touchpad>\n"), "{text}");
    assert_eq!(edit(&text).0, text, "a second sign-in changes nothing");
    let (text, _) = edit("<labwc_config>\n</labwc_config>\n");
    assert_eq!(gestures(&text).len(), 8);
}

#[test]
fn gestures_chosen_in_global_settings_are_kept_also_when_none_are_left() {
    // Global Settings writes an empty section when every gesture is set to Do nothing.
    for section in ["<touchpad/>", "<touchpad></touchpad>", "<TouchPad />",
                    "<touchpad>\n    <gesture type=\"pinch\" fingers=\"4\" direction=\"in\"><action name=\"Execute\" command=\"my-zoom\"/></gesture>\n  </touchpad>"] {
        let text = format!("<labwc_config>\n  <keyboard>\n    <default/>\n  </keyboard>\n  {section}\n</labwc_config>\n");
        let (result, _) = edit(&text);
        assert!(result.contains(section), "{result}");
        assert_eq!(result.to_lowercase().matches("<touchpad").count(), 1, "{result}");
        assert_eq!(edit(&result).0, result);
    }
    // A commented-out section is not a choice.
    let (result, _) = edit("<labwc_config>\n  <!-- <touchpad/> -->\n</labwc_config>\n");
    assert_eq!(gestures(&result).len(), 8, "{result}");
}

#[test]
fn a_new_users_rc_has_the_gestures() {
    let home = scratch("gesture-new-user").join("home");
    fs::create_dir_all(&home).unwrap();
    let (files, _) = session::plan(&home).unwrap();
    let (_, data, _) = files.iter().find(|(path, _, _)| path.ends_with(".config/tessel-wc/rc.xml")).unwrap();
    let text = String::from_utf8(data.clone()).unwrap();
    assert_eq!(gestures(&text).len(), 8, "{text}");
}

#[test]
fn statements_follow_shell_nesting_and_marked_blocks() {
    let script = "a \\\n  b\nif x; then\n  y\nfi\n# Begin Foo\nz\n# End Foo\necho 'if' \"fi\" # case\ncase $x in\n *) ;;\nesac\nmy-if-tool\n";
    let statements: Vec<_> = session::shell_statements(script).into_iter().filter(|(k, _)| *k == Kind::Code).map(|(_, t)| t).collect();
    assert_eq!(statements, ["a \\\n  b\n", "if x; then\n  y\nfi\n", "# Begin Foo\nz\n# End Foo\n", "echo 'if' \"fi\" # case\n", "case $x in\n *) ;;\nesac\n", "my-if-tool\n"]);
    assert_eq!(session::nesting("for i in 1; do $if -fi done_x"), 1);
    assert_eq!(session::statement_key("systemctl --user  restart  a@b.service >/dev/null &\n"), session::Key::Service("a@b.service".into()));
}

// ---- CommandLineTests -----------------------------------------------------------

#[test]
fn preview_writes_nothing() {
    let Some(root) = suite_root() else { return };
    let home = scratch("tessel-wc-session-cli");
    write(&home.join(".config/tessel-wc/autostart"), "custom-command &\n");
    let before = tree(&home);
    let output = Command::new(env!("CARGO_BIN_EXE_tessel-configure-session"))
        .env_clear()
        .env("HOME", &home)
        .env("PATH", "/usr/bin:/bin")
        .env("DESKTOP_SUITE_SOURCE", &root)
        .output()
        .unwrap();
    assert!(output.status.success());
    assert_eq!(tree(&home), before);
    assert!(String::from_utf8_lossy(&output.stdout).contains("files prepared"));
}

#[test]
fn argument_errors_match_argparse() {
    let run = |args: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_tessel-configure-session")).args(args).env("HOME", "/nonexistent").output().unwrap();
        (output.status.code().unwrap(), String::from_utf8_lossy(&output.stderr).into_owned())
    };
    let (code, stderr) = run(&["--check", "--apply"]);
    assert_eq!(code, 2);
    assert!(stderr.ends_with(": error: argument --apply: not allowed with argument --check\n"), "{stderr}");
    let (code, stderr) = run(&["--apply=1"]);
    assert_eq!(code, 2);
    assert!(stderr.ends_with("error: argument --apply: ignored explicit argument '1'\n"));
    let (code, stderr) = run(&["--", "x"]);
    assert_eq!(code, 2);
    assert!(stderr.ends_with("error: unrecognized arguments: -- x\n"));
}

/// After a compositor crash the services are left marked failed (start limit
/// hit); the next session clears that before starting them.
#[test]
fn failed_marks_from_a_crashed_session_are_cleared_before_services_start() {
    let template = session::AUTOSTART_TEMPLATE.as_str();
    let reset = template.find("systemctl --user reset-failed 'tessel-*.service'").expect("reset-failed statement");
    let first_start = template.find("systemctl --user start").unwrap();
    assert!(reset < first_start, "reset must come before any service is started");
    // An autostart generated before this statement existed is replaced without
    // anything being taken for a personal addition.
    let line_start = template[..reset].rfind("# When the compositor ended").unwrap();
    let line_end = reset + template[reset..].find('\n').unwrap() + 1;
    let before = format!("{}{}", &template[..line_start], &template[line_end..]);
    let (generic, additions) = session::split_autostart(&before, "");
    assert_eq!(generic, template);
    assert_eq!(additions, "");
}

/// Tessel's keyring has no D-Bus activation file of its own (gnome-keyring
/// owns that path), so the session starts it, and before the portal and
/// every application.
#[test]
fn the_keyring_is_started_before_the_portal_and_applications() {
    let template = session::AUTOSTART_TEMPLATE.as_str();
    let start = template.find("# Saved passwords (org.freedesktop.secrets)").expect("keyring block");
    let end = template.find("# A portal that was already running").unwrap();
    assert!(start < end);
    let block = &template[start..end];
    let stop = block.find("systemctl --user stop gnome-keyring-daemon.service").expect("gnome-keyring stop");
    let keyring = block.find("systemctl --user start tessel-keyring.service").expect("keyring start");
    assert!(stop < keyring);
    // Waited for, so the name is owned before anything below runs.
    assert!(!block[keyring..].lines().next().unwrap().ends_with('&'));
    let reset = template.find("systemctl --user reset-failed 'tessel-*.service'").unwrap();
    assert!(reset < start);
    // The first service started after the graphical session targets.
    let session = template.find(session_statement(template)).unwrap() + session_statement(template).len();
    assert_eq!(session + template[session..].find("systemctl --user start").unwrap(), start + keyring);
    // An autostart generated before the block existed has nothing personal.
    let before = format!("{}{}", &template[..start], &template[end..]);
    let (generic, additions) = session::split_autostart(&before, "");
    assert_eq!(generic, template);
    assert_eq!(additions, "");
}

#[test]
fn an_autostart_from_before_the_portal_check_has_nothing_personal() {
    let template = session::AUTOSTART_TEMPLATE.as_str();
    let start = template.find("# A portal that was already running").unwrap();
    let end = template.find("# Required for PipeWire").unwrap();
    let before = format!("{}{}", &template[..start], &template[end..]);
    let (generic, additions) = session::split_autostart(&before, "");
    assert_eq!(generic, template);
    assert_eq!(additions, "");
    // The check stops a portal from another session before the start statement starts it again.
    assert!(template[start..end].contains("systemctl --user stop \"$portal_unit\""));
}

// ---- window dragging ------------------------------------------------------------

#[test]
fn the_old_templates_alt_drag_leaves_a_live_config_and_nothing_else_changes() {
    let live = data("live-rc.xml").replace("@HOME@", HOME);
    let template = "    <!-- Move any window, including fullscreen windows, with Alt+left-drag. -->\n    <context name=\"Frame\">\n      \
                    <mousebind button=\"A-Left\" action=\"Press\">\n        <action name=\"Focus\"/>\n        <action name=\"Raise\"/>\n      \
                    </mousebind>\n      <mousebind button=\"A-Left\" action=\"Drag\">\n        <action name=\"Move\"/>\n      </mousebind>\n    \
                    </context>\n";
    assert_eq!(live.matches(template).count(), 1);
    let (result, _) = edit(&live);
    assert!(!result.contains("button=\"A-Left\"") && !result.contains("Alt+left-drag"), "{result}");
    assert!(result.contains("    <default/>\n    <!-- Show a custom menu on desktop right click -->\n    <context name=\"Root\">"), "{result}");
    // The same as if the user had never had it.
    assert_eq!(edit(&live.replace(template, "")).0, result);
    assert_eq!(edit(&result).0, result);
    // A mode chosen in Global Settings keeps the file as it is.
    let block = tessel_core::session_keys::window_drag_xml("both").unwrap();
    let chosen = live.replace("  </mouse>", &format!("    {block}\n  </mouse>"));
    assert!(edit(&chosen).0.contains(template));
}

#[test]
fn files_and_settings_shortcuts_reach_existing_users() {
    // A block written before the rows existed gets them; keys the user rebound stay.
    let (text, _) = edit(&rc(""));
    let old = text.lines().filter(|line| !line.contains("tessel-action files") && !line.contains("tessel-action settings"))
        .collect::<Vec<_>>().join("\n") + "\n";
    let old = old.replace("<keybind key=\"W-l\">", "<keybind key=\"W-x\">");
    let (again, skipped) = edit(&old);
    assert!(skipped.is_empty());
    assert_eq!(again, text.replace("<keybind key=\"W-l\">", "<keybind key=\"W-x\">"));
    // The user's own Super+E outside the block wins.
    let (own, skipped) = edit(&rc("    <keybind key=\"W-e\"><action name=\"Execute\" command=\"thunar\"/></keybind>\n"));
    assert_eq!(skipped, ["W-e"]);
    assert_eq!(own.matches("key=\"W-e\"").count(), 1);
    assert!(own.contains("key=\"W-i\""));
}

#[test]
fn fine_volume_keys_reach_existing_users() {
    // Issue #72: Shift+volume keys change the volume by 1 %. A block written
    // before the rows existed gets them, next to the plain keys.
    let (text, _) = edit(&rc(""));
    let fine = |line: &str| line.contains("tessel-action fine-volume-");
    assert!(text.contains("<keybind key=\"S-XF86AudioRaiseVolume\"><action name=\"Execute\" command=\"~/.local/bin/tessel-action fine-volume-up\"/></keybind>"), "{text}");
    assert!(text.contains("<keybind key=\"S-XF86AudioLowerVolume\"><action name=\"Execute\" command=\"~/.local/bin/tessel-action fine-volume-down\"/></keybind>"), "{text}");
    assert!(text.find("tessel-action toggle-mute").unwrap() < text.find("tessel-action fine-volume-down").unwrap());
    let old = text.lines().filter(|line| !fine(line)).collect::<Vec<_>>().join("\n") + "\n";
    assert_ne!(old, text);
    // A plain volume key rebound in Global Settings stays rebound.
    let old = old.replace("<keybind key=\"XF86AudioRaiseVolume\">", "<keybind key=\"W-Up\">");
    let (again, skipped) = edit(&old);
    assert!(skipped.is_empty());
    assert_eq!(again, text.replace("<keybind key=\"XF86AudioRaiseVolume\">", "<keybind key=\"W-Up\">"));
    assert_eq!(edit(&again).0, again);
    // The user's own Shift+Volume Up outside the block wins; Shift+Volume Down is still added.
    let own = "    <keybind key=\"S-XF86AudioRaiseVolume\"><action name=\"Execute\" command=\"pamixer -i 2\"/></keybind>\n";
    let (mine, skipped) = edit(&rc(own));
    assert_eq!(skipped, ["S-XF86AudioRaiseVolume"]);
    assert_eq!(mine.matches("key=\"S-XF86AudioRaiseVolume\"").count(), 1);
    assert!(mine.contains("pamixer -i 2") && !mine.contains("fine-volume-up") && mine.contains("fine-volume-down"));
}

// ---- graphical session targets (issue #43) ---------------------------------------

/// The session statement of the template, from its comment to the `fi`.
fn session_statement(template: &str) -> &str {
    let start = template.find("# Keep systemd's graphical session active for desktop portals.").expect("session statement");
    let end = start + template[start..].find("\nfi\n").expect("end of the session statement") + "\nfi\n".len();
    &template[start..end]
}

/// systemd.special(7): the environment is imported, then graphical-session-pre.target
/// (through tessel-wc-session.target) is started before graphical-session.target,
/// and before every service and application the script starts.
#[test]
fn the_session_target_starts_after_the_environment_and_before_every_service() {
    let template = session::AUTOSTART_TEMPLATE.as_str();
    let import = template.find("dbus-update-activation-environment --systemd").unwrap();
    let start = template.find("systemctl --user start tessel-wc-session.target").expect("session target start");
    assert!(import < start);
    // Failed marks of a crashed session are gone before the target pulls in its services.
    assert!(template.find("systemctl --user reset-failed 'tessel-*.service'").unwrap() < start);
    for later in ["systemctl --user start tessel-keyring.service",
                  "xdg-desktop-portal.service >/dev/null", "systemctl --user start tessel-dock.service",
                  "systemctl --user --no-block start tessel-xdg-autostart.target", "--session-apps"] {
        assert!(start < template.find(later).unwrap(), "{later}");
    }
    // Only one statement holds the session; the old anchor is the fallback inside it.
    assert_eq!(template.matches("--unit=tessel-wc-graphical-session-anchor.service").count(), 1);
    let statement = session_statement(template);
    for property in ["Wants=graphical-session-pre.target", "After=graphical-session-pre.target", "Requires=graphical-session.target",
                     "Before=graphical-session.target", "PartOf=graphical-session.target"] {
        assert!(statement.contains(&format!("--property={property}")), "{property}");
    }
    // One shell statement, recognised as the template's own.
    let statements: Vec<_> = session::shell_statements(statement).into_iter().filter(|(kind, _)| *kind == Kind::Code).collect();
    assert_eq!(statements.len(), 1, "{statements:?}");
}

/// Run the session statement with a fake systemctl/systemd-run/timeout: with the target
/// installed it is started (and waited for); without it the transient unit holds the session.
#[test]
fn the_session_statement_starts_the_target_or_falls_back_to_the_anchor() {
    let template = session::AUTOSTART_TEMPLATE.as_str();
    let statement = session_statement(template);
    for installed in [true, false] {
        let root = scratch("tessel-wc-session-target");
        let bin = root.join("bin");
        let log = root.join("commands.log");
        let cat = if installed { 0 } else { 1 };
        write(&bin.join("systemctl"), &format!("#!/bin/sh\necho \"systemctl $*\" >> '{}'\ncase \"$*\" in *' cat '*) exit {cat};; esac\n", log.display()));
        write(&bin.join("systemd-run"), &format!("#!/bin/sh\necho \"systemd-run $*\" >> '{}'\n", log.display()));
        write(&bin.join("timeout"), &format!("#!/bin/sh\necho \"timeout $1\" >> '{}'\nshift\nexec \"$@\"\n", log.display()));
        for name in ["systemctl", "systemd-run", "timeout"] {
            chmod(&bin.join(name), 0o755);
        }
        let output = Command::new("/bin/sh").arg("-c").arg(statement).env_clear().env("PATH", &bin).output().unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        let log = fs::read_to_string(&log).unwrap();
        if installed {
            assert_eq!(log, "systemctl --user cat tessel-wc-session.target\ntimeout 60\nsystemctl --user start tessel-wc-session.target\n");
        } else {
            let lines: Vec<&str> = log.lines().collect();
            assert_eq!(lines[..2], ["systemctl --user cat tessel-wc-session.target", "timeout 60"]);
            assert!(lines[2].starts_with("systemd-run --user --quiet --collect --unit=tessel-wc-graphical-session-anchor.service --property=Type=oneshot"), "{log}");
            assert!(lines[2].contains("--property=Wants=graphical-session-pre.target --property=After=graphical-session-pre.target"), "{log}");
            assert!(lines[2].ends_with(" /usr/bin/true"), "{log}");
        }
    }
}

/// An autostart written by an earlier template (the transient anchor alone) has
/// nothing personal: the anchor statement is replaced, not moved to autostart.local.
#[test]
fn an_autostart_with_the_old_anchor_has_nothing_personal() {
    let template = session::AUTOSTART_TEMPLATE.as_str();
    let statement = session_statement(template);
    let old = "# Keep systemd's graphical session active for desktop portals. The portal
# service has Requisite=graphical-session.target, but tessel-wc is launched
# directly rather than through a desktop-specific systemd target.
systemd-run --user --quiet --collect \\
  --unit=tessel-wc-graphical-session-anchor.service \\
  --property=Type=oneshot \\
  --property=RemainAfterExit=yes \\
  --property=Requires=graphical-session.target \\
  --property=Before=graphical-session.target \\
  --property=PartOf=graphical-session.target \\
  /usr/bin/true >/dev/null 2>&1
";
    let before = template.replace(statement, old);
    assert_ne!(before, template);
    let (generic, additions) = session::split_autostart(&before, "");
    assert_eq!(generic, template);
    assert_eq!(additions, "");
    // A local file that copied it loses it too.
    assert_eq!(session::clean_local_autostart(&format!("echo mine\n{old}")), "echo mine\n");
    // Someone's own systemd-run line is still personal.
    assert!(!session::is_legacy_statement("systemd-run --user --unit=my-thing.service /usr/bin/true"));
}

/// The app list watcher (issue #50) starts after the dock and the autostart target,
/// as a unit that ends with graphical-session.target.
#[test]
fn the_session_apps_watcher_starts_after_the_application_autostart() {
    let template = session::AUTOSTART_TEMPLATE.as_str();
    let watcher = template.find("--unit=tessel-session-apps.service").expect("watcher");
    assert!(template.find("# End tessel-wc XDG application autostart").unwrap() < watcher);
    let line_end = watcher + template[watcher..].find("--session-apps").unwrap();
    let statement = &template[template[..watcher].rfind("systemd-run").unwrap()..line_end];
    assert!(statement.contains("--property=PartOf=graphical-session.target"));
    assert!(statement.contains("--property=After=graphical-session.target"));
    // Not backgrounded with `&`: systemd-run returns once the unit is started.
    let line = &template[line_end..line_end + template[line_end..].find('\n').unwrap()];
    assert_eq!(line, "--session-apps >/dev/null 2>&1");
}
