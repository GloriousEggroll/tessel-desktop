//! Reopen the apps of the last session (issue #50): `tessel-session --session-apps`.
//!
//! The session's autostart runs this once per sign-in, as the transient unit
//! `tessel-session-apps.service` (PartOf graphical-session.target; the shutdown
//! script stops it before any window closes). It only does something while
//! Global Settings → Startup Apps → "When you sign in" is "Restore apps from last
//! session" (`~/.config/tessel/session-restore.json`, `{"restore": "apps"}`; no
//! file or anything else means "Don't restore").
//!
//! - **Record.** It follows the open windows through Tessel Dock's window helper
//!   (wlr-foreign-toplevel, the same helper the graceful log out uses), maps each
//!   window's app_id to an installed desktop entry, and writes the list to
//!   `~/.local/state/tessel/session-apps.json` shortly after every change, so a
//!   crash or power loss also leaves the last list behind. One entry per
//!   application, in the order they opened, with the screens (output names) its
//!   windows were on. Dialogs, Tessel's own session components, entries that are
//!   not in the menu (NoDisplay, Hidden, OnlyShowIn of another desktop) and
//!   terminal entries are never listed; what runs inside a terminal is never
//!   re-run, the terminal itself comes back empty.
//! - **Freeze.** Log out, restart and power off in tessel-session put
//!   [`ending_flag`] in place before they ask the windows to close, and the
//!   shutdown script stops this unit; window closes after that do not change the
//!   list. Losing the compositor drops an unwritten change for the same reason.
//! - **Restore.** At sign-in each listed app is launched once, through its
//!   desktop entry, in its own `app-tessel-dock-*.service` unit as Tessel Dock
//!   launches apps. Skipped: apps already open, apps the autostart starts
//!   anyway, apps no longer installed, and apps that did not open a window the
//!   last time they were restored (crashed at startup): an app launched here
//!   stays in the list's `restoring` field until its window appears; one still
//!   there at the next sign-in, or after [`RESTORE_DEADLINE`], is dropped.
//!
//! Screens are recorded but windows are placed by the compositor as usual
//! (Global Settings → Window positions places an app on a screen).

use crate::windows::{self, Window, WindowFactory, WindowSource};
use serde_json::{json, Value};
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::ffi::{CStr, CString};
use std::os::raw::c_char;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use tessel_core::timer::{self, Timeout};

use gio::prelude::*;
use glib::translate::ToGlibPtr;

/// `~/.config/tessel/<SETTINGS_FILE>`: `{"restore": "apps"}` or `{"restore": "none"}`.
pub const SETTINGS_FILE: &str = "session-restore.json";
/// `~/.local/state/tessel/<STATE_FILE>`.
pub const STATE_FILE: &str = "session-apps.json";
/// `$XDG_RUNTIME_DIR/<ENDING_FILE>` while log out, restart or power off closes the windows.
pub const ENDING_FILE: &str = "tessel-session-ending";
/// The `restore` value that turns this on.
pub const RESTORE_APPS: &str = "apps";
pub const RESTORE_NONE: &str = "none";
/// An app launched at sign-in that shows no window within this time is not restored again.
pub const RESTORE_DEADLINE: u32 = 90_000;
/// A change is written this long after it happened.
pub const WRITE_DELAY: u32 = 1_000;
/// Between two launches at sign-in.
pub const LAUNCH_GAP: u32 = 250;
/// Overrides the systemd-run launch (tests): run `<program> <desktop id>`.
pub const LAUNCHER_ENV: &str = "TESSEL_SESSION_APPS_LAUNCHER";

/// Tessel's own applications that are documents or tools a user opens; every
/// other `org.tessel.*` and `tessel-*` entry is part of the session itself.
pub const RESTORABLE_TESSEL: [&str; 9] = [
    "org.tessel.ArchiveManager.desktop", "org.tessel.Calculator.desktop", "org.tessel.Disks.desktop",
    "org.tessel.Files.desktop", "org.tessel.Passwords.desktop", "org.tessel.Pictures.desktop",
    "org.tessel.SystemMonitor.desktop", "org.tessel.TextEditor.desktop", "org.tessel.GlobalSettings.desktop",
];

