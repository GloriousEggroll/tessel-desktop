//! DesktopApp (tessel-shell:3766): the unique GApplication `com.nobaraDesktopView`
//! (owns that session-bus name), `do_command_line`, the socket server, the
//! switcher and the theme; the desktop layer lives in `crate::desktop`.

use crate::cli::{self, Command};
use crate::server::{self, Server, Shell};
use crate::switcher::WindowSwitcher;
use gio::prelude::*;
use gtk::gdk;
use serde_json::{Map, Value};
use std::cell::RefCell;
use std::rc::Rc;

pub const APP_ID: &str = "com.nobaraDesktopView";

#[derive(Default)]
pub struct DesktopApp {
    pub app: RefCell<Option<gtk::Application>>,
    #[cfg(feature = "desktop")]
    pub desktops: RefCell<Option<Rc<crate::desktop::Desktops>>>,
    pub switcher: RefCell<Option<Rc<WindowSwitcher>>>,
    pub server: RefCell<Option<Rc<Server>>>,
    #[cfg(feature = "theme")]
    pub theme: RefCell<Option<Rc<tessel_theme::TesselShellTheme>>>,
    /// The day and night wallpaper and style schedule.
    pub day_night: RefCell<Option<Rc<crate::wallpaper_schedule::DayNight>>>,
    activated: std::cell::Cell<bool>,
}

impl DesktopApp {
    fn app(&self) -> gtk::Application {
        self.app.borrow().clone().expect("application")
    }

    fn display(&self) -> Option<gdk::Display> {
        gdk::Display::default()
    }

    pub fn monitor_keys(&self) -> Vec<String> {
        self.display().map(|d| crate::monitors::monitors_by_key(&d).into_iter().map(|(k, _)| k).collect()).unwrap_or_default()
    }

    /// `do_activate` (idempotent: GApplication activation can repeat).
    pub fn activate(self: &Rc<Self>) {
        if self.activated.replace(true) {
            return;
        }
        // The daemon lives until SIGTERM/shutdown even with no desktop windows
        // (Python stays alive through its desktop layers).
        std::mem::forget(self.app().hold());
        #[cfg(feature = "theme")]
        if self.theme.borrow().is_none() {
            *self.theme.borrow_mut() = Some(tessel_theme::TesselShellTheme::new(None));
        }
        #[cfg(feature = "desktop")]
        if let Some(desktops) = self.desktops.borrow().clone() {
            desktops.start();
        }
        self.ensure_cli_socket();
        self.start_day_night();
        // Keep window identities and focus history warm before the first shortcut.
        let weak = Rc::downgrade(self);
        let wallpaper: crate::switcher::ui::WallpaperFn = Rc::new(move |connector: &str| {
            let _ = (&weak, connector);
            #[cfg(feature = "desktop")]
            if let Some(this) = weak.upgrade() {
                return this.desktops.borrow().as_ref().and_then(|d| d.wallpaper_paintable(connector));
            }
            None
        });
        let switcher = WindowSwitcher::new(&self.app(), None, None, WindowSwitcher::default_view_factory(wallpaper), None);
        #[cfg(feature = "theme")]
        {
            let weak = Rc::downgrade(self);
            *switcher.refresh_theme.borrow_mut() = Some(Rc::new(move || {
                if let Some(theme) = weak.upgrade().and_then(|t| t.theme.borrow().clone()) {
                    theme.refresh();
                }
            }));
        }
        *self.switcher.borrow_mut() = Some(switcher);
        // Return the startup transients (wallpaper decode, GPU pipeline
        // compilation, icon-theme scans) to the OS once the desktops are drawn.
        tessel_gtk::utils::trim_heap_after(std::time::Duration::from_secs(4));
        glib::timeout_add_local_once(std::time::Duration::from_secs(30), || {
            tessel_gtk::utils::trim_heap_after(std::time::Duration::ZERO);
        });
    }

    fn start_day_night(self: &Rc<Self>) {
        use crate::wallpaper_schedule::{config_path, wall_clock, weather_path, DayNight};
        if self.day_night.borrow().is_some() {
            return;
        }
        let target = Rc::new(AppDayNight(Rc::downgrade(self)));
        *self.day_night.borrow_mut() = Some(DayNight::start(config_path(), weather_path(), target, Rc::new(wall_clock)));
    }

