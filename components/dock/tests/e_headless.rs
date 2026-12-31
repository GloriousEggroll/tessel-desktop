//! W-e whole-application tests in a private headless tessel-wc (2 outputs):
//! the real `tessel-dock` binary with a fake HOME, driven like the session does —
//! CLI (`--check`, `--menu`, `--toggle-desktop`, …), sd_notify readiness,
//! `org.tessel.Dock.Settings` on the private bus (GetWorkareas, Apply,
//! WorkareasChanged), a virtual pointer (wlrctl) and grim screenshots.
//! Windows are GTK windows of this test process; their compositor state is
//! observed through tessel-dock's own `wl::WindowBackend`.
//!
//! Ports (behaviour level): test_native_integration.py (singleton/health/
//! shutdown, per-monitor reservation, float gap tracking, show desktop,
//! fullscreen covers the dock), test_bar_reservation.py, test_workareas.py
//! (UI side), test_hot_corners.py, test_separate_app_dock(_ui).py,
//! test_group_positions_ui.py, test_utility_ui.py, test_dock_ui.py
//! (menu launcher, menu toggle/current output, hotkey fullscreen option,
//! window selection), test_efficiency_ui.py (menu/preview churn memory).
//!
//! Runs only inside tests/run_e_headless.sh (TESSEL_DOCK_E_HEADLESS=1); anywhere
//! else it exits 0 without touching anything.

use gtk::prelude::*;
use gtk::{gio, glib};
use serde_json::Value;
use std::cell::RefCell;
use std::os::unix::net::UnixDatagram;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::rc::Rc;
use std::time::{Duration, Instant};
use tessel_dock::wl::WindowBackend;

const BIN: &str = env!("CARGO_BIN_EXE_tessel-dock");
/// The Tessel programs the dock may run; the test dock finds fakes beside itself.
const FAKE_PROGRAMS: &[&str] = &[
    "tessel-power-status", "tessel-battery-status", "tessel-brightness-status", "tessel-network-status",
    "tessel-capslock-status", "tessel-notifications-status", "tessel-weather-status", "tessel-keyboard-status",
    "tessel-tiling-status", "tessel-printers-status", "tessel-printers", "tessel-keep-awake", "tessel-capture", "tessel-settings", "tessel-system-monitor",
    "tessel-dock-launch",
];
/// tessel-wc lays the private outputs out as HEADLESS-2 (0,0) then HEADLESS-1 (1280,0).
const H1: i32 = 1280;
const H1_REGION: &str = "1280,0 1280x720";

macro_rules! ensure {
    ($cond:expr, $($msg:tt)+) => { if !$cond { return Err(format!($($msg)+)); } };
}

fn pump() {
    let context = glib::MainContext::default();
    while context.pending() {
        context.iteration(false);
    }
}