/// Programs that start another program: their name says nothing about the app.
const WRAPPERS: [&str; 12] = ["flatpak", "snap", "env", "sh", "bash", "dash", "gtk-launch", "gio", "python3", "python", "java", "xdg-open"];

pub fn settings_path() -> PathBuf { tessel_core::paths::suite_config_dir().join(SETTINGS_FILE) }
pub fn state_path() -> PathBuf { tessel_core::paths::suite_state_dir().join(STATE_FILE) }
pub fn ending_flag() -> PathBuf { tessel_core::paths::runtime_dir().join(ENDING_FILE) }

/// Whether the settings file asks for the apps to come back.
pub fn restore_enabled(path: &Path) -> bool {
    std::fs::read_to_string(path).ok().and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .is_some_and(|value| value.get("restore").and_then(Value::as_str) == Some(RESTORE_APPS))
}

/// Log out, restart or power off is closing the windows: keep the list as it is.
pub fn ending_began() {
    let path = ending_flag();
    let _ = std::fs::write(&path, b"");
}

/// The session goes on (cancelled, or the action failed).
pub fn ending_cancelled() {
    let _ = std::fs::remove_file(ending_flag());
}

// ---- the list ----------------------------------------------------------------

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SavedApp {
    pub desktop_id: String,
    /// The window's app_id when it was recorded (for the log; not used to launch).
    pub app_id: String,
    /// Output (connector) names its windows were on.
    pub outputs: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct State {
    pub apps: Vec<SavedApp>,
    /// Launched at sign-in, no window seen yet.
    pub restoring: Vec<String>,
}

fn strings(value: Option<&Value>) -> Vec<String> {
    value.and_then(Value::as_array).map(|items| items.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default()
}

/// A damaged or foreign file is an empty list.
pub fn parse_state(text: &str) -> State {
    let Ok(value) = serde_json::from_str::<Value>(text) else { return State::default() };
    if value.get("version").and_then(Value::as_i64) != Some(1) {
        return State::default();
    }
    let mut seen = HashSet::new();
    let apps = value.get("apps").and_then(Value::as_array).map(|items| {
        items.iter().filter_map(|item| {
            let desktop_id = item.get("desktop_id")?.as_str()?.to_owned();
            if !desktop_id.ends_with(".desktop") || desktop_id.contains('/') || !seen.insert(desktop_id.clone()) {
                return None;
            }
            let app_id = item.get("app_id").and_then(Value::as_str).unwrap_or_default().to_owned();
            Some(SavedApp { desktop_id, app_id, outputs: strings(item.get("outputs")) })
        }).collect()
    }).unwrap_or_default();
    State { apps, restoring: strings(value.get("restoring")) }
}

pub fn state_json(state: &State) -> String {
    let apps: Vec<Value> = state.apps.iter()
        .map(|app| json!({"desktop_id": app.desktop_id, "app_id": app.app_id, "outputs": app.outputs}))
        .collect();
    let mut text = serde_json::to_string_pretty(&json!({"version": 1, "apps": apps, "restoring": state.restoring})).unwrap_or_default();
    text.push('\n');
    text
}

pub fn read_state(path: &Path) -> State {
    std::fs::read_to_string(path).map(|text| parse_state(&text)).unwrap_or_default()
}

/// Atomic: a crash while writing leaves the previous list.
pub fn write_state(path: &Path, state: &State) -> std::io::Result<()> {
    let directory = path.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(directory)?;
    let temporary = directory.join(format!(".{}.{}", STATE_FILE, std::process::id()));
    std::fs::write(&temporary, state_json(state))?;
    std::fs::rename(&temporary, path).inspect_err(|_| { let _ = std::fs::remove_file(&temporary); })
}

// ---- installed applications ----------------------------------------------------

/// What this module needs of one installed desktop entry.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct App {
    pub id: String,
    pub wm_class: String,
    /// Base name of the program in Exec.
    pub executable: String,
    /// Exec without field codes.
    pub command: String,
    /// In the menu for this desktop (not NoDisplay, Hidden, or OnlyShowIn elsewhere).
    pub shown: bool,
    pub terminal: bool,
}

impl App {
    pub fn new(id: &str) -> Self {
        Self { id: id.into(), shown: true, ..Self::default() }
    }
}

extern "C" {
    fn g_desktop_app_info_get_type() -> glib::ffi::GType;
    fn g_desktop_app_info_get_startup_wm_class(info: *mut gio::ffi::GAppInfo) -> *const c_char;
    fn g_desktop_app_info_get_boolean(info: *mut gio::ffi::GAppInfo, key: *const c_char) -> glib::ffi::gboolean;
}

fn text(pointer: *const c_char) -> String {
    if pointer.is_null() { String::new() } else { unsafe { CStr::from_ptr(pointer) }.to_string_lossy().into_owned() }
}

fn base_name(program: &str) -> String {
    program.rsplit('/').next().unwrap_or(program).to_owned()
}

/// Exec with the field codes removed and the spaces collapsed.
pub fn plain_command(exec: &str) -> String {
    exec.split_whitespace().filter(|word| !(word.len() == 2 && word.starts_with('%'))).collect::<Vec<_>>().join(" ")
}

/// Every installed application (Gio's view of `$XDG_DATA_DIRS/applications`).
pub fn installed_apps() -> Vec<App> {
    let desktop_type: glib::Type = unsafe { glib::translate::from_glib(g_desktop_app_info_get_type()) };
    gio::AppInfo::all().into_iter().filter_map(|info| {
        let id = info.id()?.to_string();
        let raw: *mut gio::ffi::GAppInfo = info.to_glib_none().0;
        let is_desktop = info.type_().is_a(desktop_type);
        let (wm_class, terminal) = if is_desktop {
            let key = CString::new("Terminal").unwrap();
            unsafe { (text(g_desktop_app_info_get_startup_wm_class(raw)), g_desktop_app_info_get_boolean(raw, key.as_ptr()) != 0) }
        } else {
            (String::new(), false)
        };
        let executable = base_name(&text(unsafe { gio::ffi::g_app_info_get_executable(raw) }));
        let command = info.commandline().map(|c| plain_command(&c.to_string_lossy())).unwrap_or_default();
        Some(App { id, wm_class, executable, command, shown: info.should_show(), terminal })
    }).collect()
}

fn stem(id: &str) -> &str { id.strip_suffix(".desktop").unwrap_or(id) }

/// The desktop entry of a window's app_id, as Tessel Dock matches them: the
/// exact id, then a unique case-insensitive id, StartupWMClass, and (for an
/// app_id without dots) the unique last part of an id or program name. An
/// ambiguous guess is no match.
pub fn resolve<'a>(apps: &'a [App], app_id: &str) -> Option<&'a App> {
    let value = app_id.trim();
    if value.is_empty() {
        return None;
    }
    let unique = |matches: Vec<&'a App>| if matches.len() == 1 { Some(matches[0]) } else { None };
    if let Some(app) = apps.iter().find(|app| app.id == value || stem(&app.id) == value) {
        return Some(app);
    }
    let folded = value.to_lowercase();
    if let Some(app) = unique(apps.iter().filter(|app| stem(&app.id).to_lowercase() == folded).collect()) {
        return Some(app);
    }
    if let Some(app) = unique(apps.iter().filter(|app| !app.wm_class.is_empty() && app.wm_class.to_lowercase() == folded).collect()) {
        return Some(app);
    }
    if value.contains('.') {
        return None;
    }
    let last = |id: &str| stem(id).rsplit('.').next().unwrap_or_default().to_lowercase();
    if let Some(app) = unique(apps.iter().filter(|app| last(&app.id) == folded).collect()) {
        return Some(app);
    }
    unique(apps.iter().filter(|app| !WRAPPERS.contains(&app.executable.as_str()) && app.executable.to_lowercase() == folded).collect())
}