    fn ensure_cli_socket(self: &Rc<Self>) {
        if self.server.borrow().is_some() {
            return;
        }
        let shell: Rc<dyn Shell> = Rc::new(AppShell(Rc::downgrade(self)));
        match Server::start(server::socket_path(), shell) {
            Ok(s) => *self.server.borrow_mut() = Some(s),
            Err(e) => eprintln!("CLI socket error: {e}"),
        }
    }

    pub fn apply_wallpaper(&self, keys: &[String], file_path: Option<&str>, mode: &str, color: &gdk::RGBA) {
        #[cfg(feature = "desktop")]
        if let Some(d) = self.desktops.borrow().clone() {
            d.apply_wallpaper_to_keys(keys, file_path, mode, color);
            return;
        }
        let _ = (keys, file_path, mode, color);
    }

    /// Turn the wallpaper slideshow off: a wallpaper was chosen by hand.
    pub fn end_slideshow(&self) {
        #[cfg(feature = "desktop")]
        if let Some(d) = self.desktops.borrow().clone() {
            d.end_slideshow();
        }
    }

    /// `do_command_line`: messages go to the daemon's own stdout like Python's print().
    pub fn command_line(self: &Rc<Self>, argv: &[String]) -> i32 {
        if argv.iter().any(|a| a == "-h" || a == "--help") {
            print!("{}", cli::HELP);
            return 0;
        }
        let command = match cli::parse_tessel_shell(argv, None) {
            Ok(c) => c,
            Err(e) => {
                eprint!("{}", e.text);
                print!("Invalid arguments.\n\nRun with --help for usage.\n\n");
                return 2;
            }
        };
        let keys = self.monitor_keys();
        let resolve = |monitor: &str| -> Result<Vec<String>, String> {
            let wanted = if monitor == "all" { keys.clone() } else { vec![monitor.to_string()] };
            let missing: Vec<String> = wanted.iter().filter(|k| !keys.contains(k)).cloned().collect();
            if missing.is_empty() { Ok(wanted) } else { Err(missing.join(", ")) }
        };
        match command {
            None => {
                self.app().activate();
                0
            }
            Some(Command::SwitchWindow { reverse }) => {
                self.ensure_switcher();
                self.with_switcher(|s| s.step(reverse)) as i32 ^ 1
            }
            Some(Command::SwitcherStatus) => {
                self.ensure_switcher();
                let mut out = Map::new();
                out.insert("ok".into(), Value::Bool(true));
                out.extend(self.switcher.borrow().as_ref().map(|s| s.status()).unwrap_or_default());
                println!("{}", cli::dumps(&Value::Object(out)));
                0
            }
            Some(Command::ShowActivities { monitor }) => {
                self.ensure_switcher();
                let value = monitor.map(Value::String);
                self.with_switcher(|s| s.show_activities(value.as_ref())) as i32 ^ 1
            }
            Some(Command::ListMonitors) => {
                for k in &keys {
                    print!("{k}\n\n");
                }
                0
            }
            Some(Command::Set { monitor, file, mode, color }) => {
                let keys = match resolve(&monitor) {
                    Ok(k) => k,
                    Err(m) => {
                        print!("Unknown monitor(s): {m}\n\n");
                        return 1;
                    }
                };
                let Ok(rgba) = gdk::RGBA::parse(color.as_str()) else {
                    print!("Invalid color '{color}'\n\n");
                    return 1;
                };
                let file = if mode == "Color Only" { None } else { file.filter(|f| !f.is_empty()) };
                if let Some(f) = &file {
                    if !std::path::Path::new(f).is_file() {
                        print!("File not found: {f}\n\n");
                        return 1;
                    }
                }
                self.end_slideshow();
                self.apply_wallpaper(&keys, file.as_deref(), &mode, &rgba);
                print!("OK\n\n");
                0
            }
            Some(Command::SetColor { monitor, color, mode }) => {
                let keys = match resolve(&monitor) {
                    Ok(k) => k,
                    Err(m) => {
                        print!("Unknown monitor(s): {m}\n\n");
                        return 1;
                    }
                };
                let Ok(rgba) = gdk::RGBA::parse(color.as_str()) else {
                    print!("Invalid color '{color}'\n\n");
                    return 1;
                };
                self.end_slideshow();
                self.apply_wallpaper(&keys, None, &mode, &rgba);
                print!("OK\n\n");
                0
            }
            Some(Command::ApplyJson { json_path }) => {
                let cfg: Value = match std::fs::read_to_string(&json_path).map_err(|e| tessel_core::pyerr::os_error_path(&e, std::path::Path::new(&json_path)))
                    .and_then(|t| serde_json::from_str(&t).map_err(|e| e.to_string())) {
                    Ok(v) => v,
                    Err(e) => {
                        print!("Failed to read JSON: {e}\n\n");
                        return 1;
                    }
                };
                if let Value::Object(cfg) = cfg {
                    for (key, entry) in cfg {
                        if !keys.contains(&key) {
                            print!("Skipping unknown monitor '{key}'\n\n");
                            continue;
                        }
                        let mode = entry.get("mode").map(tessel_core::pyjson::py_str).unwrap_or_else(|| "Fill".into());
                        let color = entry.get("color").map(tessel_core::pyjson::py_str).unwrap_or_else(|| "black".into());
                        let path = entry.get("file_path").and_then(Value::as_str).map(str::to_string);
                        let Ok(rgba) = gdk::RGBA::parse(color.as_str()) else {
                            print!("Skipping '{key}': bad color '{color}'\n\n");
                            continue;
                        };
                        if mode != "Color Only" {
                            if let Some(p) = path.as_deref().filter(|p| !p.is_empty()) {
                                if !std::path::Path::new(p).is_file() {
                                    print!("Skipping '{key}': missing file '{p}'\n\n");
                                    continue;
                                }
                            }
                        }
                        let file = if mode == "Color Only" { None } else { path.as_deref() };
                        self.end_slideshow();
                        self.apply_wallpaper(&[key.clone()], file, &mode, &rgba);
                    }
                }
                print!("OK\n\n");
                0
            }
        }
    }