fn wait_for(seconds: f64, mut predicate: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + Duration::from_secs_f64(seconds);
    loop {
        pump();
        if predicate() {
            return true;
        }
        if Instant::now() >= end {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn settle(seconds: f64) { wait_for(seconds, || false); }

fn root() -> PathBuf { PathBuf::from(std::env::var("TMPDIR").expect("TMPDIR")) }

/// The dock binary linked into a private directory (on the target disk) with
/// fake Tessel programs beside it, so `tessel_core::paths::program` never finds
/// a real status stream, Settings or shell CLI. The fake `tessel-shell-cli`
/// records Activities requests (hot corners) in `$HOME/activities.log`.
fn dock_bin() -> &'static Path {
    static DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    DIR.get_or_init(|| {
        use std::os::unix::fs::PermissionsExt;
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("e_headless-bin-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let dock = dir.join("tessel-dock");
        if std::fs::hard_link(BIN, &dock).is_err() {
            std::fs::copy(BIN, &dock).unwrap();
        }
        let mut fakes: Vec<(&str, &str)> = FAKE_PROGRAMS.iter().map(|name| (*name, "#!/bin/sh\nexit 1\n")).collect();
        fakes.push(("tessel-shell-cli", "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"$HOME/activities.log\"\n"));
        for (name, script) in fakes {
            std::fs::write(dir.join(name), script).unwrap();
            std::fs::set_permissions(dir.join(name), std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        dock
    })
}

/// One dock process with its own fake HOME.
struct Dock {
    child: Child,
    home: PathBuf,
    ready: Option<Duration>,
}

fn home(name: &str, config: &Value) -> PathBuf {
    let home = root().join("homes").join(name);
    let _ = std::fs::remove_dir_all(&home);
    for sub in [".config/tessel/dock", ".config/tessel-wc", ".cache", ".local/share", ".local/state"] {
        std::fs::create_dir_all(home.join(sub)).unwrap();
    }
    std::fs::write(home.join(".config/tessel-wc/rc.xml"), "<labwc_config/>\n").unwrap();
    let mut config = config.clone();
    config["version"] = Value::from(1);
    std::fs::write(home.join(".config/tessel/dock/config.json"), serde_json::to_string_pretty(&config).unwrap()).unwrap();
    home
}

fn command(home: &Path) -> Command {
    let mut command = Command::new(dock_bin());
    command.env("HOME", home).env("XDG_CONFIG_HOME", home.join(".config")).env("XDG_CACHE_HOME", home.join(".cache"))
        .env("XDG_DATA_HOME", home.join(".local/share")).env("XDG_STATE_HOME", home.join(".local/state"))
        .env("XDG_CONFIG_DIRS", root().join("none")).env_remove("TESSEL_WC_PID").env_remove("NOTIFY_SOCKET");
    command
}

fn run_cli(home: &Path, args: &[&str]) -> (i32, String, String) {
    if std::env::var_os("E_DEBUG").is_some() {
        eprintln!("run_cli {args:?}");
    }
    let output = command(home).args(args).stdin(Stdio::null()).output().expect("run tessel-dock");
    (output.status.code().unwrap_or(-1), String::from_utf8_lossy(&output.stdout).into_owned(),
     String::from_utf8_lossy(&output.stderr).into_owned())
}

impl Dock {
    fn start(name: &str, config: Value) -> Result<Dock, String> {
        Self::start_with(name, config, |_| {})
    }

    /// `setup` sees the fake HOME before the dock starts.
    fn start_with(name: &str, config: Value, setup: impl FnOnce(&Path)) -> Result<Dock, String> {
        let home = home(name, &config);
        setup(&home);
        let socket_path = root().join(format!("notify-{name}"));
        let _ = std::fs::remove_file(&socket_path);
        let socket = UnixDatagram::bind(&socket_path).map_err(|e| e.to_string())?;
        socket.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        let t0 = Instant::now();
        let mut command = command(&home);
        // Desktop settings written by `setup`, else the memory backend's defaults.
        if home.join(".config/glib-2.0/settings/keyfile").exists() {
            command.env("GSETTINGS_BACKEND", "keyfile");
        }
        let child = command.env("NOTIFY_SOCKET", &socket_path).stdin(Stdio::null())
            .stdout(std::fs::File::create(home.join("dock.log")).unwrap())
            .stderr(std::fs::File::create(home.join("dock.err")).unwrap()).spawn().map_err(|e| e.to_string())?;
        let mut buffer = [0u8; 4096];
        let mut ready = None;
        while let Ok(size) = socket.recv(&mut buffer) {
            let text = String::from_utf8_lossy(&buffer[..size]);
            if text.contains("READY=1") {
                ensure!(text == "READY=1\nSTATUS=Dock and system tray ready", "notify payload {text:?}");
                ready = Some(t0.elapsed());
                break;
            }
        }
        let dock = Dock { child, home, ready };
        ensure!(dock.ready.is_some(), "dock {name} never announced READY: {}", dock.log());
        settle(0.8);
        Ok(dock)
    }

    fn log(&self) -> String { std::fs::read_to_string(self.home.join("dock.err")).unwrap_or_default() }

    fn cli(&self, args: &[&str]) -> (i32, String, String) { run_cli(&self.home, args) }

    fn check(&self) -> Result<Value, String> {
        let (code, out, err) = self.cli(&["--check"]);
        ensure!(code == 0, "--check failed {code}: {out} {err}");
        serde_json::from_str(&out).map_err(|e| format!("{e}: {out}"))
    }

    fn activities(&self) -> String {
        std::fs::read_to_string(self.home.join("activities.log")).unwrap_or_default()
    }

    fn stop(mut self) -> Result<i32, String> {
        unsafe { libc::kill(self.child.id() as i32, libc::SIGTERM) };
        let end = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(status) = self.child.try_wait().map_err(|e| e.to_string())? {
                return Ok(status.code().unwrap_or(-1));
            }
            ensure!(Instant::now() < end, "dock ignored SIGTERM");
            settle(0.05);
        }
    }
}

impl Drop for Dock {
    fn drop(&mut self) {
        if let Ok(None) = self.child.try_wait() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

fn bus() -> gio::DBusConnection { gio::bus_get_sync(gio::BusType::Session, None::<&gio::Cancellable>).expect("private bus") }

fn settings_call(method: &str, args: Option<&glib::Variant>) -> Result<glib::Variant, String> {
    bus().call_sync(Some("org.tessel.Dock"), "/org/tessel/Dock/Settings", "org.tessel.Dock.Settings", method, args, None,
                    gio::DBusCallFlags::NONE, 5000, None::<&gio::Cancellable>).map_err(|e| e.to_string())
}

fn workareas() -> Result<Value, String> {
    let reply = settings_call("GetWorkareas", None)?;
    let (text,): (String,) = reply.get().ok_or("reply type")?;
    serde_json::from_str(&text).map_err(|e| e.to_string())
}

/// Insets (top, bottom, left, right) of one monitor's workarea.
fn insets(snapshot: &Value, monitor: &str) -> Option<[i64; 4]> {
    let entry = snapshot["monitors"].as_array()?.iter().find(|m| m["name"] == monitor)?;
    let g: Vec<i64> = entry["geometry"].as_array()?.iter().filter_map(Value::as_i64).collect();
    let w: Vec<i64> = entry["workarea"].as_array()?.iter().filter_map(Value::as_i64).collect();
    Some([w[1] - g[1], (g[1] + g[3]) - (w[1] + w[3]), w[0] - g[0], (g[0] + g[2]) - (w[0] + w[2])])
}

fn pointer(x: i32, y: i32) {
    let _ = Command::new("wlrctl").args(["pointer", "move", "-100000", "-100000"]).output();
    let _ = Command::new("wlrctl").args(["pointer", "move", &x.to_string(), &y.to_string()]).output();
}

fn click(button: &str) { let _ = Command::new("wlrctl").args(["pointer", "click", button]).output(); }

/// A region of the screen as raw PPM bytes.
fn frame(region: &str) -> Vec<u8> {
    Command::new("grim").args(["-t", "ppm", "-g", region, "-"]).output().map(|o| o.stdout).unwrap_or_default()
}

/// RGB of one screen pixel.
fn pixel(x: i32, y: i32) -> [u8; 3] {
    let data = frame(&format!("{x},{y} 1x1"));
    let n = data.len();
    if n < 3 { [0, 0, 0] } else { [data[n - 3], data[n - 2], data[n - 1]] }
}

struct Observer {
    backend: WindowBackend,
}

impl Observer {
    fn new() -> Result<Observer, String> {
        let backend = WindowBackend::new(|| {}, |_| {});
        backend.start();
        ensure!(wait_for(10.0, || backend.ready()), "observer backend not ready: {}", backend.error());
        Ok(Observer { backend })
    }
    fn window(&self, title: &str) -> Option<tessel_dock::wl::Window> {
        self.backend.windows().values().find(|w| w.title == title).cloned()
    }
}

fn gtk_window(observer: &Observer, title: &str, setup: impl FnOnce(&gtk::Window)) -> Result<gtk::Window, String> {
    let window = gtk::Window::builder().title(title).default_width(360).default_height(240).build();
    window.set_child(Some(&gtk::Label::new(Some(title))));
    setup(&window);
    window.present();
    ensure!(wait_for(10.0, || observer.window(title).is_some()), "{title} never appeared");
    Ok(window)
}

// ------------------------------------------------------------------ tests

const CHECK_KEYS: [&str; 17] = ["ready", "docks", "mode", "application_display", "monitor_labels", "menu_hotkey_fullscreen",
    "visible_groups", "app_docks", "hot_corners", "windows", "outputs", "error", "icon_theme", "appearance", "background", "panel", ""];
const BACKGROUND_KEYS: [&str; 17] = ["transparency", "frosted", "frost_strength", "transparency_enabled", "apps_transparency",
    "apps_transparency_enabled", "apps_frosted", "apps_frost_strength", "apps_rounded_corners", "match_wallpaper",
    "gtk_color_scheme_error", "papirus_folders_error", "rounded_corners", "float_mode", "colors", "screens", "error"];
const PANEL_KEYS: [&str; 10] = ["workspaces_ready", "workspaces", "tray_ready", "tray_watcher", "tray_host_registered",
    "tray_watcher_owner", "tray_items", "indicators", "indicator_states", "status_errors"];

fn keys(value: &Value) -> Vec<String> { value.as_object().map(|m| m.keys().cloned().collect()).unwrap_or_default() }

fn launcher_options_never_start_a_dock_and_singleton_health_shutdown() -> Result<(), String> {
    let home = home("launcher", &serde_json::json!({}));
    for option in ["--check", "--quit", "--menu", "--menu-hotkey", "--toggle-desktop", "--desktop-status"] {
        let (code, _out, _err) = run_cli(&home, &[option]);
        ensure!(code != 0, "{option} without a dock succeeded");
    }
    let owner = bus().call_sync(Some("org.freedesktop.DBus"), "/org/freedesktop/DBus", "org.freedesktop.DBus", "NameHasOwner",
                                Some(&("org.tessel.Dock",).to_variant()), None, gio::DBusCallFlags::NONE, 2000,
                                None::<&gio::Cancellable>).map_err(|e| e.to_string())?;
    ensure!(owner.get::<(bool,)>() == Some((false,)), "a launcher option started a dock");
    let dock = Dock::start("health", serde_json::json!({"mode": "dock"}))?;
    // (Like Python, a non-launcher option with no dock running would start one.)
    let (code, out, err) = dock.cli(&["--bogus"]);
    ensure!(code == 2 && out.is_empty() && err == "Unknown option: --bogus\n", "unknown option: {code} {out:?} {err:?}");
    let check = dock.check()?;
    let mut expected: Vec<&str> = CHECK_KEYS.to_vec();
    expected.pop();
    ensure!(keys(&check) == expected, "--check keys {:?}", keys(&check));
    ensure!(keys(&check["background"]) == BACKGROUND_KEYS, "background keys {:?}", keys(&check["background"]));
    ensure!(keys(&check["panel"]) == PANEL_KEYS, "panel keys {:?}", keys(&check["panel"]));
    ensure!(keys(&check["hot_corners"]) == ["ready", "enabled", "delay_ms", "pending", "corners", "error"], "hot corner keys");
    ensure!(check["ready"] == true && check["docks"] == 2 && check["panel"]["tray_host_registered"] == true, "health {check}");
    let (code, out, _) = dock.cli(&["--check"]);
    ensure!(code == 0 && out.starts_with("{\"ready\": true, \"docks\": 2, \"mode\": \"dock\"") && out.ends_with("}\n"),
            "python json.dumps layout: {out}");
    // A second plain start forwards to the primary and exits.
    let (code, _, _) = dock.cli(&[]);
    ensure!(code == 0, "second instance exit {code}");
    let (_, status, _) = dock.cli(&["--desktop-status"]);
    ensure!(status == "{\"text\": \"\\uf2d2\", \"tooltip\": \"Show desktop\", \"class\": [\"regular\"], \"active\": false}\n",
            "desktop status {status:?}");
    let (code, _, _) = dock.cli(&["--quit"]);
    ensure!(code == 0, "--quit exit {code}");
    let mut dock = dock;
    ensure!(wait_for(10.0, || matches!(dock.child.try_wait(), Ok(Some(_)))), "--quit did not stop the dock");
    // The status the unit lists in RestartPreventExitStatus=, so --quit is final.
    let status = dock.child.try_wait().ok().flatten().and_then(|status| status.code());
    ensure!(status == Some(tessel_dock::app::EXIT_QUIT_REQUESTED), "--quit left exit status {status:?}");
    let unit = include_str!("../../../data/units/tessel-dock.service");
    for line in ["Restart=always", "SuccessExitStatus=75", "RestartPreventExitStatus=75"] {
        ensure!(unit.lines().any(|l| l == line), "tessel-dock.service lacks {line}");
    }
    let dock2 = Dock::start("sigterm", serde_json::json!({"mode": "bar"}))?;
    ensure!(dock2.stop()? == 0, "SIGTERM exit status");
    Ok(())
}

fn every_edge_reserves_bar_plus_gap_unless_it_hides() -> Result<(), String> {
    for edge in ["top", "bottom", "left", "right"] {
        let dock = Dock::start(&format!("edge-{edge}"), serde_json::json!({
            "mode": "bar", "edge": edge, "auto_hide": false, "bar_float_mode": true, "gap": 8, "hide_delay_ms": 0}))?;
        pointer(640, 360);
        settle(1.0);
        let snapshot = workareas()?;
        for monitor in ["HEADLESS-1", "HEADLESS-2"] {
            let inset = insets(&snapshot, monitor).ok_or("missing monitor")?;
            let index = ["top", "bottom", "left", "right"].iter().position(|e| *e == edge).unwrap();
            ensure!(inset[index] > 8 && inset.iter().enumerate().all(|(i, v)| i == index || *v == 0),
                    "{edge} {monitor} insets {inset:?}");
        }
        dock.stop()?;
    }
    // An auto-hiding bar gives its strip back to windows and desktop icons (#31),
    // and so does any dock with Reserve space for the dock off.
    for (name, config) in [
        ("hidden-bar", serde_json::json!({"mode": "bar", "edge": "bottom", "auto_hide": true, "bar_float_mode": true, "gap": 8, "hide_delay_ms": 0})),
        ("unreserved-bar", serde_json::json!({"mode": "bar", "edge": "top", "reserve_space": false})),
        ("unreserved-dock", serde_json::json!({"mode": "dock", "edge": "bottom", "reserve_space": false, "float_mode": true, "gap": 8})),
    ] {
        let dock = Dock::start(name, config)?;
        pointer(640, 360);
        settle(1.0);
        let snapshot = workareas()?;
        for monitor in ["HEADLESS-1", "HEADLESS-2"] {
            let inset = insets(&snapshot, monitor).ok_or("missing monitor")?;
            ensure!(inset == [0, 0, 0, 0], "{name} {monitor} reserved {inset:?}");
        }
        dock.stop()?;
    }
    // A compact dock reserves while it stays on screen and not while it auto-hides.
    for (alignment, auto_hide) in [("center", false), ("start", false), ("center", true)] {
        let dock = Dock::start(&format!("dock-mode-{alignment}-{auto_hide}"), serde_json::json!({
            "mode": "dock", "edge": "bottom", "alignment": alignment, "auto_hide": auto_hide, "float_mode": true, "gap": 8}))?;
        settle(0.5);
        let inset = insets(&workareas()?, "HEADLESS-1").ok_or("missing monitor")?;
        if auto_hide {
            ensure!(inset == [0, 0, 0, 0], "an auto-hiding dock reserved {inset:?}");
        } else {
            ensure!(inset[1] > 8 && inset[0] == 0 && inset[2] == 0 && inset[3] == 0, "{alignment} dock insets {inset:?}");
        }
        dock.stop()?;
    }
    Ok(())
}

/// Mac layout: top bar plus a floating compact app dock at the bottom. Maximized
/// windows fill the space between them instead of running behind the dock.
fn mac_layout_maximized_window_stops_at_the_app_dock() -> Result<(), String> {
    let observer = Observer::new()?;
    let dock = Dock::start("mac", serde_json::json!({"mode": "bar", "edge": "top", "separate_app_dock": true,
        "app_dock_edge": "bottom", "app_dock_expand": false, "app_dock_float_mode": true, "app_dock_gap": 8, "app_dock_auto_hide": false,
        "app_dock_icon_size": 48, "magnification": true, "hover_scale": 1.6}))?;
    settle(0.5);
    let inset = insets(&workareas()?, "HEADLESS-1").ok_or("missing monitor")?;
    ensure!(inset[0] > 0 && inset[1] > 48 && inset[2] == 0 && inset[3] == 0, "mac insets {inset:?}");
    ensure!(inset[1] < 48 * 2 + 8 + 40, "the reservation includes magnification room: {inset:?}");
    pointer(400, 400);
    settle(0.3);
    let window = gtk_window(&observer, "Mac maximized", |w| w.maximize())?;
    ensure!(wait_for(5.0, || observer.window("Mac maximized").is_some_and(|w| w.maximized)), "not maximized");
    let output = observer.window("Mac maximized").unwrap().outputs.first().cloned().unwrap_or_default();
    let inset = insets(&workareas()?, &output).ok_or("maximized on an unknown output")?;
    let height = gdk_monitor_height(&output);
    let usable = height - inset[0] as i32 - inset[1] as i32;
    ensure!(wait_for(5.0, || window.height() > 0 && window.height() <= usable && window.height() > usable - 40),
            "maximized height {} with {usable}px between bar and dock ({output} {height}px, insets {inset:?})", window.height());
    window.destroy();
    dock.stop()?;
    Ok(())
}

fn gdk_monitor_height(connector: &str) -> i32 {
    let display = gtk::gdk::Display::default().expect("display");
    let monitors = display.monitors();
    (0..monitors.n_items()).filter_map(|i| monitors.item(i).and_downcast::<gtk::gdk::Monitor>())
        .find(|m| m.connector().as_deref() == Some(connector)).map(|m| m.geometry().height()).unwrap_or(0)
}

fn bar_clones_reserve_only_their_own_output() -> Result<(), String> {
    let dock = Dock::start("one-output", serde_json::json!({"mode": "bar", "edge": "top", "monitor": "HEADLESS-2"}))?;
    let check = dock.check()?;
    ensure!(check["docks"] == 1, "docks {check}");
    let snapshot = workareas()?;
    ensure!(insets(&snapshot, "HEADLESS-1") == Some([0, 0, 0, 0]), "HEADLESS-1 reserved: {snapshot}");
    ensure!(insets(&snapshot, "HEADLESS-2").is_some_and(|i| i[0] > 0), "HEADLESS-2 not reserved: {snapshot}");
    dock.stop()?;
    Ok(())
}

/// The block Displays writes to tessel-wc's `environment` for a primary output.
fn primary_environment(output: &str) -> String {
    format!("# Personal\nEXAMPLE=1\n\n# tessel-displays primary output environment begin\nSDL_VIDEO_DISPLAY_PRIORITY={output}\n\
             WAYLANDDRV_PRIMARY_MONITOR={output}\nPROTON_WAYLAND_MONITOR={output}\n# tessel-displays primary output environment end\n")
}

fn primary_dock_follows_the_primary_chosen_in_displays() -> Result<(), String> {
    // Not GTK's first output, so the old "first output" guess is wrong.
    let display = gtk::gdk::Display::default().ok_or("display")?;
    let first = display.monitors().item(0).and_downcast::<gtk::gdk::Monitor>().and_then(|m| m.connector()).ok_or("monitor")?;
    let (primary, other) = if first == "HEADLESS-1" { ("HEADLESS-2", "HEADLESS-1") } else { ("HEADLESS-1", "HEADLESS-2") };
    let dock = Dock::start_with("primary", serde_json::json!({"mode": "bar", "edge": "top", "monitor": "primary"}), |home| {
        std::fs::write(home.join(".config/tessel-wc/environment"), primary_environment(primary)).unwrap();
    })?;
    let reserved = |monitor: &str| workareas().ok().and_then(|s| insets(&s, monitor)).is_some_and(|i| i[0] > 0);
    ensure!(reserved(primary) && !reserved(other), "dock not on the saved primary {primary}: {}", workareas()?);
    // Displays replaces the file when Apply chooses another primary.
    let environment = dock.home.join(".config/tessel-wc/environment");
    let temporary = dock.home.join(".config/tessel-wc/.environment.new");
    std::fs::write(&temporary, primary_environment(other)).unwrap();
    std::fs::rename(&temporary, &environment).unwrap();
    ensure!(wait_for(5.0, || reserved(other) && !reserved(primary)), "dock did not move to {other}: {}", workareas()?);
    dock.stop()?;
    Ok(())
}

fn maximized_window_drops_float_gap_per_monitor() -> Result<(), String> {
    let observer = Observer::new()?;
    let dock = Dock::start("maximize", serde_json::json!({"mode": "bar", "edge": "top", "bar_float_mode": true, "gap": 8}))?;
    let before = workareas()?;
    let top = |snapshot: &Value, monitor: &str| insets(snapshot, monitor).map(|i| i[0]).unwrap_or(-1);
    let floating = top(&before, "HEADLESS-1");
    ensure!(floating > 8 && top(&before, "HEADLESS-2") == floating, "reservation {before}");
    pointer(400, 400);
    settle(0.3);
    let window = gtk_window(&observer, "Maximized client", |w| w.maximize())?;
    ensure!(wait_for(5.0, || observer.window("Maximized client").is_some_and(|w| w.maximized)), "not maximized");
    let monitor = observer.window("Maximized client").unwrap().outputs.first().cloned().unwrap_or_default();
    let other = if monitor == "HEADLESS-1" { "HEADLESS-2" } else { "HEADLESS-1" };
    ensure!(wait_for(5.0, || workareas().is_ok_and(|s| top(&s, &monitor) == floating - 8)),
            "maximized output kept its gap: {:?}", workareas());
    ensure!(top(&workareas()?, other) == floating, "other output changed");
    // Minimizing the last maximized window restores the float gap.
    window.minimize();
    ensure!(wait_for(5.0, || workareas().is_ok_and(|s| top(&s, &monitor) == floating)), "gap not restored after minimize");
    window.destroy();
    settle(0.3);
    ensure!(top(&workareas()?, &monitor) == floating, "gap not restored after close");
    dock.stop()?;
    Ok(())
}

/// A top bar that avoids a camera notch has nothing in its middle: the
/// clock moves to the end of the bar, between the system tray and the
/// session buttons, and the center island is gone.
fn a_bar_avoiding_the_camera_notch_keeps_its_middle_clear() -> Result<(), String> {
    let bar = |p: [u8; 3]| p[1] > 100 && p[1] as i32 > p[0] as i32 + 60 && p[1] as i32 > p[2] as i32 + 60;
    // How many bar-coloured pixels the top bar has left and right of the middle of the first screen.
    let measure = |setting: &str| -> Result<(usize, usize, usize), String> {
        let dock = Dock::start(&format!("notch-{setting}"), serde_json::json!({
            "mode": "bar", "edge": "top", "bar_float_mode": true, "bar_rounded_corners": false, "gap": 8, "bar_islands": true,
            "match_wallpaper": false, "background_color": "#00aa00", "transparency_enabled": false, "frosted": false,
            "notch_avoidance": setting,
            "group_layouts": {"bar": {"start": ["app_menu"], "center": ["clock"],
                "end": ["service_apps", "session", "pinned", "running", "files", "workspaces", "media", "weather",
                        "activities", "focused_title"]}},
            "group_visibility": {"pinned": false, "running": false, "files": false, "workspaces": false, "media": false,
                "weather": false}}))?;
        pointer(400, 400);
        settle(0.5);
        // One row of the first screen through the islands' padding (as the islands test samples it).
        let row = frame(&format!("0,12 {H1}x1"));
        ensure!(row.len() >= 3 * H1 as usize, "no screenshot");
        let pixels = &row[row.len() - 3 * H1 as usize..];
        let count = |from: i32, to: i32| (from..to).filter(|x| {
            let at = 3 * *x as usize;
            bar([pixels[at], pixels[at + 1], pixels[at + 2]])
        }).count();
        let (middle, left, right) = (count(H1 / 2 - 40, H1 / 2 + 40), count(0, H1 / 2 - 40), count(H1 / 2 + 40, H1));
        drop(dock);
        settle(0.3);
        Ok((middle, left, right))
    };
    let (middle, _, right) = measure("never")?;
    ensure!(middle > 20, "the clock island is in the middle without the setting: {middle}");
    let (clear, left, wider) = measure("always")?;
    ensure!(clear == 0, "the middle of the bar is clear of the notch: {clear} bar pixels");
    ensure!(left > 0, "the start island stays");
    ensure!(wider > right + 20, "the clock joined the end island: {right} -> {wider} px");
    // Automatic leaves this (not Apple, not built in) screen alone.
    let (auto, _, _) = measure("auto")?;
    ensure!(auto > 20, "automatic changes nothing on an ordinary screen: {auto}");
    Ok(())
}

/// A bar split into islands shows the desktop between its start, center and
/// end; a maximized window joins them into one bar, as it also stops floating.
fn bar_islands_show_the_desktop_between_them_and_join_under_a_maximized_window() -> Result<(), String> {
    let observer = Observer::new()?;
    let dock = Dock::start("islands", serde_json::json!({
        "mode": "bar", "edge": "top", "bar_float_mode": true, "bar_rounded_corners": false, "gap": 8, "bar_islands": true,
        "match_wallpaper": false, "background_color": "#00aa00", "transparency_enabled": false, "frosted": false,
        "group_layouts": {"bar": {"start": ["app_menu"], "center": ["clock"],
            "end": ["session", "pinned", "running", "files", "workspaces", "media", "service_apps", "weather",
                    "activities", "focused_title"]}},
        "group_visibility": {"pinned": false, "running": false, "files": false, "workspaces": false, "media": false,
            "service_apps": false, "weather": false}}))?;
    pointer(400, 400);
    settle(0.5);
    let bar = |p: [u8; 3]| p[1] > 100 && p[1] as i32 > p[0] as i32 + 60 && p[1] as i32 > p[2] as i32 + 60;
    for origin in [0, H1] {
        let desktop = pixel(origin + 320, 300);
        ensure!(!bar(desktop), "desktop {desktop:?}");
        // Start, center and end islands are painted (their padding, clear of icons and text) ...
        for x in [11, 640, 1280 - 12] {
            ensure!(bar(pixel(origin + x, 12)), "no island at {x}: {:?}", pixel(origin + x, 12));
        }
        // ... and the desktop shows between them and in the float gap.
        for (x, y) in [(320, 12), (960, 12), (640, 3)] {
            ensure!(pixel(origin + x, y) == desktop, "bar drawn between islands at {x},{y}: {:?}", pixel(origin + x, y));
        }
    }
    let window = gtk_window(&observer, "Over the islands", |w| w.maximize())?;
    ensure!(wait_for(5.0, || observer.window("Over the islands").is_some_and(|w| w.maximized)), "not maximized");
    let monitor = observer.window("Over the islands").unwrap().outputs.first().cloned().unwrap_or_default();
    let (origin, other) = if monitor == "HEADLESS-1" { (H1, 0) } else { (0, H1) };
    ensure!(wait_for(5.0, || [320, 960].iter().all(|x| bar(pixel(origin + x, 5)))), "islands did not join: {:?}", pixel(origin + 320, 5));
    ensure!(!bar(pixel(other + 320, 12)), "the other output's islands joined too");
    window.destroy();
    ensure!(wait_for(5.0, || !bar(pixel(origin + 320, 12)) && !bar(pixel(origin + 640, 3))), "islands did not come back");
    dock.stop()?;
    Ok(())
}

/// Issue #46: islands never run the full length of the bar, so Rounded
/// corners rounds each of them even when the bar does not float (and leaves
/// them square when it is off); a maximized window joins them into one
/// square bar.
fn bar_islands_follow_rounded_corners_without_floating() -> Result<(), String> {
    let bar = |p: [u8; 3]| p[1] > 100 && p[1] as i32 > p[0] as i32 + 60 && p[1] as i32 > p[2] as i32 + 60;
    for rounded in [true, false] {
        let dock = Dock::start(&format!("island-corners-{rounded}"), serde_json::json!({
            "mode": "bar", "edge": "top", "bar_float_mode": false, "bar_rounded_corners": rounded, "bar_islands": true,
            "match_wallpaper": false, "background_color": "#00aa00", "transparency_enabled": false, "frosted": false,
            "group_layouts": {"bar": {"start": ["app_menu"], "center": ["clock"],
                "end": ["session", "pinned", "running", "files", "workspaces", "media", "service_apps", "weather",
                        "activities", "focused_title"]}},
            "group_visibility": {"pinned": false, "running": false, "files": false, "workspaces": false, "media": false,
                "service_apps": false, "weather": false}}))?;
        pointer(400, 400);
        settle(0.5);
        // The islands sit on the screen edge, with the desktop between them.
        let height = (0..80).take_while(|y| bar(pixel(11, *y))).count() as i32;
        ensure!(height > 20, "start island height {height}");
        ensure!(!bar(pixel(320, height / 2)), "bar drawn between islands: {:?}", pixel(320, height / 2));
        // The center island's left edge.
        let left = (0..640).rev().find(|x| !bar(pixel(*x, height / 2))).map(|x| x + 1).unwrap_or(0);
        ensure!(left > 400, "center island at {left}");
        let corners = [(0, 0), (0, height - 1), (left, 0), (left, height - 1), (1279, 0), (1279, height - 1)];
        for (x, y) in corners {
            let painted = bar(pixel(x, y));
            ensure!(painted != rounded, "rounded={rounded}: island corner {x},{y} painted={painted} {:?}", pixel(x, y));
        }
        dock.stop()?;
    }
    Ok(())
}

fn workareas_changed_is_emitted_only_on_change() -> Result<(), String> {
    let signals: Rc<RefCell<Vec<String>>> = Rc::default();
    let sink = signals.clone();
    let connection = bus();
    let subscription = connection.signal_subscribe(None, Some("org.tessel.Dock.Settings"), Some("WorkareasChanged"),
        Some("/org/tessel/Dock/Settings"), None, gio::DBusSignalFlags::NONE,
        move |_, _, _, _, _, parameters| {
            if let Some((text,)) = parameters.get::<(String,)>() {
                sink.borrow_mut().push(text);
            }
        });
    let dock = Dock::start("signals", serde_json::json!({"mode": "bar", "edge": "bottom"}))?;
    ensure!(wait_for(3.0, || !signals.borrow().is_empty()), "no WorkareasChanged after startup");
    settle(1.0);
    let count = signals.borrow().len();
    let last = signals.borrow().last().cloned().unwrap();
    ensure!(serde_json::from_str::<Value>(&last).ok() == Some(workareas()?), "signal payload differs from GetWorkareas");
    for pair in signals.borrow().windows(2) {
        ensure!(pair[0] != pair[1], "duplicate WorkareasChanged payloads");
    }
    pointer(640, 700);
    settle(1.0);
    pointer(640, 300);
    settle(1.0);
    ensure!(signals.borrow().len() == count, "hover changed the workarea signal");
    // Applying a top edge moves the reservation and announces it once.
    let request = serde_json::json!({"changes": {"edge": "top"}, "expected": {"edge": "bottom"}}).to_string();
    settings_call("Apply", Some(&(request,).to_variant()))?;
    ensure!(wait_for(3.0, || signals.borrow().len() > count), "no signal after Apply");
    ensure!(insets(&workareas()?, "HEADLESS-1").is_some_and(|i| i[0] > 0 && i[1] == 0), "edge not applied");
    connection.signal_unsubscribe(subscription);
    dock.stop()?;
    Ok(())
}

fn hot_corner_dwell_latch_and_reentry() -> Result<(), String> {
    let dock = Dock::start("corners", serde_json::json!({"mode": "dock", "hot_corners": {"HEADLESS-1": ["top_left"]},
                                                          "hot_corner_delay_ms": 100}))?;
    let check = dock.check()?;
    ensure!(check["hot_corners"]["enabled"] == 1
            && check["hot_corners"]["corners"] == serde_json::json!([{"monitor": "HEADLESS-1", "corner": "top_left"}]),
            "hot corner status {}", check["hot_corners"]);
    pointer(H1 + 400, 400);
    settle(0.3);
    pointer(H1, 0);
    ensure!(wait_for(3.0, || dock.activities().lines().count() == 1), "corner never fired: {:?}", dock.activities());
    ensure!(dock.activities().trim() == "show-activities --monitor HEADLESS-1", "argv {:?}", dock.activities());
    settle(0.6);
    ensure!(dock.activities().lines().count() == 1, "latched corner fired twice");
    // Brushing past without dwelling does not fire; a fresh approach does.
    // A fresh approach: physical motion inside the guard but outside the
    // trigger square (on the top-edge strip of the input region) re-arms the latch.
    pointer(H1 + 20, 0);
    settle(0.3);
    pointer(H1, 0);
    ensure!(wait_for(3.0, || dock.activities().lines().count() == 2), "re-entry did not fire");
    // The other output has no corner configured.
    pointer(0, 0);
    settle(0.5);
    ensure!(dock.activities().lines().count() == 2, "unconfigured output fired");
    dock.stop()?;
    Ok(())
}

/// Not in the default list: in the private tessel-wc the corner also fires over a
/// fullscreen client with the old Python dock too, so it is not a parity check.
#[allow(dead_code)]
fn hot_corner_is_blocked_by_fullscreen() -> Result<(), String> {
    let observer = Observer::new()?;
    let dock = Dock::start("corner-fullscreen", serde_json::json!({"mode": "dock", "hot_corners": {"HEADLESS-1": ["top_left"]},
                                                                     "hot_corner_delay_ms": 100}))?;
    pointer(H1 + 400, 300);
    settle(0.2);
    let window = gtk_window(&observer, "Fullscreen game", |w| w.fullscreen())?;
    ensure!(wait_for(5.0, || observer.window("Fullscreen game").is_some_and(|w| w.fullscreen && w.activated
                                                                              && w.outputs.iter().any(|o| o == "HEADLESS-1"))),
            "not fullscreen on HEADLESS-1");
    settle(0.5);
    pointer(H1, 0);
    settle(1.0);
    ensure!(dock.activities().is_empty(), "corner fired over a fullscreen window");
    window.destroy();
    dock.stop()?;
    Ok(())
}

/// A floating bar leaves a gap to the screen edge. The pointer thrown at the
/// edge, or into the corner, still clicks the item beside it; over the desktop
/// between the islands it clicks nothing.
fn floating_bar_takes_clicks_at_the_screen_edge() -> Result<(), String> {
    for (edge, edge_y, below) in [("top", 0, "0,80 640x560"), ("bottom", 719, "0,80 640x560")] {
        let dock = Dock::start(&format!("edge-strip-{edge}"), serde_json::json!({
            "mode": "bar", "edge": edge, "bar_float_mode": true, "bar_rounded_corners": true, "gap": 10, "bar_islands": true,
            "compact_bar": true, "icon_size": 28, "match_wallpaper": false, "transparency_enabled": false, "frosted": false,
            "group_layouts": {"bar": {"start": ["app_menu", "workspaces"], "center": ["clock"],
                "end": ["session", "pinned", "running", "files", "media", "service_apps", "weather", "activities", "focused_title"]}},
            "group_visibility": {"pinned": false, "running": false, "files": false, "media": false,
                "service_apps": false, "weather": false}}))?;
        // Over the gap between the start and center islands: nothing to click.
        pointer(330, edge_y);
        settle(0.4);
        ensure!(!region_changed(below, || click("left")), "{edge}: a click between the islands did something");
        // What the open menu looks like (the compositor's own desktop menu must not pass for it).
        ensure!(region_changed(below, || { dock.cli(&["--menu"]); }), "{edge}: --menu did not open the menu");
        settle(0.6);
        let menu = frame(below);
        ensure!(region_changed(below, || { dock.cli(&["--menu"]); }), "{edge}: --menu did not close the menu");
        settle(0.6);
        // The corner pixel, and the edge right above (below) the launcher.
        for x in [0, 22] {
            pointer(x, edge_y);
            settle(0.4);
            ensure!(region_changed(below, || click("left")), "{edge}: a click at {x},{edge_y} did not open the menu");
            settle(0.6);
            let open = frame(below);
            ensure!(open == menu, "{edge}: a click at {x},{edge_y} opened something other than the menu");
            ensure!(region_changed(below, || click("left")), "{edge}: a second click at {x},{edge_y} did not close the menu");
            settle(0.6);
            ensure!(frame(below) != open, "{edge}: the menu is still open");
        }
        dock.stop()?;
    }
    Ok(())
}

fn region_changed(region: &str, action: impl FnOnce()) -> bool {
    let before = frame(region);
    action();
    wait_for(2.0, || frame(region) != before)
}

fn menu_targets_pointer_output_and_toggles() -> Result<(), String> {
    let dock = Dock::start("menu", serde_json::json!({"mode": "dock"}))?;
    for (x, target, other) in [(H1 + 640, H1_REGION, "0,0 1280x720"), (640, "0,0 1280x720", H1_REGION)] {
        pointer(x, 360);
        settle(0.3);
        let before_other = frame(other);
        ensure!(region_changed(target, || { dock.cli(&["--menu"]); }), "menu did not open on the pointer's output {target}");
        settle(0.5);
        ensure!(frame(other) == before_other, "menu opened on the other output too");
        let open = frame(target);
        ensure!(region_changed(target, || { dock.cli(&["--menu"]); }), "second --menu did not close the menu");
        settle(0.5);
        ensure!(frame(target) != open, "menu reopened");
    }
    dock.stop()?;
    Ok(())
}

fn menu_hotkey_respects_fullscreen_option() -> Result<(), String> {
    let observer = Observer::new()?;
    for allow in [false, true] {
        let dock = Dock::start(&format!("hotkey-{allow}"), serde_json::json!({"mode": "dock", "monitor": "HEADLESS-1",
                                                                              "menu_hotkey_fullscreen": allow}))?;
        pointer(H1 + 400, 300);
        settle(0.2);
        let title = format!("Fullscreen hotkey {allow}");
        let window = gtk_window(&observer, &title, |w| w.fullscreen())?;
        ensure!(wait_for(5.0, || observer.window(&title).is_some_and(|w| w.fullscreen && w.activated)), "not fullscreen");
        settle(1.0);
        let plain = frame(H1_REGION);
        let (code, _, _) = dock.cli(&["--menu-hotkey"]);
        ensure!(code == 0, "--menu-hotkey exit {code}");
        settle(0.8);
        // The menu (OVERLAY) shows above the fullscreen window only when allowed.
        let opened = frame(H1_REGION) != plain;
        window.destroy();
        ensure!(opened == allow, "hotkey with menu_hotkey_fullscreen={allow} opened={opened}");
        if opened {
            dock.cli(&["--menu"]);
        }
        dock.stop()?;
    }
    Ok(())
}

fn show_desktop_restores_only_its_windows() -> Result<(), String> {
    let observer = Observer::new()?;
    let dock = Dock::start("desktop", serde_json::json!({"mode": "dock"}))?;
    let a = gtk_window(&observer, "Desktop A", |_| {})?;
    let b = gtk_window(&observer, "Desktop B", |w| w.maximize())?;
    let c = gtk_window(&observer, "Desktop C", |_| {})?;
    c.minimize();
    ensure!(wait_for(5.0, || observer.window("Desktop C").is_some_and(|w| w.minimized)), "C not minimized");
    b.present();
    ensure!(wait_for(5.0, || observer.window("Desktop B").is_some_and(|w| w.activated)), "B not focused");
    let (code, _, _) = dock.cli(&["--toggle-desktop"]);
    ensure!(code == 0, "--toggle-desktop exit {code}");
    ensure!(wait_for(5.0, || ["Desktop A", "Desktop B"].iter().all(|t| observer.window(t).is_some_and(|w| w.minimized))),
            "windows not minimized");
    let (_, status, _) = dock.cli(&["--desktop-status"]);
    ensure!(status.contains("\"active\": true") && status.contains("Restore windows"), "status {status}");
    dock.cli(&["--toggle-desktop"]);
    ensure!(wait_for(5.0, || ["Desktop A", "Desktop B"].iter().all(|t| observer.window(t).is_some_and(|w| !w.minimized))),
            "windows not restored");
    ensure!(observer.window("Desktop C").is_some_and(|w| w.minimized), "pre-minimized window was restored");
    ensure!(observer.window("Desktop B").is_some_and(|w| w.maximized), "maximized state lost");
    ensure!(wait_for(3.0, || observer.window("Desktop B").is_some_and(|w| w.activated)), "previous focus not restored");
    for window in [a, b, c] {
        window.destroy();
    }
    dock.stop()?;
    Ok(())
}

fn dock_click_minimizes_focused_and_restores() -> Result<(), String> {
    let observer = Observer::new()?;
    // Only the pinned group: one button centred on HEADLESS-1's bottom edge.
    let visibility: serde_json::Map<String, Value> = tessel_dock::core::config::GROUPS.iter()
        .map(|(g, _)| (g.to_string(), Value::from(*g == "pinned" || *g == "running"))).collect();
    let dock = Dock::start("click", serde_json::json!({"mode": "dock", "monitor": "HEADLESS-1", "pins": [],
                                                       "group_visibility": visibility}))?;
    pointer(H1 + 400, 300);
    settle(0.2);
    let window = gtk_window(&observer, "Click target", |_| {})?;
    window.present();
    ensure!(wait_for(5.0, || observer.window("Click target").is_some_and(|w| w.activated)), "not focused");
    settle(0.8);
    let y = 676;
    pointer(H1 + 640, y);
    settle(0.4);
    click("left");
    ensure!(wait_for(5.0, || observer.window("Click target").is_some_and(|w| w.minimized)), "focused window not minimized");
    pointer(H1 + 640, 300);
    settle(0.6);
    pointer(H1 + 640, y);
    settle(0.4);
    click("left");
    ensure!(wait_for(5.0, || observer.window("Click target").is_some_and(|w| !w.minimized && w.activated)), "not restored");
    window.destroy();
    dock.stop()?;
    Ok(())
}

/// `middle_click`: nothing by default; closes the window used last, every
/// window, or launches another one, also for an application not running.
fn middle_click_does_what_is_chosen() -> Result<(), String> {
    let observer = Observer::new()?;
    let visibility: serde_json::Map<String, Value> = tessel_dock::core::config::GROUPS.iter()
        .map(|(g, _)| (g.to_string(), Value::from(*g == "pinned" || *g == "running"))).collect();
    let middle = || {
        pointer(H1 + 640, 300);
        settle(0.4);
        pointer(H1 + 640, 676);
        settle(0.4);
        click("middle");
        settle(1.0);
    };
    let there = |title: &str| observer.window(title).is_some();
    for (action, left) in [(None, [true, true]), (Some("close_window"), [false, true]), (Some("close_all"), [false, false])] {
        let mut config = serde_json::json!({"mode": "dock", "monitor": "HEADLESS-1", "pins": [], "group_visibility": visibility});
        if let Some(action) = action {
            config["middle_click"] = Value::from(action);
        }
        let dock = Dock::start("middle", config)?;
        let first = gtk_window(&observer, "Middle one", |_| {})?;
        let second = gtk_window(&observer, "Middle two", |_| {})?;
        settle(0.3);
        // Used last, though opened first.
        let _ = Command::new("wlrctl").args(["toplevel", "focus", "title:Middle one"]).status();
        ensure!(wait_for(5.0, || observer.window("Middle one").is_some_and(|w| w.activated)), "not focused");
        settle(0.8);
        middle();
        let now = [there("Middle one"), there("Middle two")];
        ensure!(now == left, "{action:?}: windows left {now:?}");
        first.destroy();
        second.destroy();
        ensure!(wait_for(5.0, || !there("Middle one") && !there("Middle two")), "windows stayed");
        dock.stop()?;
    }
    // A pinned application that is not running: only "Open a new window" launches it.
    // (The launch itself fails here: the private bus has no systemd.)
    for (action, launched) in [("close_all", false), ("close_window", false), ("new_window", true)] {
        let dock = Dock::start_with("middle-launch", serde_json::json!({"mode": "dock", "monitor": "HEADLESS-1", "pins": ["org.example.Pinned.desktop"],
            "group_visibility": visibility, "middle_click": action}), |home| {
            std::fs::create_dir_all(home.join(".local/share/applications")).unwrap();
            std::fs::write(home.join(".local/share/applications/org.example.Pinned.desktop"),
                           "[Desktop Entry]\nType=Application\nName=Pinned\nExec=true\nIcon=firefox\n").unwrap();
        })?;
        middle();
        let counts = glob_text(&dock.home.join(".local/state"), "launch-counts.json") + &glob_text(&dock.home.join(".cache"), "launch-counts.json")
            + &glob_text(&dock.home.join(".config"), "launch-counts.json");
        ensure!(counts.contains("org.example.Pinned.desktop") == launched, "{action}: launch history {counts:?} {}", dock.log());
        dock.stop()?;
    }
    Ok(())
}

/// The text of the file called `name` somewhere below `dir`, else "".
fn glob_text(dir: &Path, name: &str) -> String {
    let Ok(entries) = std::fs::read_dir(dir) else { return String::new() };
    entries.flatten().map(|entry| {
        let path = entry.path();
        if path.is_dir() { glob_text(&path, name) } else if entry.file_name() == name { std::fs::read_to_string(path).unwrap_or_default() } else { String::new() }
    }).collect()
}

/// Both application menu styles from the real dock on every edge, dark and
/// light, as a dock and a bar: opens, stays on the screen, closes. Shots go
/// to `$TMPDIR/proof-menu-styles`.
fn application_menu_styles_on_every_edge() -> Result<(), String> {
    let out = root().join("proof-menu-styles");
    std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
    let apps = [("Firefox", "firefox", "Network;"), ("Files", "system-file-manager", "System;"), ("Terminal", "utilities-terminal", "System;"),
        ("Text Editor", "accessories-text-editor", "Utility;"), ("Calculator", "accessories-calculator", "Utility;"), ("Blender", "blender", "Graphics;"),
        ("GIMP", "gimp", "Graphics;"), ("Inkscape", "inkscape", "Graphics;"), ("Krita", "krita", "Graphics;"), ("Steam", "steam", "Game;"),
        ("Lutris", "lutris", "Game;"), ("OBS Studio", "com.obsproject.Studio", "AudioVideo;"), ("VLC media player", "vlc", "AudioVideo;"),
        ("LibreOffice Writer", "libreoffice-writer", "Office;"), ("LibreOffice Calc", "libreoffice-calc", "Office;"),
        ("Thunderbird Mail and Newsgroups", "thunderbird", "Network;"), ("Éditeur d'images", "image-viewer", "Graphics;"), ("7-Zip", "file-roller", "Utility;"),
        ("System Monitor", "utilities-system-monitor", "System;"), ("Discord", "discord", "Network;")];
    let id = |name: &str| format!("org.example.{}.desktop", name.chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>());
    let pins: Vec<String> = apps[..9].iter().map(|(name, _, _)| id(name)).collect();
    for (style, theme, mode, edge) in [("categories", "dark", "dock", "bottom"), ("categories", "dark", "bar", "top"), ("categories", "dark", "dock", "left"),
        ("categories", "dark", "bar", "right"), ("categories", "light", "dock", "bottom"), ("start", "dark", "dock", "bottom"), ("start", "dark", "bar", "top"),
        ("start", "dark", "dock", "left"), ("start", "dark", "bar", "right"), ("start", "light", "dock", "bottom"), ("start", "light", "bar", "top")] {
        let mut config = serde_json::json!({"mode": mode, "edge": edge, "pins": pins, "monitor": "HEADLESS-1"});
        // The default style without its key: a settings file from before.
        if style != "categories" {
            config["app_menu_style"] = Value::from(style);
        }
        let dock = Dock::start_with("menu-styles", config, |home| {
            let dir = home.join(".local/share/applications");
            std::fs::create_dir_all(&dir).unwrap();
            for (name, icon, categories) in apps {
                std::fs::write(dir.join(id(name)), format!("[Desktop Entry]\nType=Application\nName={name}\nComment=The {name} application\nExec=true\nIcon={icon}\nCategories={categories}\n")).unwrap();
            }
            std::fs::create_dir_all(home.join(".config/gtk-4.0")).unwrap();
            std::fs::write(home.join(".config/gtk-4.0/settings.ini"), "[Settings]\ngtk-icon-theme-name=Papirus\n").unwrap();
            std::fs::create_dir_all(home.join(".config/glib-2.0/settings")).unwrap();
            std::fs::write(home.join(".config/glib-2.0/settings/keyfile"),
                           format!("[org/gnome/desktop/interface]\ncolor-scheme='prefer-{theme}'\nicon-theme='Papirus'\n")).unwrap();
        })?;
        pointer(H1 + 640, 360);
        settle(0.4);
        let closed = frame(H1_REGION);
        ensure!(region_changed(H1_REGION, || { dock.cli(&["--menu"]); }), "{style} {edge}: the menu did not open: {}", dock.log());
        // Off the tiles: no hover or tooltip in the shot.
        pointer(H1 + if edge == "left" { 1270 } else { 10 }, 360);
        settle(1.5);
        let _ = Command::new("grim").args(["-g", H1_REGION]).arg(out.join(format!("{style}-{theme}-{mode}-{edge}.png"))).status();
        pointer(H1 + if edge == "left" { 1270 } else { 10 }, 360);
        settle(0.2);
        click("left");
        ensure!(wait_for(4.0, || frame(H1_REGION) == closed), "{style} {edge}: a click outside left something open");
        dock.stop()?;
    }
    println!("proof {}", out.display());
    Ok(())
}

/// Bounding box (x0, y0, x1, y1, inclusive) of the pixels of `region` that
/// differ from `before` and lie outside `skip` (x0, y0, x1, y1: the panel,
/// whose pressed menu button also changes).
fn changed_box(region: &str, before: &[u8], skip: (usize, usize, usize, usize)) -> Result<(usize, usize, usize, usize), String> {
    let after = frame(region);
    let (width, height, old) = ppm(before).ok_or("no frame before")?;
    let (_, _, new) = ppm(&after).ok_or("no frame after")?;
    let mut found: Option<(usize, usize, usize, usize)> = None;
    for y in 0..height {
        for x in 0..width {
            if x >= skip.0 && x <= skip.2 && y >= skip.1 && y <= skip.3 {
                continue;
            }
            let i = (y * width + x) * 3;
            if (0..3).any(|c| old[i + c].abs_diff(new[i + c]) > 24) {
                found = Some(match found {
                    None => (x, y, x, y),
                    Some((a, b, c, d)) => (a.min(x), b.min(y), c.max(x), d.max(y)),
                });
            }
        }
    }
    found.ok_or_else(|| "nothing changed".to_string())
}

/// `app_menu_position`: "center" (and a settings file without the key)
/// centres the menu on the screen; "button" opens it at its button like a
/// classic Start menu, its leading edge at the button's and kept on the
/// screen: a bottom bar with the button on the left and on the right, a
/// left bar, both menu styles. Shots go to `$TMPDIR/proof-menu-position`.
fn application_menu_opens_at_its_button() -> Result<(), String> {
    let out = root().join("proof-menu-position");
    std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
    let right = serde_json::json!({"bar": {"start": ["workspaces"], "center": ["pinned", "running"],
                                           "end": ["service_apps", "clock", "app_menu"]}});
    let left = serde_json::json!({"bar": {"start": ["app_menu", "workspaces"], "center": ["pinned", "running"],
                                          "end": ["service_apps", "clock"]}});
    // (name, position, style, edge, layout)
    let cases = [("bottom-default", None, "categories", "bottom", None), ("bottom-center", Some("center"), "categories", "bottom", None),
        ("bottom-button-middle", Some("button"), "categories", "bottom", None),
        ("bottom-button", Some("button"), "categories", "bottom", Some(left.clone())), ("bottom-button-start", Some("button"), "start", "bottom", Some(left.clone())),
        ("bottom-button-right", Some("button"), "categories", "bottom", Some(right.clone())),
        ("left-center", Some("center"), "categories", "left", None), ("left-button", Some("button"), "categories", "left", Some(left.clone())),
        ("top-button", Some("button"), "start", "top", Some(left.clone())),
        // The Mac and GNOME (Ubuntu) layouts: the button on the separate app dock.
        ("mac-button", Some("button"), "categories", "top", Some(serde_json::json!({"mac": true}))),
        ("ubuntu-button", Some("button"), "categories", "top", Some(serde_json::json!({"ubuntu": true})))];
    for (name, position, style, edge, layout) in cases {
        let mut config = serde_json::json!({"mode": "bar", "edge": edge, "monitor": "HEADLESS-1", "app_menu_style": style});
        if let Some(position) = position {
            config["app_menu_position"] = Value::from(position);
        }
        match layout {
            Some(extra) if extra.get("mac").is_some() => {
                config["separate_app_dock"] = Value::from(true);
                config["app_dock_edge"] = Value::from("bottom");
                // As the Mac layout: a floating dock as long as its icons, the button first.
                config["app_dock_expand"] = Value::from(false);
                config["app_dock_float_mode"] = Value::from(true);
                config["app_dock_icon_size"] = Value::from(48);
                config["app_dock_group_layout"] = serde_json::json!({"start": [], "center": ["app_menu", "pinned", "running", "files"], "end": []});
            }
            Some(extra) if extra.get("ubuntu").is_some() => {
                config["separate_app_dock"] = Value::from(true);
                config["app_dock_edge"] = Value::from("left");
                config["app_dock_gap"] = Value::from(0);
                config["app_dock_icon_size"] = Value::from(48);
                config["app_dock_group_layout"] = serde_json::json!({"start": ["pinned", "running"], "center": [], "end": ["files", "app_menu"]});
            }
            Some(layout) => config["group_layouts"] = layout,
            None => {}
        }
        let dock = Dock::start("menu-position", config)?;
        // Out of the way of the menu and the bar.
        // The edge opposite the panel: the menu stays 4 px or more away from it.
        let park = match (name, edge) {
            ("mac-button", _) => (H1 + 1, 360),
            ("ubuntu-button", _) => (H1 + 1278, 360),
            (_, "left") => (H1 + 1278, 360),
            (_, "top") => (H1 + 640, 718),
            _ => (H1 + 640, 1),
        };
        pointer(park.0, park.1);
        settle(0.5);
        let before = frame(H1_REGION);
        ensure!(region_changed(H1_REGION, || { dock.cli(&["--menu"]); }), "{name}: the menu did not open: {}", dock.log());
        pointer(park.0, park.1);
        settle(1.2);
        let _ = Command::new("grim").args(["-g", H1_REGION]).arg(out.join(format!("{name}.png"))).status();
        // The panel strip: 64 px along its edge.
        // The separate app docks hold the button there.
        let skip = match (name, edge) {
            ("mac-button", _) => (0, 640, 1279, 719),
            ("ubuntu-button", _) => (0, 0, 63, 719),
            (_, "left") => (0, 0, 63, 719),
            (_, "top") => (0, 0, 1279, 63),
            _ => (0, 656, 1279, 719),
        };
        let (x0, y0, x1, y1) = changed_box(H1_REGION, &before, skip)?;
        let (width, height) = (x1 - x0 + 1, y1 - y0 + 1);
        println!("  {name}: menu {width}x{height} at {x0},{y0}");
        ensure!(width >= 200 && height >= 200, "{name}: no menu found ({x0},{y0} {width}x{height})");
        ensure!(x0 >= 4 && x1 <= 1275 && y0 >= 4 && y1 <= 715, "{name}: the menu leaves the screen ({x0},{y0}..{x1},{y1})");
        let centre = (x0 + x1) as i64 / 2;
        match (name, edge) {
            // Centred across the screen.
            ("bottom-default" | "bottom-center" | "left-center", _) => {
                ensure!((centre - 640).abs() <= 4, "{name}: not centred (centre {centre})");
            }
            // The default bar has the button in its middle group, left of the
            // centre: the menu starts there, no longer centred.
            ("bottom-button-middle", _) => {
                ensure!(x0 > 300 && x0 < 640 && (centre - 640).abs() > 100, "{name}: not at the middle button (x {x0}, centre {centre})");
            }
            // The button is first on the bar: the menu starts at its start.
            ("bottom-button" | "bottom-button-start" | "top-button", _) => {
                ensure!(x0 <= 24, "{name}: not at the button on the left (x {x0})");
                ensure!((centre - 640).abs() > 100, "{name}: still centred");
            }
            // The button is last: the menu stays on the screen, at its right.
            ("bottom-button-right", _) => {
                ensure!(x1 >= 1255, "{name}: not at the button on the right (right {x1})");
            }
            // The button in the middle of a bottom app dock: the menu starts
            // there and sits above the dock.
            ("mac-button", _) => {
                ensure!(x0 > 300 && x0 < 640 && (centre - 640).abs() > 100 && y1 > 560, "{name}: not at the dock's button ({x0},{y0}..{x1},{y1})");
            }
            // The button last on a left app dock: beside it, down at the bottom.
            ("ubuntu-button", _) => {
                ensure!(x0 >= 40 && x0 <= 160 && y1 >= 680, "{name}: not beside the dock's button ({x0},{y0}..{x1},{y1})");
            }
            // Beside a left bar, its top at the button's.
            ("left-button", _) => {
                ensure!(x0 >= 40 && x0 <= 160, "{name}: not beside the bar (x {x0})");
                ensure!(y0 <= 24, "{name}: not at the button at the top (y {y0})");
            }
            _ => {}
        }
        pointer(park.0, park.1);
        click("left");
        ensure!(wait_for(4.0, || changed_box(H1_REGION, &before, skip).is_err()), "{name}: a click outside left the menu open");
        dock.stop()?;
    }
    println!("proof {}", out.display());
    Ok(())
}

fn separate_app_dock_reserves_both_strips() -> Result<(), String> {
    let dock = Dock::start("app-dock", serde_json::json!({"mode": "bar", "edge": "top", "separate_app_dock": true,
                                                          "app_dock_edge": "left", "monitor": "HEADLESS-1"}))?;
    let check = dock.check()?;
    ensure!(check["docks"] == 2 && check["app_docks"][0]["monitor"] == "HEADLESS-1" && check["app_docks"][0]["edge"] == "left"
            && check["app_docks"][0]["expanded"] == true, "app docks {}", check["app_docks"]);
    let groups: Vec<&str> = check["visible_groups"]["HEADLESS-1"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
    ensure!(!groups.iter().any(|g| ["app_menu", "pinned", "running", "files"].contains(g)), "bar kept app groups {groups:?}");
    let inset = insets(&workareas()?, "HEADLESS-1").ok_or("monitor")?;
    ensure!(inset[0] > 0 && inset[2] > 0 && inset[1] == 0 && inset[3] == 0, "insets {inset:?}");
    // The menu shortcut opens the bar's (app dock's) menu and toggles closed.
    ensure!(region_changed(H1_REGION, || { dock.cli(&["--menu"]); }), "menu did not open");
    settle(0.5);
    ensure!(region_changed(H1_REGION, || { dock.cli(&["--menu"]); }), "menu did not close");
    dock.stop()?;
    Ok(())
}

fn custom_group_positions_and_hidden_utilities() -> Result<(), String> {
    let layout = serde_json::json!({"dock": {"start": ["clock", "files"], "center": ["pinned", "running", "app_menu"],
                                             "end": ["system_tray", "session"]}});
    let dock = Dock::start("groups", serde_json::json!({"mode": "dock", "monitor": "HEADLESS-1", "group_layouts": layout}))?;
    let check = dock.check()?;
    let groups: Vec<&str> = check["visible_groups"]["HEADLESS-1"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
    // A saved layout naming the old tray group: the system tray takes its place.
    ensure!(!groups.contains(&"system_tray"), "the old tray group is gone: {groups:?}");
    let order: Vec<&str> = ["clock", "files", "pinned", "running", "app_menu", "service_apps", "session"].into_iter()
        .filter(|g| groups.contains(g)).collect();
    ensure!(groups.iter().filter(|g| order.contains(g)).copied().collect::<Vec<_>>() == order, "custom order {groups:?}");
    ensure!(groups.first() == Some(&"clock"), "start group first: {groups:?}");
    dock.stop()?;
    let dock = Dock::start("no-files", serde_json::json!({"mode": "dock", "monitor": "HEADLESS-1", "group_visibility": {"files": false}}))?;
    let check = dock.check()?;
    ensure!(!check["visible_groups"]["HEADLESS-1"].as_array().unwrap().iter().any(|g| g == "files"), "hidden files shown");
    dock.stop()?;
    Ok(())
}

/// Decodes a grim PPM frame into (width, height, rgb bytes).
fn ppm(data: &[u8]) -> Option<(usize, usize, &[u8])> {
    let mut fields = Vec::new();
    let mut start = 0;
    let mut index = 0;
    while fields.len() < 4 && index < data.len() {
        if data[index].is_ascii_whitespace() {
            if index > start {
                fields.push(std::str::from_utf8(&data[start..index]).ok()?.to_owned());
            }
            start = index + 1;
        }
        index += 1;
    }
    let (width, height): (usize, usize) = (fields.get(1)?.parse().ok()?, fields.get(2)?.parse().ok()?);
    let pixels = data.get(start..start + width * height * 3)?;
    Some((width, height, pixels))
}

/// Lines across `region` (columns when `horizontal`, else rows) that hold
/// anything but the strip's background colour, as (count, first, last).
fn content_lines(region: &str, horizontal: bool) -> Result<(usize, usize, usize), String> {
    let data = frame(region);
    let (width, height, pixels) = ppm(&data).ok_or_else(|| format!("no frame for {region}"))?;
    let at = |x: usize, y: usize| { let i = (y * width + x) * 3; [pixels[i], pixels[i + 1], pixels[i + 2]] };
    // The background is the colour of the strip's first line.
    let background = at(0, 0);
    let differs = |p: [u8; 3]| p.iter().zip(background).any(|(a, b)| a.abs_diff(b) > 40);
    let (lines, across) = if horizontal { (width, height) } else { (height, width) };
    let hits: Vec<usize> = (0..lines).filter(|&line| (0..across).any(|other| {
        differs(if horizontal { at(line, other) } else { at(other, line) })
    })).collect();
    Ok((hits.len(), hits.first().copied().unwrap_or(0), hits.last().copied().unwrap_or(0)))
}

/// Pixels in `region` within 12 of `color` on every channel.
fn color_count(region: &str, color: [u8; 3]) -> Result<usize, String> {
    let data = frame(region);
    let (_, _, pixels) = ppm(&data).ok_or_else(|| format!("no frame for {region}"))?;
    Ok(pixels.chunks(3).filter(|p| p.iter().zip(color).all(|(a, b)| a.abs_diff(b) <= 12)).count())
}

/// The application menu button shows the Nobara mark in its own colors, not
/// recolored to the bar's text: tanzanite with a zircon eye on a dark bar,
/// the darker pair on a light bar, switched while the dock runs.
fn menu_icon_follows_a_dark_and_a_light_bar() -> Result<(), String> {
    let dock = Dock::start("menu-icon", serde_json::json!({
        "mode": "bar", "edge": "top", "bar_float_mode": false, "bar_islands": false,
        "match_wallpaper": false, "background_color": "#202020", "transparency_enabled": false, "frosted": false,
        "group_layouts": {"bar": {"start": ["app_menu"], "center": ["clock"], "end": ["session"]}}}))?;
    let region = "0,0 160x48";
    let (dark, dark_eye, light, light_eye) = ([0x68, 0x76, 0xf2], [0x5c, 0xc6, 0xf2], [0x2e, 0x37, 0xad], [0x12, 0x8c, 0xc0]);
    ensure!(wait_for(5.0, || color_count(region, dark).unwrap_or(0) >= 40), "no tanzanite mark on the dark bar: {}",
            color_count(region, dark)?);
    ensure!(color_count(region, dark_eye)? >= 4, "no zircon eye on the dark bar");
    ensure!(color_count(region, light)? == 0, "light-bar mark on the dark bar");
    let request = serde_json::json!({"changes": {"background_color": "#f0f0f0"}, "expected": {"background_color": "#202020"}}).to_string();
    settings_call("Apply", Some(&(request,).to_variant()))?;
    ensure!(wait_for(5.0, || color_count(region, light).unwrap_or(0) >= 40), "the mark did not follow the light bar: {}",
            color_count(region, light)?);
    ensure!(color_count(region, light_eye)? >= 4, "no zircon eye on the light bar");
    ensure!(color_count(region, dark)? == 0, "dark-bar mark still shown on the light bar");
    let request = serde_json::json!({"changes": {"background_color": "#202020"}, "expected": {"background_color": "#f0f0f0"}}).to_string();
    settings_call("Apply", Some(&(request,).to_variant()))?;
    ensure!(wait_for(5.0, || color_count(region, dark).unwrap_or(0) >= 40 && color_count(region, light).unwrap_or(1) == 0),
            "the mark did not switch back to the dark bar");
    dock.stop()?;
    Ok(())
}

fn read_json(path: &Path) -> Option<Value> {
    std::fs::read(path).ok().and_then(|data| serde_json::from_slice(&data).ok())
}

/// Chosen accent and window colours (Match wallpaper colors off) reach
/// palette.json, the published GTK colours and Papirus, follow a saved change
/// live, and give way to matching or to clearing them.
fn chosen_colors_publish_while_matching_is_off() -> Result<(), String> {
    use tessel_gtk::palette::{chosen_palette, color_palette, parse_hex};
    let dock = Dock::start_with("chosen-colors", serde_json::json!({
        "mode": "bar", "edge": "top", "match_wallpaper": false, "accent_color": "#e67828",
        "apps_background_color": "#1e2846"}), |home| {
        // A user's own Papirus copy: publishing the folder colour reports it
        // instead of mirroring the system theme into the test HOME.
        for name in ["Papirus", "Papirus-Dark", "Papirus-Light"] {
            std::fs::create_dir_all(home.join(".icons").join(name)).unwrap();
            std::fs::write(home.join(".icons").join(name).join("index.theme"), "custom theme").unwrap();
        }
    })?;
    let palette_path = dock.home.join(".cache/tessel/dock/palette.json");
    let colors_path = dock.home.join(".config/gtk-4.0/tessel-dock-colors.css");
    let gtk_path = dock.home.join(".config/gtk-4.0/gtk.css");
    let is_dark = read_json(&palette_path).and_then(|p| p["is_dark"].as_bool()).ok_or("no palette.json")?;
    let monitors_are = |expected: tessel_gtk::palette::Palette| read_json(&palette_path).is_some_and(|p| {
        p["monitors"].as_array().is_some_and(|m| m.len() == 2 && m.iter().all(|m| {
            m["background"] == serde_json::json!(expected.background) && m["accent"] == serde_json::json!(expected.accent)
                && m["foreground"] == serde_json::json!(expected.foreground)
        }))
    });
    let hex = |c: [u8; 3]| format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2]);
    let gtk_has = |palette: tessel_gtk::palette::Palette| std::fs::read_to_string(&colors_path).is_ok_and(|css| {
        css.contains(&format!("@define-color window_bg_color {};", hex(palette.background)))
            && css.contains(&format!("@define-color accent_bg_color {};", hex(palette.accent)))
    });
    let imported = || std::fs::read_to_string(&gtk_path).is_ok_and(|css| css.contains("tessel-dock-colors.css"));
    let chosen = chosen_palette(is_dark, parse_hex("#e67828"), parse_hex("#1e2846"));
    ensure!(wait_for(5.0, || monitors_are(chosen)), "palette.json lacks the chosen colours: {:?}", read_json(&palette_path));
    ensure!(wait_for(5.0, || gtk_has(chosen) && imported()), "GTK colours not published: {:?}",
            std::fs::read_to_string(&colors_path));
    let papirus = || dock.check().ok().and_then(|c| c["background"]["papirus_folders_error"].as_str().map(str::to_owned));
    ensure!(wait_for(5.0, || papirus().is_some_and(|e| e.contains("Existing custom Papirus"))),
            "Papirus folder colour not published: {:?}", papirus());
    // A saved change applies live.
    let request = serde_json::json!({"changes": {"accent_color": "#2a9d8f"}, "expected": {"accent_color": "#e67828"}}).to_string();
    settings_call("Apply", Some(&(request,).to_variant()))?;
    let changed = chosen_palette(is_dark, parse_hex("#2a9d8f"), parse_hex("#1e2846"));
    ensure!(wait_for(5.0, || monitors_are(changed) && gtk_has(changed)), "accent change not applied live: {:?}",
            read_json(&palette_path));
    // Matching on: the chosen colours are ignored (no wallpaper here, so the built-in palette).
    let request = serde_json::json!({"changes": {"match_wallpaper": true}, "expected": {"match_wallpaper": false}}).to_string();
    settings_call("Apply", Some(&(request,).to_variant()))?;
    let built_in = color_palette(is_dark, None);
    ensure!(wait_for(5.0, || monitors_are(built_in) && gtk_has(built_in)), "matching on still uses chosen colours: {:?}",
            read_json(&palette_path));
    // Matching off with nothing chosen: as before, GTK colours unpublished.
    let request = serde_json::json!({"changes": {"match_wallpaper": false, "accent_color": null, "apps_background_color": null},
                                     "expected": {"match_wallpaper": true, "accent_color": "#2a9d8f",
                                                  "apps_background_color": "#1e2846"}}).to_string();
    settings_call("Apply", Some(&(request,).to_variant()))?;
    ensure!(wait_for(5.0, || monitors_are(built_in) && !imported()), "clearing the colours left GTK colours published");
    dock.stop()?;
    Ok(())
}

/// The real-config regression (center section empty while start/end render):
/// every custom `group_layouts` path must map its center groups with a real
/// size at the monitor midpoint: bar on horizontal and vertical edges, dock
/// mode and a separate (expanded, vertical) app dock with a custom layout.
fn custom_layout_center_groups_render() -> Result<(), String> {
    let bar = serde_json::json!({"start": ["weather", "workspaces", "focused_title"],
                                 "center": ["app_menu", "activities", "pinned", "running", "files"],
                                 "end": ["media", "service_apps", "clock", "session"]});
    let center_only = serde_json::json!({"start": ["clock"], "center": ["app_menu", "pinned", "running", "files"], "end": ["session"]});
    let cases = [
        ("bottom-bar", serde_json::json!({"mode": "bar", "edge": "bottom", "monitor": "HEADLESS-1", "group_layouts": {"bar": bar}})),
        ("top-bar", serde_json::json!({"mode": "bar", "edge": "top", "monitor": "HEADLESS-1", "group_layouts": {"bar": bar}})),
        ("left-bar", serde_json::json!({"mode": "bar", "edge": "left", "monitor": "HEADLESS-1", "group_layouts": {"bar": bar}})),
        ("right-bar", serde_json::json!({"mode": "bar", "edge": "right", "monitor": "HEADLESS-1", "group_layouts": {"bar": bar}})),
        ("bottom-dock", serde_json::json!({"mode": "dock", "edge": "bottom", "monitor": "HEADLESS-1", "group_layouts": {"dock": center_only}})),
        ("left-dock", serde_json::json!({"mode": "dock", "edge": "left", "monitor": "HEADLESS-1", "group_layouts": {"dock": center_only}})),
        ("app-dock", serde_json::json!({"mode": "bar", "edge": "top", "monitor": "HEADLESS-1", "separate_app_dock": true,
                                        "app_dock_edge": "left", "app_dock_expand": true,
                                        "app_dock_group_layout": {"start": [], "center": ["app_menu", "pinned", "running", "files"], "end": []}})),
    ];
    let mut failures = Vec::new();
    for (name, config) in cases {
        let edge = if name == "app-dock" { "left".to_owned() } else { config["edge"].as_str().unwrap().to_owned() };
        let dock = Dock::start(&format!("center-{name}"), config)?;
        pointer(H1 + 640, 360);
        settle(0.8);
        let check = dock.check()?;
        let groups: Vec<&str> = check["visible_groups"]["HEADLESS-1"].as_array().map(|a| a.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        ensure!(name == "app-dock" || groups.contains(&"app_menu"), "{name}: app_menu not visible {groups:?}");
        // A strip across the monitor midpoint along the dock's edge (the
        // thickness of a dock-mode panel is not reserved: take 96 px).
        let inset = insets(&workareas()?, "HEADLESS-1").ok_or("monitor")?;
        let thick = |i: usize| if inset[i] > 0 { inset[i] as i32 } else { 96 };
        let (region, horizontal) = match edge.as_str() {
            "top" => (format!("{},0 300x{}", H1 + 490, thick(0)), true),
            "bottom" => (format!("{},{} 300x{}", H1 + 490, 720 - thick(1), thick(1)), true),
            "left" => (format!("{},210 {}x300", H1, thick(2)), false),
            _ => (format!("{},210 {}x300", H1 + 1280 - thick(3), thick(3)), false),
        };
        let (count, first, last) = content_lines(&region, horizontal)?;
        // Applications menu + Home + Settings + Trash: at least ~3 icons.
        if count < 60 || last - first < 90 {
            failures.push(format!("{name}: center groups not rendered in {region}: {count} lines {first}..{last}"));
        }
        dock.stop()?;
    }
    ensure!(failures.is_empty(), "{}", failures.join("; "));
    Ok(())
}

/// Groups refreshed while an auto-hidden custom-layout bar is unmapped (a
/// window opens and closes) must still show once the bar is revealed again.
fn custom_layout_center_survives_auto_hide() -> Result<(), String> {
    let bar = serde_json::json!({"start": ["weather", "workspaces", "focused_title"],
                                 "center": ["app_menu", "activities", "pinned", "running", "files"],
                                 "end": ["media", "service_apps", "clock", "session"]});
    let observer = Observer::new()?;
    let dock = Dock::start("center-auto-hide", serde_json::json!({"mode": "bar", "edge": "bottom", "monitor": "HEADLESS-1",
        "auto_hide": true, "hide_delay_ms": 0, "reveal_delay_ms": 0, "group_layouts": {"bar": bar}}))?;
    let region = format!("{},{} 300x40", H1 + 490, 720 - 40);
    pointer(H1 + 640, 300);
    settle(1.5);
    let hidden = content_lines(&region, true)?;
    let window = gtk_window(&observer, "Refresh while hidden", |_| {})?;
    settle(1.0);
    window.destroy();
    settle(1.0);
    pointer(H1 + 640, 719);
    ensure!(wait_for(5.0, || content_lines(&region, true).is_ok_and(|(count, first, last)| count >= 60 && last - first >= 90)),
            "auto-hide: center groups missing after reveal (hidden {hidden:?}, now {:?})", content_lines(&region, true));
    pointer(H1 + 640, 300);
    dock.stop()?;
    Ok(())
}

/// The bottom middle of HEADLESS-1, where a centred bottom dock floats.
fn dock_region() -> String { format!("{},{} 400x40", H1 + 440, 720 - 50) }

/// The dock's icons show in `region` (or a uniform background: none do).
fn dock_drawn(region: &str) -> bool { content_lines(region, true).is_ok_and(|(count, _, _)| count >= 30) }
fn dock_gone(region: &str) -> bool { content_lines(region, true).is_ok_and(|(count, _, _)| count <= 2) }

/// #72: an auto-hidden dock comes back only when the pointer touches the
/// screen edge, not when it passes over the hidden dock's area (a video's
/// controls near the bottom of the screen); once shown, its area keeps it.
fn auto_hide_reveals_only_at_the_screen_edge() -> Result<(), String> {
    let dock = Dock::start("edge-reveal", serde_json::json!({"mode": "dock", "edge": "bottom", "monitor": "HEADLESS-1",
        "auto_hide": true, "hide_on_fullscreen": false, "hide_delay_ms": 0, "reveal_delay_ms": 0, "float_mode": true, "gap": 8}))?;
    let region = dock_region();
    pointer(H1 + 640, 300);
    ensure!(wait_for(5.0, || dock_gone(&region)), "auto-hidden dock still shown: {:?}", content_lines(&region, true));
    // Twice: the sensor must shrink back to the edge after the dock was shown.
    for round in 1..=2 {
        for y in [720 - 45, 720 - 30, 720 - 15, 720 - 5] {
            pointer(H1 + 640, y);
            settle(0.8);
            ensure!(dock_gone(&region), "round {round}: revealed with the pointer at y={y}, above the screen edge: {:?}",
                    content_lines(&region, true));
        }
        pointer(H1 + 640, 719);
        ensure!(wait_for(5.0, || dock_drawn(&region)), "round {round}: not revealed at the screen edge: {:?}", content_lines(&region, true));
        pointer(H1 + 640, 720 - 30);
        settle(0.8);
        ensure!(dock_drawn(&region), "round {round}: hid while the pointer was on it");
        pointer(H1 + 640, 300);
        ensure!(wait_for(5.0, || dock_gone(&region)), "round {round}: did not hide again");
    }
    dock.stop()?;
    Ok(())
}

/// #72 Dodge windows: shown on an empty desktop and beside windows, hidden
/// while a window overlaps it (revealed at the screen edge then), back when
/// the window leaves (unmaximized, minimized). It never reserves space.
fn dodge_windows_hides_only_while_a_window_overlaps() -> Result<(), String> {
    let observer = Observer::new()?;
    let dock = Dock::start("dodge", serde_json::json!({"mode": "dock", "edge": "bottom", "monitor": "HEADLESS-1",
        "dodge_windows": true, "auto_hide": false, "hide_on_fullscreen": false, "hide_delay_ms": 0, "reveal_delay_ms": 0,
        "float_mode": true, "gap": 8}))?;
    let region = dock_region();
    pointer(H1 + 640, 200);
    ensure!(wait_for(5.0, || dock_drawn(&region)), "not shown on an empty desktop: {:?}", content_lines(&region, true));
    let inset = insets(&workareas()?, "HEADLESS-1").ok_or("missing monitor")?;
    ensure!(inset == [0, 0, 0, 0], "a dock that dodges windows reserved {inset:?}");
    let window = gtk_window(&observer, "Dodge me", |_| {})?;
    settle(1.5);
    ensure!(dock_drawn(&region), "hid for a window clear of it: {:?}", observer.window("Dodge me"));
    window.maximize();
    ensure!(wait_for(5.0, || observer.window("Dodge me").is_some_and(|w| w.maximized)), "not maximized");
    ensure!(wait_for(5.0, || dock_gone(&region)), "still shown over a maximized window: {:?}", content_lines(&region, true));
    pointer(H1 + 640, 719);
    ensure!(wait_for(5.0, || dock_drawn(&region)), "the screen edge does not reveal it over the window");
    pointer(H1 + 640, 200);
    ensure!(wait_for(5.0, || dock_gone(&region)), "did not hide again over the window");
    window.unmaximize();
    ensure!(wait_for(5.0, || dock_drawn(&region)), "not back after the window was unmaximized");
    window.maximize();
    ensure!(wait_for(5.0, || dock_gone(&region)), "not hidden after maximizing again");
    window.minimize();
    ensure!(wait_for(5.0, || dock_drawn(&region)), "not back after the window was minimized");
    window.destroy();
    dock.stop()?;
    Ok(())
}

fn fullscreen_window_covers_the_dock() -> Result<(), String> {
    let observer = Observer::new()?;
    let dock = Dock::start("fullscreen", serde_json::json!({"mode": "dock", "monitor": "HEADLESS-1"}))?;
    pointer(H1 + 640, 300);
    settle(0.2);
    let window = gtk_window(&observer, "Covering game", |w| {
        let provider = gtk::CssProvider::new();
        provider.load_from_string("window.covering { background: rgb(200, 30, 30); }");
        gtk::style_context_add_provider_for_display(&gtk::prelude::WidgetExt::display(w), &provider, 900);
        w.add_css_class("covering");
        w.fullscreen();
    })?;
    ensure!(wait_for(5.0, || observer.window("Covering game").is_some_and(|w| w.fullscreen)), "not fullscreen");
    settle(0.8);
    pointer(H1 + 640, 719);
    settle(1.0);
    let colour = pixel(H1 + 640, 700);
    ensure!(colour == [200, 30, 30], "dock revealed above fullscreen: {colour:?}");
    window.destroy();
    dock.stop()?;
    Ok(())
}

fn menu_churn_does_not_grow_memory() -> Result<(), String> {
    let dock = Dock::start("churn", serde_json::json!({"mode": "dock", "monitor": "HEADLESS-1"}))?;
    let rss = |pid: u32| -> u64 {
        std::fs::read_to_string(format!("/proc/{pid}/status")).unwrap_or_default().lines()
            .find(|l| l.starts_with("VmRSS:")).and_then(|l| l.split_whitespace().nth(1)?.parse().ok()).unwrap_or(0)
    };
    for _ in 0..3 {
        dock.cli(&["--menu"]);
        settle(0.4);
        dock.cli(&["--menu"]);
        settle(0.3);
    }
    let cycle = |n: usize| for _ in 0..n {
        dock.cli(&["--menu"]);
        settle(0.3);
        dock.cli(&["--menu"]);
        settle(0.2);
    };
    // Icon/texture caches fill during the first menus (Python grows too);
    // closed menus must then be released: growth per batch must shrink.
    cycle(10);
    let mut samples = vec![rss(dock.child.id())];
    let batches: usize = std::env::var("E_CHURN_BATCHES").ok().and_then(|v| v.parse().ok()).unwrap_or(3).max(3);
    for _ in 0..batches {
        cycle(10);
        samples.push(rss(dock.child.id()));
    }
    println!("     menu churn RSS per 10 menus: {samples:?}");
    let growth: Vec<i64> = samples.windows(2).map(|w| w[1] as i64 - w[0] as i64).collect();
    ensure!(growth[2] < 4 * 1024 || growth[2] < growth[0] / 2, "RSS keeps growing per 10 menus: {growth:?} kB");
    // The dock reuses the menu's icon paintables, so repeated menus must
    // plateau outright.
    ensure!(growth.iter().all(|g| *g < 2 * 1024), "RSS does not plateau per 10 menus: {growth:?} kB");
    dock.stop()?;
    Ok(())
}

fn output_layout() -> Result<(), String> {
    let observer = Observer::new()?;
    for output in observer.backend.outputs().values() {
        println!("output {} {} {}x{}+{}+{}", output.name, output.description, output.width, output.height, output.x, output.y);
    }
    Ok(())
}

// ------------------------------------------------------------------ system tray icon size

const SNI_XML: &str = r#"<node><interface name="org.kde.StatusNotifierItem">
<property name="Id" type="s" access="read"/>
<property name="Title" type="s" access="read"/>
<property name="Status" type="s" access="read"/>
<property name="IconName" type="s" access="read"/>
<property name="ItemIsMenu" type="b" access="read"/>
<method name="Activate"><arg type="i" direction="in"/><arg type="i" direction="in"/></method>
</interface></node>"#;

/// Tray applications on this test's own private-bus connection.
struct FakeTrayItems {
    connection: gio::DBusConnection,
    paths: Vec<String>,
    registrations: Vec<gio::RegistrationId>,
    /// The method calls the items received: (method, parameters).
    calls: Rc<RefCell<Vec<(String, String)>>>,
}

impl FakeTrayItems {
    fn new(items: &[(&str, &str)]) -> Result<Self, String> {
        let address = gio::dbus_address_get_for_bus_sync(gio::BusType::Session, None::<&gio::Cancellable>).map_err(|e| e.to_string())?;
        let connection = gio::DBusConnection::for_address_sync(&address,
            gio::DBusConnectionFlags::AUTHENTICATION_CLIENT | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION, None, None::<&gio::Cancellable>)
            .map_err(|e| e.to_string())?;
        let info = gio::DBusNodeInfo::for_xml(SNI_XML).map_err(|e| e.to_string())?
            .lookup_interface("org.kde.StatusNotifierItem").ok_or("interface")?;
        let (mut paths, mut registrations) = (Vec::new(), Vec::new());
        let calls: Rc<RefCell<Vec<(String, String)>>> = Rc::default();
        for (index, (id, icon)) in items.iter().enumerate() {
            let path = format!("/test/Tray{index}");
            let (id, icon) = (id.to_string(), icon.to_string());
            let seen = calls.clone();
            let registration = connection.register_object(&path, &info)
                .method_call(move |_, _, _, _, method, parameters, invocation| {
                    seen.borrow_mut().push((method.to_string(), parameters.print(false).to_string()));
                    invocation.return_value(Some(&().to_variant()))
                })
                .property(move |_, _, _, _, name| match name {
                    "Id" => id.to_variant(), "Title" => format!("Tray size {id}").to_variant(), "Status" => "Active".to_variant(),
                    "IconName" => icon.to_variant(), _ => false.to_variant(),
                })
                .build().map_err(|e| e.to_string())?;
            paths.push(path);
            registrations.push(registration);
        }
        Ok(Self { connection, paths, registrations, calls })
    }

    fn register(&self) -> Result<(), String> {
        for path in &self.paths {
            self.connection.call_sync(Some("org.kde.StatusNotifierWatcher"), "/StatusNotifierWatcher", "org.kde.StatusNotifierWatcher",
                "RegisterStatusNotifierItem", Some(&(path.as_str(),).to_variant()), None, gio::DBusCallFlags::NONE, 5000,
                None::<&gio::Cancellable>).map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    fn close(self) {
        for registration in self.registrations {
            let _ = self.connection.unregister_object(registration);
        }
        let _ = self.connection.close_sync(None::<&gio::Cancellable>);
    }
}

/// The real dock's More apps: a left click opens a popup below the bar that
/// holds the tray applications that are not always shown, and a click on one
/// reaches it with the pointer's place on the screen; a click outside closes
/// the popup. A right click lists the tray's display options, and choosing
/// one saves it and the dock carries on.
fn more_apps_opens_a_popup_and_right_click_its_options() -> Result<(), String> {
    let layout: Value = serde_json::from_str(include_str!("../../settings/desktop/layouts/tessel.layout")).map_err(|e| e.to_string())?;
    let mut config = layout["dock"].clone();
    // Every applet in the bar and no session or show desktop button: More apps ends the bar.
    config["always_visible_apps"] = serde_json::json!(tessel_dock::ui::indicators::INDICATORS);
    config["group_visibility"]["session"] = Value::from(false);
    config["group_visibility"]["showdesktop"] = Value::from(false);
    config["monitor"] = Value::from("HEADLESS-1");
    // A compact top bar that More apps ends, whatever the layout says today.
    config["edge"] = Value::from("top");
    config["compact_bar"] = Value::from(true);
    config["icon_size"] = Value::from(28);
    config["bar_height"] = Value::from(0);
    config["icon_size_follows_bar"] = Value::from(false);
    config["group_layouts"]["bar"] = serde_json::json!({"start": ["app_menu", "workspaces", "pinned", "running", "files"],
        "center": ["clock", "weather"], "end": ["media", "service_apps", "session", "activities", "focused_title"]});
    let dock = Dock::start("more-apps", config)?;
    let items = FakeTrayItems::new(&[("more-apps-one", "mail-unread"), ("more-apps-two", "applications-games")])?;
    items.register()?;
    ensure!(wait_for(10.0, || dock.check().is_ok_and(|check| check["panel"]["tray_items"].as_u64().unwrap_or(0) >= 2
                || check["panel"]["tray_items"].as_array().is_some_and(|a| a.len() >= 2))), "tray items never registered");
    settle(1.0);
    let below = format!("{},40 600x400", H1 + 680);
    pointer(H1 + 300, 400);
    settle(0.4);
    let closed = frame(&below);
    // More apps is the last button of the bar.
    let more = (H1 + 1280 - 20, 14);
    pointer(more.0, more.1);
    settle(0.3);
    click("left");
    ensure!(wait_for(3.0, || frame(&below) != closed), "left click on More apps opened nothing");
    settle(0.4);
    let open = frame(&below);
    let _ = Command::new("grim").args(["-g", H1_REGION]).arg(root().join("more-apps-popup.png")).status();
    // The tray applications are the popup's last row, at its leading side
    // (the applets above them would close the popup when clicked): find the
    // popup's bottom left corner, then the application by clicking.
    let desktop = pixel(H1 + 300, 400);
    let bottom = (40..440).rev().find(|y| pixel(H1 + 1260, *y) != desktop).ok_or("the popup has no bottom edge")?;
    let left = (H1 + 680..H1 + 1260).find(|x| pixel(*x, bottom - 6) != desktop).ok_or("the popup has no left edge")?;
    let mut activated = None;
    'scan: for y in (bottom - 44..bottom - 8).step_by(9) {
        for x in (left + 10..left + 90).step_by(9) {
            pointer(x, y);
            click("left");
            if wait_for(0.12, || !items.calls.borrow().is_empty()) {
                activated = Some((x, y));
                break 'scan;
            }
        }
    }
    let (x, y) = activated.ok_or("no tray application answered a click in the popup")?;
    let (method, parameters) = items.calls.borrow()[0].clone();
    ensure!(method == "Activate", "{method} {parameters}");
    let point: Vec<i32> = parameters.trim_matches(|c| c == '(' || c == ')').split(',').filter_map(|n| n.trim().parse().ok()).collect();
    ensure!(point.len() == 2 && (point[0] - x).abs() <= 1 && (point[1] - y).abs() <= 1, "Activate{parameters} for a click at {x},{y}");
    ensure!(frame(&below) != closed, "the popup closed under the click");
    // A click on the desktop closes it.
    pointer(H1 + 300, 400);
    settle(0.3);
    click("left");
    ensure!(wait_for(3.0, || frame(&below) == closed), "a click outside left the popup open");
    // Right click: the display options; the first rows are the applets.
    let saved = |key: &str| read_json(&dock.home.join(".config/tessel/dock/config.json")).map(|config| config[key].clone()).unwrap_or_default();
    let before = saved("always_visible_apps");
    ensure!(before.as_array().is_some_and(|names| names.len() == tessel_dock::ui::indicators::INDICATORS.len()), "{before}");
    pointer(more.0, more.1);
    settle(0.3);
    click("right");
    ensure!(wait_for(3.0, || frame(&below) != closed), "right click on More apps opened nothing");
    settle(0.4);
    ensure!(frame(&below) != open, "the options look like the popup");
    let mut changed = false;
    for y in (44..300).step_by(6) {
        pointer(H1 + 1190, y);
        click("left");
        if wait_for(0.6, || saved("always_visible_apps") != before) {
            changed = true;
            break;
        }
    }
    ensure!(changed, "no row of the options changed the saved settings");
    let after = saved("always_visible_apps");
    ensure!(after.as_array().is_some_and(|names| names.len() + 1 == before.as_array().unwrap().len()), "{before} -> {after}");
    // The docks were rebuilt for it: the applet left the bar, the menu is gone.
    settle(1.5);
    ensure!(dock.check().is_ok_and(|check| check["ready"] == Value::Bool(true)), "dock unhealthy after the change: {}", dock.log());
    pointer(H1 + 300, 400);
    settle(0.5);
    ensure!(frame(&below) == closed, "something stayed open below the bar");
    items.close();
    dock.stop()?;
    Ok(())
}

/// In the real dock on the Win layout, a click on the Search box puts the
/// box that is typed into exactly over it (the bar looks the same apart from
/// the box's own outline) and opens the flyout above the bar; a click outside
/// closes both. Shots go to `$TMPDIR/proof-search`.
fn search_button_opens_its_flyout() -> Result<(), String> {
    let out = root().join("proof-search");
    std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
    let layout: Value = serde_json::from_str(include_str!("../../settings/desktop/layouts/win.layout")).map_err(|e| e.to_string())?;
    let mut config = layout["dock"].clone();
    config["monitor"] = Value::from("HEADLESS-1");
    let dock = Dock::start("search", config.clone())?;
    let shot = |name: &str| { let _ = Command::new("grim").args(["-g", H1_REGION]).arg(out.join(name)).status(); };
    // Above the bar, and the bar itself (the layout's 48 px) left and right of the Search box.
    let bar = config["bar_height"].as_i64().filter(|h| *h > 0).unwrap_or(60) as i32;
    let above = format!("{},20 900x560", H1 + 190);
    let (bar_left, bar_right) = (format!("{},{} 380x{bar}", H1, 720 - bar), format!("{},{} 380x{bar}", H1 + 900, 720 - bar));
    pointer(H1 + 100, 300);
    settle(0.4);
    let (closed, left, right) = (frame(&above), frame(&bar_left), frame(&bar_right));
    shot("0-closed.png");
    // Menu button, Search box and Home are centred: the box is around the middle.
    pointer(H1 + 640, 720 - bar / 2);
    settle(0.3);
    click("left");
    ensure!(wait_for(4.0, || frame(&above) != closed), "a click on Search opened nothing: {}", dock.log());
    settle(0.8);
    shot("1-open.png");
    ensure!(frame(&bar_left) == left && frame(&bar_right) == right, "the bar changed beside the Search box");
    // (Typing is covered in f1: this headless seat hands no surface the keyboard.)
    pointer(H1 + 100, 300);
    settle(0.3);
    click("left");
    ensure!(wait_for(4.0, || frame(&above) == closed), "a click outside left the flyout open");
    settle(0.3);
    shot("2-closed-again.png");
    ensure!(dock.check().is_ok_and(|check| check["ready"] == Value::Bool(true)), "dock unhealthy: {}", dock.log());
    dock.stop()?;
    Ok(())
}

/// Small, Medium and Large tray icons, applied live over D-Bus (`Apply`,
/// no dock restart) on docks and bars at the default and the smallest icon
/// size: the panel is never thicker than at Small, the tray visibly changes,
/// and shots of each go to `$TMPDIR/proof-tray-size`.
fn tray_icon_sizes_apply_live_and_never_thicken_the_panel() -> Result<(), String> {
    let out = root().join("proof-tray-size");
    std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
    let shown = serde_json::json!({"app_menu": true, "pinned": true, "running": true, "files": true, "workspaces": true,
        "media": false, "service_apps": true, "weather": true, "clock": false, "session": true, "activities": true,
        "focused_title": true});
    let only_tray = serde_json::json!({"app_menu": true, "pinned": true, "running": true, "files": false, "workspaces": false,
        "media": false, "service_apps": true, "weather": false, "clock": false, "session": false, "activities": false,
        "focused_title": false});
    let cases = [
        ("dock-16-tray-only", serde_json::json!({"mode": "dock", "edge": "bottom", "icon_size": 16, "group_visibility": only_tray}), 1),
        ("dock-title-tray-only", serde_json::json!({"mode": "dock", "edge": "bottom", "application_display": "title",
                                                    "group_visibility": only_tray}), 1),
        ("dock-left-16-tray-only", serde_json::json!({"mode": "dock", "edge": "left", "icon_size": 16, "group_visibility": only_tray}), 2),
        ("dock-40", serde_json::json!({"mode": "dock", "edge": "bottom", "icon_size": 40}), 1),
        ("dock-16-no-clock", serde_json::json!({"mode": "dock", "edge": "bottom", "icon_size": 16, "group_visibility": shown}), 1),
        ("dock-title-no-clock", serde_json::json!({"mode": "dock", "edge": "bottom", "application_display": "title",
                                                   "group_visibility": shown}), 1),
        ("bar-40", serde_json::json!({"mode": "bar", "edge": "top", "icon_size": 40}), 0),
        ("bar-16-no-clock", serde_json::json!({"mode": "bar", "edge": "top", "icon_size": 16, "group_visibility": shown}), 0),
        ("bar-compact", serde_json::json!({"mode": "bar", "edge": "top", "compact_bar": true}), 0),
        ("bar-compact-28-islands", serde_json::json!({"mode": "bar", "edge": "top", "compact_bar": true, "icon_size": 28,
                                                      "bar_islands": true}), 0),
        ("bar-compact-16-tray-only", serde_json::json!({"mode": "bar", "edge": "top", "compact_bar": true, "icon_size": 16,
                                                        "group_visibility": only_tray}), 0),
        ("bar-title", serde_json::json!({"mode": "bar", "edge": "top", "application_display": "title"}), 0),
        ("dock-left-40", serde_json::json!({"mode": "dock", "edge": "left", "icon_size": 40}), 2),
    ];
    let mut report = Vec::new();
    for (name, mut config, side) in cases {
        config["tray_icon_size"] = Value::from("small");
        config["always_show_tray"] = serde_json::json!(["id:tray-size-always"]);
        config["float_mode"] = Value::from(false);
        config["gap"] = Value::from(0);
        let dock = Dock::start(&format!("tray-size-{name}"), config)?;
        let items = FakeTrayItems::new(&[("tray-size-always", "mail-unread"), ("tray-size-hidden", "applications-games")])?;
        items.register()?;
        ensure!(wait_for(10.0, || dock.check().is_ok_and(|check| check["panel"]["tray_items"].as_u64().unwrap_or(0) >= 2
                    || check["panel"]["tray_items"].as_array().is_some_and(|a| a.len() >= 2))),
                "{name}: tray items never registered: {}", dock.check().map(|c| c["panel"].to_string()).unwrap_or_default());
        settle(1.0);
        let region = match side { 0 => format!("{H1},0 1280x120"), 1 => format!("{H1},600 1280x120"), _ => format!("{H1},0 220x720") };
        let mut thickness = Vec::new();
        let mut frames = Vec::new();
        let mut previous = "small";
        for size in ["small", "medium", "large"] {
            if size != previous {
                let request = serde_json::json!({"changes": {"tray_icon_size": size}, "expected": {"tray_icon_size": previous}}).to_string();
                settings_call("Apply", Some(&(request,).to_variant()))?;
                previous = size;
                settle(1.5);
            }
            let inset = insets(&workareas()?, "HEADLESS-1").ok_or("missing monitor")?;
            let value = inset[if side == 2 { 2 } else { side }];
            thickness.push(value);
            let file = out.join(format!("{name}-{size}.png"));
            let status = Command::new("grim").args(["-g", &region]).arg(&file).status().map_err(|e| e.to_string())?;
            ensure!(status.success(), "grim {region}");
            frames.push(frame(&region));
        }
        report.push(format!("{name}: panel thickness small/medium/large = {thickness:?}"));
        ensure!(thickness[0] > 0 && thickness.iter().all(|t| *t <= thickness[0]), "{name}: the panel grew {thickness:?}");
        ensure!(frames[0] != frames[1] && frames[1] != frames[2], "{name}: the tray did not change on screen");
        items.close();
        dock.stop()?;
    }
    for line in report {
        println!("{line}");
    }
    println!("proof {}", out.display());
    Ok(())
}

/// The dock settings of a built-in Desktop Layout, as Global Settings applies it.
fn layout_dock(text: &str, name: &str) -> Value {
    let mut dock = serde_json::from_str::<Value>(text).unwrap()["dock"].clone();
    dock["layout_preset"] = Value::from(name);
    dock
}

/// Bars with a set height (`bar_height`): the Tessel layout's 40 px bar with
/// scaling icons and the Win layout's 48 px bar with 24 px icons reserve
/// exactly that, also with every group shown, on every edge (a side bar's
/// width), with islands and with workspace names; a live Apply changes it
/// without a restart; an automatic bar is as tall as before. Shots go to
/// `$TMPDIR/proof-bar-height`.
fn sized_bars_reserve_exactly_their_height() -> Result<(), String> {
    let out = root().join("proof-bar-height");
    std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
    let every = serde_json::json!({"app_menu": true, "search": true, "pinned": true, "running": true, "files": true,
        "workspaces": true, "media": true, "service_apps": true, "weather": true, "clock": true, "notifications": true,
        "session": true, "activities": true, "focused_title": true, "showdesktop": true});
    let tessel = layout_dock(include_str!("../../settings/desktop/layouts/tessel.layout"), "tessel");
    let win = layout_dock(include_str!("../../settings/desktop/layouts/win.layout"), "win");
    let with = |base: &Value, extra: Value| {
        let mut config = base.clone();
        for (key, value) in extra.as_object().unwrap() {
            config[key] = value.clone();
        }
        config
    };
    // (name, config, inset index: top 0, bottom 1, left 2, right 3, expected)
    let cases = [
        ("tessel", tessel.clone(), 1, 40),
        ("win", win.clone(), 1, 48),
        ("tessel-every-group", with(&tessel, serde_json::json!({"group_visibility": every, "tray_icon_size": "large",
                                                                "workspace_indicator": "names"})), 1, 40),
        ("win-every-group-islands", with(&win, serde_json::json!({"group_visibility": every, "bar_islands": true})), 1, 48),
        ("top-28", with(&tessel, serde_json::json!({"edge": "top", "bar_height": 28, "group_visibility": every})), 0, 28),
        ("top-28-fixed-40", with(&tessel, serde_json::json!({"edge": "top", "bar_height": 28, "icon_size_follows_bar": false})), 0, 28),
        ("compact-40", with(&tessel, serde_json::json!({"compact_bar": true, "application_display": "title"})), 1, 40),
        ("left-48", with(&tessel, serde_json::json!({"edge": "left", "bar_height": 48, "group_visibility": every,
                                                     "workspace_indicator": "names"})), 2, 48),
        ("right-28-is-48", with(&win, serde_json::json!({"edge": "right", "bar_height": 28})), 3, 48),
    ];
    let mut report = Vec::new();
    for (name, config, index, expected) in cases {
        let dock = Dock::start(&format!("bar-height-{name}"), config)?;
        settle(1.5);
        let inset = insets(&workareas()?, "HEADLESS-1").ok_or("missing monitor")?;
        let _ = Command::new("grim").args(["-g", H1_REGION]).arg(out.join(format!("{name}.png"))).status();
        report.push(format!("{name}: insets {inset:?}"));
        ensure!(inset[index] == expected && inset.iter().enumerate().all(|(i, v)| i == index || *v == 0),
                "{name}: reserved {inset:?}, expected {expected} on side {index}");
        if name == "tessel" {
            // Live: a taller bar, then automatic with fixed icons (today's 70 px bar).
            for (changes, expected, wanted) in [
                (serde_json::json!({"bar_height": 56}), serde_json::json!({"bar_height": 40}), 56),
                (serde_json::json!({"bar_height": 0, "icon_size_follows_bar": false}),
                 serde_json::json!({"bar_height": 56, "icon_size_follows_bar": true}), 70),
            ] {
                let request = serde_json::json!({"changes": changes, "expected": expected}).to_string();
                settings_call("Apply", Some(&(request,).to_variant()))?;
                ensure!(wait_for(10.0, || insets(&workareas().unwrap_or_default(), "HEADLESS-1").is_some_and(|i| i[1] == wanted)),
                        "live {changes}: {:?}", insets(&workareas()?, "HEADLESS-1"));
                report.push(format!("tessel live {changes}: {wanted}"));
            }
        }
        dock.stop()?;
    }
    for line in report {
        println!("{line}");
    }
    println!("proof {}", out.display());
    Ok(())
}

/// The text lines of a context menu that `region` shows (compared with
/// `before`, the same region without it): (top, bottom) of each run of rows
/// holding text, inside the menu's border, from the top. Every menu row is a
/// one-line button, so there is one run per row.
fn menu_text_rows(region: &str, before: &[u8]) -> Result<(usize, usize, Vec<(usize, usize)>), String> {
    let (x0, y0, x1, y1) = changed_box(region, before, (1, 1, 0, 0))?;
    let data = frame(region);
    let (width, _, pixels) = ppm(&data).ok_or("no frame")?;
    let at = |x: usize, y: usize| { let i = (y * width + x) * 3; [pixels[i], pixels[i + 1], pixels[i + 2]] };
    let (left, right, top, bottom) = (x0 + 14, x1.saturating_sub(14), y0 + 6, y1.saturating_sub(6));
    ensure!(right > left + 20 && bottom > top + 20, "menu box too small: {x0},{y0} {x1},{y1}");
    // The menu's background: its most common colour.
    let mut counts: std::collections::HashMap<[u8; 3], usize> = std::collections::HashMap::new();
    for y in top..bottom {
        for x in left..right {
            *counts.entry(at(x, y)).or_default() += 1;
        }
    }
    let background = counts.into_iter().max_by_key(|(_, n)| *n).map(|(c, _)| c).ok_or("empty menu")?;
    let text = |y: usize| (left..right).any(|x| at(x, y).iter().zip(background).any(|(a, b)| a.abs_diff(b) > 60));
    let mut runs: Vec<(usize, usize)> = Vec::new();
    for y in top..bottom {
        if !text(y) {
            continue;
        }
        match runs.last_mut() {
            Some(run) if y <= run.1 + 2 => run.1 = y,
            _ => runs.push((y, y)),
        }
    }
    Ok((x0, x1, runs))
}

/// Right click on a pinned application and on a running one in the real dock
/// → Add Desktop Shortcut (the third row) copies its .desktop file, contents
/// and mode 0755, into the XDG desktop folder of the dock's HOME (named in
/// user-dirs.dirs, made when missing). Shots go to `$TMPDIR/proof-shortcut`.
fn item_menus_add_desktop_shortcuts() -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    let out = root().join("proof-shortcut");
    std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
    let observer = Observer::new()?;
    let visibility: serde_json::Map<String, Value> = tessel_dock::core::config::GROUPS.iter()
        .map(|(g, _)| (g.to_string(), Value::from(*g == "pinned" || *g == "running"))).collect();
    // The running case: a window of this process, its app ID named by a desktop file.
    let window = gtk_window(&observer, "Shortcut target", |_| {})?;
    let app_id = observer.window("Shortcut target").map(|w| w.app_id).unwrap_or_default();
    ensure!(!app_id.is_empty(), "the test window has no app ID");
    // One button in the middle of the dock at a time: the window is shown only for its case.
    window.set_visible(false);
    ensure!(wait_for(5.0, || observer.window("Shortcut target").is_none()), "the test window stayed");
    let cases = [("pinned", "org.example.Pinned.desktop".to_owned(), serde_json::json!(["org.example.Pinned.desktop"])),
                 ("running", format!("{app_id}.desktop"), serde_json::json!([]))];
    for (name, file, pins) in cases {
        let text = format!("[Desktop Entry]\nType=Application\nName=Shortcut {name}\nExec=true\nIcon=firefox\n");
        let dock = Dock::start_with(&format!("shortcut-{name}"), serde_json::json!({"mode": "dock", "monitor": "HEADLESS-1", "pins": pins,
            "group_visibility": visibility}), |home| {
            let apps = home.join(".local/share/applications");
            std::fs::create_dir_all(&apps).unwrap();
            std::fs::write(apps.join(&file), &text).unwrap();
            std::fs::set_permissions(apps.join(&file), std::fs::Permissions::from_mode(0o644)).unwrap();
            std::fs::write(home.join(".config/user-dirs.dirs"), "XDG_DESKTOP_DIR=\"$HOME/Schreibtisch\"\n").unwrap();
        })?;
        let desktop = dock.home.join("Schreibtisch");
        ensure!(!desktop.exists(), "{name}: the desktop folder exists before");
        if name == "running" {
            window.present();
            ensure!(wait_for(5.0, || observer.window("Shortcut target").is_some()), "the test window never came back");
            settle(0.8);
        }
        let region = format!("{},{} 600x420", H1 + 340, 720 - 50 - 420);
        pointer(H1 + 640, 300);
        settle(0.3);
        pointer(H1 + 640, 676);
        settle(0.8);
        let before = frame(&region);
        click("right");
        ensure!(wait_for(3.0, || frame(&region) != before), "{name}: the right click opened no menu: {}", dock.log());
        settle(0.6);
        let _ = Command::new("grim").args(["-g", H1_REGION]).arg(out.join(format!("{name}-menu.png"))).status();
        let (x0, x1, rows) = menu_text_rows(&region, &before)?;
        // Pinned: Launch, Unpin, Add Desktop Shortcut, Move earlier, Move later, Dock settings.
        // Running: Launch, Pin, Add Desktop Shortcut, Close All, Move to … ▸, Dock settings.
        ensure!(rows.len() >= 5, "{name}: menu rows {rows:?}");
        let (top, bottom) = rows[2];
        let (x, y) = (H1 + 340 + ((x0 + x1) / 2) as i32, 720 - 50 - 420 + ((top + bottom) / 2) as i32);
        pointer(x, y);
        settle(0.3);
        click("left");
        let copy = desktop.join(&file);
        ensure!(wait_for(3.0, || copy.is_file()), "{name}: no shortcut at {copy:?} after a click at {x},{y} (rows {rows:?}): {}", dock.log());
        ensure!(std::fs::read_to_string(&copy).map_err(|e| e.to_string())? == text, "{name}: contents");
        let meta = std::fs::symlink_metadata(&copy).map_err(|e| e.to_string())?;
        ensure!(meta.file_type().is_file() && meta.permissions().mode() & 0o777 == 0o755, "{name}: mode {:o}", meta.permissions().mode());
        let saved = read_json(&dock.home.join(".config/tessel/dock/config.json")).map(|c| c["pins"].clone()).unwrap_or_default();
        ensure!(saved == pins, "{name}: the click changed the pins: {saved}");
        pointer(H1 + 640, 676);
        ensure!(wait_for(3.0, || frame(&region) == before), "{name}: the menu stayed open");
        dock.stop()?;
    }
    window.destroy();
    Ok(())
}

fn main() {
    if std::env::var("TESSEL_DOCK_E_HEADLESS").as_deref() != Ok("1") {
        eprintln!("e_headless: skipped (run tests/run_e_headless.sh)");
        return;
    }
    let runtime = std::env::var("XDG_RUNTIME_DIR").unwrap_or_default();
    if runtime.starts_with("/run/user/1000") && !runtime.contains("/cbt/") {
        eprintln!("refusing to run in the live session");
        std::process::exit(1);
    }
    gtk::init().expect("gtk");
    let filter = std::env::args().nth(1).unwrap_or_default();
    let tests: Vec<(&str, fn() -> Result<(), String>)> = vec![
        ("output_layout", output_layout),
        ("launcher_options_never_start_a_dock_and_singleton_health_shutdown", launcher_options_never_start_a_dock_and_singleton_health_shutdown),
        ("every_edge_reserves_bar_plus_gap_unless_it_hides", every_edge_reserves_bar_plus_gap_unless_it_hides),
        ("mac_layout_maximized_window_stops_at_the_app_dock", mac_layout_maximized_window_stops_at_the_app_dock),
        ("bar_clones_reserve_only_their_own_output", bar_clones_reserve_only_their_own_output),
        ("primary_dock_follows_the_primary_chosen_in_displays", primary_dock_follows_the_primary_chosen_in_displays),
        ("maximized_window_drops_float_gap_per_monitor", maximized_window_drops_float_gap_per_monitor),
        ("bar_islands_show_the_desktop_between_them_and_join_under_a_maximized_window",
         bar_islands_show_the_desktop_between_them_and_join_under_a_maximized_window),
        ("bar_islands_follow_rounded_corners_without_floating", bar_islands_follow_rounded_corners_without_floating),
        ("a_bar_avoiding_the_camera_notch_keeps_its_middle_clear", a_bar_avoiding_the_camera_notch_keeps_its_middle_clear),
        ("floating_bar_takes_clicks_at_the_screen_edge", floating_bar_takes_clicks_at_the_screen_edge),
        ("workareas_changed_is_emitted_only_on_change", workareas_changed_is_emitted_only_on_change),
        ("hot_corner_dwell_latch_and_reentry", hot_corner_dwell_latch_and_reentry),
        ("menu_targets_pointer_output_and_toggles", menu_targets_pointer_output_and_toggles),
        ("menu_hotkey_respects_fullscreen_option", menu_hotkey_respects_fullscreen_option),
        ("show_desktop_restores_only_its_windows", show_desktop_restores_only_its_windows),
        ("dock_click_minimizes_focused_and_restores", dock_click_minimizes_focused_and_restores),
        ("middle_click_does_what_is_chosen", middle_click_does_what_is_chosen),
        ("application_menu_styles_on_every_edge", application_menu_styles_on_every_edge),
        ("application_menu_opens_at_its_button", application_menu_opens_at_its_button),
        ("separate_app_dock_reserves_both_strips", separate_app_dock_reserves_both_strips),
        ("custom_group_positions_and_hidden_utilities", custom_group_positions_and_hidden_utilities),
        ("custom_layout_center_groups_render", custom_layout_center_groups_render),
        ("custom_layout_center_survives_auto_hide", custom_layout_center_survives_auto_hide),
        ("fullscreen_window_covers_the_dock", fullscreen_window_covers_the_dock),
        ("auto_hide_reveals_only_at_the_screen_edge", auto_hide_reveals_only_at_the_screen_edge),
        ("dodge_windows_hides_only_while_a_window_overlaps", dodge_windows_hides_only_while_a_window_overlaps),
        ("menu_churn_does_not_grow_memory", menu_churn_does_not_grow_memory),
        ("menu_icon_follows_a_dark_and_a_light_bar", menu_icon_follows_a_dark_and_a_light_bar),
        ("more_apps_opens_a_popup_and_right_click_its_options", more_apps_opens_a_popup_and_right_click_its_options),
        ("search_button_opens_its_flyout", search_button_opens_its_flyout),
        ("tray_icon_sizes_apply_live_and_never_thicken_the_panel", tray_icon_sizes_apply_live_and_never_thicken_the_panel),
        ("chosen_colors_publish_while_matching_is_off", chosen_colors_publish_while_matching_is_off),
        ("sized_bars_reserve_exactly_their_height", sized_bars_reserve_exactly_their_height),
        ("item_menus_add_desktop_shortcuts", item_menus_add_desktop_shortcuts),
    ];
    let mut failed = 0;
    for (name, test) in tests {
        if !name.contains(&filter) {
            continue;
        }
        let started = Instant::now();
        match test() {
            Ok(()) => println!("ok   {name} ({:.1}s)", started.elapsed().as_secs_f64()),
            Err(error) => {
                failed += 1;
                println!("FAIL {name}: {error}");
            }
        }
        settle(0.3);
    }
    println!("{}", if failed == 0 { "all passed".to_string() } else { format!("{failed} failed") });
    std::process::exit(if failed == 0 { 0 } else { 1 });
}