/// Part of the session, not an app a user opened.
pub fn is_session_component(desktop_id: &str) -> bool {
    (desktop_id.starts_with("org.tessel.") && !RESTORABLE_TESSEL.contains(&desktop_id)) || desktop_id.starts_with("tessel-")
        || desktop_id == "tessel.desktop"
}

fn listable(app: &App) -> bool {
    app.shown && !app.terminal && !is_session_component(&app.id)
}

/// The apps of these windows, in window order, one entry per application.
pub fn snapshot(windows: &[Window], apps: &[App]) -> Vec<SavedApp> {
    let mut result: Vec<SavedApp> = Vec::new();
    for window in windows.iter().filter(|window| window.parent_id.is_empty()) {
        let Some(app) = resolve(apps, &window.app_id).filter(|app| listable(app)) else { continue };
        let index = match result.iter().position(|saved| saved.desktop_id == app.id) {
            Some(index) => index,
            None => {
                result.push(SavedApp { desktop_id: app.id.clone(), app_id: window.app_id.clone(), outputs: Vec::new() });
                result.len() - 1
            }
        };
        for output in &window.outputs {
            if !result[index].outputs.contains(output) {
                result[index].outputs.push(output.clone());
            }
        }
    }
    result
}

// ---- autostart -----------------------------------------------------------------