    fn ensure_switcher(self: &Rc<Self>) {
        if self.switcher.borrow().is_none() {
            self.app().activate();
        }
    }

    fn with_switcher(&self, f: impl FnOnce(&WindowSwitcher) -> bool) -> bool {
        let s = self.switcher.borrow().clone();
        s.map(|s| f(&s)).unwrap_or(false)
    }

    /// `do_shutdown`. The socket file is deliberately left behind (Python parity).
    pub fn shutdown(&self) {
        #[cfg(feature = "desktop")]
        if let Some(d) = self.desktops.borrow_mut().take() {
            d.shutdown();
        }
        if let Some(s) = self.switcher.borrow_mut().take() {
            s.close();
        }
        if let Some(d) = self.day_night.borrow_mut().take() {
            d.stop();
        }
        #[cfg(feature = "theme")]
        if let Some(t) = self.theme.borrow_mut().take() {
            t.close();
        }
        if let Some(server) = self.server.borrow_mut().take() {
            server.close();
        }
    }
}

/// Shows the scheduled wallpaper on every monitor (keeping each monitor's
/// placement and colour) and sets the light or dark style. While the
/// slideshow is on it decides the wallpaper, and only the style is set.
struct AppDayNight(std::rc::Weak<DesktopApp>);

impl crate::wallpaper_schedule::Target for AppDayNight {
    fn apply(&self, switch: &crate::wallpaper_schedule::Switch) {
        let Some(app) = self.0.upgrade() else { return };
        #[cfg(feature = "desktop")]
        if let (Some(path), Some(desktops)) = (switch.wallpaper.as_deref(), app.desktops.borrow().clone()) {
            if desktops.slideshow_on() {
                // The slideshow's pictures stay.
            } else if std::path::Path::new(path).is_file() {
                desktops.show_on_all_monitors(path);
            } else {
                eprintln!("Day and night: the wallpaper {path} is missing");
            }
        }
        let _ = &app;
        if let Some(scheme) = switch.color_scheme {
            crate::wallpaper_schedule::set_color_scheme(scheme);
        }
    }
}

struct AppShell(std::rc::Weak<DesktopApp>);

