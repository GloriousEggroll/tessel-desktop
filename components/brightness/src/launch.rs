//! `--settings` and the popup's gear: open Global Settings at Displays
//! (`tessel-settings --section displays`) in a separate systemd user service,
//! as Tessel Dock opens Global Settings, so it survives this service
//! restarting and is never tied to it. (The standalone display manager,
//! `tessel-displays.desktop`, is no longer installed.)

use std::collections::BTreeMap;
use std::path::PathBuf;

/// Global Settings' entry, for the startup notification token.
pub const SETTINGS_DESKTOP_ID: &str = "org.tessel.GlobalSettings.desktop";
pub const SETTINGS_PROGRAM: &str = "tessel-settings";
pub const SETTINGS_ARGS: [&str; 2] = ["--section", "displays"];

/// Execution metadata that belongs to this service, not to the new app.
pub const SERVICE_ENV: [&str; 19] = [
    "INVOCATION_ID", "JOURNAL_STREAM", "NOTIFY_SOCKET", "WATCHDOG_PID", "WATCHDOG_USEC", "WATCHDOG_DEVICE", "LISTEN_PID",
    "LISTEN_FDS", "LISTEN_FDNAMES", "SYSTEMD_EXEC_PID", "MAINPID", "MANAGERPID", "PIDFILE", "EXIT_CODE", "EXIT_STATUS",
    "SERVICE_RESULT", "GIO_LAUNCHED_DESKTOP_FILE", "GIO_LAUNCHED_DESKTOP_FILE_PID", "TESSEL_DOCK_LAUNCH_STARTUP_ID",
];

/// `systemd-run` for `argv`: a transient app service of its own (`exec`: started
/// once the program runs), with the launch environment.
pub fn launch_command(argv: &[String], environment: &BTreeMap<String, String>, unit: &str) -> Vec<String> {
    let valid = |name: &str| {
        let mut chars = name.chars();
        chars.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_') && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
    };
    let mut command: Vec<String> = ["/usr/bin/systemd-run", "--user", "--collect", "--quiet", "--service-type=exec",
        "--slice=app.slice", "--expand-environment=no"].iter().map(|s| s.to_string()).collect();
    command.push(format!("--unit={unit}"));
    command.extend(environment.keys().filter(|k| valid(k)).map(|k| format!("--setenv={k}")));
    command.push("--".into());
    command.extend(argv.iter().cloned());
    command
}

/// `app-tessel-dock-<uuid4 hex>.service`.
pub fn unit_name() -> String {
    let mut bytes = [0u8; 16];
    // SAFETY: fills the local buffer.
    unsafe { libc::getrandom(bytes.as_mut_ptr().cast(), bytes.len(), 0) };
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    format!("app-tessel-dock-{}.service", bytes.iter().map(|b| format!("{b:02x}")).collect::<String>())
}

/// `tessel-settings --section displays`, if Global Settings is installed.
pub fn settings_command(program: PathBuf) -> Option<Vec<String>> {
    let program = if program.is_absolute() {
        tessel_core::shell::is_executable(&program).then_some(program)?
    } else {
        tessel_core::shell::which(&program.to_string_lossy())?
    };
    let mut argv = vec![program.to_string_lossy().into_owned()];
    argv.extend(SETTINGS_ARGS.map(String::from));
    Some(argv)
}

/// The environment handed to the app service (launch context minus service
/// metadata); the startup token lets Global Settings' window take focus.
pub fn launch_environment(base: impl IntoIterator<Item = (String, String)>, startup_id: Option<String>) -> BTreeMap<String, String> {
    let mut environment: BTreeMap<String, String> = base.into_iter().filter(|(k, _)| !SERVICE_ENV.contains(&k.as_str())).collect();
    if let Some(token) = startup_id.filter(|t| !t.is_empty()) {
        environment.insert("XDG_ACTIVATION_TOKEN".into(), token.clone());
        environment.insert("DESKTOP_STARTUP_ID".into(), token);
    }
    environment
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_matches_tessel_dock_launcher() {
        let environment: BTreeMap<String, String> = launch_environment(
            [("WAYLAND_DISPLAY".into(), "wayland-1".into()), ("INVOCATION_ID".into(), "x".into()), ("BAD-NAME".into(), "y".into())],
            Some("token".into()));
        let argv = vec!["/w/tessel-settings".to_owned(), "--section".into(), "displays".into()];
        let command = launch_command(&argv, &environment, "app-tessel-dock-0.service");
        assert_eq!(command[..8].join(" "), "/usr/bin/systemd-run --user --collect --quiet --service-type=exec --slice=app.slice --expand-environment=no --unit=app-tessel-dock-0.service");
        assert_eq!(&command[8..11], ["--setenv=DESKTOP_STARTUP_ID", "--setenv=WAYLAND_DISPLAY", "--setenv=XDG_ACTIVATION_TOKEN"]);
        assert!(!command.iter().any(|w| w.contains("INVOCATION_ID") || w.contains("BAD-NAME")));
        assert_eq!(&command[11..], ["--", "/w/tessel-settings", "--section", "displays"]);
        assert_eq!(environment["XDG_ACTIVATION_TOKEN"], "token");
        let unit = unit_name();
        assert!(unit.starts_with("app-tessel-dock-") && unit.ends_with(".service") && unit.len() == "app-tessel-dock-.service".len() + 32);
    }

    #[test]
    fn settings_needs_an_installed_program() {
        assert_eq!(settings_command(PathBuf::from("/nonexistent/tessel-settings")), None);
        assert_eq!(settings_command(PathBuf::from("/bin/sh")).unwrap(), ["/bin/sh", "--section", "displays"]);
    }
}