/// What the session's XDG autostart starts anyway.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Autostart {
    pub ids: HashSet<String>,
    pub commands: HashSet<String>,
    pub programs: HashSet<String>,
}

impl Autostart {
    /// `$XDG_CONFIG_HOME/autostart` first, then every `$XDG_CONFIG_DIRS/autostart`;
    /// the first file of a name wins. Hidden, turned off, and other desktops' entries do not start.
    pub fn read(dirs: &[PathBuf], desktops: &[&str]) -> Self {
        let mut result = Self::default();
        let mut seen = HashSet::new();
        for dir in dirs {
            let Ok(entries) = std::fs::read_dir(dir) else { continue };
            let mut names: Vec<String> = entries.filter_map(|e| e.ok()?.file_name().into_string().ok()).collect();
            names.sort();
            for name in names {
                if !name.ends_with(".desktop") || name.starts_with('.') || !seen.insert(name.clone()) {
                    continue;
                }
                let file = glib::KeyFile::new();
                if file.load_from_file(dir.join(&name), glib::KeyFileFlags::NONE).is_err() {
                    continue;
                }
                let group = "Desktop Entry";
                let flag = |key: &str| file.boolean(group, key).unwrap_or(false);
                let list = |key: &str| file.string(group, key).map(|v| v.split(';').filter(|s| !s.is_empty()).map(str::to_owned).collect::<Vec<_>>());
                if flag("Hidden") || file.boolean(group, "X-GNOME-Autostart-enabled").is_ok_and(|on| !on) {
                    continue;
                }
                if let Ok(only) = list("OnlyShowIn") {
                    if !only.iter().any(|d| desktops.contains(&d.as_str())) {
                        continue;
                    }
                }
                if list("NotShowIn").is_ok_and(|not| not.iter().any(|d| desktops.contains(&d.as_str()))) {
                    continue;
                }
                let exec = file.string(group, "Exec").map(|s| s.to_string()).unwrap_or_default();
                let command = plain_command(&exec);
                if let Some(program) = command.split(' ').next().filter(|p| !p.is_empty()) {
                    let program = base_name(program);
                    if !WRAPPERS.contains(&program.as_str()) {
                        result.programs.insert(program);
                    }
                }
                if !command.is_empty() {
                    result.commands.insert(command);
                }
                result.ids.insert(name);
            }
        }
        result
    }

    pub fn session() -> Self {
        let mut dirs = vec![tessel_core::paths::config_home().join("autostart")];
        let system = std::env::var("XDG_CONFIG_DIRS").ok().filter(|v| !v.is_empty()).unwrap_or_else(|| "/etc/xdg".into());
        dirs.extend(system.split(':').filter(|d| !d.is_empty()).map(|d| PathBuf::from(d).join("autostart")));
        Self::read(&dirs, &["Tessel", "wlroots"])
    }