impl Shell for AppShell {
    fn switch_window(&self, reverse: bool) -> bool {
        self.0.upgrade().is_some_and(|a| a.with_switcher(|s| s.step(reverse)))
    }
    fn switcher_status(&self) -> Option<Map<String, Value>> {
        self.0.upgrade().and_then(|a| a.switcher.borrow().as_ref().map(|s| s.status()))
    }
    fn show_activities(&self, monitor: Option<&Value>) -> bool {
        self.0.upgrade().is_some_and(|a| a.with_switcher(|s| s.show_activities(monitor)))
    }
    fn monitor_keys(&self) -> Vec<String> {
        self.0.upgrade().map(|a| a.monitor_keys()).unwrap_or_default()
    }
    fn apply_wallpaper(&self, keys: &[String], file_path: Option<&str>, mode: &str, color: &gdk::RGBA) {
        if let Some(a) = self.0.upgrade() {
            a.apply_wallpaper(keys, file_path, mode, color);
        }
    }
    fn end_slideshow(&self) {
        if let Some(a) = self.0.upgrade() {
            a.end_slideshow();
        }
    }
    fn set_desktop_icons(&self, show: bool) -> Result<(), String> {
        #[cfg(feature = "desktop")]
        {
            let desktops = self.0.upgrade().and_then(|a| a.desktops.borrow().clone());
            return match desktops {
                Some(d) => d.set_icons_shown(show),
                None => crate::desktop::config::set_icons_shown(show).map_err(|e| e.to_string()),
            };
        }
        #[cfg(not(feature = "desktop"))]
        {
            let _ = show;
            Err("The desktop is not part of this build.".into())
        }
    }
    fn set_desktop_icon_size(&self, size: &str) -> Result<(), String> {
        #[cfg(feature = "desktop")]
        {
            let Some(size) = crate::desktop::icon_layout::IconSize::from_key(size) else {
                return Err(tessel_core::tr!("Invalid desktop icon size"));
            };
            let desktops = self.0.upgrade().and_then(|a| a.desktops.borrow().clone());
            return match desktops {
                Some(d) => d.set_icon_size(size),
                None => crate::desktop::config::set_icon_size(size).map_err(|e| e.to_string()),
            };
        }
        #[cfg(not(feature = "desktop"))]
        {
            let _ = size;
            Err("The desktop is not part of this build.".into())
        }
    }
}

/// Swallow "GtkGizmo" warnings like the Python log filter.
fn install_log_filter() {
    glib::log_set_handler(Some("Gtk"), glib::LogLevels::LEVEL_WARNING, false, false, |domain, level, message| {
        if !message.contains("GtkGizmo") {
            glib::log_default_handler(domain, level, Some(message));
        }
    });
}

/// Run the daemon GApplication with `argv` (program name first).
pub fn run(argv: Vec<String>) -> i32 {
    // GTK 4.24 binds the background-effect manager while opening the display.
    // Keep its client out of the way only until that initialization completes;
    // child applications must inherit the user's original environment.
    let graphics = Rc::new(RefCell::new(tessel_core::startup::GraphicsOverride::new()));
    install_log_filter();
    let app = gtk::Application::new(Some(APP_ID), gio::ApplicationFlags::HANDLES_COMMAND_LINE);
    let state = Rc::new(DesktopApp::default());
    *state.app.borrow_mut() = Some(app.clone());
    let s = state.clone();
    let startup_graphics = graphics.clone();
    app.connect_startup(move |app| {
        // GApplication::startup is G_SIGNAL_RUN_FIRST. GtkApplication's class
        // handler has therefore called gtk_init and sampled the disable list
        // before this callback; restore before creating windows or children.
        startup_graphics.borrow_mut().restore();
        let _ = (&s, app);
        #[cfg(feature = "desktop")]
        {
            *s.desktops.borrow_mut() = Some(crate::desktop::Desktops::new(app));
        }
    });
    let s = state.clone();
    app.connect_activate(move |_| s.activate());
    let s = state.clone();
    app.connect_command_line(move |_, command_line| {
        let args: Vec<String> = command_line.arguments().iter().skip(1).map(|a| a.to_string_lossy().into_owned()).collect();
        glib::ExitCode::from(s.command_line(&args) as u8)
    });
    let s = state.clone();
    app.connect_shutdown(move |_| s.shutdown());
    let code = app.run_with_args(&argv);
    // Also cover registration failures and command-line-only invocations that
    // never emit startup. The guard's Drop is a final fallback on unwinding.
    graphics.borrow_mut().restore();
    i32::from(code)
}