    pub fn starts(&self, app: &App) -> bool {
        self.ids.contains(&app.id) || (!app.command.is_empty() && self.commands.contains(&app.command))
            || (!app.executable.is_empty() && !WRAPPERS.contains(&app.executable.as_str()) && self.programs.contains(&app.executable))
    }
}

/// (desktop ids to launch, the list to keep) for a sign-in: `open` are the
/// desktop ids with a window already.
pub fn plan_restore(state: &State, apps: &[App], open: &HashSet<String>, autostart: &Autostart) -> (Vec<String>, Vec<SavedApp>) {
    let mut launch = Vec::new();
    let mut keep = Vec::new();
    for saved in &state.apps {
        // Launched last time and never showed a window: crashed at startup.
        if state.restoring.contains(&saved.desktop_id) {
            continue;
        }
        let Some(app) = apps.iter().find(|app| app.id == saved.desktop_id).filter(|app| listable(app)) else { continue };
        keep.push(saved.clone());
        if !open.contains(&app.id) && !autostart.starts(app) {
            launch.push(app.id.clone());
        }
    }
    (launch, keep)
}

// ---- launching -----------------------------------------------------------------

/// Execution metadata of this unit, never an app's (Tessel Dock's `SERVICE_ENV`).
pub const SERVICE_ENV: [&str; 19] = [
    "INVOCATION_ID", "JOURNAL_STREAM", "NOTIFY_SOCKET", "WATCHDOG_PID", "WATCHDOG_USEC", "WATCHDOG_DEVICE", "LISTEN_PID",
    "LISTEN_FDS", "LISTEN_FDNAMES", "SYSTEMD_EXEC_PID", "MAINPID", "MANAGERPID", "PIDFILE", "EXIT_CODE", "EXIT_STATUS",
    "SERVICE_RESULT", "GIO_LAUNCHED_DESKTOP_FILE", "GIO_LAUNCHED_DESKTOP_FILE_PID", "TESSEL_DOCK_LAUNCH_STARTUP_ID",
];

/// Tessel Dock's `launch_command` for `tessel-dock-launch --launch-desktop <id>`:
/// a separate app service in app.slice, never tied to this unit.
pub fn launch_command(helper: &str, desktop_id: &str, environment: &[String], unit: &str) -> Vec<String> {
    let valid = |name: &str| {
        let mut chars = name.chars();
        chars.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_') && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
    };
    let mut command: Vec<String> = ["/usr/bin/systemd-run", "--user", "--collect", "--quiet", "--service-type=forking",
        "--property=GuessMainPID=no", "--property=ExitType=cgroup", "--property=TimeoutStartSec=90s", "--slice=app.slice",
        "--expand-environment=no"].iter().map(|s| s.to_string()).collect();
    command.push(format!("--unit={unit}"));
    let mut names: Vec<&String> = environment.iter().filter(|name| valid(name) && !SERVICE_ENV.contains(&name.as_str())).collect();
    names.sort();
    names.dedup();
    command.extend(names.into_iter().map(|name| format!("--setenv={name}")));
    command.extend(["--".into(), helper.into(), "--launch-desktop".into(), desktop_id.into()]);
    command
}

/// `app-tessel-dock-<uuid4 hex>.service`.
pub fn unit_name() -> String {
    format!("app-tessel-dock-{}.service", glib::uuid_string_random().replace('-', ""))
}

/// The argv that launches one app.
pub fn launch_argv(desktop_id: &str) -> Vec<String> {
    if let Some(program) = std::env::var_os(LAUNCHER_ENV).filter(|v| !v.is_empty()) {
        return vec![program.to_string_lossy().into_owned(), desktop_id.to_owned()];
    }
    let helper = tessel_core::paths::program("tessel-dock-launch").to_string_lossy().into_owned();
    let environment: Vec<String> = std::env::vars_os().filter_map(|(k, _)| k.into_string().ok()).collect();
    launch_command(&helper, desktop_id, &environment, &unit_name())
}

pub type Launch = Rc<dyn Fn(&str)>;

/// Starts the argv without waiting for it (the child is reaped when it ends).
pub fn spawn_launch() -> Launch {
    Rc::new(|desktop_id: &str| {
        let argv = launch_argv(desktop_id);
        let args: Vec<&std::ffi::OsStr> = argv.iter().map(std::ffi::OsStr::new).collect();
        match gio::Subprocess::newv(&args, gio::SubprocessFlags::STDOUT_SILENCE | gio::SubprocessFlags::STDERR_SILENCE) {
            Ok(child) => child.wait_async(None::<&gio::Cancellable>, |_| {}),
            Err(error) => eprintln!("tessel-session: could not start {desktop_id}: {}", error.message()),
        }
    })
}

// ---- the watcher ---------------------------------------------------------------

/// Where the watcher reads and writes, and what it starts (tests replace these).
pub struct Options {
    pub settings: PathBuf,
    pub state: PathBuf,
    pub ending: PathBuf,
    pub factory: Option<WindowFactory>,
    pub apps: Rc<dyn Fn() -> Vec<App>>,
    pub autostart: Rc<dyn Fn() -> Autostart>,
    pub launch: Launch,
    pub restore_deadline: u32,
    pub write_delay: u32,
    pub launch_gap: u32,
    /// Called when the watcher ends (the window helper was lost).
    pub on_quit: Rc<dyn Fn()>,
}

impl Options {
    pub fn session(on_quit: Rc<dyn Fn()>) -> Self {
        Self {
            settings: settings_path(), state: state_path(), ending: ending_flag(), factory: windows::helper_factory(),
            apps: Rc::new(installed_apps), autostart: Rc::new(Autostart::session), launch: spawn_launch(),
            restore_deadline: RESTORE_DEADLINE, write_delay: WRITE_DELAY, launch_gap: LAUNCH_GAP, on_quit,
        }
    }
}

struct Inner {
    options: Options,
    backend: RefCell<Option<Rc<dyn WindowSource>>>,
    monitor: RefCell<Option<gio::FileMonitor>>,
    enabled: Cell<bool>,
    /// Restore once, at the first ready helper of a watcher started with the setting on.
    restore_due: Cell<bool>,
    /// Between the first ready helper and the restore: the old list is still to be read.
    restore_scheduled: Cell<bool>,
    ready_seen: Cell<bool>,
    apps: RefCell<Vec<App>>,
    /// The app_ids when the entries were last read again for an unknown one.
    unresolved: RefCell<Vec<String>>,
    /// Launched at sign-in, no window yet, with their saved entries.
    pending: RefCell<Vec<SavedApp>>,
    latest: RefCell<Option<State>>,
    written: RefCell<Option<State>>,
    write_timer: RefCell<Option<Timeout>>,
    timers: RefCell<Vec<Timeout>>,
}

#[derive(Clone)]
pub struct Watcher(Rc<Inner>);

impl Watcher {
    pub fn new(options: Options) -> Self {
        Self(Rc::new(Inner {
            options, backend: RefCell::new(None), monitor: RefCell::new(None), enabled: Cell::new(false),
            restore_due: Cell::new(false), restore_scheduled: Cell::new(false), ready_seen: Cell::new(false), apps: RefCell::default(), unresolved: RefCell::default(), pending: RefCell::default(),
            latest: RefCell::new(None), written: RefCell::new(None), write_timer: RefCell::new(None), timers: RefCell::default(),
        }))
    }

    fn weak(&self) -> Weak<Inner> { Rc::downgrade(&self.0) }

    /// A sign-in: an ending flag left by the last session is stale.
    pub fn start(&self) {
        let _ = std::fs::remove_file(&self.0.options.ending);
        if let Ok(monitor) = gio::File::for_path(&self.0.options.settings).monitor_file(gio::FileMonitorFlags::NONE, None::<&gio::Cancellable>) {
            let weak = self.weak();
            monitor.connect_changed(move |_, _, _, _| if let Some(inner) = weak.upgrade() { Watcher(inner).settings_changed() });
            self.0.monitor.replace(Some(monitor));
        }
        let enabled = restore_enabled(&self.0.options.settings);
        self.0.restore_due.set(enabled);
        self.apply(enabled);
    }

    pub fn is_enabled(&self) -> bool { self.0.enabled.get() }
    pub fn pending(&self) -> Vec<String> { self.0.pending.borrow().iter().map(|a| a.desktop_id.clone()).collect() }

    fn settings_changed(&self) {
        let enabled = restore_enabled(&self.0.options.settings);
        if enabled != self.0.enabled.get() {
            self.apply(enabled);
        }
    }

    fn apply(&self, enabled: bool) {
        self.0.enabled.set(enabled);
        if !enabled {
            // "Don't restore": nothing is kept for a later sign-in.
            self.stop_backend();
            self.0.pending.borrow_mut().clear();
            self.0.latest.replace(None);
            self.0.written.replace(None);
            let _ = std::fs::remove_file(&self.0.options.state);
            return;
        }
        if self.0.backend.borrow().is_some() {
            return;
        }
        let Some(factory) = self.0.options.factory.clone() else {
            eprintln!("tessel-session: the window helper (tessel-dock-toplevel) is not installed; open apps are not recorded");
            (self.0.options.on_quit)();
            return;
        };
        self.0.apps.replace((self.0.options.apps)());
        let weak = self.weak();
        let changed: Rc<dyn Fn()> = Rc::new(move || if let Some(inner) = weak.upgrade() { Watcher(inner).changed() });
        let weak = self.weak();
        let error: Rc<dyn Fn(String)> = Rc::new(move |message| if let Some(inner) = weak.upgrade() { Watcher(inner).lost(&message) });
        let backend = factory(changed, error);
        self.0.backend.replace(Some(backend.clone()));
        backend.start();
    }

    fn stop_backend(&self) {
        if let Some(timer) = self.0.write_timer.take() {
            timer.cancel();
        }
        for timer in self.0.timers.take() {
            timer.cancel();
        }
        if let Some(backend) = self.0.backend.take() {
            backend.close();
        }
        self.0.ready_seen.set(false);
        self.0.restore_scheduled.set(false);
    }

    /// The compositor is gone (the session ended or crashed): an unwritten change
    /// may be windows closing with it, so it is dropped.
    fn lost(&self, message: &str) {
        eprintln!("tessel-session: {message}");
        self.0.latest.replace(None);
        self.stop_backend();
        (self.0.options.on_quit)();
    }

    fn windows(&self) -> Option<Vec<Window>> {
        let backend = self.0.backend.borrow().clone()?;
        backend.ready().then(|| backend.windows())
    }

    fn changed(&self) {
        if !self.0.enabled.get() || self.windows().is_none() {
            return;
        }
        if !self.0.ready_seen.replace(true) && self.0.restore_due.replace(false) {
            // wlr-foreign-toplevel sends the open windows before "done"; give
            // the helper one main-loop turn to publish them (as EndSession does).
            self.0.restore_scheduled.set(true);
            let weak = self.weak();
            let timer = timer::once(150, move || if let Some(inner) = weak.upgrade() { Watcher(inner).restore() });
            self.0.timers.borrow_mut().push(timer);
            return;
        }
        self.record();
    }

    fn restore(&self) {
        self.0.restore_scheduled.set(false);
        let Some(windows) = self.windows() else { return };
        let apps = self.0.apps.borrow().clone();
        let state = read_state(&self.0.options.state);
        let open: HashSet<String> = snapshot(&windows, &apps).into_iter().map(|saved| saved.desktop_id).collect();
        let (launch, keep) = plan_restore(&state, &apps, &open, &(self.0.options.autostart)());
        for dropped in state.restoring.iter().filter(|id| state.apps.iter().any(|a| &a.desktop_id == *id)) {
            eprintln!("tessel-session: not reopening {dropped}: it showed no window when it was reopened last time");
        }
        let pending: Vec<SavedApp> = keep.iter().filter(|saved| launch.contains(&saved.desktop_id)).cloned().collect();
        self.0.pending.replace(pending);
        // Written before anything starts, so a crash during the launches is remembered.
        let state = State { apps: keep, restoring: launch.clone() };
        if let Err(error) = write_state(&self.0.options.state, &state) {
            eprintln!("tessel-session: {}: {error}", self.0.options.state.display());
        }
        self.0.written.replace(Some(state));
        for (index, desktop_id) in launch.into_iter().enumerate() {
            let weak = self.weak();
            let timer = timer::once(index as u32 * self.0.options.launch_gap, move || {
                if let Some(inner) = weak.upgrade() {
                    if inner.enabled.get() {
                        (inner.options.launch)(&desktop_id);
                    }
                }
            });
            self.0.timers.borrow_mut().push(timer);
        }
        if !self.0.pending.borrow().is_empty() {
            let weak = self.weak();
            let timer = timer::once(self.0.options.restore_deadline, move || {
                if let Some(inner) = weak.upgrade() {
                    let this = Watcher(inner);
                    for app in this.0.pending.take() {
                        eprintln!("tessel-session: {} showed no window after it was reopened; it is not reopened again", app.desktop_id);
                    }
                    this.record();
                }
            });
            self.0.timers.borrow_mut().push(timer);
        }
        self.record();
    }

    /// The list now: open apps, then apps still starting from the last session.
    fn record(&self) {
        if !self.0.enabled.get() || self.0.restore_scheduled.get() || self.0.options.ending.exists() {
            return;
        }
        let Some(windows) = self.windows() else { return };
        // A window of an app installed during the session: read the entries again.
        let unknown = windows.iter().any(|w| w.parent_id.is_empty() && !w.app_id.is_empty() && resolve(&self.0.apps.borrow(), &w.app_id).is_none());
        let unknown_ids: Vec<String> = windows.iter().map(|w| w.app_id.clone()).collect();
        if unknown && *self.0.unresolved.borrow() != unknown_ids {
            self.0.unresolved.replace(unknown_ids);
            self.0.apps.replace((self.0.options.apps)());
        }
        let mut apps = snapshot(&windows, &self.0.apps.borrow());
        self.0.pending.borrow_mut().retain(|pending| !apps.iter().any(|open| open.desktop_id == pending.desktop_id));
        let pending = self.0.pending.borrow().clone();
        let restoring: Vec<String> = pending.iter().map(|saved| saved.desktop_id.clone()).collect();
        apps.extend(pending);
        let state = State { apps, restoring };
        if self.0.written.borrow().as_ref() == Some(&state) {
            self.0.latest.replace(None);
            return;
        }
        self.0.latest.replace(Some(state));
        if self.0.write_timer.borrow().is_none() {
            let weak = self.weak();
            let timer = timer::once(self.0.options.write_delay, move || {
                if let Some(inner) = weak.upgrade() {
                    inner.write_timer.replace(None);
                    Watcher(inner).flush();
                }
            });
            self.0.write_timer.replace(Some(timer));
        }
    }

    fn flush(&self) {
        let Some(state) = self.0.latest.take() else { return };
        if !self.0.enabled.get() {
            return;
        }
        match write_state(&self.0.options.state, &state) {
            Ok(()) => { self.0.written.replace(Some(state)); }
            Err(error) => eprintln!("tessel-session: {}: {error}", self.0.options.state.display()),
        }
    }

    pub fn close(&self) {
        self.stop_backend();
        self.0.monitor.replace(None);
    }
}

/// `tessel-session --session-apps`: runs until the window helper is lost or the unit is stopped.
pub fn main() -> i32 {
    let main_loop = glib::MainLoop::new(None, false);
    let quit = main_loop.clone();
    let watcher = Watcher::new(Options::session(Rc::new(move || quit.quit())));
    watcher.start();
    // SIGTERM (the shutdown script, the end of graphical-session.target) ends
    // the process at once: nothing that happens to the windows after it is written.
    main_loop.run();
    watcher.close();
    0
}

#[cfg(test)]
#[path = "apps_tests.rs"]
mod tests;
