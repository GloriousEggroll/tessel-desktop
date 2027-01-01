//! GTK checks of the desktop pages: ports of test_desktop_pages.py,
//! test_dock_pages.py, test_layout_presets.LayoutPageTests plus Lock/Login,
//! and fake-HOME runs of the pages.
//! Runs only inside the private headless tessel-wc:
//!
//!   AGENT=gs-desktop OUTPUTS=2 components/settings/tests/headless.sh <this binary>
//!
//! Every service is a fake inside the private XDG_RUNTIME_DIR / private bus:
//! the tessel-dock Settings D-Bus API (the real Rust SettingsApi over a fake
//! host on its own connection and thread), tessel-shell.sock and pkexec.
#![allow(deprecated)]

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gs_base::{Host, PageHost, SettingsPage};
use gs_desktop::bridge::{self, BridgeOptions, DockSettingsBridge, PresetBridge};
use gs_desktop::dock::{self, DockPage, DockPageOptions, TilingPart, WorkspacePart};
use gs_desktop::layout::{LayoutOptions, LayoutSettings};
use gs_desktop::layout_presets::{self as presets, Preset, PresetIcon, TilingBackend, WorkspaceBackend, WorkspaceState};
use gs_desktop::icon_themes;
use gs_desktop::snap_layouts::{self as snap, Axis, Choice as SnapChoice, Preset as SnapPreset};
use gs_desktop::util::Runner;
use gs_desktop::window_positions::{self as positions, Windows};
use gs_desktop::workspace_rules as rules;
use gs_desktop::theme::{self, ColorSettings, ThemeBridge, ThemeOptions, ThemeWallpaperPage, MODES};
use gtk::prelude::*;
use serde_json::{json, Map, Value};
use tessel_dock::core::config::{ConfigStore, DockConfig};

#[path = "fonts/manager.rs"]
mod fonts_manager;

// ------------------------------------------------------------------ harness

fn settle(seconds: f64) {
    let end = Instant::now() + Duration::from_secs_f64(seconds);
    let context = glib::MainContext::default();
    while Instant::now() < end {
        while context.pending() {
            context.iteration(false);
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn wait(mut predicate: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + Duration::from_secs(5);
    while Instant::now() < end {
        settle(0.02);
        if predicate() {
            return true;
        }
    }
    false
}

thread_local! {
    static PASSED: Cell<usize> = const { Cell::new(0) };
    static FAILED: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

fn run(name: &str, test: impl FnOnce()) {
    gs_base::style::set_chooser(None);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(test));
    gs_base::style::set_chooser(None);
    settle(0.05);
    match result {
        Ok(()) => {
            PASSED.with(|p| p.set(p.get() + 1));
            println!("ok   {name}");
        }
        Err(error) => {
            let message = error.downcast_ref::<String>().cloned()
                .or_else(|| error.downcast_ref::<&str>().map(|s| s.to_string())).unwrap_or_default();
            println!("FAIL {name}: {message}");
            FAILED.with(|f| f.borrow_mut().push(name.to_owned()));
        }
    }
}

fn root() -> PathBuf {
    PathBuf::from(std::env::var("GS_ROOT").expect("GS_ROOT"))
}

fn scratch(name: &str) -> PathBuf {
    static COUNTER: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let dir = root().join("tmp").join(format!("{name}-{}", COUNTER.fetch_add(1, std::sync::atomic::Ordering::SeqCst)));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

struct TestHost {
    window: gtk::ApplicationWindow,
    app: gtk::Application,
    errors: RefCell<Vec<(String, String, Option<String>, String)>>,
}

impl PageHost for TestHost {
    fn show_section(&self, _section: &str) {}
    fn application(&self) -> Option<gtk::Application> { Some(self.app.clone()) }
    fn window(&self) -> gtk::Window { self.window.clone().upcast() }
    fn show_page_error(&self, section: &str, error: &str, title: Option<&str>, icon: &str) {
        self.errors.borrow_mut().push((section.into(), error.into(), title.map(str::to_owned), icon.into()));
    }
}

fn host(app: &gtk::Application) -> (Rc<TestHost>, Host) {
    let window = gtk::ApplicationWindow::new(app);
    window.set_default_size(1100, 800);
    let host = Rc::new(TestHost { window, app: app.clone(), errors: RefCell::new(Vec::new()) });
    (host.clone(), host as Host)
}

fn show(host: &TestHost, page: &SettingsPage) {
    host.window.set_child(Some(&page.widget));
    host.window.present();
    settle(0.1);
}

fn finish(host: &TestHost, page: &SettingsPage) {
    page.close();
    host.window.destroy();
    settle(0.05);
}

fn connectors() -> Vec<String> {
    let monitors = gtk::gdk::Display::default().unwrap().monitors();
    (0..monitors.n_items()).filter_map(|i| monitors.item(i).and_downcast::<gtk::gdk::Monitor>())
        .map(|m| m.connector().map(|c| c.to_string()).unwrap_or_default()).collect()
}

fn config_with(values: Value) -> DockConfig {
    let Value::Object(mut base) = DockConfig::default().to_value() else { unreachable!() };
    for (k, v) in values.as_object().unwrap() {
        base.insert(k.clone(), v.clone());
    }
    DockConfig::from_value(&Value::Object(base)).unwrap()
}

fn replaced(config: &DockConfig, values: Value) -> DockConfig {
    let Value::Object(mut base) = config.to_value() else { unreachable!() };
    for (k, v) in values.as_object().unwrap() {
        base.insert(k.clone(), v.clone());
    }
    DockConfig::from_value(&Value::Object(base)).unwrap()
}

fn buttons(root: &gtk::Widget) -> Vec<gtk::Button> {
    let mut found = Vec::new();
    let mut stack = vec![root.clone()];
    while let Some(widget) = stack.pop() {
        if let Some(button) = widget.downcast_ref::<gtk::Button>() {
            found.push(button.clone());
        }
        let mut child = widget.first_child();
        while let Some(c) = child {
            child = c.next_sibling();
            stack.push(c);
        }
    }
    found
}

// ------------------------------------------------------------- theme fakes

struct FakeBridge {
    config: RefCell<DockConfig>,
    calls: RefCell<Vec<DockConfig>>,
    closed: Cell<bool>,
    reject: Cell<bool>,
    refresh: RefCell<Option<Box<dyn Fn(&FakeBridge)>>>,
}

impl FakeBridge {
    fn new() -> Rc<Self> {
        Rc::new(Self {
            config: RefCell::new(config_with(json!({"match_wallpaper": false, "transparency": 35, "pins": ["test.desktop"]}))),
            calls: RefCell::new(Vec::new()), closed: Cell::new(false), reject: Cell::new(false), refresh: RefCell::new(None),
        })
    }
    fn get(&self) -> DockConfig { self.config.borrow().clone() }
}

impl ThemeBridge for FakeBridge {
    fn config(&self) -> DockConfig { self.get() }
    fn save_config(&self, config: &DockConfig) -> bool {
        self.calls.borrow_mut().push(config.clone());
        if self.reject.get() {
            return false;
        }
        self.config.replace(config.clone());
        true
    }
    fn refresh(&self) -> bool {
        if let Some(refresh) = self.refresh.borrow().as_ref() {
            refresh(self);
        }
        true
    }
    fn close(&self) { self.closed.set(true) }
}

struct FakeColors {
    value: RefCell<String>,
    handlers: RefCell<Vec<Rc<dyn Fn()>>>,
    writes: RefCell<Vec<String>>,
}

impl ColorSettings for FakeColors {
    fn get_string(&self, _key: &str) -> String { self.value.borrow().clone() }
    fn set_string(&self, _key: &str, value: &str) -> bool {
        self.value.replace(value.to_owned());
        self.writes.borrow_mut().push(value.to_owned());
        let handlers = self.handlers.borrow().clone();
        for handler in handlers {
            handler();
        }
        true
    }
    fn connect_changed(&self, _key: &str, handler: Rc<dyn Fn()>) -> u64 {
        self.handlers.borrow_mut().push(handler);
        self.handlers.borrow().len() as u64
    }
    fn disconnect(&self, _id: u64) { self.handlers.borrow_mut().clear() }
}

struct FakeIcons {
    value: RefCell<Option<String>>,
    handlers: RefCell<Vec<Rc<dyn Fn()>>>,
    writes: RefCell<Vec<String>>,
    fail: Cell<bool>,
}

impl FakeIcons {
    fn new(value: &str) -> Rc<Self> {
        Rc::new(Self { value: RefCell::new(Some(value.into())), handlers: RefCell::default(), writes: RefCell::default(),
                       fail: Cell::new(false) })
    }
    /// Another program changed the setting.
    fn external(&self, value: &str) {
        self.value.replace(Some(value.into()));
        let handlers = self.handlers.borrow().clone();
        for handler in handlers {
            handler();
        }
    }
}

impl icon_themes::IconThemeSettings for FakeIcons {
    fn current(&self) -> Option<String> { self.value.borrow().clone() }
    fn set(&self, theme: &str) -> Result<(), String> {
        self.writes.borrow_mut().push(theme.into());
        if self.fail.get() {
            return Err("read-only".into());
        }
        self.external(theme);
        Ok(())
    }
    fn connect_changed(&self, handler: Rc<dyn Fn()>) -> u64 {
        self.handlers.borrow_mut().push(handler);
        self.handlers.borrow().len() as u64
    }
    fn disconnect(&self, _id: u64) { self.handlers.borrow_mut().clear() }
}

/// A fake XDG data dir: two real themes (read-only symlinks, so the
/// screenshot shows real icons), a fake one with its own folder icon, and
/// entries that must not be offered.
fn fake_icon_dir(root: &Path) -> PathBuf {
    let icons = root.join("share/icons");
    std::fs::create_dir_all(&icons).unwrap();
    for theme in ["Papirus-Dark", "Adwaita"] {
        let real = Path::new("/usr/share/icons").join(theme);
        if real.join("index.theme").is_file() {
            std::os::unix::fs::symlink(&real, icons.join(theme)).unwrap();
        } else {
            write_theme(&icons, theme, theme);
        }
    }
    write_theme(&icons, "test-icons", "Test Icons");
    std::fs::write(icons.join("test-icons/places/folder.svg"),
        "<svg xmlns='http://www.w3.org/2000/svg' width='32' height='32'><rect width='32' height='24' y='4' rx='3' fill='#e0b030'/></svg>").unwrap();
    std::fs::create_dir_all(icons.join("cursors-only")).unwrap();
    std::fs::write(icons.join("cursors-only/index.theme"), "[Icon Theme]\nName=Cursors Only\n").unwrap();
    write_theme(&icons, "hicolor", "Hicolor");
    write_theme(&icons, "mirror", "Private Mirror");
    std::fs::write(icons.join("mirror/.tessel-dock-papirus.json"), "{}").unwrap();
    icons
}

fn write_theme(icons: &Path, id: &str, name: &str) {
    std::fs::create_dir_all(icons.join(id).join("places")).unwrap();
    std::fs::write(icons.join(id).join("index.theme"),
        format!("[Icon Theme]\nName={name}\nDirectories=places\n\n[places]\nSize=32\nType=Scalable\nMinSize=8\nMaxSize=512\n")).unwrap();
}

fn dropdown_names(dropdown: &gtk::DropDown) -> Vec<String> {
    let model = dropdown.model().unwrap();
    (0..model.n_items()).map(|i| model.item(i).and_downcast::<gtk::StringObject>().unwrap().string().to_string()).collect()
}

/// grim inside the private nested session only (main() checked the session).
fn screenshot(name: &str) -> PathBuf {
    let path = root().join(format!("{name}.png"));
    let runtime = std::env::var("XDG_RUNTIME_DIR").unwrap_or_default();
    assert!(runtime != "/run/user/1000" && runtime.starts_with(root().to_str().unwrap()), "private session only");
    let status = std::process::Command::new("/usr/bin/grim").arg(&path).status().expect("grim");
    assert!(status.success(), "grim failed");
    path
}

fn icon_tests(app: &gtk::Application) {
    run("icons_dropdown_lists_installed_themes_and_saves_through_the_backend", || {
        let (test_host, host) = host(app);
        let dir = scratch("icons");
        let icons = fake_icon_dir(&dir);
        let backend = FakeIcons::new("breeze");
        let page = theme::build_theme_page(&host, ThemeOptions {
            bridge: Some(FakeBridge::new()), config_path: Some(dir.join("wallpapers.json")), color_settings: Some(None),
            icon_settings: Some(backend.clone()), icon_dirs: Some(vec![icons.clone()]), ..Default::default()
        }).unwrap();
        show(&test_host, &page);
        let c = page.controller::<ThemeWallpaperPage>().unwrap();
        let chooser = c.icons.clone();
        let ids: Vec<&str> = chooser.themes.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(ids, ["Adwaita", "Papirus-Dark", "test-icons"]);
        assert_eq!(dropdown_names(&chooser.dropdown), ["Adwaita", "Papirus-Dark", "Test Icons"]);
        // "breeze" is not installed: Papirus-Dark is shown, nothing is saved on open.
        assert_eq!(chooser.selected_id().as_deref(), Some("Papirus-Dark"));
        assert!(backend.writes.borrow().is_empty());
        assert!(page.search_targets.borrow().contains_key("icon_theme"));
        settle(0.3);
        let shot = screenshot("icons-page");
        println!("screenshot {}", shot.display());
        chooser.dropdown.set_selected(2);
        assert_eq!(*backend.writes.borrow(), ["test-icons"]);
        let files = chooser.sample_files();
        assert_eq!(files.len(), 3);
        assert_eq!(files[0].as_deref(), Some(icons.join("test-icons/places/folder.svg").as_path()), "{files:?}");
        // Another program switches the theme: the page follows without saving.
        backend.external("Adwaita");
        assert_eq!(chooser.selected_id().as_deref(), Some("Adwaita"));
        assert_eq!(backend.writes.borrow().len(), 1);
        // A failed save is reported and the saved theme stays selected.
        backend.fail.set(true);
        chooser.dropdown.set_selected(1);
        assert_eq!(*backend.writes.borrow(), ["test-icons", "Papirus-Dark"]);
        assert_eq!(chooser.selected_id().as_deref(), Some("Adwaita"));
        assert!(chooser.status.get_visible());
        assert!(chooser.status.text().contains("read-only"));
        finish(&test_host, &page);
        assert!(backend.handlers.borrow().is_empty());
    });
    run("icons_row_without_themes_is_disabled", || {
        let (test_host, host) = host(app);
        let dir = scratch("noicons");
        let page = theme::build_theme_page(&host, ThemeOptions {
            bridge: Some(FakeBridge::new()), config_path: Some(dir.join("wallpapers.json")), color_settings: Some(None),
            icon_settings: Some(FakeIcons::new("Papirus-Dark")), icon_dirs: Some(vec![dir.join("none")]), ..Default::default()
        }).unwrap();
        show(&test_host, &page);
        let c = page.controller::<ThemeWallpaperPage>().unwrap();
        assert!(!c.icons.dropdown.is_sensitive());
        assert_eq!(c.icons.status.text(), "No icon themes are installed.");
        finish(&test_host, &page);
    });
}

struct ThemeFx {
    host: Rc<TestHost>,
    page: SettingsPage,
    c: Rc<ThemeWallpaperPage>,
    bridge: Rc<FakeBridge>,
    colors: Rc<FakeColors>,
    requests: Arc<Mutex<Vec<Value>>>,
    dir: PathBuf,
}

type Request = Arc<dyn Fn(&Value, &Arc<Mutex<Vec<Value>>>) -> Result<Value, String> + Send + Sync>;

fn theme_fx(app: &gtk::Application, bridge: Option<Rc<FakeBridge>>, request: Option<Request>) -> ThemeFx {
    let (test_host, host) = host(app);
    let bridge = bridge.unwrap_or_else(FakeBridge::new);
    let requests: Arc<Mutex<Vec<Value>>> = Arc::default();
    let monitors = connectors();
    let request = request.unwrap_or_else(|| Arc::new(move |payload: &Value, seen: &Arc<Mutex<Vec<Value>>>| {
        seen.lock().unwrap().push(payload.clone());
        Ok(json!({"ok": true, "monitors": monitors}))
    }));
    let seen = requests.clone();
    let colors = Rc::new(FakeColors { value: RefCell::new("prefer-dark".into()), handlers: RefCell::default(), writes: RefCell::default() });
    let dir = scratch("theme");
    let page = theme::build_theme_page(&host, ThemeOptions {
        bridge: Some(bridge.clone()), request: Some(Arc::new(move |payload| request(payload, &seen))),
        config_path: Some(dir.join("wallpapers.json")), color_settings: Some(Some(colors.clone())),
        icon_settings: Some(FakeIcons::new("Papirus-Dark")), icon_dirs: Some(vec![dir.join("icons")]),
        ..Default::default()
    }).unwrap();
    show(&test_host, &page);
    let c = page.controller::<ThemeWallpaperPage>().unwrap();
    ThemeFx { host: test_host, page, c, bridge, colors, requests, dir }
}

impl ThemeFx {
    fn done(self) {
        finish(&self.host, &self.page);
    }
    fn requests(&self) -> Vec<Value> { self.requests.lock().unwrap().clone() }
}

fn theme_tests(app: &gtk::Application) {
    run("wallpaper_has_per_monitor_controls_without_saving_on_open", || {
        let fx = theme_fx(app, None, None);
        assert!(!fx.c.rows.borrow().is_empty());
        assert!(fx.requests().is_empty());
        assert!(fx.bridge.calls.borrow().is_empty());
        assert!(!fx.dir.join("wallpapers.json").exists());
        for row in fx.c.rows.borrow().values() {
            assert_eq!(row.mode.model().unwrap().n_items(), 6);
        }
        // The page names the formats it takes (issue #36) and says when videos cannot play.
        assert!(fx.c.formats.label().contains("MP4, M4V, MOV, WebM") && fx.c.formats.label().contains("PNG, JPEG"), "{}", fx.c.formats.label());
        assert!(fx.c.formats.is_ancestor(&fx.c.content));
        assert_eq!(fx.c.video_warning.is_visible(), tessel_core::shell::which("mpvpaper").is_none());
        fx.done();
    });
    run("slideshow_saves_at_once_and_follows_the_shell", || {
        use tessel_shell::wallpaper_slideshow::{self as slides, Source};
        let monitors = connectors();
        let dir_of_page: Arc<Mutex<PathBuf>> = Arc::default();
        let dir = dir_of_page.clone();
        // A fake shell: a wallpaper chosen by hand ends the slideshow.
        let fx = theme_fx(app, None, Some(Arc::new(move |payload: &Value, seen: &Arc<Mutex<Vec<Value>>>| {
            seen.lock().unwrap().push(payload.clone());
            if payload["cmd"] == "set" && payload["keep_slideshow"] != true {
                slides::turn_off(&dir.lock().unwrap().join("slideshow.json")).unwrap();
            }
            Ok(json!({"ok": true, "monitors": monitors}))
        })));
        *dir_of_page.lock().unwrap() = fx.dir.clone();
        let path = fx.dir.join("slideshow.json");
        let pictures = fx.dir.join("pictures");
        std::fs::create_dir_all(pictures.join("sub")).unwrap();
        for name in ["one.png", "sub/two.png", "clip.mp4"] {
            let pixbuf = gtk::gdk_pixbuf::Pixbuf::new(gtk::gdk_pixbuf::Colorspace::Rgb, false, 8, 32, 18).unwrap();
            pixbuf.savev(pictures.join(name), "png", &[]).unwrap();
        }
        let card = fx.c.slideshow.clone();
        assert!(!card.switch.is_active() && !card.options.is_visible() && !path.exists(), "off, and nothing is written on opening");
        card.switch.set_active(true);
        assert!(slides::load(&path).enabled && slides::load(&path).folder.is_some() && card.options.is_visible());
        card.set_folder(&pictures);
        assert!(wait(|| card.found.text() == "Pictures found: 2"), "{}", card.found.text());
        card.interval.set_selected(4);
        card.shuffle.set_active(true);
        let saved = slides::load(&path);
        assert_eq!((saved.interval, saved.shuffle, saved.source), (3600, true, Source::Folder));
        assert!(!card.day_night_note.is_visible());
        std::fs::write(fx.dir.join("day-night.json"), r#"{"schedule": "sun", "day_wallpaper": "/w/day.png"}"#).unwrap();
        card.sync();
        assert!(card.day_night_note.is_visible());
        let scroll = fx.c.content.ancestor(gtk::ScrolledWindow::static_type()).and_downcast::<gtk::ScrolledWindow>().unwrap();
        let shot = |name: &str| {
            settle(0.3);
            scroll.vadjustment().set_value(scroll.vadjustment().upper());
            settle(0.3);
            println!("     screenshot {}", screenshot(name).display());
        };
        shot("slideshow-folder");
        // Chosen pictures, added and removed.
        card.source.set_selected(1);
        card.add_pictures(&[pictures.join("one.png"), pictures.join("sub/two.png"), pictures.join("one.png")]);
        assert_eq!(slides::load(&path).pictures.len(), 2);
        shot("slideshow-pictures");
        let first = card.pictures.first_child().and_then(|row| row.last_child()).and_downcast::<gtk::Button>().unwrap();
        first.emit_clicked();
        assert_eq!(slides::load(&path).pictures, [pictures.join("sub/two.png").to_str().unwrap()]);
        // The shell changes the picture: the display's row follows; another
        // placement keeps the slideshow and its picture.
        let connector = fx.c.rows.borrow().keys().next().unwrap().clone();
        let row = fx.c.rows.borrow()[&connector].clone();
        let one = pictures.join("one.png").to_str().unwrap().to_owned();
        std::fs::write(fx.dir.join("wallpapers.json"), json!({&connector: {"file_path": one, "mode": "Fill", "color": "black"}}).to_string()).unwrap();
        assert!(wait(|| row.path.borrow().as_deref() == Some(one.as_str())));
        assert!(!fx.c.dirty());
        row.mode.set_selected(1);
        fx.c.apply(None);
        assert!(wait(|| !fx.c.busy.get()));
        let sent = fx.requests().last().unwrap().clone();
        assert_eq!((&sent["file"], &sent["mode"], &sent["keep_slideshow"]), (&json!(one), &json!("Fit"), &json!(true)));
        assert!(card.switch.is_active());
        // A chosen picture ends it, and the page says so.
        fx.c.choose_path(&connector, pictures.join("sub/two.png").to_str().unwrap());
        fx.c.apply(None);
        assert!(wait(|| !fx.c.busy.get()));
        assert!(fx.requests().last().unwrap().get("keep_slideshow").is_none());
        assert!(!card.switch.is_active() && !card.options.is_visible());
        assert_eq!(fx.c.status.text(), "Wallpaper settings saved. The slideshow is now off.");
        assert!(fx.page.search_targets.borrow().contains_key("slideshow"));
        fx.done();
    });
    run("global_palette_toggle_only_changes_shared_match_preference", || {
        let fx = theme_fx(app, None, None);
        fx.c.r#match.set_active(true);
        let config = fx.bridge.get();
        assert!(config.match_wallpaper);
        assert_eq!(config.transparency, 35);
        assert_eq!(config.pins, ["test.desktop"]);
        assert_eq!(fx.bridge.calls.borrow().len(), 1);
        assert!(fx.requests().is_empty());
        fx.page.close();
        assert!(fx.bridge.closed.get());
        fx.done();
    });
    run("failed_palette_update_restores_toggle", || {
        let fx = theme_fx(app, None, None);
        fx.bridge.reject.set(true);
        fx.c.r#match.set_active(true);
        assert!(!fx.c.r#match.is_active());
        assert!(!fx.bridge.get().match_wallpaper);
        fx.done();
    });
    run("transparency_controls_save_independently_and_preserve_disabled_levels", || {
        let fx = theme_fx(app, None, None);
        let c = &fx.c;
        assert!(c.dock_transparency_enabled.is_active());
        assert!(!c.apps_transparency_enabled.is_active());
        assert!(!c.apps_transparency.is_sensitive());
        c.apps_transparency_enabled.set_active(true);
        c.apps_transparency.set_value(62.0);
        settle(0.3);
        assert_eq!(fx.bridge.get().apps_transparency, 62);
        assert_eq!(fx.bridge.get().transparency, 35);
        c.dock_transparency_enabled.set_active(false);
        assert!(!c.dock_transparency.is_sensitive());
        assert_eq!(fx.bridge.get().transparency, 35);
        assert!(fx.bridge.get().apps_transparency_enabled);
        c.apps_transparency_enabled.set_active(false);
        assert_eq!(fx.bridge.get().apps_transparency, 62);
        c.apps_transparency_enabled.set_active(true);
        assert_eq!(c.apps_transparency.value(), 62.0);
        assert!(c.apps_transparency.is_sensitive());
        assert!(!fx.bridge.get().transparency_enabled);
        assert_eq!(fx.bridge.get().pins, ["test.desktop"]);
        assert!(fx.requests().is_empty());
        fx.done();
    });
    run("transparency_drag_is_debounced_and_flushed_on_navigation", || {
        let fx = theme_fx(app, None, None);
        for value in [40.0, 41.0, 42.0, 43.0] {
            fx.c.dock_transparency.set_value(value);
        }
        assert!(fx.bridge.calls.borrow().is_empty());
        settle(0.3);
        assert_eq!(fx.bridge.calls.borrow().len(), 1);
        assert_eq!(fx.bridge.get().transparency, 43);
        fx.c.dock_transparency.set_value(54.0);
        fx.page.deactivate();
        assert_eq!(fx.bridge.calls.borrow().len(), 2);
        assert_eq!(fx.bridge.get().transparency, 54);
        assert!(!fx.c.appearance_pending_timer());
        settle(0.3);
        assert_eq!(fx.bridge.calls.borrow().len(), 2);
        fx.done();
    });
    run("frosted_strength_and_transparency_are_independent_for_each_background", || {
        let fx = theme_fx(app, None, None);
        let c = &fx.c;
        for (field, level_field, alpha_field, prefix) in [("frosted", "frost_strength", "transparency", "dock"),
                                                          ("apps_frosted", "apps_frost_strength", "apps_transparency", "apps")] {
            let (toggle, strength) = (c.toggle(field), c.strength(level_field));
            let (enabled, transparency) = c.transparency_pair(prefix);
            assert!(toggle.is_sensitive());
            assert!(!strength.is_sensitive());
            assert_eq!(strength.value(), 50.0);
            enabled.set_active(false);
            let previous = fx.bridge.get();
            toggle.set_active(true);
            assert!(strength.is_sensitive());
            assert_eq!(fx.bridge.get(), replaced(&previous, json!({field: true})));
            strength.set_value(72.0);
            fx.page.deactivate();
            assert_eq!(fx.bridge.get(), replaced(&previous, json!({field: true, level_field: 72})));
            assert!(!transparency.is_sensitive());
            assert!(transparency.tooltip_text().unwrap().contains("fully transparent"));
            enabled.set_active(true);
            transparency.set_value(58.0);
            fx.page.deactivate();
            assert_eq!(fx.bridge.get().to_value()[level_field], json!(72));
            assert_eq!(fx.bridge.get().to_value()[alpha_field], json!(58));
            toggle.set_active(false);
            assert!(!strength.is_sensitive());
            assert_eq!(strength.value(), 72.0);
            assert_eq!(fx.bridge.get().to_value()[level_field], json!(72));
            assert!(transparency.is_sensitive());
        }
        assert!(fx.requests().is_empty());
        fx.done();
    });
    run("frost_strength_drag_is_debounced_and_flushed_on_navigation", || {
        let bridge = FakeBridge::new();
        bridge.config.replace(replaced(&bridge.get(), json!({"frosted": true, "apps_frosted": true})));
        let fx = theme_fx(app, Some(bridge), None);
        for value in [55.0, 60.0, 70.0, 80.0] {
            fx.c.strength("frost_strength").set_value(value);
        }
        assert!(fx.bridge.calls.borrow().is_empty());
        settle(0.3);
        assert_eq!(fx.bridge.calls.borrow().len(), 1);
        assert_eq!((fx.bridge.get().frost_strength, fx.bridge.get().apps_frost_strength, fx.bridge.get().transparency), (80, 50, 35));
        fx.c.strength("apps_frost_strength").set_value(40.0);
        fx.page.deactivate();
        assert_eq!(fx.bridge.calls.borrow().len(), 2);
        assert_eq!((fx.bridge.get().apps_frost_strength, fx.bridge.get().frost_strength), (40, 80));
        assert!(!fx.c.appearance_pending_timer());
        settle(0.3);
        assert_eq!(fx.bridge.calls.borrow().len(), 2);
        fx.done();
    });
    run("failed_frost_strength_update_restores_saved_levels_and_sensitivity", || {
        let bridge = FakeBridge::new();
        bridge.config.replace(replaced(&bridge.get(), json!({"frosted": true, "apps_frosted": true, "frost_strength": 65, "apps_frost_strength": 28})));
        let fx = theme_fx(app, Some(bridge), None);
        fx.bridge.reject.set(true);
        let previous = fx.bridge.get();
        fx.c.strength("frost_strength").set_value(90.0);
        fx.c.strength("apps_frost_strength").set_value(70.0);
        fx.page.deactivate();
        assert_eq!(fx.c.strength("frost_strength").value(), 65.0);
        assert_eq!(fx.c.strength("apps_frost_strength").value(), 28.0);
        assert!(fx.c.strength("frost_strength").is_sensitive());
        assert!(fx.c.strength("apps_frost_strength").is_sensitive());
        assert_eq!(fx.bridge.get(), previous);
        fx.done();
    });
    run("application_corners_do_not_change_dock_or_transparency_preferences", || {
        let fx = theme_fx(app, None, None);
        let previous = fx.bridge.get();
        let corners = fx.c.toggle("apps_rounded_corners");
        assert!(corners.is_active() && corners.is_sensitive());
        corners.set_active(false);
        assert_eq!(fx.bridge.get(), replaced(&previous, json!({"apps_rounded_corners": false})));
        assert!(!fx.c.apps_transparency_enabled.is_active());
        assert!(fx.c.toggle("apps_frosted").is_sensitive());
        corners.set_active(true);
        assert_eq!(fx.bridge.get(), previous);
        fx.done();
    });
    run("failed_frosted_and_corners_updates_restore_saved_values", || {
        let bridge = FakeBridge::new();
        bridge.config.replace(replaced(&bridge.get(), json!({"apps_transparency_enabled": true})));
        let fx = theme_fx(app, Some(bridge), None);
        fx.bridge.reject.set(true);
        let previous = fx.bridge.get();
        fx.c.toggle("frosted").set_active(true);
        assert!(!fx.c.toggle("frosted").is_active());
        assert!(fx.c.toggle("frosted").is_sensitive());
        assert!(fx.c.dock_transparency.tooltip_text().unwrap().contains("fully transparent"));
        fx.c.toggle("apps_frosted").set_active(true);
        assert!(!fx.c.toggle("apps_frosted").is_active());
        fx.c.toggle("apps_rounded_corners").set_active(false);
        assert!(fx.c.toggle("apps_rounded_corners").is_active());
        assert_eq!(fx.bridge.get(), previous);
        fx.done();
    });
    run("failed_transparency_update_restores_both_controls_and_sensitivity", || {
        let fx = theme_fx(app, None, None);
        fx.bridge.reject.set(true);
        fx.c.apps_transparency_enabled.set_active(true);
        assert!(!fx.c.apps_transparency_enabled.is_active());
        assert!(!fx.c.apps_transparency.is_sensitive());
        fx.c.dock_transparency.set_value(90.0);
        settle(0.3);
        assert_eq!(fx.c.dock_transparency.value(), 35.0);
        assert!(fx.c.dock_transparency_enabled.is_active());
        assert!(fx.c.dock_transparency.is_sensitive());
        assert_eq!(fx.bridge.get().transparency, 35);
        fx.done();
    });
    run("appearance_reloads_from_dock_page_without_an_extra_write", || {
        let fx = theme_fx(app, None, None);
        fx.bridge.refresh.replace(Some(Box::new(|bridge: &FakeBridge| {
            let config = replaced(&bridge.get(), json!({"transparency": 70, "transparency_enabled": false, "frosted": true,
                "frost_strength": 78, "apps_transparency": 45, "apps_transparency_enabled": true, "match_wallpaper": true,
                "apps_frosted": true, "apps_frost_strength": 32, "apps_rounded_corners": false}));
            bridge.config.replace(config);
        })));
        fx.page.activate();
        let c = &fx.c;
        assert_eq!(c.dock_transparency.value(), 70.0);
        assert_eq!(c.strength("frost_strength").value(), 78.0);
        assert!(c.strength("frost_strength").is_sensitive());
        assert_eq!(c.strength("apps_frost_strength").value(), 32.0);
        assert!(!c.dock_transparency_enabled.is_active());
        assert!(!c.dock_transparency.is_sensitive());
        assert!(c.toggle("frosted").is_active());
        assert_eq!(c.apps_transparency.value(), 45.0);
        assert!(c.apps_transparency_enabled.is_active() && c.apps_transparency.is_sensitive());
        assert!(c.toggle("apps_frosted").is_active());
        assert!(!c.toggle("apps_rounded_corners").is_active());
        assert!(c.r#match.is_active());
        assert!(fx.bridge.calls.borrow().is_empty());
        fx.done();
    });
    run("closing_flushes_pending_slider_once", || {
        let fx = theme_fx(app, None, None);
        fx.c.dock_transparency.set_value(58.0);
        fx.page.close();
        assert!(fx.bridge.closed.get());
        assert_eq!(fx.bridge.get().transparency, 58);
        assert!(!fx.c.appearance_pending_timer());
        settle(0.3);
        assert_eq!(fx.bridge.calls.borrow().len(), 1);
        fx.done();
    });
    run("wallpaper_apply_uses_existing_tessel_shell_protocol_only_for_changed_display", || {
        let fx = theme_fx(app, None, None);
        let connector = fx.c.rows.borrow().keys().next().unwrap().clone();
        fx.c.rows.borrow()[&connector].mode.set_selected(MODES.iter().position(|m| *m == "Color Only").unwrap() as u32);
        fx.c.apply(None);
        assert!(wait(|| !fx.c.busy.get()));
        let requests = fx.requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0], json!({"cmd": "list-monitors"}));
        assert_eq!(requests[1]["monitor"], json!(connector));
        assert_eq!(requests[1]["mode"], json!("Color Only"));
        assert!(requests[1]["file"].is_null());
        assert!(!fx.c.rows.borrow()[&connector].dirty.get());
        assert!(!fx.dir.join("wallpapers.json").exists());
        fx.done();
    });
    run("style_selector_writes_shared_color_scheme", || {
        let fx = theme_fx(app, None, None);
        assert!(fx.c.scheme_buttons["prefer-dark"].is_active());
        fx.c.scheme_buttons["prefer-light"].set_active(true);
        assert_eq!(fx.colors.writes.borrow().clone(), ["prefer-light"]);
        fx.colors.set_string("color-scheme", "default");
        assert!(fx.c.scheme_buttons["default"].is_active());
        assert_eq!(fx.colors.writes.borrow().clone(), ["prefer-light", "default"]);
        assert!(fx.bridge.calls.borrow().is_empty());
        fx.done();
    });
    run("unapplied_wallpaper_prompts_before_closing", || {
        let answers: Rc<RefCell<Vec<i32>>> = Rc::default();
        let queue = answers.clone();
        gs_base::style::set_chooser(Some(Rc::new(move |_m, _d, _b, callback, _default, _cancel| {
            let answer = queue.borrow_mut().remove(0);
            callback(Some(answer));
        })));
        let fx = theme_fx(app, None, None);
        assert_eq!(fx.c.apply_button.label().unwrap(), "Apply wallpaper");
        assert!(fx.page.can_close());
        let connector = fx.c.rows.borrow().keys().next().unwrap().clone();
        fx.c.rows.borrow()[&connector].mode.set_selected(5);
        assert!(fx.c.discard_button.is_sensitive());
        answers.borrow_mut().push(2);
        assert!(!fx.page.can_close());
        assert!(fx.c.dirty());
        answers.borrow_mut().push(1);
        assert!(!fx.page.can_close()); // Discard, then the host is closed again
        assert!(!fx.c.dirty());
        assert_eq!(fx.c.rows.borrow()[&connector].mode.selected(), 0);
        assert!(fx.requests().is_empty());
        fx.done();
    });
    run("palette_reloads_on_navigation_without_an_extra_write", || {
        let fx = theme_fx(app, None, None);
        fx.bridge.refresh.replace(Some(Box::new(|bridge: &FakeBridge| {
            let config = replaced(&bridge.get(), json!({"match_wallpaper": true}));
            bridge.config.replace(config);
        })));
        fx.page.activate();
        assert!(fx.c.r#match.is_active());
        assert!(fx.bridge.calls.borrow().is_empty());
        fx.done();
    });
    run("partial_wallpaper_failure_keeps_unsaved_monitor_dirty", || {
        let monitors = connectors();
        assert!(monitors.len() >= 2, "Two private outputs are required (OUTPUTS=2)");
        let failing = monitors[1].clone();
        let list = monitors.clone();
        let fx = theme_fx(app, None, Some(Arc::new(move |payload: &Value, seen: &Arc<Mutex<Vec<Value>>>| {
            seen.lock().unwrap().push(payload.clone());
            if payload["cmd"] == "set" && payload["monitor"] == json!(failing) {
                return Err("Test wallpaper service error".into());
            }
            Ok(json!({"ok": true, "monitors": list}))
        })));
        for row in fx.c.rows.borrow().values() {
            row.mode.set_selected(5);
        }
        fx.c.apply(None);
        assert!(wait(|| !fx.c.busy.get()));
        assert!(!fx.c.rows.borrow()[&monitors[0]].dirty.get());
        assert!(fx.c.rows.borrow()[&monitors[1]].dirty.get());
        assert!(fx.c.status.text().contains("Some wallpapers were applied"));
        assert!(fx.c.apply_button.is_sensitive());
        fx.done();
    });
    run("missing_wallpaper_file_fails_before_service_changes", || {
        let fx = theme_fx(app, None, None);
        {
            let rows = fx.c.rows.borrow();
            let row = rows.values().next().unwrap();
            row.path.replace(Some("/definitely-missing-test-picture.png".into()));
            row.dirty.set(true);
        }
        fx.c.apply(None);
        assert!(fx.requests().is_empty());
        assert!(fx.c.status.text().contains("Choose an existing"));
        fx.done();
    });
    run("disconnected_monitor_fails_preflight_without_any_changes", || {
        let fx = theme_fx(app, None, Some(Arc::new(|payload: &Value, seen: &Arc<Mutex<Vec<Value>>>| {
            seen.lock().unwrap().push(payload.clone());
            Ok(json!({"ok": true, "monitors": []}))
        })));
        fx.c.rows.borrow().values().next().unwrap().mode.set_selected(5);
        fx.c.apply(None);
        assert!(wait(|| !fx.c.busy.get()));
        assert_eq!(fx.requests(), [json!({"cmd": "list-monitors"})]);
        assert!(fx.c.status.text().contains("disconnected"));
        fx.done();
    });
    run("chosen_colors_save_through_the_bridge_and_wait_for_matching_off", || {
        let fx = theme_fx(app, None, None);
        let c = &fx.c;
        let (accent, background) = (&c.color_rows["accent_color"], &c.color_rows["apps_background_color"]);
        // Nothing chosen: the built-in colours of the dark style, nothing to reset, nothing saved on open.
        for (field, row) in [("accent_color", accent), ("apps_background_color", background)] {
            assert!(row.row.is_sensitive(), "{field}");
            assert!(!row.reset.is_sensitive(), "{field}");
            assert_eq!(theme::rgba_hex(&row.button.rgba()), theme::builtin_color(field, true), "{field}");
        }
        assert!(!c.colors_hint.is_visible());
        assert!(fx.bridge.calls.borrow().is_empty());
        let previous = fx.bridge.get();
        accent.button.set_rgba(&rgba("#C01C28"));
        assert_eq!(fx.bridge.get(), replaced(&previous, json!({"accent_color": "#c01c28"})));
        assert!(accent.reset.is_sensitive() && !background.reset.is_sensitive());
        background.button.set_rgba(&rgba("rgb(30,42,59)"));
        assert_eq!(fx.bridge.get(), replaced(&previous, json!({"accent_color": "#c01c28", "apps_background_color": "#1e2a3b"})));
        assert_eq!(fx.bridge.calls.borrow().len(), 2);
        // Reset goes back to the built-in accent (null) and shows it.
        accent.reset.emit_clicked();
        assert_eq!(fx.bridge.get(), replaced(&previous, json!({"apps_background_color": "#1e2a3b"})));
        assert_eq!(fx.bridge.get().to_value()["accent_color"], Value::Null);
        assert_eq!(theme::rgba_hex(&accent.button.rgba()), theme::builtin_color("accent_color", true));
        assert!(!accent.reset.is_sensitive() && background.reset.is_sensitive());
        assert_eq!(fx.bridge.calls.borrow().len(), 3);
        // Matching on: both rows wait, say why, and keep the chosen colour.
        c.r#match.set_active(true);
        assert!(!accent.row.is_sensitive() && !background.row.is_sensitive());
        assert!(c.colors_hint.is_visible());
        assert_eq!(c.colors_hint.text(), "Used when Match wallpaper colors is off.");
        assert_eq!(fx.bridge.get().apps_background_color.as_deref(), Some("#1e2a3b"));
        assert!(fx.bridge.get().match_wallpaper);
        c.r#match.set_active(false);
        assert!(accent.row.is_sensitive() && background.row.is_sensitive() && !c.colors_hint.is_visible());
        for name in ["accent_color", "apps_background_color"] {
            assert!(fx.page.search_targets.borrow()[name].is::<gtk::ColorDialogButton>(), "{name}");
        }
        assert!(fx.requests().is_empty());
        fx.done();
    });
    run("chosen_colors_rows_are_insensitive_while_matching_on_open", || {
        let bridge = FakeBridge::new();
        bridge.config.replace(replaced(&bridge.get(), json!({"match_wallpaper": true, "accent_color": "#336699"})));
        let fx = theme_fx(app, Some(bridge), None);
        let accent = &fx.c.color_rows["accent_color"];
        assert!(!accent.row.is_sensitive() && !fx.c.color_rows["apps_background_color"].row.is_sensitive());
        assert!(fx.c.colors_hint.is_visible());
        assert_eq!(theme::rgba_hex(&accent.button.rgba()), "#336699");
        assert!(accent.reset.get_sensitive());
        assert!(fx.bridge.calls.borrow().is_empty());
        fx.done();
    });
    run("failed_color_save_restores_the_saved_color", || {
        let bridge = FakeBridge::new();
        bridge.config.replace(replaced(&bridge.get(), json!({"accent_color": "#336699"})));
        let fx = theme_fx(app, Some(bridge), None);
        fx.bridge.reject.set(true);
        let previous = fx.bridge.get();
        let (accent, background) = (&fx.c.color_rows["accent_color"], &fx.c.color_rows["apps_background_color"]);
        accent.button.set_rgba(&rgba("#ff0000"));
        assert_eq!(theme::rgba_hex(&accent.button.rgba()), "#336699");
        assert!(accent.reset.is_sensitive());
        accent.reset.emit_clicked();
        assert_eq!(theme::rgba_hex(&accent.button.rgba()), "#336699");
        assert!(accent.reset.is_sensitive());
        background.button.set_rgba(&rgba("#ffffff"));
        assert_eq!(theme::rgba_hex(&background.button.rgba()), theme::builtin_color("apps_background_color", true));
        assert!(!background.reset.is_sensitive());
        assert_eq!(fx.bridge.calls.borrow().len(), 3);
        assert_eq!(fx.bridge.get(), previous);
        fx.done();
    });
    run("chosen_colors_follow_external_changes_and_the_style", || {
        let fx = theme_fx(app, None, None);
        fx.bridge.refresh.replace(Some(Box::new(|bridge: &FakeBridge| {
            bridge.config.replace(replaced(&bridge.get(), json!({"accent_color": "#26a269", "apps_background_color": "#241f31"})));
        })));
        fx.page.activate();
        let (accent, background) = (&fx.c.color_rows["accent_color"], &fx.c.color_rows["apps_background_color"]);
        assert_eq!((theme::rgba_hex(&accent.button.rgba()), theme::rgba_hex(&background.button.rgba())),
                   ("#26a269".to_owned(), "#241f31".to_owned()));
        assert!(accent.reset.is_sensitive() && background.reset.is_sensitive());
        fx.bridge.refresh.replace(Some(Box::new(|bridge: &FakeBridge| {
            bridge.config.replace(replaced(&bridge.get(), json!({"accent_color": null, "apps_background_color": null,
                                                               "match_wallpaper": true})));
        })));
        fx.page.activate();
        assert_eq!(theme::rgba_hex(&accent.button.rgba()), theme::builtin_color("accent_color", true));
        assert_eq!(theme::rgba_hex(&background.button.rgba()), theme::builtin_color("apps_background_color", true));
        assert!(!accent.reset.get_sensitive() && !background.reset.get_sensitive());
        assert!(!accent.row.is_sensitive() && fx.c.colors_hint.is_visible());
        // The light style shows the light built-in colours.
        fx.colors.set_string("color-scheme", "prefer-light");
        assert_eq!(theme::rgba_hex(&background.button.rgba()), theme::builtin_color("apps_background_color", false));
        assert_eq!(theme::rgba_hex(&accent.button.rgba()), theme::builtin_color("accent_color", false));
        assert!(fx.bridge.calls.borrow().is_empty());
        fx.done();
    });
    run("theme_colors_card_screenshots", || {
        for dark in [false, true] {
            if let Some(settings) = gtk::Settings::default() {
                settings.set_gtk_application_prefer_dark_theme(dark);
            }
            let bridge = FakeBridge::new();
            bridge.config.replace(replaced(&bridge.get(), json!({"accent_color": "#c01c28"})));
            let fx = theme_fx(app, Some(bridge), None);
            fx.colors.set_string("color-scheme", if dark { "prefer-dark" } else { "prefer-light" });
            let _style = gs_base::style::install(&fx.host.window);
            fx.host.window.set_default_size(900, 760);
            let card = fx.c.color_rows["accent_color"].row.parent().unwrap();
            let scrolled = card.ancestor(gtk::ScrolledWindow::static_type()).and_downcast::<gtk::ScrolledWindow>().unwrap();
            GtkWindowExt::set_focus(&fx.host.window, None::<&gtk::Widget>);
            for _ in 0..3 {
                settle(0.3);
                let child = scrolled.child().unwrap();
                let point = card.compute_point(&child, &gtk::graphene::Point::new(0.0, 0.0)).unwrap();
                let adjustment = scrolled.vadjustment();
                adjustment.set_value(adjustment.value() + point.y() as f64 - 12.0);
            }
            settle(0.4);
            assert!(card.width() <= fx.c.content.width(), "{} > {}", card.width(), fx.c.content.width());
            // The colour buttons line up with the Match switch on the right.
            let right = |widget: &gtk::Widget| widget.compute_bounds(&card).map(|b| b.x() + b.width()).unwrap_or_default();
            let switch_right = right(fx.c.r#match.upcast_ref());
            for row in fx.c.color_rows.values() {
                assert!((right(row.button.upcast_ref()) - switch_right).abs() < 1.0,
                        "{} vs {switch_right}", right(row.button.upcast_ref()));
            }
            let path = screenshot(&format!("theme-colors-{}", if dark { "dark" } else { "light" }));
            println!("screenshot {}", path.display());
            fx.done();
        }
        if let Some(settings) = gtk::Settings::default() {
            settings.set_gtk_application_prefer_dark_theme(false);
        }
    });
    run("theme_search_targets_use_settings_search_names", || {
        let fx = theme_fx(app, None, None);
        for name in ["match", "dock_transparency", "apps_transparency", "frosted", "apps_frosted", "frost_strength",
                     "apps_frost_strength", "apps_rounded_corners", "accent_color", "apps_background_color"] {
            assert!(fx.page.search_targets.borrow().contains_key(name), "{name}");
        }
        fx.done();
    });
}

// ----------------------------------------------------------------- displays

use tessel_displays::compat::brightness_client::BrightnessModel;
use tessel_displays::window::{self as wd_window, Hooks};

struct FakeClient {
    on_changed: RefCell<Rc<dyn Fn()>>,
    state: RefCell<Value>,
    calls: RefCell<Vec<(String, String, i64)>>,
    started: Cell<bool>,
    closed: Cell<bool>,
}

impl BrightnessModel for FakeClient {
    fn state(&self) -> Value { self.state.borrow().clone() }
    fn ready(&self) -> bool { true }
    fn error(&self) -> String { String::new() }
    fn set_value(&self, connector: &str, feature: &str, value: f64, _expected: Option<&Value>) -> Result<bool, String> {
        self.calls.borrow_mut().push((connector.into(), feature.into(), value as i64));
        {
            let mut state = self.state.borrow_mut();
            if let Some(target) = state["displays"].as_array_mut().unwrap().iter_mut().find(|d| d["connector"] == connector) {
                target[feature]["value"] = json!(value as i64);
            }
        }
        let callback = self.on_changed.borrow().clone();
        callback();
        Ok(true)
    }
    fn set_auto_dim(&self, _enabled: bool) -> Result<bool, String> { Ok(true) }
    fn set_settings(&self, _settings: &Value) -> Result<bool, String> { Ok(true) }
    fn start(&self) -> Result<(), String> {
        self.started.set(true);
        let callback = self.on_changed.borrow().clone();
        callback();
        Ok(())
    }
    fn close(&self) { self.closed.set(true) }
}

fn display(connector: &str, value: i64) -> Value {
    json!({"connector": connector, "id": format!("fixture-{connector}"), "enabled": true, "error": "",
           "brightness": {"supported": true, "value": value, "busy": false, "error": ""},
           "contrast": {"supported": false, "value": null, "busy": false, "error": ""}})
}

fn head(connector: &str, description: &str) -> Value {
    let mode = json!({"WIDTH": 1920, "HEIGHT": 1080, "REFRESH_MHZ": 60000});
    json!({"NAME": connector, "DESCRIPTION": description, "MAKE": "Example", "MODEL": "Display",
           "MODES": [mode.clone()], "CURRENT": {"MODE": mode, "ENABLED": true, "SCALE": 1.0, "VRR": false, "TRANSFORM": "NORMAL"}})
}

fn display_hooks() -> Hooks {
    Hooks {
        ipc_operation: Rc::new(|op, _| panic!("Opening must not write ({op})")),
        ipc_config_operation: Rc::new(|op, _| panic!("Opening must not apply ({op})")),
        get_config_data: Rc::new(|| panic!("no GET in UI tests")),
        confirm_seconds: 0,
        get_xwayland_primary_output: Rc::new(|| None),
        apply_xwayland_primary_output: Rc::new(|_| panic!("Opening must not apply")),
        read_labwc_primary_environment: Rc::new(|_| None),
        write_labwc_primary_environment: Rc::new(|_, _| panic!("unexpected environment write")),
        write_labwc_primary_xinitrc: Rc::new(|_, _| panic!("unexpected xinitrc write")),
        read_labwc_hdr_config: Rc::new(|_| tessel_displays::labwc::HdrConfig { global: false, overrides: Default::default(),
                                                                         managed: Default::default(), text: String::new() }),
        write_labwc_hdr_overrides: Rc::new(|_, _| panic!("unexpected rc.xml write")),
        reconfigure_labwc: Rc::new(|| (true, None)),
    }
}

/// Present timing on a private rc.xml; a reconfigure that only counts.
fn present_timing_options(rc: PathBuf, calls: Arc<std::sync::atomic::AtomicUsize>) -> gs_desktop::present_timing::PresentTimingOptions {
    gs_desktop::present_timing::PresentTimingOptions {
        rc: Some(rc),
        reconfigure: Some(Arc::new(move || {
            calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            (true, None)
        })),
        runner: Some(Runner::Inline),
    }
}

fn display_page(app: &gtk::Application) -> (Rc<TestHost>, SettingsPage, Rc<gs_desktop::displays::DisplaysPage>, Rc<FakeClient>) {
    display_page_with(app, present_timing_options(scratch("present-timing").join("rc.xml"), Arc::default()))
}

fn display_page_with(app: &gtk::Application, present_timing: gs_desktop::present_timing::PresentTimingOptions)
    -> (Rc<TestHost>, SettingsPage, Rc<gs_desktop::displays::DisplaysPage>, Rc<FakeClient>) {
    wd_window::set_default_hooks(Some(display_hooks()));
    tessel_displays::color_config::set_status_override(Some(Rc::new(Default::default)));
    let monitors = gtk::gdk::Display::default().unwrap().monitors();
    let descriptions: Vec<String> = (0..monitors.n_items()).filter_map(|i| monitors.item(i).and_downcast::<gtk::gdk::Monitor>())
        .map(|m| m.description().map(|d| d.to_string()).unwrap_or_default()).collect();
    tessel_displays::ipc::set_config_data(json!({"CFG": {"AUTO_SCALE": true, "CALLBACK_CMD": "notify-send saved"},
        "STATE": {"HEADS": [head("DP-1", &descriptions[0]), head("HDMI-A-1", descriptions.get(1).unwrap_or(&descriptions[0]))]}}));
    let client = Rc::new(FakeClient {
        on_changed: RefCell::new(Rc::new(|| {})),
        state: RefCell::new(json!({"displays": [display("DP-1", 70), display("HDMI-A-1", 40)],
                                   "settings": {"version": 1, "auto_dim": false, "dim_after": 300, "dim_percent": 30}})),
        calls: RefCell::default(), started: Cell::new(false), closed: Cell::new(false),
    });
    let (test_host, host) = host(app);
    let fake = client.clone();
    let page = gs_desktop::displays::build_displays_page(&host, gs_desktop::displays::DisplaysOptions {
        brightness_client_factory: Some(Box::new(move |changed| {
            fake.on_changed.replace(changed);
            Ok(fake as Rc<dyn BrightnessModel>)
        })),
        load_data: Some(false), hdr_status: None, launch: None, present_timing: Some(present_timing),
    });
    show(&test_host, &page);
    let controller = page.controller::<gs_desktop::displays::DisplaysPage>().unwrap();
    (test_host, page, controller, client)
}

fn display_tests(app: &gtk::Application) {
    run("displays_embeds_all_controls_without_applying_initial_values", || {
        let (host, page, c, client) = display_page(app);
        let owner = c.owner.borrow().clone().expect("embedded editor");
        assert!(!owner.window.is_visible());
        assert_eq!(owner.monitor_widgets.borrow().len(), 2);
        assert!(!owner.monitor_widgets.borrow()[0].color_controls.changed());
        assert!(owner.auto_scale_switch.is_active());
        assert!(owner.notify_toggle.is_active());
        assert_eq!(owner.overlay_count(), 0);
        assert!(client.started.get());
        assert!(client.calls.borrow().is_empty());
        assert_eq!(page.widget.root().map(|r| r.upcast::<gtk::Widget>()), Some(host.window.clone().upcast()));
        page.close();
        assert!(client.closed.get());
        finish(&host, &page);
    });
    run("embedded_brightness_retains_existing_backend_and_apply_independence", || {
        let (host, page, c, client) = display_page(app);
        let owner = c.owner.borrow().clone().unwrap();
        let controls = owner.monitor_widgets.borrow()[0].brightness_controls.clone();
        controls.scales["brightness"].set_value(55.0);
        settle(0.3);
        assert_eq!(client.calls.borrow().clone(), [("DP-1".to_owned(), "brightness".to_owned(), 55)]);
        assert!(!owner.save_btn.is_sensitive());
        finish(&host, &page);
    });
    run("display_identify_is_explicit_and_deactivation_cancels_it", || {
        let (host, page, c, _client) = display_page(app);
        c.identify();
        let owner = c.owner.borrow().clone().unwrap();
        assert_eq!(owner.overlay_count(), 2);
        assert!(c.overlay_timer_active());
        page.deactivate();
        assert!(!c.overlay_timer_active());
        assert_eq!(owner.overlay_count(), 0);
        finish(&host, &page);
    });
    run("calibrate_hdr_is_offered_only_for_hdr_monitors", || {
        let status: tessel_displays::color_config::Status = serde_json::from_value(json!({"compositor": {"pid": "1"},
            "DP-1": {"enabled": "true", "hdr_supported": "true"}, "HDMI-A-1": {"enabled": "true", "hdr_supported": "false"}})).unwrap();
        assert_eq!(gs_desktop::displays::hdr_outputs(&status), ["DP-1"]);
        let (host, page, c, _client) = display_page(app);
        assert!(!c.calibrate.borrow().as_ref().unwrap().is_visible());
        let launcher = PathBuf::from(std::env::var("HOME").unwrap()).join(".local/lib/tessel/tessel-hdr-calibration");
        std::fs::create_dir_all(launcher.parent().unwrap()).unwrap();
        std::fs::write(&launcher, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&launcher, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        let launched: Rc<RefCell<Vec<Vec<String>>>> = Rc::default();
        let record = launched.clone();
        c.hdr.replace(vec!["DP-1".into()]);
        c.launch.replace(Rc::new(move |command| {
            record.borrow_mut().push(command.to_vec());
            Ok(())
        }));
        c.calibrate_hdr();
        let _ = std::fs::remove_file(&launcher);
        let command = launched.borrow()[0].clone();
        assert_eq!(command[command.len() - 2..], ["--output".to_owned(), "DP-1".to_owned()]);
        finish(&host, &page);
    });
    run("present_timing_switch_follows_and_writes_rc_xml", || {
        let dir = scratch("present-timing");
        let rc = dir.join("rc.xml");
        let original = "<?xml version=\"1.0\"?>\n<labwc_config>\n  <core><presentTiming>no</presentTiming></core>\n</labwc_config>\n";
        std::fs::write(&rc, original).unwrap();
        let calls: Arc<std::sync::atomic::AtomicUsize> = Arc::default();
        let (host, page, c, _client) = display_page_with(app, present_timing_options(rc.clone(), calls.clone()));
        let group = c.present_timing.clone();
        // Below the embedded editor, in its scrolled column, with the title the search finds.
        assert!(group.widget.is_mapped() || group.widget.parent().is_some());
        assert!(group.widget.ancestor(gtk::ScrolledWindow::static_type()).is_some());
        let titles: Vec<String> = {
            let mut found = Vec::new();
            let mut stack = vec![group.row.clone().upcast::<gtk::Widget>()];
            while let Some(widget) = stack.pop() {
                if let Some(label) = widget.downcast_ref::<gtk::Label>() {
                    found.push(label.text().to_string());
                }
                let mut child = widget.first_child();
                while let Some(next) = child {
                    child = next.next_sibling();
                    stack.push(next);
                }
            }
            found
        };
        assert!(titles.iter().any(|t| t == "Present timing"), "{titles:?}");
        let setting = gs_base::Setting { section: "displays", key: "present_timing", title: "Present timing", detail: "",
                                         keywords: "", labels: &["Present timing"], target: "", subpage: "" };
        assert_eq!(page.search_target(&setting), Some(group.row.clone().upcast::<gtk::Widget>()));
        // It shows rc.xml's value.
        assert!(group.switch.is_sensitive());
        assert!(!group.switch.is_active());
        group.switch.set_active(true);
        assert!(!group.is_busy());
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        let text = std::fs::read_to_string(&rc).unwrap();
        assert!(text.starts_with("<?xml version=\"1.0\"?>\n<labwc_config>\n  <core><presentTiming>no</presentTiming></core>\n\n  <!-- tessel present timing begin -->\n  <core><presentTiming>yes</presentTiming></core>\n"), "{text}");
        assert!(gs_desktop::present_timing::enabled(&text));
        assert!(group.switch.is_active());
        assert!(!group.error.is_visible());
        group.switch.set_active(false);
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);
        assert!(!gs_desktop::present_timing::enabled(&std::fs::read_to_string(&rc).unwrap()));
        // A file changed elsewhere is read again on activation.
        std::fs::write(&rc, original.replace(">no<", ">yes<")).unwrap();
        page.activate();
        assert!(group.switch.is_active());
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);
        // A failed write shows the error and puts the switch back.
        std::fs::write(&rc, "<labwc_config_broken>\n").unwrap();
        page.activate();
        assert!(group.switch.is_active());
        group.switch.set_active(false);
        assert!(group.switch.is_active());
        assert!(group.error.is_visible());
        assert!(group.error.text().contains("no closing labwc_config"), "{}", group.error.text());
        assert_eq!(std::fs::read_to_string(&rc).unwrap(), "<labwc_config_broken>\n");
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);
        finish(&host, &page);
    });
    run("xwayland_scaling_switch_follows_and_writes_rc_xml", || {
        use gs_desktop::present_timing::XWAYLAND_NATIVE_SCALING as SCALING;
        let dir = scratch("xwayland-scaling");
        let rc = dir.join("rc.xml");
        let original = "<?xml version=\"1.0\"?>\n<labwc_config>\n  <core><presentTiming>no</presentTiming></core>\n</labwc_config>\n";
        std::fs::write(&rc, original).unwrap();
        let calls: Arc<std::sync::atomic::AtomicUsize> = Arc::default();
        let (host, page, c, _client) = display_page_with(app, present_timing_options(rc.clone(), calls.clone()));
        let group = c.xwayland_scaling.clone();
        // Right after Present timing, in the same scrolled column.
        assert_eq!(c.present_timing.widget.next_sibling(), Some(group.widget.clone().upcast::<gtk::Widget>()));
        assert!(group.widget.ancestor(gtk::ScrolledWindow::static_type()).is_some());
        assert!(group.widget.has_css_class("tessel-xwayland-scaling"));
        let setting = gs_base::Setting { section: "displays", key: "xwayland_scaling", title: "X11 apps scale themselves", detail: "",
                                         keywords: "", labels: &["X11 apps scale themselves"], target: "", subpage: "" };
        assert_eq!(page.search_target(&setting), Some(group.row.clone().upcast::<gtk::Widget>()));
        // Absent: on (tessel-wc's default); Present timing's "no" is not read as this option.
        assert!(group.switch.is_sensitive() && group.switch.is_active());
        assert!(!c.present_timing.switch.is_active());
        group.switch.set_active(false);
        assert!(!group.is_busy() && !group.error.is_visible());
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        let text = std::fs::read_to_string(&rc).unwrap();
        assert_eq!(text, format!("{}\n\n  <!-- tessel xwayland native scaling begin -->\n  <core><xwaylandNativeScaling>no</xwaylandNativeScaling></core>\n  <!-- tessel xwayland native scaling end -->\n</labwc_config>\n",
                                 original.trim_end().trim_end_matches("</labwc_config>").trim_end()));
        assert!(!SCALING.enabled(&text) && !gs_desktop::present_timing::enabled(&text));
        // Turning Present timing on leaves this block alone.
        c.present_timing.switch.set_active(true);
        let both = std::fs::read_to_string(&rc).unwrap();
        assert!(!SCALING.enabled(&both) && gs_desktop::present_timing::enabled(&both));
        assert_eq!(SCALING.current_block(&both), SCALING.current_block(&text));
        group.switch.set_active(true);
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 3);
        assert!(SCALING.read(&rc).unwrap() && group.switch.is_active());
        // Changed elsewhere: read again on activation.
        std::fs::write(&rc, original.replace("<presentTiming>no</presentTiming>", "<xwaylandNativeScaling>no</xwaylandNativeScaling>")).unwrap();
        page.activate();
        assert!(!group.switch.is_active());
        // A failed write shows the error and puts the switch back.
        std::fs::write(&rc, "<labwc_config_broken>\n").unwrap();
        page.activate();
        assert!(group.switch.is_active());
        group.switch.set_active(false);
        assert!(group.switch.is_active() && group.error.is_visible());
        assert!(group.error.text().starts_with("Could not change X11 app scaling: "), "{}", group.error.text());
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 3);
        finish(&host, &page);
    });
    run("displays_failure_uses_the_shared_error_state", || {
        tessel_displays::ipc::set_config_data(json!({"STATE": {"HEADS": []}}));
        let (test_host, host) = host(app);
        let page = gs_desktop::displays::build_displays_page(&host, gs_desktop::displays::DisplaysOptions {
            load_data: Some(false), ..Default::default() });
        assert_eq!(test_host.errors.borrow()[0].2.as_deref(), Some("No displays found"));
        finish(&test_host, &page);
    });
}

// --------------------------------------------------------------------- dock

struct DockFx {
    host: Rc<TestHost>,
    page: SettingsPage,
    dock: Rc<DockPage>,
    store: PathBuf,
    rc: PathBuf,
    reloads: Arc<Mutex<usize>>,
    dir: PathBuf,
    snap_config: PathBuf,
    snap_reloads: Rc<Cell<usize>>,
    positions_config: PathBuf,
    positions_reloads: Rc<Cell<usize>>,
    positions_fail: Rc<Cell<bool>>,
    rules_config: PathBuf,
    rules_reloads: Rc<Cell<usize>>,
    /// What the fake compositor answers to `windows` (Err: unavailable).
    reply: Arc<Mutex<Result<Value, String>>>,
}

impl DockFx {
    fn controls(&self) -> tessel_dock::ui::settings::SettingsWindow { self.dock.controller().unwrap() }
    fn saved(&self) -> DockConfig { ConfigStore::new(&self.store).load(None, None) }
    fn save(&self, config: &DockConfig) { ConfigStore::new(&self.store).save(config).unwrap(); }
    fn workspace(&self) -> gs_system::workspace_config::WorkspaceConfig {
        gs_system::workspace_config::WorkspaceConfig::at(&self.rc, self.dir.join("backups"), Arc::new(|| Ok(())))
    }
    fn done(self) { finish(&self.host, &self.page) }
}

/// No installed applications, so a new dock config starts with no pins.
fn no_apps() -> Box<dyn tessel_dock::core::config::PinCatalog> {
    struct NoApps;
    impl tessel_dock::core::config::PinCatalog for NoApps {
        fn get_id(&self, _: &str) -> Option<String> { None }
    }
    Box::new(NoApps)
}

fn offline_factory(store: PathBuf) -> dock::BridgeFactory {
    Rc::new(move |application, fields| {
        DockSettingsBridge::new(application, BridgeOptions { fields, bus: None, store: Some(ConfigStore::new(&store)), read: true,
                                                             running: Some(Arc::new(|| false)), pin_catalog: Some(Arc::new(no_apps)) }, None)
    })
}

fn dock_fx(app: &gtk::Application, section: &str, tiling: Option<dock::TilingFactory>) -> DockFx {
    dock_fx_with(app, section, tiling, None)
}

fn dock_fx_with(app: &gtk::Application, section: &str, tiling: Option<dock::TilingFactory>,
                screens: Option<snap::ScreenList>) -> DockFx {
    dock_fx_positions(app, section, tiling, screens, PositionsSetup::default())
}

/// Window positions seams: by default a fake `windows` reply read inline.
#[derive(Default)]
struct PositionsSetup {
    screens: Option<snap::ScreenList>,
    windows: Option<positions::WindowSource>,
    runner: Option<Runner>,
}

fn fake_apps() -> positions::AppLookup {
    Rc::new(|app_id: &str| {
        let (name, icon) = match app_id {
            "discord" => ("Discord", "internet-chat"),
            "firefox" => ("Firefox", "web-browser"),
            other => (other, "application-x-executable"),
        };
        positions::AppLabel { name: name.into(), icon: Some(gio::ThemedIcon::new(icon).upcast()) }
    })
}

fn fake_installed() -> rules::InstalledList {
    Rc::new(|| ["firefox", "steam"].iter().map(|id| {
        let label = fake_apps()(id);
        rules::AppChoice { app_id: id.to_string(), name: if *id == "steam" { "Steam".into() } else { label.name },
                           icon: label.icon, open: false, title: String::new() }
    }).collect())
}

fn dock_fx_positions(app: &gtk::Application, section: &str, tiling: Option<dock::TilingFactory>,
                     screens: Option<snap::ScreenList>, setup: PositionsSetup) -> DockFx {
    let dir = scratch("dock");
    let store = dir.join("dock.json");
    let mut config = config_with(json!({"pins": ["org.example.App.desktop"], "hot_corners": {"offline-output": ["bottom_left"]}}));
    config.pins = vec!["org.example.App.desktop".into()];
    ConfigStore::new(&store).save(&config).unwrap();
    let rc = dir.join("rc.xml");
    std::fs::write(&rc, "<labwc_config><desktops number=\"4\"/></labwc_config>").unwrap();
    let reloads: Arc<Mutex<usize>> = Arc::default();
    let (rc2, backups, counter) = (rc.clone(), dir.join("backups"), reloads.clone());
    let workspace: dock::WorkspaceFactory = Rc::new(move || {
        let counter = counter.clone();
        let backend = gs_system::workspace_config::WorkspaceConfig::at(&rc2, &backups, Arc::new(move || {
            *counter.lock().unwrap() += 1;
            Ok(())
        }));
        Ok(gs_system::workspace_settings::WorkspaceControls::new(Some(Rc::new(backend))) as Rc<dyn WorkspacePart>)
    });
    let tiling = tiling.unwrap_or_else(|| {
        let backend = Arc::new(tiling_backend(&dir.join("rc.xml"), &dir));
        Rc::new(move || Rc::new(tessel_tiling::ui::settings::TilingControls::new(Some(backend.clone()),
            Some(Arc::new(|| serde_json::Map::new())), false, None, tessel_tiling::ui::settings::Runner::Inline)) as Rc<dyn TilingPart>)
    });
    let authentication: dock::AuthenticationFactory = Rc::new(|| dock::AuthenticationStatus::new(None));
    let (test_host, _host) = host(app);
    let snap_config = dir.join("tessel/snap-layouts.json");
    let snap_reloads: Rc<Cell<usize>> = Rc::default();
    let (rc3, counter) = (rc.clone(), snap_reloads.clone());
    let snap_layouts = snap::SnapOptions { config: Some(snap_config.clone()), rc: Some(Rc::new(move || rc3.clone())),
        reconfigure: Some(Rc::new(move || {
            counter.set(counter.get() + 1);
            (true, None)
        })), screens };
    let positions_config = dir.join("tessel/window-positions.json");
    let positions_reloads: Rc<Cell<usize>> = Rc::default();
    let reply: Arc<Mutex<Result<Value, String>>> =
        Arc::new(Mutex::new(Ok(json!({"version": 1, "ready": true, "positions_supported": true, "windows": []}))));
    let positions_fail: Rc<Cell<bool>> = Rc::default();
    let (rc4, counter, answer, fail) = (rc.clone(), positions_reloads.clone(), reply.clone(), positions_fail.clone());
    let window_positions = positions::PositionOptions {
        config: Some(positions_config.clone()), rc: Some(Rc::new(move || rc4.clone())),
        reconfigure: Some(Rc::new(move || {
            counter.set(counter.get() + 1);
            if fail.get() { (false, Some("no compositor".into())) } else { (true, None) }
        })),
        windows: Some(setup.windows.unwrap_or_else(|| Arc::new(move || match &*answer.lock().unwrap() {
            Ok(value) => Ok(value.as_object().unwrap().clone()),
            Err(error) => Err(tessel_tiling::client::ClientError::Unavailable(error.clone())),
        }))),
        screens: setup.screens, apps: Some(fake_apps()), runner: Some(setup.runner.unwrap_or(Runner::Inline)),
    };
    let rules_config = dir.join("tessel/workspace-rules.json");
    let rules_reloads: Rc<Cell<usize>> = Rc::default();
    let (rc5, counter, answer) = (rc.clone(), rules_reloads.clone(), reply.clone());
    let workspace_rules = rules::RuleOptions {
        config: Some(rules_config.clone()), rc: Some(Rc::new(move || rc5.clone())),
        reconfigure: Some(Rc::new(move || {
            counter.set(counter.get() + 1);
            (true, None)
        })),
        windows: Some(Arc::new(move || match &*answer.lock().unwrap() {
            Ok(value) => Ok(value.as_object().unwrap().clone()),
            Err(error) => Err(tessel_tiling::client::ClientError::Unavailable(error.clone())),
        })),
        installed: Some(fake_installed()), apps: Some(fake_apps()), workspaces: None, runner: Some(Runner::Inline),
    };
    let window_options = gs_desktop::window_options::WindowOptionsOptions {
        rc: Some(rc.clone()), reconfigure: Some(Arc::new(|| (true, None))), runner: Some(Runner::Inline) };
    let options = DockPageOptions { bridge_factory: Some(offline_factory(store.clone())), workspace_factory: Some(workspace),
                                    tiling_factory: Some(tiling), authentication_factory: Some(authentication),
                                    snap_layouts: Some(snap_layouts), window_positions: Some(window_positions),
                                    workspace_rules: Some(workspace_rules), window_options: Some(window_options),
                                    window_switcher: Some(gs_desktop::window_switcher::SwitcherOptions {
                                        path: Some(dir.join("tessel/shell/switcher.json")) }) };
    let page = dock::create_page(Some(app.clone()), section, options).unwrap();
    show(&test_host, &page);
    let dock = page.controller::<DockPage>().unwrap();
    DockFx { host: test_host, page, dock, store, rc, reloads, dir, snap_config, snap_reloads, positions_config, positions_reloads, positions_fail,
             rules_config, rules_reloads, reply }
}

fn tiling_backend(rc: &Path, dir: &Path) -> tessel_tiling::config::TilingConfig {
    tessel_tiling::config::TilingConfig::new(Some(rc.to_path_buf()), Some(dir.to_path_buf()), Some(dir.to_path_buf()),
        Some(Arc::new(|_| Ok(serde_json::Map::new()))), Some(Arc::new(|| Ok(()))), None)
}


fn rgba(text: &str) -> gtk::gdk::RGBA { gtk::gdk::RGBA::parse(text).unwrap() }

fn dock_tests(app: &gtk::Application) {
    run("discovery_default_app_visibility_is_configurable", || {
        let fx = dock_fx(app, "dock", None);
        let c = fx.controls();
        assert!(!c.controls().default_app_switches["discovery"].is_active());
        c.controls().default_app_switches["discovery"].set_active(true);
        c.apply();
        assert!(fx.saved().always_visible_apps.iter().any(|a| a == "discovery"));
        fx.done();
    });
    run("bar_border_controls_save_sides_color_and_follow_global_matching", || {
        let fx = dock_fx(app, "dock", None);
        let w = fx.controls();
        let c = w.controls();
        assert!(!c.bar_border_enabled.is_sensitive());
        c.mode.set_active_id(Some("bar"));
        assert!(c.bar_border_enabled.is_sensitive());
        assert!(!c.bar_border_color.button.is_sensitive());
        c.bar_border_enabled.set_active(true);
        c.bar_border_switches["left"].set_active(false);
        c.bar_border_switches["right"].set_active(false);
        c.bar_border_color.button.set_rgba(&rgba("#bbaa77"));
        assert!(c.bar_border_color.button.is_sensitive());
        let bridge = fx.dock.bridge().unwrap();
        bridge.set_online(true);
        w.preview_appearance();
        let values = bridge.preview_values().unwrap();
        assert_eq!(values["bar_border_enabled"], json!(true));
        assert_eq!(values["bar_border_sides"], json!(["top", "bottom"]));
        assert_eq!(values["bar_border_color"], json!("#bbaa77"));
        bridge.restore_appearance();
        bridge.set_online(false);
        fx.save(&replaced(&fx.saved(), json!({"match_wallpaper": true})));
        fx.page.activate();
        settle(0.3);
        assert!(!c.bar_border_color.button.is_sensitive());
        assert!(c.bar_border_switches["top"].is_sensitive());
        w.apply();
        let saved = fx.saved();
        assert!(saved.bar_border_enabled);
        assert_eq!(saved.bar_border_sides, ["top", "bottom"]);
        assert_eq!(saved.bar_border_color, "#bbaa77");
        assert!(saved.match_wallpaper);
        fx.save(&replaced(&saved, json!({"match_wallpaper": false})));
        fx.page.activate();
        settle(0.3);
        assert!(c.bar_border_color.button.is_sensitive());
        c.mode.set_active_id(Some("dock"));
        w.apply();
        assert!(fx.saved().bar_border_enabled, "Switching modes retains border preferences");
        fx.done();
    });
    run("dock_page_embeds_controls_and_saves_only_its_fields", || {
        let fx = dock_fx(app, "dock", None);
        let w = fx.controls();
        let c = w.controls();
        assert!(!w.window().is_visible());
        assert!(c.section_cards["placement"].is_visible());
        assert!(c.section_cards["group_layout"].is_visible());
        assert!(c.section_cards["app_dock"].is_visible());
        assert!(!c.section_cards["hot_corners"].is_visible());
        assert!(c.match_wallpaper.parent().is_none());
        assert!(!fx.dock.bridge().unwrap().fields().contains("match_wallpaper"));
        c.transparency.set_value(44.0);
        c.transparency_enabled.set_active(false);
        c.frosted.set_active(true);
        c.frost_strength.set_value(75.0);
        c.auto_hide.set_active(true);
        c.application_display.set_active_id(Some("title"));
        c.separate_app_dock.set_active(true);
        c.app_dock_edge.set_active_id(Some("right"));
        c.app_dock_controls["app_dock_transparency"].set_value(65.0);
        c.app_dock_controls["app_dock_frosted"].set_active(true);
        c.app_dock_controls["app_dock_frost_strength"].set_value(30.0);
        c.app_dock_layout_controls.move_group("pinned", "center");
        c.app_dock_layout_controls.move_group("running", "center");
        c.app_dock_layout_controls.reorder("running", -1);
        c.app_dock_background_color.button.set_rgba(&rgba("#445566"));
        c.background_color.button.set_rgba(&rgba("#102030"));
        w.add_tray_choice("id:Nextcloud");
        c.default_app_switches["network"].set_active(true);
        c.layout_controls.move_group("clock", "end");
        c.menu_hotkey_fullscreen.set_active(true); // Hidden page must not save this.
        w.apply();
        let saved = fx.saved();
        let v = saved.to_value();
        assert_eq!((saved.transparency, saved.transparency_enabled, saved.frosted, saved.frost_strength), (44, false, true, 75));
        assert_eq!((saved.apps_frost_strength, saved.apps_transparency_enabled, saved.apps_transparency), (50, false, 5));
        assert!(saved.auto_hide);
        assert_eq!(saved.application_display, "title");
        assert!(saved.separate_app_dock);
        assert_eq!(saved.app_dock_edge, "right");
        assert_eq!((saved.app_dock_transparency, saved.app_dock_frosted, saved.app_dock_frost_strength), (65, true, 30));
        assert_eq!(v["app_dock_group_layout"], json!({"start": ["app_menu"], "center": ["running", "pinned"], "end": ["files"]}));
        assert_eq!(saved.background_color.as_deref(), Some("#102030"));
        assert_eq!(saved.app_dock_background_color, "#445566");
        assert_eq!(saved.always_show_tray, ["id:Nextcloud"]);
        assert!(saved.always_visible_apps.iter().any(|a| a == "network"));
        assert_eq!(v["group_layouts"]["dock"]["end"], json!(["clock"]));
        assert!(!saved.menu_hotkey_fullscreen);
        assert_eq!(saved.pins, ["org.example.App.desktop"]);
        assert!(fx.page.widget.is_visible());
        fx.done();
    });
    run("returning_to_dock_page_syncs_shared_transparency_preserving_other_edits", || {
        let fx = dock_fx(app, "dock", None);
        let w = fx.controls();
        let c = w.controls();
        c.transparency.set_value(46.0);
        c.frost_strength.set_value(80.0);
        c.auto_hide.set_active(true);
        fx.page.deactivate();
        fx.save(&replaced(&fx.saved(), json!({"transparency": 68, "transparency_enabled": false, "apps_transparency_enabled": true,
            "apps_transparency": 48, "frosted": true, "frost_strength": 60, "apps_frost_strength": 35, "icon_size": 64})));
        fx.page.activate();
        settle(0.3);
        assert_eq!(c.transparency.value(), 68.0);
        assert!(!c.transparency_enabled.is_active());
        assert!(!c.transparency.is_sensitive());
        assert!(c.frosted.is_active());
        assert_eq!(c.frost_strength.value(), 60.0);
        assert!(c.frost_strength.is_sensitive());
        assert!(c.auto_hide.is_active());
        w.apply();
        let saved = fx.saved();
        assert_eq!((saved.transparency, saved.transparency_enabled, saved.apps_transparency, saved.apps_transparency_enabled),
                   (68, false, 48, true));
        assert_eq!((saved.frost_strength, saved.apps_frost_strength, saved.icon_size, saved.auto_hide), (60, 35, 64, true));
        fx.done();
    });
    run("preview_supports_previous_arguments_and_optional_transparency_toggle", || {
        let fx = dock_fx(app, "dock", None);
        let bridge = fx.dock.bridge().unwrap();
        bridge.set_online(true);
        bridge.preview_appearance(bridge::PreviewArgs { transparency: 30, match_wallpaper: false, ..Default::default() });
        let values = bridge.preview_values().unwrap();
        assert_eq!(values["transparency"], json!(30));
        assert!(!values.contains_key("transparency_enabled") && !values.contains_key("frost_strength"));
        bridge.preview_appearance(bridge::PreviewArgs { transparency: 55, match_wallpaper: true, transparency_enabled: Some(false),
                                                        frosted: Some(true), frost_strength: Some(72), ..Default::default() });
        let values = bridge.preview_values().unwrap();
        assert_eq!((values["transparency_enabled"].clone(), values["transparency"].clone(), values["frosted"].clone(),
                    values["frost_strength"].clone()), (json!(false), json!(55), json!(true), json!(72)));
        assert_eq!(values.keys().collect::<Vec<_>>(), ["transparency", "match_wallpaper", "rounded_corners", "float_mode",
                                                        "transparency_enabled", "frosted", "frost_strength"]);
        bridge.restore_appearance();
        bridge.set_online(false);
        fx.done();
    });
    run("theme_and_dock_pages_share_persistent_values_without_cross_saving", || {
        let fx = dock_fx(app, "dock", None);
        let w = fx.controls();
        let c = w.controls();
        c.auto_hide.set_active(true);
        fx.page.deactivate();
        let factory = offline_factory(fx.store.clone());
        let bridge = factory(Some(app.clone()), bridge::appearance_fields()).unwrap();
        let (_unused, host) = host(app);
        let theme = ThemeWallpaperPage::new(&host, ThemeOptions { bridge: Some(Rc::new(bridge)),
            config_path: Some(fx.dir.join("wallpapers.json")), color_settings: Some(None), ..Default::default() }).unwrap();
        theme.dock_transparency.set_value(67.0);
        theme.toggle("frosted").set_active(true);
        theme.strength("frost_strength").set_value(75.0);
        theme.apps_transparency_enabled.set_active(true);
        theme.apps_transparency.set_value(37.0);
        theme.toggle("apps_frosted").set_active(true);
        theme.strength("apps_frost_strength").set_value(28.0);
        theme.deactivate();
        assert!(wait(|| fx.saved().apps_frost_strength == 28));
        settle(0.3);
        let saved = fx.saved();
        assert_eq!((saved.transparency, saved.apps_transparency, saved.frost_strength, saved.apps_frost_strength), (67, 37, 75, 28));
        assert!(saved.apps_transparency_enabled);
        assert!(!saved.auto_hide); // The other page still has an unsaved edit.
        assert_eq!(saved.pins, ["org.example.App.desktop"]);
        fx.page.activate();
        settle(0.3);
        assert_eq!(c.transparency.value(), 67.0);
        assert_eq!(c.frost_strength.value(), 75.0);
        assert!(c.frost_strength.is_sensitive());
        assert!(c.auto_hide.is_active());
        c.transparency_enabled.set_active(false);
        w.apply();
        theme.activate();
        settle(0.3);
        assert!(!theme.dock_transparency_enabled.is_active());
        assert_eq!(theme.dock_transparency.value(), 67.0);
        assert_eq!(theme.apps_transparency.value(), 37.0);
        assert!(theme.apps_transparency_enabled.is_active());
        assert_eq!(theme.strength("frost_strength").value(), 75.0);
        assert!(theme.strength("frost_strength").is_sensitive());
        assert_eq!(theme.strength("apps_frost_strength").value(), 28.0);
        assert!(fx.saved().auto_hide);
        theme.close();
        fx.done();
    });
    run("returning_to_dock_page_refreshes_global_color_without_losing_edits", || {
        let fx = dock_fx(app, "dock", None);
        let w = fx.controls();
        let c = w.controls();
        c.transparency.set_value(46.0);
        c.frost_strength.set_value(62.0);
        c.auto_hide.set_active(true);
        fx.page.deactivate();
        fx.save(&replaced(&fx.saved(), json!({"match_wallpaper": true, "icon_size": 64})));
        fx.page.activate();
        settle(0.3);
        assert!(c.match_wallpaper.is_active());
        assert_eq!(c.transparency.value(), 46.0);
        assert_eq!(c.frost_strength.value(), 62.0);
        assert!(c.auto_hide.is_active());
        w.apply();
        let saved = fx.saved();
        assert_eq!((saved.transparency, saved.frost_strength, saved.icon_size, saved.match_wallpaper, saved.auto_hide),
                   (46, 62, 64, true, true));
        fx.done();
    });
    run("returning_to_dock_page_shows_a_placement_changed_elsewhere", || {
        // Issue #47: a theme pack moved the dock; Dock & Panel still listed
        // the old mode and edges, and its Apply sent nothing for them.
        let fx = dock_fx(app, "dock", None);
        let old = fx.controls();
        assert_eq!(old.controls().mode.active_id().as_deref(), Some("dock"));
        fx.page.deactivate();
        fx.save(&replaced(&fx.saved(), json!({"mode": "bar", "edge": "top", "monitor_overrides": {}})));
        fx.page.activate();
        settle(0.3);
        let fresh = fx.controls();
        let c = fresh.controls();
        assert_eq!(c.mode.active_id().as_deref(), Some("bar"));
        assert!(!c.edge_widgets.is_empty());
        for (name, (edge, _)) in &c.edge_widgets {
            assert_eq!(edge.active_id().as_deref(), Some("top"), "{name}");
        }
        fresh.apply();
        let saved = fx.saved();
        assert_eq!(saved.mode, "bar");
        assert!(c.edge_widgets.keys().all(|name| saved.for_monitor(name).edge == "top"));
        fx.done();
    });
    run("behavior_page_retains_disconnected_monitor_and_other_settings", || {
        let fx = dock_fx(app, "desktop", None);
        let w = fx.controls();
        let c = w.controls();
        assert!(!c.section_cards["appearance"].is_visible());
        assert!(c.section_cards["shortcuts"].is_visible());
        assert!(c.section_cards["hot_corners"].is_visible());
        c.menu_hotkey_fullscreen.set_active(true);
        c.hot_corner_delay.set_value(300.0);
        let output = connectors()[0].clone();
        c.hot_corner_switches[&output]["top_left"].set_active(true);
        c.transparency.set_value(80.0); // Hidden field remains unchanged.
        let extra = fx.dock.extra_controls().unwrap();
        assert_eq!(extra.count.value_as_int(), 4);
        assert!(extra.workspace.limit().text().contains("1–100"));
        extra.count.set_value(6.0);
        w.apply();
        assert_eq!(gs_system::workspace_config::WorkspaceConfig::load(&fx.workspace()).unwrap().count, 6);
        assert_eq!(*fx.reloads.lock().unwrap(), 1);
        let saved = fx.saved();
        assert!(saved.menu_hotkey_fullscreen);
        assert_eq!(saved.hot_corner_delay_ms, 300);
        assert_eq!(saved.hot_corners.get("offline-output").cloned(), Some(vec!["bottom_left".to_owned()]));
        assert_eq!(saved.hot_corners.get(&output).cloned(), Some(vec!["top_left".to_owned()]));
        assert_eq!(saved.transparency, 5);
        for name in ["workspace_count", "gapless_switch", "tiling_switch", "focus_outline_switch", "authentication_status",
                     "hot_corner_delay", "menu_hotkey_fullscreen", "snap_layouts", "window_positions",
                     "title_button_above", "title_button_desk", "title_middle_click", "focus_stealing"] {
            assert!(fx.page.search_targets.borrow().contains_key(name), "{name}");
        }
        fx.done();
    });
    run("gapless_shared_control_applies_refreshes_and_reports_failures", || {
        let dir = scratch("gapless");
        let rc = dir.join("rc.xml");
        let backend = Arc::new(tiling_backend(&rc, &dir));
        let shared = backend.clone();
        let tiling: dock::TilingFactory = Rc::new(move || Rc::new(tessel_tiling::ui::settings::GaplessControls::new(shared.clone(),
            tessel_tiling::ui::settings::Runner::Thread)) as Rc<dyn TilingPart>);
        let fx = dock_fx(app, "desktop", Some(tiling));
        std::fs::write(&rc, "<labwc_config><core gap=\"14\"/><desktops number=\"4\"/></labwc_config>").unwrap();
        let extra = fx.dock.extra_controls().unwrap();
        let switch = extra.tiling.switch();
        switch.set_active(true);
        assert!(wait(|| backend.load_preferences().is_ok_and(|p| p.get("gapless") == Some(&json!(true)))));
        assert_eq!(tessel_tiling::gaps::with_gap(&std::fs::read(&rc).unwrap(), 0).unwrap().1, 0);
        // The standalone popup uses this same control/backend and sees the save.
        let popup = tessel_tiling::ui::settings::GaplessControls::new(backend.clone(), tessel_tiling::ui::settings::Runner::Thread);
        assert!(wait(|| popup.switch().is_active()));
        popup.switch().set_active(false);
        assert!(wait(|| backend.load_preferences().is_ok_and(|p| p.get("gapless") == Some(&json!(false)))));
        fx.page.activate();
        assert!(wait(|| !switch.is_active()));
        assert_eq!(tessel_tiling::gaps::with_gap(&std::fs::read(&rc).unwrap(), 0).unwrap().1, 14);
        fx.done();
    });
    run("workspace_reset_and_conflict_do_not_overwrite_external_changes", || {
        let fx = dock_fx(app, "desktop", None);
        let extra = fx.dock.extra_controls().unwrap();
        extra.count.set_value(7.0);
        let config = fx.workspace();
        config.save(3, &config.load().unwrap()).unwrap();
        fx.controls().apply();
        assert!(extra.workspace.status().text().contains("changed elsewhere"));
        assert_eq!(config.load().unwrap().count, 3);
        let reset = buttons(&fx.page.widget).into_iter().find(|b| b.label().as_deref() == Some("Reset")).unwrap();
        reset.emit_clicked();
        settle(0.1);
        assert_eq!(fx.dock.extra_controls().unwrap().count.value_as_int(), 3);
        fx.done();
    });
    run("concurrent_pin_change_survives_and_conflicting_page_edit_is_rejected", || {
        let fx = dock_fx(app, "dock", None);
        fx.save(&replaced(&fx.saved(), json!({"pins": ["org.example.New.desktop"], "transparency": 33})));
        let w = fx.controls();
        w.controls().transparency.set_value(60.0);
        w.apply();
        assert_eq!(fx.saved().transparency, 33);
        assert!(w.controls().result_label.text().contains("changed elsewhere"));
        assert_eq!(fx.saved().pins, ["org.example.New.desktop"]);
        let reset = buttons(&fx.page.widget).into_iter().find(|b| b.label().as_deref() == Some("Reset")).unwrap();
        reset.emit_clicked();
        settle(0.1);
        let fresh = fx.controls();
        assert_eq!(fresh.controls().transparency.value(), 33.0);
        fresh.controls().transparency.set_value(60.0);
        fresh.apply();
        assert_eq!(fx.saved().transparency, 60);
        assert_eq!(fx.saved().pins, ["org.example.New.desktop"]);
        fx.page.close();
        settle(0.1);
        assert!(!app.windows().iter().any(|w| w.has_css_class("tessel-dock-settings")));
        fx.done();
    });
    run("dock_search_targets_use_settings_search_names", || {
        let fx = dock_fx(app, "dock", None);
        for name in ["mode", "monitor", "size", "float_mode", "rounded_corners", "auto_hide", "fullscreen", "application_display",
                     "separate_app_dock", "background_color", "bar_border_enabled", "app_dock_layout_controls", "group_media",
                     "tray_icon_size", "dodge_windows", "reveal_at_edge", "reserve_space", "hover_style", "magnification_spread"] {
            assert!(fx.page.search_targets.borrow().contains_key(name), "{name}");
        }
        // Every dock target: in the search table resolves to a widget of this page.
        for line in include_str!("../../src/search.rs").lines().filter(|l| l.contains("section: \"dock\"")) {
            let target = line.split("target: \"").nth(1).and_then(|t| t.split('"').next()).unwrap_or_default();
            if ["dodge_windows", "reveal_at_edge", "reserve_space", "hover_style", "magnification_spread"].contains(&target) {
                assert!(fx.page.search_targets.borrow().contains_key(target), "{target}");
            }
        }
        // Searching "Media" spotlights the panel's Media switch, which starts off.
        let media = fx.page.search_targets.borrow()["group_media"].clone();
        let media = media.downcast::<gtk::Switch>().expect("the Media switch");
        assert!(!media.is_active());
        // Searching "tray icon size" spotlights the system tray's icon size, Medium by default.
        let size = fx.page.search_targets.borrow()["tray_icon_size"].clone();
        let size = size.downcast::<gtk::ComboBoxText>().expect("the tray icon size choice");
        assert_eq!(size.active_id().as_deref(), Some("medium"));
        fx.done();
    });
}

// ------------------------------------------------- online bridge (fake dock)

struct FakeDockHost {
    store: RefCell<ConfigStore>,
    previews: Arc<Mutex<Vec<Value>>>,
}

impl tessel_dock::dbus::settings_api::SettingsHost for FakeDockHost {
    fn config(&self) -> DockConfig { self.store.borrow_mut().load(None, None) }
    fn save_config(&self, config: DockConfig, _rebuild: bool) -> bool { self.store.borrow_mut().save(&config).is_ok() }
    fn preview_appearance(&self, values: &Map<String, Value>) { self.previews.lock().unwrap().push(Value::Object(values.clone())) }
    fn restore_appearance(&self) { self.previews.lock().unwrap().push(json!("restore")) }
    fn tray_apps(&self) -> Value { json!([{"id": "id:steam", "label": "Steam", "running": true}]) }
    fn monitors(&self) -> Vec<tessel_dock::dbus::settings_api::MonitorInfo> {
        vec![tessel_dock::dbus::settings_api::MonitorInfo { name: "HEADLESS-1".into(), label: "HEADLESS-1 · Fake".into(),
                                                         geometry: Default::default() }]
    }
    fn docks(&self) -> Vec<tessel_dock::dbus::settings_api::DockInfo> { Vec::new() }
}

/// The real Rust `org.tessel.Settings` API over a fake host, on its own
/// private-bus connection and main context (so blocking client calls from
/// the GTK thread are answered).
fn start_fake_dock(store: PathBuf, previews: Arc<Mutex<Vec<Value>>>) -> Arc<std::sync::atomic::AtomicBool> {
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = stop.clone();
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let context = glib::MainContext::new();
        context.with_thread_default(|| {
            let address = std::env::var("DBUS_SESSION_BUS_ADDRESS").unwrap();
            assert!(!address.contains("/run/user/1000/bus"), "refusing the real session bus");
            let connection = gio::DBusConnection::for_address_sync(&address,
                gio::DBusConnectionFlags::AUTHENTICATION_CLIENT | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION,
                None, gio::Cancellable::NONE).unwrap();
            let host = Rc::new(FakeDockHost { store: RefCell::new(ConfigStore::new(&store)), previews });
            let _api = tessel_dock::dbus::settings_api::SettingsApi::new(&connection, host).unwrap();
            let reply = connection.call_sync(Some("org.freedesktop.DBus"), "/org/freedesktop/DBus", "org.freedesktop.DBus",
                "RequestName", Some(&(tessel_dock::dbus::settings_api::BUS_NAME, 4u32).to_variant()), None,
                gio::DBusCallFlags::NONE, 2000, gio::Cancellable::NONE).unwrap();
            assert_eq!(reply.child_value(0).get::<u32>(), Some(1));
            ready_tx.send(()).unwrap();
            while !flag.load(std::sync::atomic::Ordering::SeqCst) {
                context.iteration(false);
                std::thread::sleep(Duration::from_millis(2));
            }
            let _ = connection.close_sync(gio::Cancellable::NONE);
        }).unwrap();
    });
    ready_rx.recv_timeout(Duration::from_secs(5)).expect("fake tessel-dock");
    stop
}

fn online_tests(app: &gtk::Application) {
    run("online_bridge_reads_applies_previews_and_restores_through_dbus", || {
        let dir = scratch("online");
        let store = dir.join("tessel-dock/config.json");
        ConfigStore::new(&store).save(&config_with(json!({"pins": ["a.desktop"], "transparency": 20}))).unwrap();
        let previews: Arc<Mutex<Vec<Value>>> = Arc::default();
        let stop = start_fake_dock(store.clone(), previews.clone());
        let bridge = DockSettingsBridge::new(Some(app.clone()), BridgeOptions { fields: bridge::appearance_fields(), ..Default::default() },
                                             None).unwrap();
        assert!(bridge.online());
        assert_eq!(bridge.config().transparency, 20);
        assert_eq!(bridge.monitors(), [("HEADLESS-1".to_owned(), "HEADLESS-1 · Fake".to_owned())]);
        assert_eq!(bridge.tray_apps()[0].id, "id:steam");
        bridge.preview_appearance(bridge::PreviewArgs { transparency: 40, match_wallpaper: true, ..Default::default() });
        assert!(wait(|| !previews.lock().unwrap().is_empty()));
        assert_eq!(previews.lock().unwrap()[0]["transparency"], json!(40));
        let mut desired = bridge.config();
        desired.transparency = 61;
        desired.auto_hide = true; // not an appearance field
        assert!(bridge.save_config(&desired, true));
        let saved = ConfigStore::new(&store).load(None, None);
        assert_eq!((saved.transparency, saved.auto_hide, saved.pins.clone()), (61, false, vec!["a.desktop".to_owned()]));
        assert!(wait(|| previews.lock().unwrap().iter().any(|v| v == "restore")));
        // A concurrent change of the same field is rejected by the dock.
        ConfigStore::new(&store).save(&replaced(&saved, json!({"transparency": 10}))).unwrap();
        let errors: Rc<RefCell<Vec<String>>> = Rc::default();
        let sink = errors.clone();
        bridge.set_on_error(Rc::new(move |message| sink.borrow_mut().push(message.to_owned())));
        desired.transparency = 70;
        assert!(!bridge.save_config(&desired, true));
        assert!(errors.borrow()[0].contains("Dock settings changed elsewhere. Reset this page before applying again."), "{:?}", errors.borrow());
        let done = Rc::new(Cell::new(None));
        let flag = done.clone();
        bridge.refresh_async(Some(Box::new(move |ok| flag.set(Some(ok)))), None);
        assert!(wait(|| done.get().is_some()));
        assert_eq!(bridge.config().transparency, 10);
        let refreshed = Rc::new(Cell::new(false));
        let flag = refreshed.clone();
        bridge.refresh_tray_entries(Box::new(move || flag.set(true)));
        assert!(wait(|| refreshed.get()));
        bridge.close();
        stop.store(true, std::sync::atomic::Ordering::SeqCst);
        settle(0.1);
    });
}

// ------------------------------------------------------------------- layout

struct LBridge {
    config: Mutex<DockConfig>,
    fail: Mutex<bool>,
    error: Mutex<String>,
}

impl PresetBridge for LBridge {
    fn config(&self) -> DockConfig { self.config.lock().unwrap().clone() }
    fn refresh(&self) -> bool { true }
    fn save_config(&self, config: &DockConfig) -> bool {
        if *self.fail.lock().unwrap() {
            *self.error.lock().unwrap() = "dock offline".into();
            return false;
        }
        *self.config.lock().unwrap() = config.clone();
        true
    }
    fn error(&self) -> String { self.error.lock().unwrap().clone() }
    fn close(&self) {}
}

struct LWorkspaces(Mutex<i64>);
impl WorkspaceBackend for LWorkspaces {
    fn load(&self) -> Result<WorkspaceState, String> {
        let count = *self.0.lock().unwrap();
        Ok(WorkspaceState { count, signature: count.to_string() })
    }
    fn save(&self, count: i64, _expected: &WorkspaceState) -> Result<WorkspaceState, String> {
        *self.0.lock().unwrap() = count;
        self.load()
    }
}

struct LTiling(Mutex<bool>);
impl TilingBackend for LTiling {
    fn load_preferences(&self) -> Result<Map<String, Value>, String> {
        Ok(json!({"gapless": *self.0.lock().unwrap()}).as_object().unwrap().clone())
    }
    fn set_gapless(&self, enabled: bool) -> Result<(), String> {
        *self.0.lock().unwrap() = enabled;
        Ok(())
    }
}

fn layout_tests(app: &gtk::Application) {
    let setup = |app: &gtk::Application| {
        let icon = PresetIcon::Embedded(presets::BUILTIN[3].2);
        let win = Preset::new("win", "Win", icon.clone(), json!({"edge": "bottom", "alignment": "center"}).as_object().unwrap().clone(), Some(4), Some(true));
        let side = Preset::new("side", "Side", icon, json!({"edge": "left", "alignment": "start"}).as_object().unwrap().clone(), Some(2), Some(false));
        let bridge = Arc::new(LBridge { config: Mutex::new(config_with(json!({"edge": "bottom", "alignment": "center"}))),
                                        fail: Mutex::new(false), error: Mutex::new(String::new()) });
        let workspaces = Arc::new(LWorkspaces(Mutex::new(4)));
        let tiling = Arc::new(LTiling(Mutex::new(true)));
        let prompts: Rc<RefCell<Vec<(String, String)>>> = Rc::default();
        let answer = Rc::new(Cell::new(1));
        let (record, reply) = (prompts.clone(), answer.clone());
        gs_base::style::set_chooser(Some(Rc::new(move |message, detail, _buttons, callback, _default, _cancel| {
            record.borrow_mut().push((message.to_owned(), detail.to_owned()));
            callback(Some(reply.get()));
        })));
        let previous = scratch("layout").join("previous-layout.json");
        let page = LayoutSettings::new(Some(app.clone()), LayoutOptions {
            bridge: Some(bridge.clone()), workspace_backend: Some(Some(workspaces.clone())), tiling_backend: Some(Some(tiling.clone())),
            clock_store: Some(None), desktop_icons: Some(None), presets: Some((vec![side, win], Vec::new())), previous_path: Some(previous.clone()),
            runner: gs_desktop::util::Runner::Thread, theme_packs: Default::default(),
        }).unwrap();
        let window = gtk::Window::builder().child(&page.widget).default_width(900).default_height(600).build();
        window.present();
        settle(0.3);
        (page, window, bridge, workspaces, tiling, prompts, answer, previous)
    };
    run("current_layout_is_marked_selected_and_can_be_applied_again", || {
        let (page, window, bridge, _workspaces, _tiling, prompts, answer, previous) = setup(app);
        assert!(page.card("win").unwrap().current.is_visible());
        assert!(!page.card("side").unwrap().current.is_visible());
        assert_eq!(page.selected().unwrap().key, "win");
        assert!(page.apply_button.is_sensitive());
        let edge = bridge.config().edge;
        answer.set(1);
        page.apply_button.emit_clicked();
        assert!(wait(|| !page.busy.get() && page.status.text().contains("applied")));
        settle(0.2);
        let (message, detail) = prompts.borrow().last().unwrap().clone();
        assert!(message.contains("again"), "{message}");
        assert!(detail.contains("already in use"), "{detail}");
        assert!(!previous.exists(), "applying the layout in use again keeps the saved previous layout");
        assert_eq!(bridge.config().edge, edge);
        assert!(page.card("win").unwrap().current.is_visible());
        assert!(page.apply_button.is_sensitive());
        page.close();
        window.destroy();
    });
    run("choosing_and_applying_another_layout", || {
        let (page, window, bridge, workspaces, tiling, prompts, answer, previous) = setup(app);
        page.flow.select_child(&page.card("side").unwrap().child);
        settle(0.05);
        assert!(page.apply_button.is_sensitive());
        answer.set(0); // Cancel changes nothing
        page.apply_button.emit_clicked();
        settle(0.3);
        assert_eq!(bridge.config().edge, "bottom");
        assert!(!previous.exists());
        answer.set(1);
        page.apply_button.emit_clicked();
        assert!(wait(|| !page.busy.get() && page.status.text().contains("Side")));
        settle(0.2);
        let (message, detail) = prompts.borrow().last().unwrap().clone();
        assert!(message.contains("Side"));
        assert!(detail.contains("Workspaces: 4 → 2"));
        assert!(detail.contains("Gapless tiling: off"));
        assert_eq!((bridge.config().edge.as_str(), *workspaces.0.lock().unwrap(), *tiling.0.lock().unwrap()), ("left", 2, false));
        assert!(page.card("side").unwrap().current.is_visible());
        assert!(!page.card("win").unwrap().current.is_visible());
        assert!(page.apply_button.is_sensitive(), "the layout in use can be applied again");
        let saved: Value = serde_json::from_str(&std::fs::read_to_string(&previous).unwrap()).unwrap();
        assert_eq!(saved["workspaces"], json!(4));
        assert!(page.restore_button.is_sensitive());
        assert!(page.toast.widget().reveals_child());
        page.toast.action.emit_clicked();
        assert!(wait(|| page.status.text().contains("restored")));
        settle(0.2);
        assert_eq!((bridge.config().edge.as_str(), *workspaces.0.lock().unwrap(), *tiling.0.lock().unwrap()), ("bottom", 4, true));
        assert!(page.card("win").unwrap().current.is_visible());
        page.close();
        window.destroy();
    });
    run("applying_a_layout_keeps_the_chosen_colors", || {
        let (page, window, bridge, ..) = setup(app);
        let chosen = replaced(&bridge.config(), json!({"accent_color": "#c01c28", "apps_background_color": "#1e2a3b"}));
        *bridge.config.lock().unwrap() = chosen;
        page.flow.select_child(&page.card("side").unwrap().child);
        settle(0.05);
        page.apply_button.emit_clicked();
        assert!(wait(|| !page.busy.get() && page.status.text().contains("Side")));
        settle(0.2);
        let config = bridge.config();
        assert_eq!(config.edge, "left");
        assert_eq!((config.accent_color.as_deref(), config.apps_background_color.as_deref()), (Some("#c01c28"), Some("#1e2a3b")));
        page.close();
        window.destroy();
    });
    run("show_trash_switch_saves_the_desktop_choice", || {
        let (page, window, ..) = setup(app);
        // The real place: the desktop's view prefs in the private HOME (on for a new user).
        let real = presets::ShellDesktopTrash;
        use gs_desktop::layout_presets::DesktopTrashBackend;
        assert_eq!(page.trash_switch.is_active(), real.shown().unwrap());
        page.trash_switch.set_active(false);
        assert!(!real.shown().unwrap(), "saved where the desktop reads it");
        page.trash_switch.set_active(true);
        assert!(real.shown().unwrap());
        // A failing save puts the switch back and says why; reading writes nothing.
        struct Fake { shown: Cell<bool>, fail: Cell<bool>, writes: RefCell<Vec<bool>> }
        impl DesktopTrashBackend for Fake {
            fn shown(&self) -> Result<bool, String> { Ok(self.shown.get()) }
            fn set_shown(&self, shown: bool) -> Result<(), String> {
                if self.fail.get() { return Err("disk full".into()); }
                self.writes.borrow_mut().push(shown);
                self.shown.set(shown);
                Ok(())
            }
        }
        let fake = Rc::new(Fake { shown: Cell::new(false), fail: Cell::new(false), writes: RefCell::default() });
        page.set_trash_backend(fake.clone());
        assert!(!page.trash_switch.is_active());
        assert!(fake.writes.borrow().is_empty());
        page.trash_switch.set_active(true);
        assert_eq!(*fake.writes.borrow(), [true]);
        fake.fail.set(true);
        page.trash_switch.set_active(false);
        assert!(page.trash_switch.is_active(), "a failed save puts the switch back");
        assert!(page.trash_error.is_visible() && page.trash_error.text().contains("disk full"));
        assert_eq!(*fake.writes.borrow(), [true]);
        fake.fail.set(false);
        fake.shown.set(false);
        page.refresh();
        assert!(!page.trash_switch.is_active(), "page activation reads it again");
        assert!(!page.trash_error.is_visible());
        page.close();
        window.destroy();
    });
    run("desktop_icon_size_dropdown_saves_the_desktop_choice", || {
        use gs_desktop::layout_presets::{DesktopIconSizeBackend, IconSize};
        let (page, window, ..) = setup(app);
        // No desktop running here (no tessel-shell.sock): the saved choice in the private HOME.
        assert!(!tessel_shell::server::socket_path().exists());
        let real = presets::ShellDesktopIconSize;
        let before = std::fs::read_to_string(tessel_shell::desktop::config::config_file()).ok();
        assert_eq!(page.icon_size_drop.selected(), IconSize::ALL.iter().position(|s| *s == real.size().unwrap()).unwrap() as u32);
        let names: Vec<String> = (0..3).map(|i| page.icon_size_drop.model().unwrap().item(i).and_downcast::<gtk::StringObject>().unwrap().string().to_string()).collect();
        assert_eq!(names, ["Small", "Medium", "Large"]);
        assert_eq!(std::fs::read_to_string(tessel_shell::desktop::config::config_file()).ok(), before, "reading writes nothing");
        page.icon_size_drop.set_selected(2);
        assert_eq!(real.size().unwrap(), IconSize::Large, "saved where the desktop reads it");
        page.icon_size_drop.set_selected(0);
        assert_eq!(real.size().unwrap(), IconSize::Small);
        page.icon_size_drop.set_selected(1);
        assert_eq!(real.size().unwrap(), IconSize::Medium);
        // A failing save puts the drop-down back and says why.
        struct Fake { size: Cell<IconSize>, fail: Cell<bool>, writes: RefCell<Vec<IconSize>> }
        impl DesktopIconSizeBackend for Fake {
            fn size(&self) -> Result<IconSize, String> { Ok(self.size.get()) }
            fn set_size(&self, size: IconSize) -> Result<(), String> {
                if self.fail.get() { return Err("disk full".into()); }
                self.writes.borrow_mut().push(size);
                self.size.set(size);
                Ok(())
            }
        }
        let fake = Rc::new(Fake { size: Cell::new(IconSize::Large), fail: Cell::new(false), writes: RefCell::default() });
        page.set_icon_size_backend(fake.clone());
        assert_eq!(page.icon_size_drop.selected(), 2);
        assert!(fake.writes.borrow().is_empty());
        page.icon_size_drop.set_selected(0);
        assert_eq!(*fake.writes.borrow(), [IconSize::Small]);
        fake.fail.set(true);
        page.icon_size_drop.set_selected(1);
        assert_eq!(page.icon_size_drop.selected(), 0, "a failed save puts the drop-down back");
        assert!(page.icon_size_error.is_visible() && page.icon_size_error.text().contains("disk full"));
        assert_eq!(*fake.writes.borrow(), [IconSize::Small]);
        fake.fail.set(false);
        fake.size.set(IconSize::Large);
        page.refresh();
        assert_eq!(page.icon_size_drop.selected(), 2, "page activation reads it again");
        assert!(!page.icon_size_error.is_visible());
        assert_eq!(*fake.writes.borrow(), [IconSize::Small], "reading it again saves nothing");
        page.close();
        window.destroy();
    });
    run("layout_failure_is_shown", || {
        let (page, window, bridge, ..) = setup(app);
        *bridge.fail.lock().unwrap() = true;
        page.flow.select_child(&page.card("side").unwrap().child);
        page.apply_button.emit_clicked();
        assert!(wait(|| page.status.text().contains("dock offline")));
        assert!(page.status.has_css_class("error"));
        page.close();
        window.destroy();
    });
}

// ------------------------------------------------------------- theme packs

const PACK_PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01\x08\x06\0\0\0\x1f\x15\xc4\x89";

/// The desktop's wallpapers: remembers each choice like Tessel Shell does.
#[derive(Default)]
struct PackWalls {
    saved: Mutex<Map<String, Value>>,
    calls: Mutex<Vec<(String, Option<PathBuf>, String, String)>>,
}

impl gs_desktop::theme_share::WallpaperBackend for PackWalls {
    fn saved(&self) -> Map<String, Value> { self.saved.lock().unwrap().clone() }
    fn monitors(&self) -> Result<Vec<String>, String> { Ok(vec!["DP-1".into()]) }
    fn set(&self, monitor: &str, file: Option<&Path>, mode: &str, color: &str) -> Result<(), String> {
        self.calls.lock().unwrap().push((monitor.into(), file.map(Path::to_path_buf), mode.into(), color.into()));
        let file = file.map(|f| Value::from(f.to_string_lossy().into_owned())).unwrap_or(Value::Null);
        self.saved.lock().unwrap().insert(monitor.into(), json!({"file_path": file, "mode": mode, "color": color}));
        Ok(())
    }
}

struct PackFx {
    page: Rc<LayoutSettings>,
    window: gtk::Window,
    dir: PathBuf,
    bridge: Arc<LBridge>,
    workspaces: Arc<LWorkspaces>,
    walls: Arc<PackWalls>,
    colors: Rc<FakeColors>,
    icons: Rc<FakeIcons>,
    cursors: Rc<FakeCursors>,
    prompts: Rc<RefCell<Vec<(String, String)>>>,
    answer: Rc<Cell<i32>>,
}

fn pack_fx(app: &gtk::Application) -> PackFx { pack_fx_with(app, None) }

/// `real`: the Desktop Layout page talks to this bridge (e.g. the running dock).
fn pack_fx_with(app: &gtk::Application, real: Option<Arc<dyn PresetBridge>>) -> PackFx {
    use gs_desktop::theme_share::{AppearanceBackends, PickKind, ThemePackOptions};
    let dir = scratch("packs");
    let picture = dir.join("beach.png");
    std::fs::write(&picture, PACK_PNG).unwrap();
    let icons_dir = dir.join("icons");
    for theme in ["Papirus-Dark", "Breeze", "Adwaita", "Bibata"] {
        std::fs::create_dir_all(icons_dir.join(theme).join("16x16/apps")).unwrap();
        std::fs::create_dir_all(icons_dir.join(theme).join("cursors")).unwrap();
        std::fs::write(icons_dir.join(theme).join("cursors/left_ptr"), b"x").unwrap();
        std::fs::write(icons_dir.join(theme).join("index.theme"),
                       format!("[Icon Theme]\nName={theme}\nDirectories=16x16/apps\n\n[16x16/apps]\nSize=16\n")).unwrap();
    }
    let walls = Arc::new(PackWalls::default());
    walls.saved.lock().unwrap().insert("DP-1".into(), json!({"file_path": picture.to_str().unwrap(), "mode": "Fit", "color": "rgb(1,2,3)"}));
    let bridge = Arc::new(LBridge { config: Mutex::new(config_with(json!({"edge": "bottom", "alignment": "center"}))),
                                    fail: Mutex::new(false), error: Mutex::new(String::new()) });
    let workspaces = Arc::new(LWorkspaces(Mutex::new(4)));
    let colors = Rc::new(FakeColors { value: RefCell::new("prefer-dark".into()), handlers: RefCell::default(), writes: RefCell::default() });
    let icons = FakeIcons::new("Papirus-Dark");
    let cursors = FakeCursors::new("Adwaita");
    let fonts = FakeFonts::new(["Cantarell 11", "Cantarell 11", "Source Code Pro 10", "Cantarell Bold 11"]);
    let appearance = Rc::new(AppearanceBackends {
        color: Some(colors.clone() as Rc<dyn ColorSettings>), icons: icons.clone(), cursors: cursors.clone(), fonts,
        icon_dirs: vec![icons_dir.clone()], cursor_dirs: vec![icons_dir],
        font_installed: Rc::new(|family: &str| family != "Missing Font"),
    });
    let export = dir.join("shared");
    let picker: gs_desktop::theme_share::FilePicker = Rc::new(move |kind, _suggested, done| {
        assert_eq!(kind, PickKind::Save);
        done(Some(export.clone()));
    });
    let prompts: Rc<RefCell<Vec<(String, String)>>> = Rc::default();
    let answer = Rc::new(Cell::new(1));
    let (record, reply) = (prompts.clone(), answer.clone());
    gs_base::style::set_chooser(Some(Rc::new(move |message, detail, _buttons, callback, _default, _cancel| {
        record.borrow_mut().push((message.to_owned(), detail.to_owned()));
        callback(Some(reply.get()));
    })));
    let page = LayoutSettings::new(Some(app.clone()), LayoutOptions {
        bridge: Some(real.unwrap_or_else(|| bridge.clone() as Arc<dyn PresetBridge>)), workspace_backend: Some(Some(workspaces.clone())), tiling_backend: Some(None),
        clock_store: Some(None), desktop_icons: Some(None), presets: Some((Vec::new(), Vec::new())),
        previous_path: Some(dir.join("previous-layout.json")), runner: gs_desktop::util::Runner::Thread,
        theme_packs: ThemePackOptions { dir: Some(dir.join("themes")), appearance: Some(appearance),
                                        wallpapers: Some(walls.clone()), picker: Some(picker) },
    }).unwrap();
    let window = gtk::Window::builder().child(&page.widget).default_width(1000).default_height(700).build();
    window.present();
    settle(0.3);
    PackFx { page, window, dir, bridge, workspaces, walls, colors, icons, cursors, prompts, answer }
}

fn files_under(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            found.extend(files_under(&path));
        } else {
            found.push(path);
        }
    }
    found.sort();
    found
}

fn theme_pack_tests(app: &gtk::Application) {
    run("theme_pack_saves_the_look_and_applying_it_restores_it", || {
        let fx = pack_fx(app);
        let packs = fx.page.packs.clone();
        assert!(packs.empty.is_visible());
        packs.name_entry.set_text("Beach Day");
        packs.save_button.emit_clicked();
        assert!(wait(|| packs.row("beach-day").is_some()), "{}", packs.status.text());
        assert!(packs.status.text().contains("Beach Day"));
        let saved = gs_desktop::theme_share::load_saved(&fx.dir.join("themes"), "beach-day").unwrap();
        assert_eq!(saved.appearance.icon_theme.as_deref(), Some("Papirus-Dark"));
        assert_eq!(saved.media.len(), 1);
        // Change the look.
        *fx.bridge.config.lock().unwrap() = config_with(json!({"edge": "left", "alignment": "start"}));
        *fx.workspaces.0.lock().unwrap() = 2;
        fx.colors.set_string("color-scheme", "prefer-light");
        fx.icons.external("Breeze");
        fx.cursors.external("Bibata", 48);
        fx.walls.saved.lock().unwrap().insert("DP-1".into(), json!({"file_path": null, "mode": "Color Only", "color": "rgb(9,9,9)"}));
        // Apply the pack: asked first, then everything comes back.
        let (apply, _, _) = packs.row("beach-day").unwrap();
        fx.answer.set(1);
        apply.emit_clicked();
        assert!(wait(|| !packs.busy.get() && packs.status.text().contains("applied")), "{}", packs.status.text());
        let (message, detail) = fx.prompts.borrow().last().unwrap().clone();
        assert!(message.contains("Beach Day") && detail.contains("Icons: Papirus-Dark"), "{message} {detail}");
        assert_eq!((fx.bridge.config().edge.as_str(), *fx.workspaces.0.lock().unwrap()), ("bottom", 4));
        assert_eq!(fx.colors.get_string("color-scheme"), "prefer-dark");
        assert_eq!(fx.icons.value.borrow().as_deref(), Some("Papirus-Dark"));
        assert_eq!((fx.cursors.value.borrow().clone(), fx.cursors.size.get()), (Some("Adwaita".to_owned()), 24));
        let (monitor, file, mode, _) = fx.walls.calls.lock().unwrap().last().unwrap().clone();
        let file = file.unwrap();
        assert_eq!((monitor.as_str(), mode.as_str()), ("DP-1", "Fit"));
        assert!(file.starts_with(fx.dir.join("themes/beach-day")), "{file:?}");
        assert_eq!(std::fs::read(&file).unwrap(), PACK_PNG);
        // The look from before was kept, and Undo brings it back.
        assert!(wait(|| packs.row("before-beach-day").is_some()));
        assert!(packs.toast.widget().reveals_child());
        packs.toast.action.emit_clicked();
        assert!(wait(|| !packs.busy.get() && fx.bridge.config().edge == "left"), "{}", packs.status.text());
        assert_eq!((fx.colors.get_string("color-scheme").as_str(), *fx.workspaces.0.lock().unwrap()), ("prefer-light", 2));
        assert_eq!(fx.icons.value.borrow().as_deref(), Some("Breeze"));
        assert_eq!(fx.walls.calls.lock().unwrap().last().unwrap().2, "Color Only");
        fx.page.close();
        fx.window.destroy();
    });
    run("theme_pack_exports_imports_and_deletes", || {
        let fx = pack_fx(app);
        let packs = fx.page.packs.clone();
        packs.name_entry.set_text("Shared Look");
        packs.save_button.emit_clicked();
        assert!(wait(|| packs.row("shared-look").is_some()));
        let (_, export, delete) = packs.row("shared-look").unwrap();
        export.emit_clicked();
        let exported = fx.dir.join("shared.tessel-theme");
        assert!(wait(|| exported.exists() && !packs.busy.get()), "{}", packs.status.text());
        // Delete it, then bring it back from the exported file.
        fx.answer.set(1);
        delete.emit_clicked();
        assert!(wait(|| packs.row("shared-look").is_none()));
        fx.answer.set(1); // Save to Theme Packs
        packs.import_path(&exported);
        assert!(wait(|| packs.row("shared-look").is_some()), "{}", packs.status.text());
        let (message, _) = fx.prompts.borrow().last().unwrap().clone();
        assert!(message.contains("Shared Look"), "{message}");
        // A pack naming themes and fonts that are not installed warns; Cancel keeps nothing.
        let foreign = fx.dir.join("foreign.tessel-theme");
        std::fs::write(&foreign, serde_json::to_vec(&json!({"format": "tessel-theme-pack", "version": 1, "name": "Foreign",
            "appearance": {"icon_theme": "NotHere", "fonts": {"interface": "Missing Font 11"}}})).unwrap()).unwrap();
        fx.answer.set(0);
        packs.import_path(&foreign);
        assert!(wait(|| fx.prompts.borrow().last().is_some_and(|(m, _)| m.contains("Foreign"))));
        let detail = fx.prompts.borrow().last().unwrap().1.clone();
        assert!(detail.contains("“NotHere” is not installed") && detail.contains("“Missing Font” is not installed"), "{detail}");
        settle(0.2);
        assert!(packs.row("foreign").is_none());
        fx.page.close();
        fx.window.destroy();
    });
    run("malicious_theme_packs_are_refused", || {
        let fx = pack_fx(app);
        let packs = fx.page.packs.clone();
        let themes = fx.dir.join("themes");
        let script = tessel_core::base64::encode(b"#!/bin/sh\ntouch /tmp/pwned\n");
        let png = tessel_core::base64::encode(PACK_PNG);
        let base = |extra: Value| {
            let mut pack = json!({"format": "tessel-theme-pack", "version": 1, "name": "Evil"});
            for (k, v) in extra.as_object().unwrap() {
                pack[k] = v.clone();
            }
            pack
        };
        let cases = [
            ("pins", base(json!({"layout": {"dock": {"pins": ["evil.desktop"]}}}))),
            ("command", base(json!({"autostart": [{"Exec": "sh -c id"}]}))),
            ("traversal", base(json!({"wallpapers": [{"monitor": "DP-1", "mode": "Fill", "color": "black", "media": "m1"}],
                                      "media": {"m1": {"name": "../../../.bashrc.png", "data": png}}}))),
            ("script", base(json!({"wallpapers": [{"monitor": "DP-1", "mode": "Fill", "color": "black", "media": "m1"}],
                                   "media": {"m1": {"name": "evil.png", "data": script}}}))),
            ("newer", json!({"format": "tessel-theme-pack", "version": 99, "name": "Evil"})),
        ];
        let before = files_under(&fx.dir);
        for (what, pack) in cases {
            let path = fx.dir.join(format!("{what}.json"));
            std::fs::write(&path, serde_json::to_vec(&pack).unwrap()).unwrap();
            let prompts = fx.prompts.borrow().len();
            packs.status.set_text("");
            packs.import_path(&path);
            assert!(wait(|| !packs.busy.get() && !packs.status.text().is_empty()), "{what}");
            assert!(packs.status.has_css_class("error"), "{what}: {}", packs.status.text());
            assert!(packs.status.text().contains("cannot be used"), "{what}: {}", packs.status.text());
            assert_eq!(fx.prompts.borrow().len(), prompts, "{what} must not be offered");
            std::fs::remove_file(&path).unwrap();
        }
        // An oversized file is refused before it is read.
        let big = fx.dir.join("big.tessel-theme");
        let file = std::fs::File::create(&big).unwrap();
        file.set_len(gs_desktop::theme_share::MAX_PACK_BYTES + 1).unwrap();
        packs.status.set_text("");
        packs.import_path(&big);
        assert!(wait(|| !packs.busy.get() && packs.status.text().contains("too large")), "{}", packs.status.text());
        std::fs::remove_file(&big).unwrap();
        assert_eq!(files_under(&fx.dir), before, "nothing was written");
        assert!(!themes.exists() || files_under(&themes).is_empty());
        assert!(!fx.dir.join(".bashrc.png").exists() && !root().join(".bashrc.png").exists());
        fx.page.close();
        fx.window.destroy();
    });
}

// ------------------------------------------------- theme packs and the real dock

/// The real tessel-dock (`TESSEL_DOCK_BIN`, a build of this tree) running in
/// this private nested session, with its settings in the private config dir.
struct RealDock {
    child: std::process::Child,
    store: PathBuf,
    bus: gio::DBusConnection,
}

impl RealDock {
    fn start(config: &DockConfig) -> Option<Self> {
        let bin = std::env::var_os("TESSEL_DOCK_BIN")?;
        let store = tessel_dock::core::config::default_path();
        assert!(store.starts_with(root()), "private dock settings only: {store:?}");
        std::fs::create_dir_all(store.parent().unwrap()).unwrap();
        ConfigStore::new(&store).save(config).unwrap();
        let log = std::fs::File::create(root().join("tessel-dock.log")).unwrap();
        let child = std::process::Command::new(bin).stdout(log.try_clone().unwrap()).stderr(log).spawn().expect("tessel-dock");
        let bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).unwrap();
        let dock = RealDock { child, store, bus };
        let end = Instant::now() + Duration::from_secs(20);
        while Instant::now() < end && dock.live().len() < 2 {
            settle(0.1);
        }
        assert_eq!(dock.live().len(), 2, "the dock did not start on both outputs");
        Some(dock)
    }

    fn call(&self, method: &str, args: Option<&glib::Variant>) -> Option<String> {
        self.bus.call_sync(Some(tessel_dock::dbus::settings_api::BUS_NAME), tessel_dock::dbus::settings_api::OBJECT_PATH,
            tessel_dock::dbus::settings_api::INTERFACE, method, args, None, gio::DBusCallFlags::NO_AUTO_START, 2000,
            gio::Cancellable::NONE).ok().and_then(|reply| reply.child_value(0).get::<String>())
    }

    /// Each output: the edge the running dock's surface is anchored to, and
    /// the side of the output its reserved space is taken from.
    fn live(&self) -> Vec<(String, String, String)> {
        let Some(areas) = self.call("GetWorkareas", None) else { return Vec::new() };
        let areas: Value = serde_json::from_str(&areas).unwrap();
        let mut out = Vec::new();
        for monitor in areas["monitors"].as_array().cloned().unwrap_or_default() {
            let name = monitor["name"].as_str().unwrap().to_owned();
            let g: Vec<i64> = monitor["geometry"].as_array().unwrap().iter().map(|v| v.as_i64().unwrap()).collect();
            let w: Vec<i64> = monitor["workarea"].as_array().unwrap().iter().map(|v| v.as_i64().unwrap()).collect();
            let reserved = if w[1] > g[1] { "top" } else if w[3] < g[3] { "bottom" } else if w[0] > g[0] { "left" }
                           else if w[2] < g[2] { "right" } else { "none" };
            let Some(placement) = self.call("GetPopupPlacement", Some(&(name.as_str(), "clock").to_variant())) else { continue };
            let placement: Value = serde_json::from_str(&placement).unwrap();
            out.push((name, placement["edge"].as_str().unwrap_or_default().to_owned(), reserved.to_owned()));
        }
        out.sort();
        out
    }

    fn saved(&self) -> DockConfig { ConfigStore::new(&self.store).load(None, None) }

    /// `(mode, [(output, effective edge)])` of the saved settings.
    fn saved_placement(&self) -> (String, Vec<(String, String)>) {
        let saved = self.saved();
        (saved.mode.clone(), ["HEADLESS-1", "HEADLESS-2"].iter().map(|m| (m.to_string(), saved.for_monitor(m).edge)).collect())
    }
}

impl Drop for RealDock {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// What the Dock & Panel page shows: layout mode and each output's edge.
fn dock_page_placement(page: &SettingsPage) -> (String, Vec<(String, String)>) {
    let controller = page.controller::<DockPage>().unwrap().controller().unwrap();
    let c = controller.controls();
    let id = |combo: &gtk::ComboBoxText| combo.active_id().map(|id| id.to_string()).unwrap_or_default();
    let mut edges: Vec<(String, String)> = c.edge_widgets.iter().map(|(name, (edge, _))| (name.clone(), id(edge))).collect();
    edges.sort();
    (id(&c.mode), edges)
}

fn wait_for(seconds: u64, mut predicate: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + Duration::from_secs(seconds);
    while Instant::now() < end {
        settle(0.05);
        if predicate() {
            return true;
        }
    }
    false
}

fn real_dock_pack_tests(app: &gtk::Application) {
    if std::env::var_os("TESSEL_DOCK_BIN").is_none() {
        println!("packs-dock: skipped (set TESSEL_DOCK_BIN to a tessel-dock build)");
        return;
    }
    run("theme_pack_from_a_top_bar_puts_the_running_dock_and_the_dock_page_on_top", || {
        let top = |m: &str| (m.to_owned(), "top".to_owned());
        let bottom = |m: &str| (m.to_owned(), "bottom".to_owned());
        // The author: Tessel's bottom bar, moved to the top of each display on Dock & Panel.
        let author = replaced(&tessel_dock::core::config::new_user_config(), json!({"mode": "bar", "edge": "bottom",
            "monitor_overrides": {"HEADLESS-1": {"edge": "top", "alignment": "center"},
                                  "HEADLESS-2": {"edge": "top", "alignment": "center"}}}));
        let dock = RealDock::start(&author).unwrap();
        let live_top = || dock.live().iter().all(|(_, edge, reserved)| edge == "top" && reserved == "top");
        assert!(wait_for(10, live_top), "author's bar on top: {:?}", dock.live());
        let real = DockSettingsBridge::new(Some(app.clone()), BridgeOptions { fields: bridge::settings_fields(), read: false,
                                                                              ..Default::default() }, None).unwrap().core();
        let fx = pack_fx_with(app, Some(real.clone() as Arc<dyn PresetBridge>));
        let packs = fx.page.packs.clone();
        packs.name_entry.set_text("Teto");
        packs.save_button.emit_clicked();
        assert!(wait(|| packs.row("teto").is_some()), "{}", packs.status.text());
        let (_, export, delete) = packs.row("teto").unwrap();
        export.emit_clicked();
        let exported = fx.dir.join("shared.tessel-theme");
        assert!(wait(|| exported.exists() && !packs.busy.get()), "{}", packs.status.text());
        let shared: Value = serde_json::from_slice(&std::fs::read(&exported).unwrap()).unwrap();
        println!("     exported pack: mode={} edge={} alignment={}", shared["layout"]["dock"]["mode"],
                 shared["layout"]["dock"]["edge"], shared["layout"]["dock"]["alignment"]);
        fx.answer.set(1);
        delete.emit_clicked();
        assert!(wait(|| packs.row("teto").is_none()));
        // Someone else: a bottom dock, its Dock & Panel page open.
        let mut other = real.config();
        other.mode = "dock".into();
        other.edge = "bottom".into();
        other.monitor_overrides = Default::default();
        assert!(real.save_config(&other), "{}", real.error());
        assert!(wait_for(10, || dock.live().iter().all(|(_, edge, _)| edge == "bottom")), "{:?}", dock.live());
        let (test_host, _) = host(app);
        let page = dock::create_page(Some(app.clone()), "dock", DockPageOptions::default()).unwrap();
        let shown_before = dock_page_placement(&page);
        assert_eq!(shown_before, ("dock".to_owned(), vec![bottom("HEADLESS-1"), bottom("HEADLESS-2")]));
        // Import with Save and Apply.
        fx.answer.set(2);
        packs.import_path(&exported);
        assert!(wait_for(15, || !packs.busy.get() && packs.status.text().contains("applied")), "{}", packs.status.text());
        wait_for(5, live_top);
        settle(0.5);
        // Back on Dock & Panel.
        show(&test_host, &page);
        page.activate();
        let dock_page = page.controller::<DockPage>().unwrap();
        wait_for(5, || dock_page_placement(&page).0 == "bar");
        let c = dock_page.controller().unwrap();
        println!("     page bridge mode={} edge={} result={:?}", dock_page.bridge().unwrap().config().mode,
                 dock_page.bridge().unwrap().config().edge, c.controls().result_label.text());
        let saved = dock.saved_placement();
        let live = dock.live();
        let shown = dock_page_placement(&page);
        println!("     after applying: config.json={saved:?}\n     live={live:?}\n     page={shown:?}");
        let _ = screenshot("i47-after-apply");
        assert_eq!(saved, ("bar".to_owned(), vec![top("HEADLESS-1"), top("HEADLESS-2")]), "config.json");
        assert!(live_top(), "live dock: {live:?}");
        assert_eq!(shown, saved, "Dock & Panel page");
        // Apply on the page with no edits leaves everything where it is.
        page.controller::<DockPage>().unwrap().controller().unwrap().apply();
        settle(0.5);
        assert_eq!(dock.saved_placement(), saved);
        assert!(live_top(), "live dock after page Apply: {:?}", dock.live());
        // Undo brings back the bottom dock everywhere.
        assert!(packs.toast.widget().reveals_child());
        packs.toast.action.emit_clicked();
        assert!(wait_for(15, || !packs.busy.get() && dock.saved().mode == "dock"), "{}", packs.status.text());
        assert!(wait_for(10, || dock.live().iter().all(|(_, edge, _)| edge == "bottom")), "{:?}", dock.live());
        page.activate();
        settle(1.0);
        assert_eq!(dock_page_placement(&page), shown_before);
        finish(&test_host, &page);
        fx.page.close();
        fx.window.destroy();
        drop(dock);
        settle(0.3);
    });
}

// ------------------------------------------------------------- lock & login

struct FakePower {
    ready: Cell<bool>,
    state: RefCell<Map<String, Value>>,
    calls: RefCell<Vec<Map<String, Value>>>,
    changed: Rc<dyn Fn()>,
    closed: Cell<bool>,
}

impl gs_desktop::lock::power::LockPower for FakePower {
    fn ready(&self) -> bool { self.ready.get() }
    fn state(&self) -> Map<String, Value> { self.state.borrow().clone() }
    fn error(&self) -> String { String::new() }
    fn start(&self) { (self.changed)() }
    fn close(&self) { self.closed.set(true) }
    fn set_settings(&self, settings: &Map<String, Value>, done: gs_desktop::lock::power::Done) {
        self.calls.borrow_mut().push(settings.clone());
        self.state.borrow_mut().insert("settings".into(), Value::Object(settings.clone()));
        done(true, String::new());
    }
}

fn lock_tests(app: &gtk::Application) {
    run("lock_settings_save_appearance_and_shared_lock_delay", || {
        let dir = scratch("lock");
        let power_slot: Rc<RefCell<Option<Rc<FakePower>>>> = Rc::default();
        let slot = power_slot.clone();
        let previews = Rc::new(Cell::new(0));
        let count = previews.clone();
        let (test_host, host) = host(app);
        let page = gs_desktop::lock::build_lock_page(&host, gs_desktop::lock::LockOptions {
            store_path: Some(dir.join("lock-screen.json")),
            power_factory: Some(Rc::new(move |changed| {
                let power = Rc::new(FakePower { ready: Cell::new(true), state: RefCell::new(json!({"settings": {"lock_after": 300, "dim_after": 120}}).as_object().unwrap().clone()),
                                                calls: RefCell::default(), changed, closed: Cell::new(false) });
                slot.replace(Some(power.clone()));
                power
            })),
            assistant_detector: Some(Rc::new(|| false)),
            preview: Some(Rc::new(move || { count.set(count.get() + 1); Ok(()) })),
            weather_location: Some(Rc::new(|| Some("Berlin".into()))),
        }).unwrap();
        show(&test_host, &page);
        let c = page.controller::<gs_desktop::lock::LockSettings>().unwrap();
        assert!(!c.assistant.is_visible());
        assert!(c.weather_options.is_visible());
        assert_eq!(c.weather_location_label.text(), "Uses your Weather settings: Berlin");
        assert_eq!(c.delay.value_as_int(), 300);
        assert_eq!(c.power_status.text(), "Shared with Power settings.");
        assert!(!c.choose.is_visible());
        c.mode.set_selected(1);
        assert!(c.choose.is_visible());
        c.save.emit_clicked();
        assert_eq!(c.status.text(), "Choose a picture first.");
        assert!(!dir.join("lock-screen.json").exists());
        c.mode.set_selected(3);
        assert!(!c.placement.is_sensitive());
        c.color.set_text("#123456");
        c.blur.set_active(false);
        c.delay.set_value(600.0);
        c.preview.emit_clicked();
        assert_eq!(c.status.text(), "Lock screen settings saved.");
        assert_eq!(previews.get(), 1);
        let power = power_slot.borrow().clone().unwrap();
        assert_eq!(power.calls.borrow()[0]["lock_after"], json!(600));
        assert_eq!(power.calls.borrow()[0]["dim_after"], json!(120));
        let saved: Value = serde_json::from_str(&std::fs::read_to_string(dir.join("lock-screen.json")).unwrap()).unwrap();
        assert_eq!((saved["wallpaper_mode"].clone(), saved["background_color"].clone(), saved["blur"].clone()),
                   (json!("color"), json!("#123456"), json!(false)));
        // "Unlock without a password": off by default, written on Apply, read back on reopening.
        assert!(!c.unlock_without_password.is_active());
        assert_eq!(saved["unlock_without_password"], json!(false));
        c.unlock_without_password.set_active(true);
        c.save.emit_clicked();
        assert_eq!(c.status.text(), "Lock screen settings saved.");
        let saved: Value = serde_json::from_str(&std::fs::read_to_string(dir.join("lock-screen.json")).unwrap()).unwrap();
        assert_eq!((saved["unlock_without_password"].clone(), saved["background_color"].clone()), (json!(true), json!("#123456")));
        assert!(gs_desktop::lock::config::ConfigStore::new(Some(dir.join("lock-screen.json"))).load().unwrap().unlock_without_password);
        let reopened = gs_desktop::lock::LockSettings::new(&host, gs_desktop::lock::LockOptions {
            store_path: Some(dir.join("lock-screen.json")),
            power_factory: Some(Rc::new(|changed| Rc::new(FakePower { ready: Cell::new(false), state: RefCell::default(),
                calls: RefCell::default(), changed, closed: Cell::new(false) }) as Rc<dyn gs_desktop::lock::power::LockPower>)),
            assistant_detector: Some(Rc::new(|| false)), weather_location: Some(Rc::new(|| None)), ..Default::default() }).unwrap();
        assert!(reopened.unlock_without_password.is_active());
        reopened.close();
        c.unlock_without_password.set_active(false);
        c.save.emit_clicked();
        let saved: Value = serde_json::from_str(&std::fs::read_to_string(dir.join("lock-screen.json")).unwrap()).unwrap();
        assert_eq!(saved["unlock_without_password"], json!(false));
        c.color.set_text("bad");
        c.save.emit_clicked();
        assert_eq!(c.status.text(), "Background color must be a six-digit hex color, such as #161820.");
        for key in ["wallpaper", "blur", "transparency", "automatic", "weather", "forecast", "pause_media", "media", "battery",
                    "notifications", "notification_names", "unlock_without_password"] {
            assert!(page.search_targets.borrow().contains_key(key), "{key}");
        }
        page.close();
        assert!(power.closed.get());
        finish(&test_host, &page);
    });
    run("login_settings_send_the_validated_request_to_the_helper", || {
        let dir = scratch("login");
        let sessions = dir.join("sessions");
        std::fs::create_dir_all(&sessions).unwrap();
        std::fs::write(sessions.join("tessel.desktop"), "[Desktop Entry]\nName=Tessel\nExec=sh\n").unwrap();
        std::fs::write(sessions.join("other.desktop"), "[Desktop Entry]\nName=Other\nExec=true\n").unwrap();
        let fake = dir.join("pkexec");
        let request = dir.join("request.json");
        std::fs::write(&fake, format!("#!/bin/sh\necho \"$*\" > '{}/args'\ncat > '{}'\n[ -n \"$FAIL\" ] && {{ echo 'Not authorized' >&2; exit 1; }}\nexit 0\n",
                                      dir.display(), request.display())).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut helper: Vec<String> = gs_desktop::login::HELPER_COMMAND.iter().map(|s| s.to_string()).collect();
        helper[0] = fake.to_string_lossy().into_owned();
        let (test_host, host) = host(app);
        let page = gs_desktop::login::build_login_page(&host, gs_desktop::login::LoginOptions {
            config_path: Some(dir.join("missing-appearance.json")), session_roots: Some(vec![sessions.clone()]),
            helper_command: Some(helper), ..Default::default()
        }).unwrap();
        show(&test_host, &page);
        let c = page.controller::<gs_desktop::login::LoginSettings>().unwrap();
        assert_eq!(c.sessions.iter().map(|s| s.ident.as_str()).collect::<Vec<_>>(), ["other", "tessel"]);
        assert_eq!(c.session.selected(), 1, "the built-in default session is Tessel");
        c.picture.set_text("  /usr/share/wallpapers/x.png ");
        c.clock.set_active(true);
        c.scales[0].1.set_value(70.4);
        c.session.set_selected(0);
        c.apply.emit_clicked();
        assert!(wait(|| !c.busy.get() && !c.status.text().is_empty()));
        assert_eq!(c.status.text(), "Login screen settings saved.");
        assert_eq!(std::fs::read_to_string(&request).unwrap(),
            "{\"expected\": {\"picture\": \"".to_owned() + &tessel_core::wallpaper::login_picture().to_string_lossy() + "\", \"placement\": \"fill\", \"background_color\": \"#161820\", \"blur_strength\": 50, \"transparency\": 5, \"idle_seconds\": 30, \"clock_24h\": false, \"default_session\": \"tessel\"}, \"appearance\": {\"picture\": \"/usr/share/wallpapers/x.png\", \"placement\": \"fill\", \"background_color\": \"#161820\", \"blur_strength\": 70, \"transparency\": 5, \"idle_seconds\": 30, \"clock_24h\": true, \"default_session\": \"other\"}}");
        assert_eq!(std::fs::read_to_string(dir.join("args")).unwrap().trim(), "/usr/local/lib/tessel/tessel-login-helper");
        c.color.set_text("nope");
        c.apply.emit_clicked();
        assert_eq!(c.status.text(), "Invalid background color");
        for key in ["picture", "blur_strength", "idle_seconds", "default_session", "login_displays"] {
            assert!(page.search_targets.borrow().contains_key(key), "{key}");
        }
        finish(&test_host, &page);
    });
    run("login_settings_send_the_display_layout_to_the_helper", || {
        let dir = scratch("login-displays");
        let fake = dir.join("pkexec");
        let request = dir.join("request.json");
        std::fs::write(&fake, format!("#!/bin/sh\necho \"$*\" > '{}/args'\ncat > '{}'\n[ -e '{}/fail' ] && {{ echo 'Not authorized' >&2; exit 1; }}\nexit 0\n",
                                      dir.display(), request.display(), dir.display())).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut helper: Vec<String> = gs_desktop::login::HELPER_COMMAND.iter().map(|s| s.to_string()).collect();
        helper[0] = fake.to_string_lossy().into_owned();
        let cfg = "ORDER:\n- HDMI-A-1\n- DP-2\nTRANSFORM:\n  HDMI-A-1: 90\nVRR_ALWAYS:\n- DP-2\nCALLBACK_CMD: touch /tmp/never\n";
        let (test_host, host) = host(app);
        let page = gs_desktop::login::build_login_page(&host, gs_desktop::login::LoginOptions {
            config_path: Some(dir.join("missing-appearance.json")), session_roots: Some(vec![dir.clone()]),
            helper_command: Some(helper), displays_path: Some(dir.join("displays.json")),
            layout_source: Some(Rc::new(move || (cfg.to_owned(), Some("DP-2".to_owned())))),
            ..Default::default()
        }).unwrap();
        show(&test_host, &page);
        let c = page.controller::<gs_desktop::login::LoginSettings>().unwrap();
        assert_eq!(c.layout_state.text(), "Automatic: the login screen arranges the displays itself.");
        assert!(!c.reset_layout.is_sensitive(), "nothing to reset");
        c.use_layout.emit_clicked();
        assert!(wait(|| !c.busy.get() && !c.layout_status.text().is_empty()));
        assert_eq!(c.layout_status.text(), "Login screen display layout saved. It applies the next time the login screen starts.");
        assert_eq!(c.layout_state.text(), "Using your display layout. Sign-in starts on DP-2.");
        assert!(c.reset_layout.is_sensitive());
        assert_eq!(std::fs::read_to_string(dir.join("args")).unwrap().trim(), "/usr/local/lib/tessel/tessel-login-helper");
        let sent: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&request).unwrap()).unwrap();
        let layout = sent["displays"].as_object().unwrap();
        assert_eq!(sent.as_object().unwrap().len(), 1);
        assert_eq!((layout["PRIMARY"].as_str(), layout["TRANSFORM"]["HDMI-A-1"].as_str()), (Some("DP-2"), Some("90")));
        assert!(!layout.contains_key("CALLBACK_CMD") && !layout.contains_key("VRR_ALWAYS"));
        std::fs::write(dir.join("fail"), "").unwrap();
        c.layout_status.set_text("");
        c.reset_layout.emit_clicked();
        assert!(wait(|| !c.busy.get() && !c.layout_status.text().is_empty()));
        assert_eq!(c.layout_status.text(), "Not authorized");
        assert_eq!(c.layout_state.text(), "Using your display layout. Sign-in starts on DP-2.", "unchanged when refused");
        std::fs::remove_file(dir.join("fail")).unwrap();
        c.layout_status.set_text("");
        c.reset_layout.emit_clicked();
        assert!(wait(|| !c.busy.get() && !c.layout_status.text().is_empty()));
        assert_eq!(std::fs::read_to_string(&request).unwrap(), "{\"displays\": null}");
        assert_eq!(c.layout_status.text(), "The login screen arranges the displays automatically again.");
        assert_eq!(c.layout_state.text(), "Automatic: the login screen arranges the displays itself.");
        assert!(!c.reset_layout.is_sensitive());
        finish(&test_host, &page);
    });

    run("login_settings_turn_automatic_sign_in_on_and_off", || {
        let dir = scratch("login-autologin");
        let sessions = dir.join("sessions");
        std::fs::create_dir_all(&sessions).unwrap();
        std::fs::write(sessions.join("tessel.desktop"), "[Desktop Entry]\nName=Tessel\nExec=sh\nDesktopNames=Tessel;wlroots\n").unwrap();
        std::fs::write(sessions.join("other.desktop"), "[Desktop Entry]\nName=Other\nExec=true\n").unwrap();
        let passwd = dir.join("passwd");
        std::fs::write(&passwd, "root:x:0:0:root:/root:/bin/bash\nanna:x:1000:1000:Anna Example:/home/anna:/bin/bash\n\
svc:x:1001:1001::/:/sbin/nologin\nzed:x:1002:1002::/home/zed:/bin/zsh\n").unwrap();
        let greetd = dir.join("tessel-config.toml");
        let packaged = include_str!("../../../../packaging/defaults/etc/greetd/tessel-config.toml").to_owned();
        std::fs::write(&greetd, &packaged).unwrap();
        // The fake pkexec records the request and, like the helper would, never touches the file.
        let fake = dir.join("pkexec");
        let request = dir.join("request.json");
        std::fs::write(&fake, format!("#!/bin/sh\necho \"$*\" > '{}/args'\ncat > '{}'\n[ -e '{}/fail' ] && {{ echo 'Not authorized' >&2; exit 1; }}\nexit 0\n",
                                      dir.display(), request.display(), dir.display())).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut helper: Vec<String> = gs_desktop::login::HELPER_COMMAND.iter().map(|s| s.to_string()).collect();
        helper[0] = fake.to_string_lossy().into_owned();
        let lock_store = root().join("home/.config/tessel/tessel-lock.json");
        let lock_before = std::fs::read(&lock_store).ok();
        let options = |helper: Vec<String>| gs_desktop::login::LoginOptions {
            config_path: Some(dir.join("missing-appearance.json")), session_roots: Some(vec![sessions.clone()]),
            helper_command: Some(helper), displays_path: Some(dir.join("displays.json")), greetd_config_path: Some(greetd.clone()),
            passwd_path: Some(passwd.clone()), current_user: Some("zed".into()), ..Default::default()
        };
        let (test_host, page_host) = host(app);
        let page = gs_desktop::login::build_login_page(&page_host, options(helper.clone())).unwrap();
        show(&test_host, &page);
        let c = page.controller::<gs_desktop::login::LoginSettings>().unwrap();
        // Off as packaged; the signed-in user and the Tessel session are chosen.
        assert!(!c.autologin.is_active() && c.autologin.is_sensitive());
        assert_eq!(c.autologin_users.iter().map(|u| u.username.as_str()).collect::<Vec<_>>(), ["anna", "zed"]);
        assert_eq!(c.autologin_user.selected(), 1);
        assert_eq!(c.sessions[c.autologin_session.selected() as usize].ident, "tessel");
        assert!(!c.autologin_user.is_sensitive() && !c.autologin_session.is_sensitive() && !c.autologin_apply.is_sensitive());
        assert_eq!(c.autologin_status.text(), "");
        c.autologin.set_active(true);
        assert!(c.autologin_user.is_sensitive() && c.autologin_session.is_sensitive() && c.autologin_apply.is_sensitive());
        c.autologin_user.set_selected(0);
        // Refused by pkexec: the state stays off.
        std::fs::write(dir.join("fail"), "").unwrap();
        c.autologin_apply.emit_clicked();
        assert!(wait(|| !c.busy.get() && !c.autologin_status.text().is_empty()));
        assert_eq!(c.autologin_status.text(), "Not authorized");
        assert_eq!(*c.autologin_saved.borrow(), None);
        std::fs::remove_file(dir.join("fail")).unwrap();
        c.autologin_status.set_text("");
        c.autologin_apply.emit_clicked();
        assert!(wait(|| !c.busy.get() && !c.autologin_status.text().is_empty()));
        assert_eq!(c.autologin_status.text(), "Automatic sign-in is on. It applies the next time the computer starts.");
        assert_eq!(std::fs::read_to_string(dir.join("args")).unwrap().trim(), "/usr/local/lib/tessel/tessel-login-helper");
        let sent: Value = serde_json::from_str(&std::fs::read_to_string(&request).unwrap()).unwrap();
        assert_eq!(sent, json!({"autologin": {"user": "anna", "session": "tessel"}}));
        assert!(!c.autologin_apply.is_sensitive(), "nothing left to apply");
        assert_eq!(std::fs::read_to_string(&greetd).unwrap(), packaged, "only the helper writes greetd's configuration");
        // Off again sends null.
        c.autologin.set_active(false);
        assert!(c.autologin_apply.is_sensitive());
        c.autologin_status.set_text("");
        c.autologin_apply.emit_clicked();
        assert!(wait(|| !c.busy.get() && !c.autologin_status.text().is_empty()));
        assert_eq!(c.autologin_status.text(), "Automatic sign-in is off.");
        assert_eq!(std::fs::read_to_string(&request).unwrap(), "{\"autologin\": null}");
        for key in ["autologin", "autologin_user", "autologin_session"] {
            assert!(page.search_targets.borrow().contains_key(key), "{key}");
        }
        finish(&test_host, &page);
        // What the helper writes is shown as the current state when the page opens again.
        let other = c.sessions.iter().find(|s| s.ident == "other").unwrap().clone();
        let on = tessel_locking::login_autologin::with_autologin(&packaged, Some(&tessel_locking::login_autologin::AutoLogin {
            user: "anna".into(), command: tessel_locking::login_autologin::session_command(&other) })).unwrap();
        std::fs::write(&greetd, &on).unwrap();
        let (test_host, page_host) = host(app);
        let page = gs_desktop::login::build_login_page(&page_host, options(helper.clone())).unwrap();
        show(&test_host, &page);
        let c = page.controller::<gs_desktop::login::LoginSettings>().unwrap();
        assert!(c.autologin.is_active());
        assert_eq!(c.autologin_users[c.autologin_user.selected() as usize].username, "anna");
        assert_eq!(c.sessions[c.autologin_session.selected() as usize].ident, "other");
        assert_eq!(*c.autologin_saved.borrow(), Some(("anna".into(), "other".into())));
        assert!(!c.autologin_apply.is_sensitive());
        assert_eq!(c.autologin_status.text(), "");
        finish(&test_host, &page);
        // A command set by hand is shown as on, with a note; Apply rewrites it.
        std::fs::write(&greetd, format!("{packaged}\n[initial_session]\ncommand = \"sway\"\nuser = \"anna\"\n")).unwrap();
        let (test_host, page_host) = host(app);
        let page = gs_desktop::login::build_login_page(&page_host, options(helper.clone())).unwrap();
        show(&test_host, &page);
        let c = page.controller::<gs_desktop::login::LoginSettings>().unwrap();
        assert!(c.autologin.is_active() && c.autologin_apply.is_sensitive());
        assert_eq!(c.autologin_status.text(), "Automatic sign-in starts a session that is not installed or was set outside Settings.");
        assert_eq!(c.sessions[c.autologin_session.selected() as usize].ident, "tessel");
        finish(&test_host, &page);
        // Without Tessel Login's greetd configuration the switch cannot be used.
        std::fs::remove_file(&greetd).unwrap();
        let (test_host, page_host) = host(app);
        let page = gs_desktop::login::build_login_page(&page_host, options(helper)).unwrap();
        show(&test_host, &page);
        let c = page.controller::<gs_desktop::login::LoginSettings>().unwrap();
        assert!(!c.autologin.is_sensitive() && !c.autologin_apply.is_sensitive());
        assert_eq!(c.autologin_status.text(), format!("Automatic sign-in needs Tessel Login's greetd configuration, {}.", greetd.display()));
        finish(&test_host, &page);
        assert_eq!(std::fs::read(&lock_store).ok(), lock_before, "the lock screen's settings are not touched");
    });

    run("login_settings_automatic_sign_in_unlocks_the_keyring", || {
        let dir = scratch("login-autologin-keyring");
        let sessions = dir.join("sessions");
        std::fs::create_dir_all(&sessions).unwrap();
        std::fs::write(sessions.join("tessel.desktop"), "[Desktop Entry]\nName=Tessel\nExec=sh\nDesktopNames=Tessel;wlroots\n").unwrap();
        let passwd = dir.join("passwd");
        std::fs::write(&passwd, "anna:x:1000:1000:Anna Example:/home/anna:/bin/bash\nzed:x:1002:1002::/home/zed:/bin/zsh\n").unwrap();
        let greetd = dir.join("tessel-config.toml");
        let packaged = include_str!("../../../../packaging/defaults/etc/greetd/tessel-config.toml").to_owned();
        std::fs::write(&greetd, &packaged).unwrap();
        use std::os::unix::fs::PermissionsExt;
        let script = |name: &str, body: String| {
            let path = dir.join(name);
            std::fs::write(&path, body).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            path
        };
        // The fake pkexec records each request; the fake tessel-keyring checks the password ("right"),
        // prints a secret and makes or removes auto-unlock.json, as the real one does.
        let requests = dir.join("requests");
        let pkexec = script("pkexec", format!("#!/bin/sh\ncat >> '{0}/requests'\necho >> '{0}/requests'\n\
[ -e '{0}/fail' ] && {{ echo 'Not authorized' >&2; exit 1; }}\nexit 0\n", dir.display()));
        let unlock = dir.join("auto-unlock.json");
        let secret = "q83vEjRWeJC6zN7wESIzRFVmd4iZqrvM3e7/ABEiM0Q=";
        let keyring = script("tessel-keyring", format!("#!/bin/sh\necho \"$*\" >> '{0}/keyring-args'\ncase \"$1\" in\n\
--auto-unlock-enable) pw=$(cat > '{0}/typed'; cat '{0}/typed'); [ \"$pw\" = right ] || {{ echo 'wrong' >&2; exit 2; }}\n\
  echo '{{}}' > '{1}'; echo '{2}'; exit 0;;\n--auto-unlock-disable) rm -f '{1}'; exit 0;;\nesac\nexit 9\n",
                                                       dir.display(), unlock.display(), secret));
        let mut helper: Vec<String> = gs_desktop::login::HELPER_COMMAND.iter().map(|s| s.to_string()).collect();
        helper[0] = pkexec.to_string_lossy().into_owned();
        let options = || gs_desktop::login::LoginOptions {
            config_path: Some(dir.join("missing-appearance.json")), session_roots: Some(vec![sessions.clone()]),
            helper_command: Some(helper.clone()), displays_path: Some(dir.join("displays.json")), greetd_config_path: Some(greetd.clone()),
            passwd_path: Some(passwd.clone()), current_user: Some("zed".into()),
            keyring_command: Some(vec![keyring.to_string_lossy().into_owned()]), auto_unlock_path: Some(unlock.clone()),
            ..Default::default()
        };
        let last_request = || -> Value {
            let text = std::fs::read_to_string(&requests).unwrap();
            serde_json::from_str(text.trim_end().rsplit('\n').next().unwrap()).unwrap()
        };
        let (test_host, page_host) = host(app);
        let page = gs_desktop::login::build_login_page(&page_host, options()).unwrap();
        show(&test_host, &page);
        let c = page.controller::<gs_desktop::login::LoginSettings>().unwrap();
        // Off: no keyring line, no password.
        assert!(!c.autologin_keyring.is_visible() && !c.autologin_password_row.is_visible());
        c.autologin.set_active(true);
        assert_eq!(c.autologin_users[c.autologin_user.selected() as usize].username, "zed");
        assert!(c.autologin_password_row.is_visible() && c.autologin_keyring.is_visible());
        assert_eq!(c.autologin_keyring.text(), "Enter your password to unlock your keyring automatically too. Otherwise apps ask for it after signing in.");
        // A wrong password: only the keyring tool saw it, nothing was sent to pkexec.
        c.autologin_password.set_text("wrong");
        c.autologin_apply.emit_clicked();
        assert!(wait(|| !c.busy.get() && !c.autologin_status.text().is_empty()));
        assert_eq!(c.autologin_status.text(), "The password does not open your keyring.");
        assert!(!requests.exists() && !unlock.exists());
        assert_eq!(*c.autologin_saved.borrow(), None);
        // pkexec refused: the new unlock is removed again.
        std::fs::write(dir.join("fail"), "").unwrap();
        c.autologin_password.set_text("right");
        c.autologin_status.set_text("");
        c.autologin_apply.emit_clicked();
        assert!(wait(|| !c.busy.get() && !c.autologin_status.text().is_empty()));
        assert_eq!(c.autologin_status.text(), "Not authorized");
        assert!(!unlock.exists(), "no unlock left without its sealed copy");
        assert!(!c.keyring_ready.get() && c.autologin_password_row.is_visible());
        std::fs::remove_file(dir.join("fail")).unwrap();
        // Accepted: the secret, never the password, goes to the root helper.
        c.autologin_status.set_text("");
        c.autologin_apply.emit_clicked();
        assert!(wait(|| !c.busy.get() && !c.autologin_status.text().is_empty()));
        assert_eq!(c.autologin_status.text(), "Automatic sign-in is on. It applies the next time the computer starts.");
        assert_eq!(last_request(), json!({"autologin": {"user": "zed", "session": "tessel", "keyring_unlock": secret}}));
        assert!(!std::fs::read_to_string(&requests).unwrap().contains("right"), "the password is never sent to pkexec");
        assert_eq!(std::fs::read_to_string(dir.join("typed")).unwrap(), "right");
        assert!(unlock.exists() && c.keyring_ready.get());
        assert_eq!(c.autologin_keyring.text(), "Your keyring is unlocked automatically too.");
        assert!(!c.autologin_password_row.is_visible() && c.autologin_password.text().is_empty() && !c.autologin_apply.is_sensitive());
        // Another account: its keyring stays locked, ours is forgotten once applied.
        c.autologin_user.set_selected(0);
        assert_eq!(c.autologin_keyring.text(), "This account's keyring stays locked until its owner signs in and enters their password here.");
        assert!(!c.autologin_password_row.is_visible());
        c.autologin_status.set_text("");
        c.autologin_apply.emit_clicked();
        assert!(wait(|| !c.busy.get() && !c.autologin_status.text().is_empty()));
        assert_eq!(last_request(), json!({"autologin": {"user": "anna", "session": "tessel"}}));
        assert!(!unlock.exists() && !c.keyring_ready.get());
        // Back to this account without a password: on, keyring locked; then with it.
        c.autologin_user.set_selected(1);
        c.autologin_status.set_text("");
        c.autologin_apply.emit_clicked();
        assert!(wait(|| !c.busy.get() && !c.autologin_status.text().is_empty()));
        assert_eq!(last_request(), json!({"autologin": {"user": "zed", "session": "tessel"}}));
        assert!(!c.autologin_apply.is_sensitive());
        c.autologin_password.set_text("right");
        assert!(c.autologin_apply.is_sensitive(), "a typed password alone can be applied");
        c.autologin_status.set_text("");
        c.autologin_apply.emit_clicked();
        assert!(wait(|| !c.busy.get() && c.keyring_ready.get()));
        assert_eq!(last_request()["autologin"]["keyring_unlock"], json!(secret));
        // Off: null, and the unlock goes.
        c.autologin.set_active(false);
        assert!(!c.autologin_keyring.is_visible());
        c.autologin_status.set_text("");
        c.autologin_apply.emit_clicked();
        assert!(wait(|| !c.busy.get() && !c.autologin_status.text().is_empty()));
        assert_eq!(last_request(), json!({"autologin": null}));
        assert!(!unlock.exists() && !c.keyring_ready.get());
        finish(&test_host, &page);
        // Opening the page: on for this account with an unlock shows it ready; one left over
        // while automatic sign-in is off is removed.
        let on = tessel_locking::login_autologin::with_autologin(&packaged, Some(&tessel_locking::login_autologin::AutoLogin {
            user: "zed".into(), command: tessel_locking::login_autologin::session_command(&c.sessions[0]) })).unwrap();
        std::fs::write(&greetd, &on).unwrap();
        std::fs::write(&unlock, "{}").unwrap();
        let (test_host, page_host) = host(app);
        let page = gs_desktop::login::build_login_page(&page_host, options()).unwrap();
        show(&test_host, &page);
        let again = page.controller::<gs_desktop::login::LoginSettings>().unwrap();
        assert!(again.autologin.is_active() && again.keyring_ready.get() && unlock.exists());
        assert_eq!(again.autologin_keyring.text(), "Your keyring is unlocked automatically too.");
        finish(&test_host, &page);
        std::fs::write(&greetd, &packaged).unwrap();
        let (test_host, page_host) = host(app);
        let page = gs_desktop::login::build_login_page(&page_host, options()).unwrap();
        show(&test_host, &page);
        let again = page.controller::<gs_desktop::login::LoginSettings>().unwrap();
        assert!(!again.keyring_ready.get() && !unlock.exists());
        assert!(page.search_targets.borrow().contains_key("autologin_password"));
        finish(&test_host, &page);
    });
}

fn fake_tool(name: &str, body: &str) -> PathBuf {
    let bin = PathBuf::from(std::env::var("GS_FAKE_BIN").expect("GS_FAKE_BIN"));
    let path = bin.join(name);
    std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}

fn extra_tests(app: &gtk::Application) {
    run("lock_preview_starts_lock_screen_preview_through_systemd_run", || {
        let log = scratch("preview").join("calls");
        fake_tool("systemd-run", &format!("printf '%s\\n' \"$*\" >> '{}'", log.display()));
        let dir = scratch("lock-preview");
        let (test_host, host) = host(app);
        let settings = gs_desktop::lock::LockSettings::new(&host, gs_desktop::lock::LockOptions {
            store_path: Some(dir.join("lock.json")),
            power_factory: Some(Rc::new(|changed| Rc::new(FakePower { ready: Cell::new(false), state: RefCell::default(),
                calls: RefCell::default(), changed, closed: Cell::new(false) }) as Rc<dyn gs_desktop::lock::power::LockPower>)),
            assistant_detector: Some(Rc::new(|| false)), weather_location: Some(Rc::new(|| None)), ..Default::default() }).unwrap();
        assert_eq!(settings.power_status.text(), "Power management is unavailable in this session.");
        assert!(!settings.weather_options.is_visible());
        // Only the fakes count as installed, so tessel-lock is looked up on PATH.
        std::env::set_var("TESSEL_PROGRAM_DIR", std::env::var("GS_FAKE_BIN").expect("GS_FAKE_BIN"));
        settings.preview.emit_clicked();
        let started = wait(|| std::fs::read_to_string(&log).is_ok_and(|t| !t.is_empty()));
        std::env::remove_var("TESSEL_PROGRAM_DIR");
        assert!(started);
        assert_eq!(std::fs::read_to_string(&log).unwrap().trim(),
                   "--user --collect --quiet --property=Type=exec tessel-lock --preview");
        settings.close();
        test_host.window.destroy();
    });
    run("authentication_status_reads_the_polkitman_unit_state", || {
        let status = dock::AuthenticationStatus::new(Some(vec!["sh".into(), "-c".into(), "echo active".into()]));
        assert!(wait(|| status.status.text() == "Status: running"));
        let status = dock::AuthenticationStatus::new(Some(vec!["sh".into(), "-c".into(), "echo inactive".into()]));
        assert!(wait(|| status.status.text() == "Status: not running. Sign out and back in to start it."));
        let status = dock::AuthenticationStatus::new(Some(vec!["/nonexistent/systemctl".into()]));
        assert_eq!(status.status.text(), "Status: unknown");
        assert_eq!(dock::AUTHENTICATION_COMMAND, ["systemctl", "--user", "is-active", "tessel-auth.service"]);
    });
    run("interface_settings_drive_the_style_selector", || {
        let settings = gs_desktop::interface_settings().expect("org.gnome.desktop.interface color-scheme");
        settings.set_string("color-scheme", "default").unwrap();
        let (test_host, host) = host(app);
        let page = ThemeWallpaperPage::new(&host, ThemeOptions { bridge: Some(FakeBridge::new()), ..Default::default() }).unwrap();
        assert!(page.scheme_buttons["default"].is_active());
        page.scheme_buttons["prefer-dark"].set_active(true);
        assert_eq!(settings.string("color-scheme"), "prefer-dark");
        settings.set_string("color-scheme", "prefer-light").unwrap();
        settle(0.05);
        assert!(page.scheme_buttons["prefer-light"].is_active());
        page.close();
        test_host.window.destroy();
    });
}

// --------------------------------------------------------------- build_page

fn build_page_tests(app: &gtk::Application) {
    run("every_section_builds_in_the_private_session", || {
        // Fake services inside the private runtime dir only.
        let runtime = std::env::var("XDG_RUNTIME_DIR").unwrap();
        assert!(!runtime.starts_with("/run/user/1000/") || runtime.contains("/cbt/"), "private runtime only");
        let (test_host, host) = host(app);
        for section in gs_desktop::SECTIONS {
            match gs_desktop::build_page(section, &host) {
                Ok(page) => {
                    show(&test_host, &page);
                    page.activate();
                    settle(0.2);
                    page.deactivate();
                    assert!(page.can_close() || *section == "theme", "{section}");
                    page.close();
                }
                Err(error) => panic!("{section}: {error}"),
            }
        }
        assert!(gs_desktop::build_page("nope", &host).is_err());
        test_host.window.destroy();
    });
}

// ------------------------------------------------------------ day & night

/// Unix seconds of a UTC date and time.
fn utc(year: i32, month: i32, day: i32, hour: i32, minute: i32) -> i64 {
    glib::DateTime::from_utc(year, month, day, hour, minute, 0.0).unwrap().to_unix()
}

fn day_night_tests(app: &gtk::Application) {
    use gs_desktop::day_night::{build_day_night_page_with, DayNightOptions, DayNightPage};
    use tessel_shell::wallpaper_schedule::{load, Schedule};
    let fx = |dir: &Path, now: i64| {
        let (test_host, host) = host(app);
        let options = DayNightOptions { config_path: Some(dir.join("day-night.json")), weather_path: Some(dir.join("weather.json")),
                                        clock: Some(Rc::new(move || now)) };
        let page = build_day_night_page_with(Some(host), options);
        show(&test_host, &page);
        let controller = page.controller::<DayNightPage>().unwrap();
        (test_host, page, controller)
    };
    run("day_night_starts_off_and_saves_a_manual_location", || {
        let dir = scratch("day-night");
        let config = dir.join("day-night.json");
        // Anchorage, the winter solstice, 12:00 AKST.
        let (test_host, page, c) = fx(&dir, utc(2026, 12, 21, 21, 0));
        assert_eq!(c.selected_schedule(), Schedule::Off);
        assert!(!c.location_row.is_visible() && !c.times_row.is_visible() && !c.sun_times.is_visible());
        assert!(!config.exists(), "opening the page writes nothing");
        c.schedule.set_selected(1);
        settle(0.05);
        assert_eq!(load(&config).schedule, Schedule::Sun);
        // No location yet: the times are used and the page says so.
        assert!(c.location_row.is_visible() && c.times_row.is_visible());
        assert!(c.location_note.text().contains("Weather settings"), "{}", c.location_note.text());
        c.latitude.set_text("61.2181");
        c.longitude.set_text("-149,9003");
        c.longitude.emit_activate();
        settle(0.05);
        let saved = load(&config);
        assert_eq!((saved.latitude, saved.longitude), (Some(61.2181), Some(-149.9003)));
        assert!(!c.times_row.is_visible() && c.location_row.is_visible());
        let text = c.sun_times.text().to_string();
        assert!(text.contains("Today: sunrise") && text.contains("Now: day. Night starts"), "{text}");
        let path = screenshot("day-night-anchorage");
        println!("     screenshot {}", path.display());
        // A bad latitude is reported and not saved.
        c.latitude.set_text("95");
        c.latitude.emit_activate();
        settle(0.05);
        assert!(c.status.text().contains("Latitude"), "{}", c.status.text());
        assert_eq!(load(&config).latitude, Some(61.2181));
        c.latitude.set_text("61.2181");
        c.latitude.emit_activate();
        settle(0.05);
        assert_eq!(c.status.text(), "");
        // The slideshow decides the wallpaper while it is on, and the page says so.
        assert!(!c.slideshow_note.is_visible());
        std::fs::write(dir.join("slideshow.json"), r#"{"enabled": true}"#).unwrap();
        page.activate();
        assert!(c.slideshow_note.is_visible());
        settle(0.2);
        println!("     screenshot {}", screenshot("day-night-slideshow").display());
        std::fs::remove_file(dir.join("slideshow.json")).unwrap();
        page.activate();
        // Wallpapers and the style switch.
        c.set_wallpaper(true, Some("/usr/share/day.png".into()));
        c.set_wallpaper(false, Some("/usr/share/night.png".into()));
        assert_eq!(c.day.name.text(), "day.png");
        assert!(c.night.clear.is_sensitive());
        c.switch_style.set_active(false);
        settle(0.05);
        let saved = load(&config);
        assert_eq!((saved.day_wallpaper.as_deref(), saved.night_wallpaper.as_deref(), saved.switch_style),
                   (Some("/usr/share/day.png"), Some("/usr/share/night.png"), false));
        c.night.clear.emit_clicked();
        assert_eq!(load(&config).night_wallpaper, None);
        assert_eq!(c.night.name.text(), "Unchanged");
        // Search spotlights land on real controls.
        for key in ["daynight-schedule", "daynight-wallpapers", "daynight-style", "daynight-location", "daynight-times"] {
            assert!(page.search_targets.borrow().contains_key(key), "{key}");
        }
        finish(&test_host, &page);
    });
    run("day_night_follows_the_weather_location_through_the_polar_night", || {
        let dir = scratch("day-night-polar");
        std::fs::write(dir.join("weather.json"), r#"{"name": "Utqiagvik", "latitude": 71.2906, "longitude": -156.7886}"#).unwrap();
        std::fs::write(dir.join("day-night.json"), r#"{"schedule": "sun"}"#).unwrap();
        let (test_host, page, c) = fx(&dir, utc(2026, 12, 21, 21, 0));
        assert!(c.location_note.text().contains("Utqiagvik"), "{}", c.location_note.text());
        assert!(!c.location_row.is_visible() && !c.times_row.is_visible());
        let text = c.sun_times.text().to_string();
        assert!(text.contains("The sun does not rise today.") && text.contains("Now: night. Day starts"), "{text}");
        let path = screenshot("day-night-polar");
        println!("     screenshot {}", path.display());
        finish(&test_host, &page);
        // Midsummer there: day, the sun does not set.
        let (test_host, page, c) = fx(&dir, utc(2026, 6, 21, 21, 0));
        let text = c.sun_times.text().to_string();
        assert!(text.contains("The sun does not set today.") && text.contains("Now: day. Night starts"), "{text}");
        finish(&test_host, &page);
    });
    run("day_night_custom_times", || {
        let dir = scratch("day-night-custom");
        let (test_host, page, c) = fx(&dir, utc(2026, 12, 11, 12, 0));
        c.schedule.set_selected(2);
        settle(0.05);
        assert!(c.times_row.is_visible() && !c.location_row.is_visible() && !c.location_note.is_visible());
        c.day_starts.set_text("6:30");
        c.night_starts.set_text("25:00");
        c.night_starts.emit_activate();
        settle(0.05);
        assert!(c.status.text().contains("HH:MM"), "{}", c.status.text());
        c.night_starts.set_text("21:15");
        // Typing saves after a pause.
        assert!(wait(|| load(&dir.join("day-night.json")).night_starts == "21:15"));
        let saved = load(&dir.join("day-night.json"));
        assert_eq!((saved.schedule, saved.day_starts.as_str()), (Schedule::Custom, "06:30"));
        assert!(c.sun_times.text().starts_with("Now: "), "{}", c.sun_times.text());
        finish(&test_host, &page);
    });
}

// ------------------------------------------------------------- snap layouts

fn select_preset(group: &snap::SnapLayoutsGroup, preset: SnapPreset) {
    group.layout.set_selected(snap::PRESETS.iter().position(|p| *p == preset).unwrap() as u32);
}

fn saved_outputs(path: &Path) -> Value {
    serde_json::from_str::<Value>(&std::fs::read_to_string(path).unwrap()).unwrap()["outputs"].clone()
}

/// The page scrolled so the Snap layouts card is in view; grim of the whole session.
fn snap_screenshot(fx: &DockFx, name: &str) {
    let group = fx.dock.extra_controls().unwrap().snap_layouts.clone();
    let scrolled = group.widget.ancestor(gtk::ScrolledWindow::static_type()).and_downcast::<gtk::ScrolledWindow>().unwrap();
    GtkWindowExt::set_focus(&fx.host.window, None::<&gtk::Widget>);
    for _ in 0..3 {
        settle(0.3);
        let child = scrolled.child().unwrap();
        let point = group.widget.compute_point(&child, &gtk::graphene::Point::new(0.0, 0.0)).unwrap();
        // The viewport's coordinates already include the scroll offset.
        let adjustment = scrolled.vadjustment();
        adjustment.set_value(adjustment.value() + point.y() as f64 - 12.0);
    }
    settle(0.4);
    let path = screenshot(name);
    // SNAP_PROOF=<dir> keeps a copy outside the run's scratch tree.
    if let Some(proof) = std::env::var_os("SNAP_PROOF").map(PathBuf::from) {
        std::fs::create_dir_all(&proof).unwrap();
        std::fs::copy(&path, proof.join(format!("{name}.png"))).unwrap();
    }
}

/// grim of the whole session (the full-screen snap editor).
fn snap_screenshot_of_screen(name: &str) {
    settle(0.5);
    let path = screenshot(name);
    if let Some(proof) = std::env::var_os("SNAP_PROOF").map(PathBuf::from) {
        std::fs::create_dir_all(&proof).unwrap();
        std::fs::copy(&path, proof.join(format!("{name}.png"))).unwrap();
    }
}

fn snap_tests(app: &gtk::Application) {
    run("snap_layouts_group_lists_both_screens_and_writes_three_rows", || {
        let fx = dock_fx(app, "desktop", None);
        let group = fx.dock.extra_controls().unwrap().snap_layouts.clone();
        assert!(group.widget.is_visible());
        let names = dropdown_names(&group.screen);
        let outputs = connectors();
        assert_eq!(names.len(), 2, "{names:?}");
        assert!(names[1].starts_with(&outputs[1]), "{names:?} {outputs:?}");
        assert!(group.screen.is_visible() && group.screen_caption.is_visible());
        assert_eq!(dropdown_names(&group.layout), ["Halves (default)", "2 columns", "3 columns", "4 columns", "2 rows",
                                                   "3 rows", "2 × 2 grid", "3 × 2 grid", "Custom"]);
        assert_eq!(group.preset(), SnapPreset::Halves);
        assert!(fx.page.search_targets.borrow().contains_key("snap_layouts"));
        group.screen.set_selected(1);
        assert_eq!(group.editing().as_deref(), Some(outputs[1].as_str()));
        select_preset(&group, SnapPreset::Rows3);
        settle(0.1);
        assert_eq!(fx.snap_reloads.get(), 1);
        assert_eq!(saved_outputs(&fx.snap_config), json!({outputs[1].clone(): {"columns": [100], "rows": [33, 34, 33]}}));
        let rc = std::fs::read_to_string(&fx.rc).unwrap();
        let o = &outputs[1];
        let block = [
            "<!-- tessel snap layouts begin -->".to_owned(), "<regions>".into(),
            format!("  <region name=\"tessel-1-1\" output=\"{o}\" x=\"0%\" y=\"0%\" width=\"100%\" height=\"33%\"/>"),
            format!("  <region name=\"tessel-1-2\" output=\"{o}\" x=\"0%\" y=\"33%\" width=\"100%\" height=\"34%\"/>"),
            format!("  <region name=\"tessel-1-3\" output=\"{o}\" x=\"0%\" y=\"67%\" width=\"100%\" height=\"33%\"/>"),
            "</regions>".into(), "<!-- tessel snap layouts end -->".into()].join("\n");
        assert_eq!(rc, format!("<labwc_config><desktops number=\"4\"/>\n\n{block}\n</labwc_config>\n"));
        assert_eq!((group.columns.value_as_int(), group.rows.value_as_int()), (1, 3));
        assert_eq!(group.size_labels(), ["33%", "34%", "33%"]);
        assert_eq!(group.dividers().len(), 2);
        assert!(group.dividers().iter().all(|(axis, _, d)| *axis == Axis::Rows && d.is_focusable()));
        // The first screen keeps the default; switching back shows it.
        group.screen.set_selected(0);
        assert_eq!(group.preset(), SnapPreset::Halves);
        assert!(group.dividers().is_empty());
        group.screen.set_selected(1);
        assert_eq!(group.preset(), SnapPreset::Rows3);
        // Nothing changed: nothing written, no reload.
        group.apply_now();
        group.refresh();
        assert_eq!(fx.snap_reloads.get(), 1);
        assert_eq!(group.preset(), SnapPreset::Rows3);
        select_preset(&group, SnapPreset::Halves);
        settle(0.1);
        assert_eq!(fx.snap_reloads.get(), 2);
        assert_eq!(saved_outputs(&fx.snap_config), json!({}));
        let rc = std::fs::read_to_string(&fx.rc).unwrap();
        assert_eq!(rc, "<labwc_config><desktops number=\"4\"/>\n</labwc_config>\n");
        assert!(!group.error.is_visible());
        fx.done();
    });
    run("snap_layouts_dividers_and_spin_buttons_resize_the_areas", || {
        let fx = dock_fx(app, "desktop", None);
        let group = fx.dock.extra_controls().unwrap().snap_layouts.clone();
        group.columns.set_value(3.0);
        assert_eq!(group.preset(), SnapPreset::Columns3);
        assert_eq!(group.current().as_grid().unwrap().0, [33, 34, 33]);
        assert_eq!(fx.snap_reloads.get(), 1);
        // Keyboard moves wait for the debounce.
        assert!(group.move_divider(Axis::Columns, 0, 1));
        assert!(group.move_divider(Axis::Columns, 0, 1));
        assert!(group.has_pending());
        assert_eq!(group.current().as_grid().unwrap().0, [35, 32, 33]);
        assert_eq!(group.preset(), SnapPreset::Custom);
        assert_eq!(group.size_labels(), ["35%", "32%", "33%"]);
        assert_eq!(fx.snap_reloads.get(), 1);
        assert!(wait(|| !group.has_pending()));
        assert_eq!(fx.snap_reloads.get(), 2);
        assert_eq!(saved_outputs(&fx.snap_config)[connectors()[0].as_str()]["columns"], json!([35, 32, 33]));
        assert!(std::fs::read_to_string(&fx.rc).unwrap().contains("x=\"35%\" y=\"0%\" width=\"32%\""));
        // A mouse drag of the second divider far right stops at 10 %.
        assert!(group.drag_divider(Axis::Columns, 1, 2000.0));
        assert_eq!(group.current().as_grid().unwrap().0, [35, 55, 10]);
        assert_eq!(fx.snap_reloads.get(), 3);
        // A drag back to equal thirds is the preset again.
        let width = group.preview.width() as f64;
        assert!(width > 100.0);
        assert!(group.drag_divider(Axis::Columns, 1, -(width * 0.23)));
        assert!(group.drag_divider(Axis::Columns, 0, -(width * 0.02)));
        assert_eq!(group.current().as_grid().unwrap().0, [33, 34, 33]);
        assert_eq!(group.preset(), SnapPreset::Columns3);
        // A real key press on a focused divider.
        let (_, _, divider) = group.dividers()[0].clone();
        divider.grab_focus();
        assert!(!group.move_divider(Axis::Columns, 5, 1));
        group.rows.set_value(2.0);
        assert_eq!(group.preset(), SnapPreset::Grid3x2);
        assert_eq!(group.size_labels().len(), 6);
        assert_eq!(group.size_labels()[0], "33% × 50%");
        // Unwritable rc.xml: the JSON keeps the change and the error shows.
        std::fs::remove_file(&fx.rc).unwrap();
        std::fs::create_dir(&fx.rc).unwrap();
        select_preset(&group, SnapPreset::Rows2);
        assert!(group.error.is_visible());
        assert_eq!(saved_outputs(&fx.snap_config)[connectors()[0].as_str()]["rows"], json!([50, 50]));
        fx.done();
    });
    run("snap_layouts_editor_splits_areas_into_the_wide_centre_layout", || {
        let fx = dock_fx(app, "desktop", None);
        let group = fx.dock.extra_controls().unwrap().snap_layouts.clone();
        let output = connectors()[0].clone();
        // One area: the whole screen is chosen, so it can be split right away.
        assert_eq!(group.editor.selected(), Some(vec![]));
        assert!(group.editor.split_columns.is_sensitive() && !group.editor.remove.is_sensitive());
        group.editor.split_columns.emit_clicked();
        assert_eq!(group.preset(), SnapPreset::Columns2);
        assert_eq!(fx.snap_reloads.get(), 1);
        // 25 / 50 / 25: split the right half, then move the borders.
        group.editor.select(Some(vec![1]));
        group.editor.split_columns.emit_clicked();
        assert_eq!(group.current().as_grid().unwrap().0, [50, 25, 25]);
        assert!(group.move_divider(Axis::Columns, 0, -25));
        group.flush();
        assert_eq!(group.current().as_grid().unwrap().0, [25, 50, 25]);
        // Stack two areas on either side with the area buttons and the actions.
        let buttons = group.editor.zone_buttons();
        assert_eq!(buttons.len(), 3);
        buttons[0].1.emit_clicked();
        assert_eq!(group.editor.selected(), Some(vec![0]));
        assert!(group.editor.split_rows.is_sensitive() && group.editor.remove.is_sensitive());
        group.editor.split_rows.emit_clicked();
        assert_eq!(group.editor.selected(), Some(vec![0, 0]));
        let right = group.editor.zone_buttons().into_iter().find(|(path, _)| *path == vec![2]).unwrap();
        right.1.emit_clicked();
        group.editor.split_rows.emit_clicked();
        assert_eq!(group.preset(), SnapPreset::Custom);
        assert_eq!(group.choice(), SnapChoice::Custom);
        assert!(!group.columns.is_visible() && !group.rows.is_visible() && !group.columns_caption.is_visible());
        assert_eq!(group.size_labels(), ["25% × 50%", "25% × 50%", "50%", "25% × 50%", "25% × 50%"]);
        let dividers = group.dividers();
        assert_eq!(dividers.iter().map(|(axis, number, _)| (*axis, *number)).collect::<Vec<_>>(),
                   [(Axis::Columns, 0), (Axis::Columns, 1), (Axis::Rows, 0), (Axis::Rows, 1)]);
        assert!(dividers.iter().all(|(_, _, d)| d.is_focusable()));
        settle(0.2);
        // A border between stacked areas spans only its column.
        let (_, _, left_rows) = dividers[2].clone();
        let width = group.preview.width();
        assert!(width > 300 && left_rows.width() < width / 3, "{width} {}", left_rows.width());
        assert_eq!(saved_outputs(&fx.snap_config)[output.as_str()], json!({"zones": {"split": "columns", "sizes": [25, 50, 25],
            "children": [{"split": "rows", "sizes": [50, 50], "children": [{}, {}]}, {},
                         {"split": "rows", "sizes": [50, 50], "children": [{}, {}]}]}}));
        let rc = std::fs::read_to_string(&fx.rc).unwrap();
        assert_eq!(rc.matches("<region ").count(), 5, "{rc}");
        assert!(rc.contains(&format!("<region name=\"tessel-2\" output=\"{output}\" x=\"25%\" y=\"0%\" width=\"50%\" height=\"100%\"/>")));
        assert!(rc.contains(&format!("<region name=\"tessel-3-2\" output=\"{output}\" x=\"75%\" y=\"50%\" width=\"25%\" height=\"50%\"/>")));
        // Drag the left column's border up; the right one stays.
        let height = group.preview.height() as f64;
        assert!(group.drag_divider(Axis::Rows, 0, -height * 0.2));
        assert_eq!(group.size_labels(), ["25% × 30%", "25% × 70%", "50%", "25% × 50%", "25% × 50%"]);
        let reloads = fx.snap_reloads.get();
        // Remove the centre: the left column takes its place.
        let centre = group.editor.zone_buttons().into_iter().find(|(path, _)| *path == vec![1]).unwrap();
        centre.1.emit_clicked();
        group.editor.remove.emit_clicked();
        assert_eq!(fx.snap_reloads.get(), reloads + 1);
        assert_eq!(group.size_labels(), ["75% × 30%", "75% × 70%", "25% × 50%", "25% × 50%"]);
        assert_eq!(group.editor.selected(), Some(vec![0, 1]));
        // Back to a preset: Columns and Rows come back.
        select_preset(&group, SnapPreset::Grid2x2);
        assert!(group.columns.is_visible() && group.rows.is_visible());
        assert_eq!(group.dividers().len(), 2);
        assert!(!group.error.is_visible());
        fx.done();
    });
    run("snap_layouts_saved_layouts_are_offered_and_deleted", || {
        let fx = dock_fx(app, "desktop", None);
        let group = fx.dock.extra_controls().unwrap().snap_layouts.clone();
        assert!(!group.save.is_sensitive());
        select_preset(&group, SnapPreset::Columns3);
        group.editor.select(Some(vec![0]));
        group.editor.split_rows.emit_clicked();
        assert!(group.save.is_sensitive() && !group.delete_saved.is_visible());
        group.save.popup();
        settle(0.1);
        assert_eq!(group.save_name.text(), "");
        group.save_name.set_text("  Ultrawide  ");
        group.save_confirm.emit_clicked();
        settle(0.1);
        assert_eq!(group.choice(), SnapChoice::Saved("Ultrawide".into()));
        assert!(group.delete_saved.is_visible());
        let names = dropdown_names(&group.layout);
        assert_eq!(names[8..], ["Ultrawide".to_owned(), "Custom".into()], "{names:?}");
        let saved: Value = serde_json::from_str(&std::fs::read_to_string(&fx.snap_config).unwrap()).unwrap();
        assert_eq!(saved["layouts"][0]["name"], json!("Ultrawide"));
        assert_eq!(saved["layouts"][0]["zones"]["sizes"], json!([33, 34, 33]));
        let custom = group.current();
        // On another screen, the saved layout is one choice away.
        group.screen.set_selected(1);
        assert_eq!(group.preset(), SnapPreset::Halves);
        group.layout.set_selected(8);
        assert_eq!(group.current(), custom);
        assert_eq!(saved_outputs(&fx.snap_config)[connectors()[1].as_str()]["zones"]["sizes"], json!([33, 34, 33]));
        // Saving under the same name replaces it.
        assert!(group.move_divider(Axis::Columns, 0, 2));
        group.flush();
        assert_eq!(group.choice(), SnapChoice::Custom);
        assert!(group.save_layout("Ultrawide"));
        assert_eq!(dropdown_names(&group.layout).len(), 10);
        assert_eq!(group.choice(), SnapChoice::Saved("Ultrawide".into()));
        // Read again by a new page.
        group.refresh();
        assert_eq!(group.choice(), SnapChoice::Saved("Ultrawide".into()));
        group.delete_saved.emit_clicked();
        assert_eq!(dropdown_names(&group.layout).len(), 9);
        assert_eq!(group.choice(), SnapChoice::Custom);
        // The screen keeps its areas.
        assert_eq!(saved_outputs(&fx.snap_config)[connectors()[1].as_str()]["zones"]["sizes"], json!([35, 32, 33]));
        assert!(!group.save_layout(""));
        fx.done();
    });
    run("snap_layouts_edit_on_screen_covers_the_screen_and_edits_the_same_layout", || {
        let fx = dock_fx(app, "desktop", None);
        let group = fx.dock.extra_controls().unwrap().snap_layouts.clone();
        select_preset(&group, SnapPreset::Columns3);
        group.edit_on_screen.emit_clicked();
        let (window, editor, done) = group.screen_editor().expect("editor window");
        assert!(wait(|| window.is_fullscreen() && editor.area.width() > 600), "{} {}", window.is_fullscreen(), editor.area.width());
        let monitor = snap::display_monitor(&connectors()[0]).expect("monitor");
        assert_eq!((editor.area.width(), editor.area.height()), (monitor.geometry().width(), monitor.geometry().height()));
        assert_eq!(editor.size_labels(), ["33%", "34%", "33%"]);
        // A change there is the card's, and saved.
        editor.zone_buttons()[1].1.emit_clicked();
        editor.split_rows.emit_clicked();
        assert_eq!(group.current(), editor.layout());
        assert_eq!(group.size_labels(), ["33%", "34% × 50%", "34% × 50%", "33%"]);
        assert_eq!(saved_outputs(&fx.snap_config)[connectors()[0].as_str()]["zones"]["sizes"], json!([33, 34, 33]));
        // A drag of a border in pixels of the screen.
        let width = editor.area.width() as f64;
        assert!(editor.drag_divider(Axis::Columns, 0, -width * 0.08));
        assert_eq!(group.size_labels()[0], "25%");
        snap_screenshot_of_screen("snap-on-screen");
        // And the other way: the card's change shows there.
        assert!(group.move_divider(Axis::Columns, 1, 1));
        assert_eq!(editor.layout(), group.current());
        done.emit_clicked();
        assert!(wait(|| group.screen_editor().is_none()));
        assert!(!group.has_pending());
        assert_eq!(group.editor.selected(), Some(vec![1, 0]));
        // Escape closes it too.
        let window = group.open_on_screen().unwrap();
        assert!(wait(|| window.is_visible()));
        window.close();
        assert!(wait(|| group.screen_editor().is_none()));
        fx.done();
    });
    run("snap_layouts_note_follows_window_tiling_and_a_single_screen_hides_the_choice", || {
        let one: snap::ScreenList = Rc::new(|| vec![snap::Screen { connector: "DP-2".into(), label: "DP-2".into(), width: 1080, height: 1920 }]);
        let fx = dock_fx_with(app, "desktop", None, Some(one));
        let extra = fx.dock.extra_controls().unwrap();
        let group = extra.snap_layouts.clone();
        assert!(!group.screen.is_visible() && !group.screen_caption.is_visible());
        assert_eq!(group.tiling_note.is_visible(), extra.tiling.enabled_switch().is_active());
        assert!(group.preview.content_height() > group.preview.content_width());
        select_preset(&group, SnapPreset::Columns2);
        assert_eq!(saved_outputs(&fx.snap_config), json!({"DP-2": {"columns": [50, 50], "rows": [100]}}));
        fx.done();
    });
    run("snap_layouts_screenshots", || {
        let dark = std::env::var("SNAP_DARK").is_ok_and(|v| v == "1");
        if let Some(settings) = gtk::Settings::default() {
            settings.set_gtk_application_prefer_dark_theme(dark);
        }
        let suffix = format!("{}{}", if dark { "dark" } else { "light" },
                             std::env::var("LANGUAGE").map(|l| format!("-{l}")).unwrap_or_default());
        let screens: snap::ScreenList = Rc::new(|| vec![
            snap::Screen { connector: "HDMI-A-1".into(), label: "HDMI-A-1 · Wide monitor".into(), width: 2560, height: 1440 },
            snap::Screen { connector: "DP-2".into(), label: "DP-2 · Rotated monitor".into(), width: 1080, height: 1920 },
            snap::Screen { connector: "DP-3".into(), label: "DP-3 · Super-ultrawide monitor".into(), width: 7680, height: 2160 }]);
        let fx = dock_fx_with(app, "desktop", None, Some(screens));
        let _style = gs_base::style::install(&fx.host.window);
        fx.host.window.set_default_size(900, 760);
        let group = fx.dock.extra_controls().unwrap().snap_layouts.clone();
        select_preset(&group, SnapPreset::Columns3);
        snap_screenshot(&fx, &format!("snap-landscape-{suffix}"));
        group.screen.set_selected(1);
        select_preset(&group, SnapPreset::Rows3);
        assert!(group.move_divider(Axis::Rows, 0, 7));
        snap_screenshot(&fx, &format!("snap-portrait-{suffix}"));
        group.screen.set_selected(2);
        assert_eq!(group.preview.content_width(), 533);
        select_preset(&group, SnapPreset::Columns3);
        assert!(group.move_divider(Axis::Columns, 0, -8));
        assert!(group.move_divider(Axis::Columns, 1, 8));
        group.flush();
        for path in [vec![0], vec![2]] {
            group.editor.select(Some(path));
            group.editor.split_rows.emit_clicked();
        }
        group.editor.select(Some(vec![1]));
        snap_screenshot(&fx, &format!("snap-ultrawide-{suffix}"));
        fx.done();
    });
}

// --------------------------------------------------------- window positions

fn open_window(app_id: &str, output: &str, place: (i64, i64, i64, i64), maximized: bool) -> Value {
    json!({"id": 7, "active": true, "tiled": false, "visible": true, "output": 1, "x": 0, "y": 0, "width": place.2,
           "height": place.3, "fullscreen": false, "minimized": false, "app_id": app_id, "title": format!("{app_id} – main window"),
           "type_normal": true, "output_name": output, "maximized": maximized,
           "place": {"x": place.0, "y": place.1, "width": place.2, "height": place.3}})
}

fn set_windows(fx: &DockFx, windows: Vec<Value>) {
    *fx.reply.lock().unwrap() = Ok(json!({"version": 1, "ready": true, "positions_supported": true, "windows": windows}));
}

fn saved_positions(path: &Path) -> Value {
    serde_json::from_str::<Value>(&std::fs::read_to_string(path).unwrap()).unwrap()["positions"].clone()
}

fn choose(group: &positions::WindowPositionsGroup, app_id: &str) {
    let choices = group.choices();
    let (_, button) = choices.iter().find(|(w, _)| w.app_id == app_id).unwrap_or_else(|| panic!("{app_id} not offered"));
    button.emit_clicked();
}

/// The page scrolled so the Window positions card is in view; grim of the session.
fn positions_screenshot(fx: &DockFx, name: &str) -> PathBuf {
    positions_screenshot_of(fx, &fx.dock.extra_controls().unwrap().window_positions.widget.clone(), name)
}

/// The page scrolled to `card`.
fn positions_screenshot_of(fx: &DockFx, card: &gtk::Box, name: &str) -> PathBuf {
    let scrolled = card.ancestor(gtk::ScrolledWindow::static_type()).and_downcast::<gtk::ScrolledWindow>().unwrap();
    GtkWindowExt::set_focus(&fx.host.window, None::<&gtk::Widget>);
    for _ in 0..3 {
        settle(0.3);
        let child = scrolled.child().unwrap();
        let point = card.compute_point(&child, &gtk::graphene::Point::new(0.0, 0.0)).unwrap();
        let adjustment = scrolled.vadjustment();
        adjustment.set_value(adjustment.value() + point.y() as f64 - 12.0);
    }
    settle(0.4);
    let path = screenshot(name);
    // A second argument keeps a copy outside the run's scratch tree.
    if let Some(proof) = std::env::args().nth(2).map(PathBuf::from) {
        std::fs::create_dir_all(&proof).unwrap();
        std::fs::copy(&path, proof.join(format!("{name}.png"))).unwrap();
    }
    println!("screenshot {}", path.display());
    path
}

/// Moves tessel-wc's control socket aside for a fake one; puts it back when dropped.
struct FakeSocket {
    path: PathBuf,
    aside: PathBuf,
    stop: Arc<std::sync::atomic::AtomicBool>,
    thread: Option<std::thread::JoinHandle<usize>>,
}

impl FakeSocket {
    fn start(reply: Value) -> Self {
        let runtime = std::env::var("XDG_RUNTIME_DIR").unwrap();
        assert!(runtime != "/run/user/1000" && runtime.starts_with(root().to_str().unwrap()), "private session only");
        let display = std::env::var("WAYLAND_DISPLAY").unwrap();
        let path = Path::new(&runtime).join(format!("tessel-tiling-{display}.sock"));
        let aside = Path::new(&runtime).join("tiling-aside.sock");
        if path.exists() {
            std::fs::rename(&path, &aside).unwrap();
        }
        let server = std::os::unix::net::UnixDatagram::bind(&path).unwrap();
        server.set_read_timeout(Some(Duration::from_millis(50))).unwrap();
        let stop: Arc<std::sync::atomic::AtomicBool> = Arc::default();
        let flag = stop.clone();
        let thread = std::thread::spawn(move || {
            let (mut buffer, mut answered) = ([0u8; 512], 0);
            while !flag.load(std::sync::atomic::Ordering::SeqCst) {
                let Ok((length, peer)) = server.recv_from(&mut buffer) else { continue };
                assert_eq!(&buffer[..length], b"windows");
                if let Some(peer) = peer.as_pathname() {
                    let _ = server.send_to(reply.to_string().as_bytes(), peer);
                    answered += 1;
                }
            }
            answered
        });
        Self { path, aside, stop, thread: Some(thread) }
    }

    fn answered(mut self) -> usize {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        self.thread.take().unwrap().join().unwrap()
    }
}

impl Drop for FakeSocket {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        let _ = std::fs::remove_file(&self.path);
        if self.aside.exists() {
            let _ = std::fs::rename(&self.aside, &self.path);
        }
    }
}

fn position_tests(app: &gtk::Application) {
    run("window_positions_group_follows_snap_layouts_and_starts_empty", || {
        let fx = dock_fx(app, "desktop", None);
        let extra = fx.dock.extra_controls().unwrap();
        let group = extra.window_positions.clone();
        assert!(group.widget.is_visible());
        assert_eq!(extra.snap_layouts.widget.next_sibling().as_ref(), Some(group.widget.upcast_ref::<gtk::Widget>()));
        assert!(group.empty.is_visible() && group.rows().is_empty() && !group.picker_open());
        assert_eq!(group.add.label().as_deref(), Some("Add a window…"));
        assert!(fx.page.search_targets.borrow().contains_key("window_positions"));
        assert!(!group.status.is_visible() && !group.error.is_visible());
        assert!(!fx.positions_config.exists());
        // An empty answer is no windows to add.
        group.add.emit_clicked();
        assert!(group.picker_open() && group.choices().is_empty() && !group.add.is_sensitive());
        assert_eq!(group.status.text(), "No open windows to add. Open the app and place its window first.");
        group.cancel.emit_clicked();
        assert!(!group.picker_open() && !group.status.is_visible() && group.add.is_sensitive());
        assert_eq!(fx.positions_reloads.get(), 0);
        fx.done();
    });
    run("window_positions_add_replace_update_and_remove", || {
        let fx = dock_fx(app, "desktop", None);
        let group = fx.dock.extra_controls().unwrap().window_positions.clone();
        let outputs = connectors();
        let second = outputs[1].clone();
        set_windows(&fx, vec![open_window("discord", &second, (620, 40, 900, 1300), false),
                              open_window("org.tessel.GlobalSettings.DesktopTests", &second, (0, 0, 1100, 800), false),
                              open_window("org.tessel.GlobalSettings", &second, (0, 0, 1100, 800), false),
                              open_window("firefox", &outputs[0], (0, 0, 1280, 1000), true)]);
        group.open_picker();
        // Global Settings' own windows are not offered.
        assert_eq!(group.choices().iter().map(|(w, _)| w.app_id.clone()).collect::<Vec<_>>(), ["discord", "firefox"]);
        assert!(!group.status.is_visible());
        choose(&group, "discord");
        assert!(!group.picker_open());
        assert_eq!(fx.positions_reloads.get(), 1);
        assert_eq!(saved_positions(&fx.positions_config), json!([{"app_id": "discord", "name": "Discord", "output": second,
            "x": 620, "y": 40, "width": 900, "height": 1300, "maximized": false}]));
        let block = format!("<!-- tessel window positions begin -->\n<windowRules>\n  \
            <windowRule identifier=\"discord\" type=\"normal\" matchOnce=\"true\">\n    \
            <action name=\"PlaceOnOutput\" output=\"{second}\" x=\"620\" y=\"40\" width=\"900\" height=\"1300\" maximized=\"no\"/>\n  \
            </windowRule>\n</windowRules>\n<!-- tessel window positions end -->");
        assert_eq!(std::fs::read_to_string(&fx.rc).unwrap(), format!("<labwc_config><desktops number=\"4\"/>\n\n{block}\n</labwc_config>\n"));
        let rows = group.rows();
        assert_eq!(rows.len(), 1);
        assert!(!group.empty.is_visible());
        assert_eq!(rows[0].name.text(), "Discord");
        let detail = rows[0].detail.text().to_string();
        assert!(detail.starts_with(&second) && detail.ends_with(", 900 × 1300"), "{detail}");
        assert!(!rows[0].note.is_visible() && rows[0].update.is_visible() && rows[0].remove.is_visible());
        // A second add of the same app replaces its entry.
        set_windows(&fx, vec![open_window("discord", &second, (10, 20, 800, 600), false),
                              open_window("firefox", &outputs[0], (0, 0, 1280, 1000), true)]);
        group.add.emit_clicked();
        choose(&group, "discord");
        assert_eq!(fx.positions_reloads.get(), 2);
        let saved = saved_positions(&fx.positions_config);
        assert_eq!(saved.as_array().unwrap().len(), 1);
        assert_eq!((saved[0]["x"].clone(), saved[0]["width"].clone()), (json!(10), json!(800)));
        // A maximized window; then Firefox's saved monitor goes away.
        group.add.emit_clicked();
        choose(&group, "firefox");
        let saved = saved_positions(&fx.positions_config);
        assert_eq!(saved[1], json!({"app_id": "firefox", "name": "Firefox", "output": outputs[0], "x": 0, "y": 0,
                                    "width": 1280, "height": 1000, "maximized": true}));
        assert!(std::fs::read_to_string(&fx.rc).unwrap().contains("width=\"1280\" height=\"1000\" maximized=\"yes\"/>"));
        let mut edited = positions::WindowPositions::load(&fx.positions_config);
        edited.positions[1].output = "DP-9".into();
        edited.save(&fx.positions_config).unwrap();
        set_windows(&fx, vec![open_window("discord", &second, (300, 400, 700, 500), false)]);
        group.refresh();
        let rows = group.rows();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1].detail.text(), "DP-9, maximized");
        assert!(rows[1].note.is_visible());
        assert_eq!(rows[1].note.text(), "This screen is not connected now. The position is kept for when it is back.");
        // Only an app with an open window can be updated.
        assert!(rows[0].update.is_visible() && !rows[1].update.is_visible());
        let reloads = fx.positions_reloads.get();
        rows[0].update.emit_clicked();
        assert_eq!(fx.positions_reloads.get(), reloads + 1);
        let saved = saved_positions(&fx.positions_config);
        assert_eq!((saved[0]["x"].clone(), saved[0]["y"].clone(), saved[0]["width"].clone()), (json!(300), json!(400), json!(700)));
        assert_eq!(saved[1]["output"], json!("DP-9"));
        // The window closed since the last read: Update says so and saves nothing.
        set_windows(&fx, vec![]);
        group.rows()[0].update.emit_clicked();
        assert!(group.error.is_visible());
        assert_eq!(group.error.text(), "Discord has no open window now.");
        assert!(!group.rows()[0].update.is_visible());
        assert_eq!(fx.positions_reloads.get(), reloads + 1);
        // Remove both: the block goes, the rest of rc.xml stays.
        group.rows()[0].remove.emit_clicked();
        assert_eq!(saved_positions(&fx.positions_config).as_array().unwrap().len(), 1);
        assert!(!group.error.is_visible());
        group.rows()[0].remove.emit_clicked();
        assert_eq!(saved_positions(&fx.positions_config), json!([]));
        assert_eq!(std::fs::read_to_string(&fx.rc).unwrap(), "<labwc_config><desktops number=\"4\"/>\n</labwc_config>\n");
        assert_eq!(fx.positions_reloads.get(), reloads + 3);
        assert!(group.rows().is_empty() && group.empty.is_visible());
        assert!(!group.remove("discord"));
        fx.done();
    });
    run("window_positions_older_labwc_and_no_compositor", || {
        let fx = dock_fx(app, "desktop", None);
        let group = fx.dock.extra_controls().unwrap().window_positions.clone();
        *fx.reply.lock().unwrap() = Ok(json!({"version": 1, "ready": true, "windows": [{"id": 1, "x": 0, "y": 0, "width": 9, "height": 9}]}));
        group.refresh();
        assert_eq!(group.windows(), Some(Windows::Unsupported));
        assert!(group.status.is_visible());
        assert_eq!(group.status.text(), "Window positions need a newer tessel-wc; after updating it, sign out and back in.");
        group.open_picker();
        assert!(group.choices().is_empty() && group.status.is_visible());
        group.close_picker();
        assert!(group.status.is_visible());
        *fx.reply.lock().unwrap() = Err("Tiling requires a tessel-wc Wayland session.".into());
        group.open_picker();
        assert_eq!(group.status.text(), "Could not read the open windows: Tiling requires a tessel-wc Wayland session.");
        group.close_picker();
        assert!(!group.status.is_visible());
        assert!(!fx.positions_config.exists());
        fx.done();
    });
    run("window_positions_failure_keeps_the_previous_state", || {
        let fx = dock_fx(app, "desktop", None);
        let group = fx.dock.extra_controls().unwrap().window_positions.clone();
        let second = connectors()[1].clone();
        set_windows(&fx, vec![open_window("discord", &second, (1, 2, 300, 400), false)]);
        group.open_picker();
        choose(&group, "discord");
        let before = std::fs::read_to_string(&fx.positions_config).unwrap();
        set_windows(&fx, vec![open_window("discord", &second, (5, 6, 700, 800), false),
                              open_window("firefox", &second, (0, 0, 640, 480), false)]);
        std::fs::remove_file(&fx.rc).unwrap();
        std::fs::create_dir(&fx.rc).unwrap();
        group.open_picker();
        choose(&group, "firefox");
        assert!(group.error.is_visible() && group.error.text().starts_with("Could not apply the window positions: "));
        assert!(group.picker_open());
        assert_eq!(std::fs::read_to_string(&fx.positions_config).unwrap(), before);
        assert_eq!(group.rows().len(), 1);
        assert!(!group.remove("discord"));
        assert_eq!(std::fs::read_to_string(&fx.positions_config).unwrap(), before);
        assert_eq!(group.saved().positions.len(), 1);
        // A failed reload keeps the written change and says so.
        std::fs::remove_dir(&fx.rc).unwrap();
        std::fs::write(&fx.rc, "<labwc_config/>\n").unwrap();
        fx.positions_fail.set(true);
        choose(&group, "firefox");
        assert!(group.error.is_visible() && group.error.text().contains("tessel-wc did not reload rc.xml: no compositor"));
        assert_eq!(group.saved().positions.len(), 2);
        assert_eq!(saved_positions(&fx.positions_config).as_array().unwrap().len(), 2);
        assert!(std::fs::read_to_string(&fx.rc).unwrap().contains("identifier=\"firefox\""));
        fx.done();
    });
    run("window_positions_read_off_the_main_loop_from_a_fake_socket", || {
        let fx = dock_fx_positions(app, "desktop", None, None,
                                   PositionsSetup { windows: Some(positions::socket_source()), runner: Some(Runner::Thread), ..Default::default() });
        let group = fx.dock.extra_controls().unwrap().window_positions.clone();
        // The private tessel-wc's own answer: an older tessel-wc is unsupported; a newer one lists windows.
        assert!(wait(|| group.windows().is_some() && !group.is_loading()), "no answer");
        match group.windows().unwrap() {
            Windows::Unsupported => assert!(group.status.is_visible()),
            Windows::Open(open) => assert!(open.iter().all(|w| !w.app_id.starts_with("org.tessel.GlobalSettings"))),
            Windows::Unavailable(error) => panic!("{error}"),
        }
        let socket = FakeSocket::start(json!({"version": 1, "ready": true, "compositor_pid": 1, "enabled": false,
            "positions_supported": true, "error": "",
            "windows": [open_window("discord", &connectors()[1], (1620, 40, 900, 1300), false)]}));
        group.open_picker();
        assert!(wait(|| group.choices().len() == 1), "{:?}", group.windows());
        assert!(!group.status.is_visible());
        choose(&group, "discord");
        assert_eq!(saved_positions(&fx.positions_config)[0]["x"], json!(1620));
        assert!(socket.answered() >= 1);
        fx.done();
    });
    run("window_options_are_read_from_rc_xml_and_written_there", || {
        let fx = dock_fx(app, "desktop", None);
        let group = fx.dock.extra_controls().unwrap().window_options.clone();
        let read = || std::fs::read_to_string(&fx.rc).unwrap_or_default();
        std::fs::write(&fx.rc, "<labwc_config>\n  <!-- mine -->\n  <mouse>\n    <default/>\n  </mouse>\n</labwc_config>\n").unwrap();
        fx.page.activate();
        assert_eq!(group.shown(), Default::default());
        assert!(group.above.is_sensitive() && group.middle.is_sensitive() && !group.own_binding.is_visible());
        group.above.set_active(true);
        group.desk.set_active(true);
        group.middle.set_selected(1);
        group.stealing.set_active(true);
        let text = read();
        assert!(text.contains("<!-- mine -->") && text.contains("<layout>icon:desk,above,iconify,max,close</layout>")
            && text.contains("<focusStealingPrevention>yes") && text.contains("button=\"Middle\""), "{text}");
        assert!(!group.error.is_visible() && !group.is_busy(), "{}", group.error.text());
        let path = positions_screenshot_of(&fx, &group.widget, "window-options");
        assert!(path.is_file());
        for switch in [&group.above, &group.desk, &group.stealing] {
            switch.set_active(false);
        }
        group.middle.set_selected(0);
        assert!(!read().contains("Middle") && !read().contains("focusStealingPrevention"), "{}", read());
        // A binding of the user's own is shown, not replaced.
        std::fs::write(&fx.rc, "<labwc_config><mouse><default/><context name=\"Title\"><mousebind button=\"Middle\" action=\"Click\"><action name=\"Lower\"/></mousebind></context></mouse></labwc_config>").unwrap();
        fx.page.activate();
        assert!(group.own_binding.is_visible() && !group.middle.is_sensitive() && group.above.is_sensitive());
        // A file that cannot be read is not written either.
        std::fs::write(&fx.rc, "<labwc_config><mouse>").unwrap();
        fx.page.activate();
        assert!(group.error.is_visible() && !group.above.is_sensitive());
        fx.done();
    });
    run("window_switcher_previews_are_saved_for_the_shell_and_activities_is_explained", || {
        let fx = dock_fx(app, "desktop", None);
        let group = fx.dock.extra_controls().unwrap().window_switcher.clone();
        let path = fx.dir.join("tessel/shell/switcher.json");
        // Off by default, with no file written by looking.
        assert!(!group.previews.is_active() && !path.exists());
        group.previews.set_active(true);
        assert!(tessel_shell::switcher::config::load(&path).window_previews);
        assert!(!group.error.is_visible());
        // Written elsewhere (by hand): the page shows it when it is opened again.
        std::fs::write(&path, "{\"window_previews\": false, \"later\": 1}").unwrap();
        fx.page.activate();
        assert!(!group.previews.is_active());
        group.previews.set_active(true);
        let saved: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(saved, json!({"window_previews": true, "later": 1}));
        // Activities and its key are described on the card; search finds both rows.
        assert!(group.activities.text().contains("Super+Shift+W") && group.activities.text().contains("Activities"));
        for name in ["window_previews", "activities_overview"] {
            assert!(fx.page.search_targets.borrow().contains_key(name), "{name}");
        }
        let shot = positions_screenshot_of(&fx, &group.widget, "window-switcher");
        assert!(shot.is_file());
        fx.done();
    });
    run("window_positions_screenshots", || {
        let dark = std::env::var("SNAP_DARK").is_ok_and(|v| v == "1") || std::env::args().nth(3).as_deref() == Some("dark");
        if let Some(settings) = gtk::Settings::default() {
            settings.set_gtk_application_prefer_dark_theme(dark);
        }
        let suffix = if dark { "dark" } else { "light" };
        let screens: snap::ScreenList = Rc::new(|| vec![
            snap::Screen { connector: "DP-1".into(), label: "DP-1 · Dell U2723QE".into(), width: 3840, height: 2160 },
            snap::Screen { connector: "DP-2".into(), label: "DP-2 · Rotated monitor".into(), width: 1440, height: 2560 }]);
        let fx = dock_fx_positions(app, "desktop", None, None, PositionsSetup { screens: Some(screens), ..Default::default() });
        let _style = gs_base::style::install(&fx.host.window);
        fx.host.window.set_default_size(900, 760);
        let group = fx.dock.extra_controls().unwrap().window_positions.clone();
        set_windows(&fx, vec![open_window("discord", "DP-2", (620, 40, 900, 1300), false),
                              open_window("firefox", "HDMI-A-1", (0, 0, 1280, 1000), true)]);
        group.open_picker();
        choose(&group, "discord");
        group.open_picker();
        choose(&group, "firefox");
        let mut list = vec![open_window("discord", "DP-2", (620, 40, 900, 1300), false),
                            open_window("firefox", "DP-1", (100, 80, 1600, 1000), false)];
        list[1]["title"] = json!("Twitch – Mozilla Firefox");
        list[0]["title"] = json!("#general | Friends – Discord");
        set_windows(&fx, list);
        group.refresh();
        assert_eq!(group.rows().len(), 2);
        positions_screenshot(&fx, &format!("window-positions-saved-{suffix}"));
        group.open_picker();
        assert_eq!(group.choices().len(), 2);
        positions_screenshot(&fx, &format!("window-positions-picker-{suffix}"));
        fx.done();
    });
}

// ---------------------------------------------------------- workspace rules

fn rule_choice(group: &rules::WorkspaceRulesGroup, app_id: &str) -> gtk::Button {
    let choices = group.choices();
    let (_, button) = choices.iter().find(|(c, _)| c.app_id == app_id).unwrap_or_else(|| panic!("{app_id} not offered"));
    button.clone()
}

fn saved_rules(path: &Path) -> Value {
    serde_json::from_str::<Value>(&std::fs::read_to_string(path).unwrap()).unwrap()["rules"].clone()
}

/// An app's window in the nested tessel-wc's `windows` reply.
fn nested_window(app_id: &str, title: &str) -> Option<Value> {
    let reply = tessel_tiling::client::request("windows").ok()?;
    reply.get("windows")?.as_array()?.iter().find(|w| {
        w["app_id"].as_str().is_some_and(|a| a.eq_ignore_ascii_case(app_id)) && w["title"].as_str().is_some_and(|t| t.contains(title))
    }).cloned()
}

/// Restores the nested session's rc.xml and the fake tessel-wc, and ends the clients.
struct NestedRules {
    rc: PathBuf,
    original: Option<Vec<u8>>,
    fake: PathBuf,
    fake_before: Vec<u8>,
    clients: RefCell<Vec<std::process::Child>>,
}

impl NestedRules {
    /// A window of this test binary (client mode) with `app_id` and `title`, on `backend`.
    fn client(&self, app_id: &str, title: &str, backend: &str) -> Value {
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .env("GS_RULES_CLIENT", app_id).env("GS_RULES_TITLE", title).env("GDK_BACKEND", backend)
            .stdout(std::process::Stdio::null()).spawn().unwrap();
        self.clients.borrow_mut().push(child);
        let end = Instant::now() + Duration::from_secs(20);
        while Instant::now() < end {
            settle(0.1);
            if let Some(window) = nested_window(app_id, title) {
                settle(0.3);
                return nested_window(app_id, title).unwrap_or(window);
            }
        }
        panic!("no {backend} window {app_id} – {title}");
    }
}

impl Drop for NestedRules {
    fn drop(&mut self) {
        for mut child in self.clients.borrow_mut().drain(..) {
            let _ = child.kill();
            let _ = child.wait();
        }
        match &self.original {
            Some(data) => std::fs::write(&self.rc, data).unwrap(),
            None => {
                let _ = std::fs::remove_file(&self.rc);
            }
        }
        let _ = tessel_displays::labwc::reconfigure_labwc();
        std::fs::write(&self.fake, &self.fake_before).unwrap();
        settle(0.5);
    }
}

fn rule_tests(app: &gtk::Application) {
    run("workspace_rules_card_follows_workspaces_and_starts_empty", || {
        let fx = dock_fx(app, "desktop", None);
        let extra = fx.dock.extra_controls().unwrap();
        let group = extra.workspace_rules.clone();
        assert!(group.widget.is_visible());
        assert_eq!(extra.workspace.widget().next_sibling().as_ref(), Some(group.widget.upcast_ref::<gtk::Widget>()));
        assert!(fx.page.search_targets.borrow().contains_key("workspace_rules"));
        assert!(group.empty.is_visible() && group.rows().is_empty() && !group.editor_open());
        assert_eq!(group.add.label().as_deref(), Some("Add a rule…"));
        assert!(!group.status.is_visible() && !group.error.is_visible());
        group.add.emit_clicked();
        assert!(group.editor_open() && !group.add.is_sensitive() && !group.save.is_sensitive());
        // The fixture's rc.xml has four workspaces; a new rule starts on the second.
        assert_eq!(group.workspace_labels(), ["Workspace 1", "Workspace 2", "Workspace 3", "Workspace 4"]);
        assert_eq!(group.workspace.selected(), 1);
        assert_eq!(group.choices().iter().map(|(c, _)| c.app_id.clone()).collect::<Vec<_>>(), ["firefox", "steam"]);
        assert_eq!(group.chosen.text(), "No app chosen.");
        group.cancel.emit_clicked();
        assert!(!group.editor_open() && group.add.is_sensitive());
        assert!(!fx.rules_config.exists());
        assert_eq!(fx.rules_reloads.get(), 0);
        fx.done();
    });
    run("workspace_rules_add_edit_and_remove", || {
        let fx = dock_fx(app, "desktop", None);
        let group = fx.dock.extra_controls().unwrap().workspace_rules.clone();
        let second = connectors()[0].clone();
        set_windows(&fx, vec![open_window("discord", &second, (0, 0, 900, 700), false),
                              open_window("org.tessel.GlobalSettings", &second, (0, 0, 900, 700), false),
                              open_window("firefox", &second, (0, 0, 900, 700), false)]);
        group.add.emit_clicked();
        // Open windows first (Global Settings' own left out), then installed apps not already listed.
        let offered: Vec<(String, bool)> = group.choices().iter().map(|(c, _)| (c.app_id.clone(), c.open)).collect();
        assert_eq!(offered, [("discord".into(), true), ("firefox".into(), true), ("steam".into(), false)]);
        group.search.set_text("STE");
        assert!(wait(|| group.choices().len() == 2));
        assert_eq!(group.choices()[0].0.app_id, "steam");
        assert_eq!(group.choices()[1].0.app_id, "STE");
        rule_choice(&group, "steam").emit_clicked();
        assert_eq!(group.chosen.text(), "App: Steam (steam)");
        assert!(group.save.is_sensitive());
        group.workspace.set_selected(2);
        group.follow.set_active(true);
        group.save.emit_clicked();
        assert!(!group.editor_open());
        assert_eq!(fx.rules_reloads.get(), 1);
        assert_eq!(saved_rules(&fx.rules_config), json!([{"app_id": "steam", "name": "Steam", "title": "", "workspace": 3, "follow": true}]));
        let block = "<!-- tessel workspace rules begin -->\n<windowRules>\n  <windowRule identifier=\"steam\">\n    \
            <action name=\"SendToDesktop\" to=\"3\" follow=\"yes\"/>\n  </windowRule>\n</windowRules>\n<!-- tessel workspace rules end -->";
        assert_eq!(std::fs::read_to_string(&fx.rc).unwrap(), format!("<labwc_config><desktops number=\"4\"/>\n\n{block}\n</labwc_config>\n"));
        let rows = group.rows();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].name.text(), "Steam");
        assert_eq!(rows[0].detail.text(), "Workspace 3, switches to it · steam");
        assert!(!rows[0].note.is_visible() && !group.empty.is_visible());
        // Edit: the editor comes back filled in; a title makes it a different rule, in the same place.
        rows[0].edit.emit_clicked();
        assert!(group.editor_open());
        assert_eq!(group.chosen.text(), "App: Steam (steam)");
        assert_eq!(group.workspace.selected(), 2);
        assert!(group.follow.is_active());
        group.title.set_text("Big Picture");
        group.follow.set_active(false);
        group.save.emit_clicked();
        assert_eq!(saved_rules(&fx.rules_config), json!([{"app_id": "steam", "name": "Steam", "title": "Big Picture", "workspace": 3,
                                                          "follow": false}]));
        assert!(std::fs::read_to_string(&fx.rc).unwrap().contains("<windowRule identifier=\"steam\" title=\"*Big Picture*\">"));
        assert_eq!(group.rows()[0].detail.text(), "Workspace 3 · title contains “Big Picture” · steam");
        // A typed app ID (an X11 WM_CLASS, say).
        group.add.emit_clicked();
        group.search.set_text("  Gimp-2.10 ");
        assert!(wait(|| group.choices().iter().any(|(c, _)| c.app_id == "Gimp-2.10")));
        let typed = rule_choice(&group, "Gimp-2.10");
        assert!(group.choices().last().unwrap().0.app_id == "Gimp-2.10");
        typed.emit_clicked();
        assert_eq!(group.chosen.text(), "App: Gimp-2.10");
        group.workspace.set_selected(0);
        group.save.emit_clicked();
        assert_eq!(saved_rules(&fx.rules_config)[1], json!({"app_id": "Gimp-2.10", "name": "Gimp-2.10", "title": "", "workspace": 1,
                                                             "follow": false}));
        // Rules without a title are written before titled ones (the later matching rule wins).
        let text = std::fs::read_to_string(&fx.rc).unwrap();
        assert!(text.find("identifier=\"Gimp-2.10\"").unwrap() < text.find("identifier=\"steam\"").unwrap());
        assert_eq!(fx.rules_reloads.get(), 3);
        // Fewer workspaces than a rule needs: the rule stays, with a note.
        std::fs::write(&fx.rc, text.replace("<desktops number=\"4\"/>", "<desktops number=\"2\"/>")).unwrap();
        group.refresh();
        let rows = group.rows();
        assert!(rows[0].note.is_visible() && !rows[1].note.is_visible());
        assert_eq!(rows[0].note.text(), "This workspace does not exist now. The rule is kept for when it is back.");
        rows[0].edit.emit_clicked();
        assert_eq!(group.workspace_labels().len(), 3);
        assert_eq!(group.workspace.selected(), 2);
        group.cancel.emit_clicked();
        // Remove both: the block goes, the rest of rc.xml stays.
        group.rows()[0].remove.emit_clicked();
        group.rows()[0].remove.emit_clicked();
        assert_eq!(saved_rules(&fx.rules_config), json!([]));
        assert_eq!(std::fs::read_to_string(&fx.rc).unwrap(), "<labwc_config><desktops number=\"2\"/>\n</labwc_config>\n");
        assert!(group.rows().is_empty() && group.empty.is_visible());
        assert!(!group.remove("steam", ""));
        assert_eq!(fx.rules_reloads.get(), 5);
        fx.done();
    });
    run("workspace_rules_failure_keeps_the_previous_state", || {
        let fx = dock_fx(app, "desktop", None);
        let group = fx.dock.extra_controls().unwrap().workspace_rules.clone();
        *fx.reply.lock().unwrap() = Err("Tiling requires a tessel-wc Wayland session.".into());
        group.add.emit_clicked();
        assert!(group.status.is_visible());
        assert_eq!(group.status.text(), "Could not read the open windows: Tiling requires a tessel-wc Wayland session.");
        // Installed apps are still offered.
        rule_choice(&group, "firefox").emit_clicked();
        group.save.emit_clicked();
        let before = std::fs::read_to_string(&fx.rules_config).unwrap();
        std::fs::remove_file(&fx.rc).unwrap();
        std::fs::create_dir(&fx.rc).unwrap();
        group.add.emit_clicked();
        rule_choice(&group, "steam").emit_clicked();
        assert!(!group.save_editor());
        assert!(group.error.is_visible() && group.error.text().starts_with("Could not apply the workspace rules: "));
        assert!(group.editor_open());
        assert_eq!(std::fs::read_to_string(&fx.rules_config).unwrap(), before);
        assert_eq!(group.rows().len(), 1);
        group.cancel.emit_clicked();
        assert!(!group.status.is_visible());
        fx.done();
    });
    run("workspace_rules_place_windows_in_the_nested_compositor", || {
        // The real path: rc.xml of the compositor this runs in, its reconfigure and its socket.
        let runtime = std::env::var("XDG_RUNTIME_DIR").unwrap();
        assert!(runtime != "/run/user/1000" && runtime.starts_with(root().to_str().unwrap()), "private session only");
        let pid = std::env::var("TESSEL_WC_PID").unwrap();
        let cmdline = std::fs::read(format!("/proc/{pid}/cmdline")).unwrap();
        assert!(String::from_utf8_lossy(&cmdline).contains(root().to_str().unwrap()), "TESSEL_WC_PID is not the nested compositor");
        let rc = tessel_displays::labwc::labwc_config_path();
        assert!(rc.starts_with(root()), "{}", rc.display());
        let fake = PathBuf::from(std::env::var("GS_FAKE_BIN").unwrap()).join("tessel-wc");
        let nested = NestedRules { original: std::fs::read(&rc).ok(), fake_before: std::fs::read(&fake).unwrap(), rc: rc.clone(),
                                   fake: fake.clone(), clients: RefCell::default() };
        // Only --reconfigure reaches the real compositor binary (it signals TESSEL_WC_PID).
        std::fs::write(&fake, "#!/bin/sh\n[ \"$1\" = --reconfigure ] && exec /usr/bin/tessel-wc --reconfigure\nexit 0\n").unwrap();
        std::fs::write(&rc, "<?xml version=\"1.0\"?>\n<labwc_config>\n  <desktops><popupTime>0</popupTime>\
            <names><name>One</name><name>Two</name><name>Three</name></names></desktops>\n</labwc_config>\n").unwrap();
        assert_eq!(tessel_displays::labwc::reconfigure_labwc(), (true, None));
        settle(0.5);
        let dir = scratch("rules-nested");
        let group = rules::WorkspaceRulesGroup::new(rules::RuleOptions {
            config: Some(dir.join("workspace-rules.json")), installed: Some(fake_installed()), apps: Some(fake_apps()),
            runner: Some(Runner::Inline), ..Default::default() });
        assert_eq!(group.workspace_labels(), Vec::<String>::new());
        group.add.emit_clicked();
        assert_eq!(group.workspace_labels(), ["Workspace 1: One", "Workspace 2: Two", "Workspace 3: Three"]);
        let add = |app_id: &str, title: &str, workspace: u32, follow: bool| {
            if !group.editor_open() {
                group.add.emit_clicked();
            }
            group.search.set_text(app_id);
            assert!(wait(|| group.choices().iter().any(|(c, _)| c.app_id == app_id)));
            rule_choice(&group, app_id).emit_clicked();
            group.title.set_text(title);
            group.workspace.set_selected(workspace - 1);
            group.follow.set_active(follow);
            assert!(group.save_editor(), "{}", group.error.text());
            assert!(!group.error.is_visible(), "{}", group.error.text());
        };
        add("org.tessel.RulesTest", "", 2, false);
        add("org.tessel.RulesTest", "special", 3, false);
        add("org.tessel.RulesTestX", "", 3, true);
        assert!(group.rc_in_sync());
        println!("rules in rc.xml:\n{}", rules::current_block(&std::fs::read_to_string(&rc).unwrap()).unwrap());
        // A Wayland window of the app: on Two, not focused, and the workspace stays (follow no).
        let window = nested.client("org.tessel.RulesTest", "plain", "wayland");
        println!("wayland window: {window}");
        assert_eq!((window["workspace"].as_str(), window["active"].as_bool()), (Some("Two"), Some(false)));
        // Its title rule wins for a matching title (case-insensitively).
        let window = nested.client("org.tessel.RulesTest", "A SPECIAL one", "wayland");
        assert_eq!((window["workspace"].as_str(), window["active"].as_bool()), (Some("Three"), Some(false)));
        // An app without a rule opens on the current workspace: still One.
        let window = nested.client("org.tessel.RulesTestNone", "none", "wayland");
        assert_eq!((window["workspace"].as_str(), window["active"].as_bool()), (Some("One"), Some(true)));
        // An X11 window matches by WM_CLASS, goes to Three and is focused there (follow yes).
        let window = nested.client("org.tessel.RulesTestX", "x11", "x11");
        println!("x11 window: {window}");
        assert_eq!((window["workspace"].as_str(), window["active"].as_bool()), (Some("Three"), Some(true)));
        assert_eq!(nested_window("org.tessel.RulesTestNone", "none").unwrap()["active"], json!(false));
        // Removed rules no longer apply to new windows; open windows stay where they are.
        while let Some(row) = group.rows().first().cloned() {
            row.remove.emit_clicked();
        }
        assert_eq!(rules::current_block(&std::fs::read_to_string(&rc).unwrap()), None);
        // (Three is the current workspace now: the X11 rule switched to it.)
        let window = nested.client("org.tessel.RulesTest", "after removal", "wayland");
        assert_eq!((window["workspace"].as_str(), window["active"].as_bool()), (Some("Three"), Some(true)));
        assert_eq!(nested_window("org.tessel.RulesTest", "plain").unwrap()["workspace"], json!("Two"));
        let fake_before = nested.fake_before.clone();
        drop(nested);
        assert_eq!(std::fs::read(&fake).unwrap(), fake_before);
    });
}

// ------------------------------------------------------------------ pointer

struct FakeCursors {
    value: RefCell<Option<String>>,
    size: Cell<i32>,
    handlers: RefCell<Vec<Rc<dyn Fn()>>>,
    writes: RefCell<Vec<String>>,
    size_writes: RefCell<Vec<i32>>,
    result: RefCell<gs_desktop::cursor_themes::Applied>,
}

impl FakeCursors {
    fn new(value: &str) -> Rc<Self> {
        Rc::new(Self { value: RefCell::new(Some(value.into())), size: Cell::new(24), handlers: RefCell::default(),
                       writes: RefCell::default(), size_writes: RefCell::default(), result: RefCell::default() })
    }
    /// Another program (or the Accessibility page) changed the setting.
    fn external(&self, value: &str, size: i32) {
        self.value.replace(Some(value.into()));
        self.size.set(size);
        let handlers = self.handlers.borrow().clone();
        for handler in handlers {
            handler();
        }
    }
}

impl gs_desktop::cursor_themes::CursorThemeSettings for FakeCursors {
    fn current(&self) -> Option<String> { self.value.borrow().clone() }
    fn set(&self, theme: &str, done: gs_desktop::cursor_themes::AppliedDone) {
        self.writes.borrow_mut().push(theme.into());
        let result = self.result.borrow().clone();
        if result.errors.is_empty() {
            self.value.replace(Some(theme.into()));
        }
        done(result);
    }
    fn size(&self) -> i32 { self.size.get() }
    fn set_size(&self, size: i32, done: gs_desktop::cursor_themes::AppliedDone) {
        self.size_writes.borrow_mut().push(size);
        self.size.set(size);
        done(self.result.borrow().clone());
    }
    fn connect_changed(&self, handler: Rc<dyn Fn()>) -> u64 {
        self.handlers.borrow_mut().push(handler);
        self.handlers.borrow().len() as u64
    }
    fn disconnect(&self, _id: u64) { self.handlers.borrow_mut().clear() }
}

/// A theme of generated Xcursor files (`index` None: no index.theme).
fn pointer_theme(icons: &Path, id: &str, index: Option<&str>, names: &[&str], fill: [u8; 4]) {
    let dir = icons.join(id).join("cursors");
    std::fs::create_dir_all(&dir).unwrap();
    if let Some(index) = index {
        std::fs::write(icons.join(id).join("index.theme"), index).unwrap();
    }
    let data = tessel_core::cursor_theme::encode_xcursor(&[(24, 24, 24, fill), (32, 32, 32, fill), (48, 48, 48, fill)]);
    for name in names {
        std::fs::write(dir.join(name), &data).unwrap();
    }
}

/// A fake icon dir: the real Adwaita and steam cursors (read-only symlinks,
/// so screenshots show real cursors) when installed, two generated themes,
/// and entries that must not be offered.
fn fake_cursor_dir(root: &Path) -> PathBuf {
    let icons = root.join("share/icons");
    std::fs::create_dir_all(&icons).unwrap();
    let real = Path::new("/usr/share/icons/Adwaita");
    if real.join("cursors/default").is_file() {
        std::os::unix::fs::symlink(real, icons.join("Adwaita")).unwrap();
    } else {
        pointer_theme(&icons, "Adwaita", Some("[Icon Theme]\nName=Adwaita\n"), &["default", "pointer", "text"], [0, 0, 0, 255]);
    }
    pointer_theme(&icons, "test-cursors", Some("[Icon Theme]\nName=Test Pointer\n"),
                  &["left_ptr", "hand2", "xterm", "fleur", "sb_h_double_arrow", "watch"], [0, 0, 200, 255]);
    pointer_theme(&icons, "partial", Some("[Icon Theme]\nName=Partial\nInherits=missing\n"), &["default", "pointer"], [0, 160, 0, 255]);
    // Inherit-only, icon-only and arrow-less themes are not pointer themes.
    std::fs::create_dir_all(icons.join("default")).unwrap();
    std::fs::write(icons.join("default/index.theme"), "[Icon Theme]\nInherits=test-cursors\n").unwrap();
    write_theme(&icons, "icons-only", "Icons Only");
    pointer_theme(&icons, "no-arrow", Some("[Icon Theme]\nName=No Arrow\n"), &["xterm"], [1, 1, 1, 255]);
    icons
}

fn pointer_page(app: &gtk::Application, backend: Rc<FakeCursors>, dirs: Vec<PathBuf>)
    -> (Rc<TestHost>, SettingsPage, Rc<ThemeWallpaperPage>) {
    let (test_host, host) = host(app);
    let dir = scratch("pointer-page");
    let page = theme::build_theme_page(&host, ThemeOptions {
        bridge: Some(FakeBridge::new()), config_path: Some(dir.join("wallpapers.json")), color_settings: Some(None),
        icon_settings: Some(FakeIcons::new("Papirus-Dark")), icon_dirs: Some(vec![dir.join("icons")]),
        cursor_settings: Some(backend), cursor_dirs: Some(dirs), ..Default::default()
    }).unwrap();
    show(&test_host, &page);
    let c = page.controller::<ThemeWallpaperPage>().unwrap();
    (test_host, page, c)
}

/// The page scrolled so the Pointer card is in view; grim of the whole session.
fn pointer_screenshot(host: &TestHost, card: &gtk::Box, name: &str) -> PathBuf {
    let scrolled = card.ancestor(gtk::ScrolledWindow::static_type()).and_downcast::<gtk::ScrolledWindow>().unwrap();
    GtkWindowExt::set_focus(&host.window, None::<&gtk::Widget>);
    for _ in 0..3 {
        settle(0.3);
        let child = scrolled.child().unwrap();
        let point = card.compute_point(&child, &gtk::graphene::Point::new(0.0, 0.0)).unwrap();
        let adjustment = scrolled.vadjustment();
        adjustment.set_value(adjustment.value() + point.y() as f64 - 160.0);
    }
    settle(0.4);
    screenshot(name)
}

/// The RGBA bytes of a `w`×`h` region of a PNG.
fn png_region(path: &Path, x: i32, y: i32, w: i32, h: i32) -> Vec<u8> {
    let texture = gtk::gdk::Texture::from_filename(path).unwrap();
    let mut downloader = gtk::gdk::TextureDownloader::new(&texture);
    downloader.set_format(gtk::gdk::MemoryFormat::R8g8b8a8);
    let (bytes, stride) = downloader.download_bytes();
    let mut region = Vec::new();
    for row in y..y + h {
        let start = row as usize * stride + x as usize * 4;
        region.extend_from_slice(&bytes[start..start + w as usize * 4]);
    }
    region
}

fn pointer_tests(app: &gtk::Application) {
    use gs_desktop::cursor_themes::Applied;
    run("pointer_card_lists_installed_themes_and_saves_through_the_backend", || {
        let dir = scratch("pointer");
        let icons = fake_cursor_dir(&dir);
        let backend = FakeCursors::new("test-cursors");
        let (test_host, page, c) = pointer_page(app, backend.clone(), vec![icons.clone()]);
        let chooser = c.cursors.clone();
        // Directly after the Icons card.
        assert_eq!(c.icons.card.next_sibling().as_ref(), Some(chooser.card.upcast_ref::<gtk::Widget>()));
        let ids: Vec<&str> = chooser.themes.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(ids, ["Adwaita", "partial", "test-cursors"]);
        assert_eq!(dropdown_names(&chooser.dropdown), ["Adwaita", "Partial", "Test Pointer"]);
        assert_eq!(chooser.selected_id().as_deref(), Some("test-cursors"));
        assert_eq!(chooser.sample_names(), ["left_ptr", "hand2", "xterm", "fleur", "sb_h_double_arrow", "watch"]);
        assert_eq!(dropdown_names(&chooser.size), ["24 pixels", "32 pixels", "48 pixels", "64 pixels", "96 pixels"]);
        assert_eq!(chooser.selected_size(), 24);
        assert!(backend.writes.borrow().is_empty() && backend.size_writes.borrow().is_empty(), "nothing saved on open");
        assert!(page.search_targets.borrow().contains_key("cursor_theme"));
        assert_eq!(page.search_targets.borrow()["cursor_theme"], chooser.dropdown.clone().upcast::<gtk::Widget>());
        // Selecting another theme saves it once and shows its own cursors.
        chooser.dropdown.set_selected(1);
        assert_eq!(*backend.writes.borrow(), ["partial"]);
        assert_eq!(chooser.sample_names(), ["left_ptr", "hand2"]);
        assert!(!chooser.status.get_visible());
        // Selecting the configured theme again writes nothing.
        chooser.sync();
        assert_eq!(backend.writes.borrow().len(), 1);
        // The size is saved through the same backend.
        chooser.size.set_selected(2);
        assert_eq!(*backend.size_writes.borrow(), [48]);
        // Another program (or the Accessibility page) changes both: the card follows without saving.
        backend.external("Adwaita", 64);
        assert_eq!(chooser.selected_id().as_deref(), Some("Adwaita"));
        assert_eq!(chooser.selected_size(), 64);
        assert_eq!((backend.writes.borrow().len(), backend.size_writes.borrow().len()), (1, 1));
        // Re-read on page activate.
        backend.value.replace(Some("test-cursors".into()));
        backend.size.set(96);
        page.activate();
        assert_eq!((chooser.selected_id().as_deref(), chooser.selected_size()), (Some("test-cursors"), 96));
        // A failed step is reported and the saved theme stays selected.
        backend.result.replace(Applied { errors: vec!["read-only".into(), "no gsettings".into()], reload_failed: false });
        chooser.dropdown.set_selected(1);
        assert_eq!(*backend.writes.borrow(), ["partial", "partial"]);
        assert_eq!(chooser.selected_id().as_deref(), Some("test-cursors"));
        assert!(chooser.status.get_visible());
        assert_eq!(chooser.status.text(), "The pointer theme could not be changed: read-only no gsettings");
        // Saved, but tessel-wc did not reload.
        backend.result.replace(Applied { errors: Vec::new(), reload_failed: true });
        chooser.dropdown.set_selected(0);
        assert_eq!(chooser.selected_id().as_deref(), Some("Adwaita"));
        assert_eq!(chooser.status.text(), "Saved, but the desktop could not reload its configuration.");
        backend.result.replace(Applied::default());
        chooser.dropdown.set_selected(2);
        assert!(!chooser.status.get_visible());
        finish(&test_host, &page);
        assert!(backend.handlers.borrow().is_empty());
    });
    run("pointer_missing_theme_selects_adwaita_without_saving", || {
        let dir = scratch("pointer-missing");
        let icons = fake_cursor_dir(&dir);
        let backend = FakeCursors::new("breeze_cursors");
        let (test_host, page, c) = pointer_page(app, backend.clone(), vec![icons]);
        assert_eq!(c.cursors.selected_id().as_deref(), Some("Adwaita"));
        assert!(!c.cursors.sample_names().is_empty());
        assert!(backend.writes.borrow().is_empty());
        finish(&test_host, &page);
    });
    run("pointer_card_without_themes_is_disabled", || {
        let dir = scratch("pointer-none");
        let (test_host, page, c) = pointer_page(app, FakeCursors::new("Adwaita"), vec![dir.join("none")]);
        assert!(!c.cursors.dropdown.is_sensitive());
        assert!(c.cursors.size.is_sensitive());
        assert_eq!(c.cursors.status.text(), "No pointer themes are installed.");
        finish(&test_host, &page);
    });
    run("pointer_preview_of_real_themes_has_no_glitches", || {
        // Every installed theme previews without panicking; Adwaita has all six.
        let dirs = tessel_core::icon_theme::search_dirs();
        for theme in tessel_core::cursor_theme::discover(&dirs) {
            let samples = tessel_core::cursor_theme::sample_images(&dirs, &theme.id, 32);
            println!("installed pointer theme {} ({}): {} preview cursors", theme.id, theme.name, samples.len());
        }
        if Path::new("/usr/share/icons/Adwaita/cursors/default").is_file() {
            let samples = tessel_core::cursor_theme::sample_images(&dirs, "Adwaita", 32);
            assert_eq!(samples.len(), 6);
            for (_, image) in samples {
                assert!(image.width >= 24 && image.width <= 64 && image.pixels.iter().any(|b| *b != 0));
            }
        }
    });
    run("pointer_screenshots", || {
        let dir = scratch("pointer-shots");
        let icons = fake_cursor_dir(&dir);
        if Path::new("/usr/share/icons/steam/cursors/default").is_file() {
            std::os::unix::fs::symlink("/usr/share/icons/steam", icons.join("steam")).unwrap();
        }
        let backend = FakeCursors::new("Adwaita");
        backend.size.set(32);
        let (test_host, page, c) = pointer_page(app, backend, vec![icons]);
        let _style = gs_base::style::install(&test_host.window);
        for dark in [false, true] {
            if let Some(settings) = gtk::Settings::default() {
                settings.set_gtk_application_prefer_dark_theme(dark);
            }
            let shot = pointer_screenshot(&test_host, &c.cursors.card, &format!("pointer-{}", if dark { "dark" } else { "light" }));
            println!("screenshot {}", shot.display());
        }
        if let Some(settings) = gtk::Settings::default() {
            settings.set_gtk_application_prefer_dark_theme(false);
        }
        finish(&test_host, &page);
    });
    run("pointer_theme_reaches_the_nested_compositor", || {
        // The real backend against this private tessel-wc: its environment file
        // ($GS_ROOT/cfg/environment), `tessel-wc --reconfigure`, and grim -c.
        let (adwaita, steam) = (Path::new("/usr/share/icons/Adwaita/cursors/default"), Path::new("/usr/share/icons/steam/cursors/default"));
        if !adwaita.is_file() || !steam.is_file() || !Path::new("/usr/bin/wlrctl").exists() {
            println!("skipped: needs the Adwaita and steam cursor themes and wlrctl");
            return;
        }
        let pid = std::env::var("TESSEL_WC_PID").expect("TESSEL_WC_PID of the nested tessel-wc");
        let environ = std::fs::read(format!("/proc/{pid}/environ")).unwrap();
        let private = format!("XDG_RUNTIME_DIR={}", std::env::var("XDG_RUNTIME_DIR").unwrap());
        assert!(environ.split(|b| *b == 0).any(|v| v == private.as_bytes()), "TESSEL_WC_PID is this private session's tessel-wc");
        assert!(!private.ends_with("/run/user/1000"));
        // `tessel-wc` on PATH is a logging fake: point it at the real one for this test only.
        let fake = root().join("bin/tessel-wc");
        let logging = std::fs::read(&fake).unwrap();
        std::fs::write(&fake, "#!/bin/sh\nexec /usr/bin/tessel-wc \"$@\"\n").unwrap();
        let dir = scratch("pointer-e2e");
        let paths = gs_desktop::cursor_themes::CursorPaths {
            config_home: dir.join("config"), data_home: dir.join("data"), home: dir.join("home"),
            environment: Some(root().join("cfg/environment")) };
        let backend = gs_desktop::cursor_themes::SystemCursorThemeSettings::new(None, None, paths,
            gs_system::labwc_settings::default_reconfigure());
        let wlrctl = |args: &[&str]| assert!(std::process::Command::new("/usr/bin/wlrctl").args(args).status().unwrap().success());
        let grim = |name: &str| {
            let path = root().join(format!("{name}.png"));
            assert!(std::process::Command::new("/usr/bin/grim").arg("-c").arg(&path).status().unwrap().success());
            path
        };
        wlrctl(&["pointer", "move", "-5000", "-5000"]);
        wlrctl(&["pointer", "move", "100", "100"]);
        settle(0.5);
        let mut shots = Vec::new();
        for theme in ["steam", "Adwaita", "steam"] {
            let done = Rc::new(RefCell::new(None));
            let slot = done.clone();
            use gs_desktop::cursor_themes::CursorThemeSettings;
            backend.set(theme, Box::new(move |applied| { slot.replace(Some(applied)); }));
            assert!(wait(|| done.borrow().is_some()), "reconfigure finished");
            assert_eq!(done.take().unwrap(), Applied::default(), "{theme}");
            settle(0.8);
            wlrctl(&["pointer", "move", "1", "0"]);
            wlrctl(&["pointer", "move", "-1", "0"]);
            settle(0.5);
            let shot = grim(&format!("pointer-e2e-{}-{theme}", shots.len()));
            println!("compositor cursor with {theme}: {}", shot.display());
            shots.push(png_region(&shot, 60, 60, 80, 80));
        }
        std::fs::write(&fake, logging).unwrap();
        let environment = std::fs::read_to_string(root().join("cfg/environment")).unwrap();
        assert!(environment.contains("XCURSOR_THEME=steam\n"), "{environment}");
        assert!(shots[0].chunks(4).any(|p| p != &shots[0][..4]), "a cursor is drawn");
        assert_ne!(shots[0], shots[1], "the compositor cursor changed with the theme");
        assert_eq!(shots[0], shots[2], "and changed back");
    });
}

// -------------------------------------------------------------------- helpers









// --------------------------------------------------------------------- fonts

struct FakeFonts {
    values: RefCell<Vec<(gs_desktop::fonts::FontRole, String)>>,
    defaults: Vec<(gs_desktop::fonts::FontRole, String)>,
    writes: RefCell<Vec<(gs_desktop::fonts::FontRole, String)>>,
    resets: Cell<u32>,
    fail: Cell<bool>,
    handlers: RefCell<Vec<Rc<dyn Fn()>>>,
}

impl FakeFonts {
    fn new(values: [&str; 4]) -> Rc<Self> {
        let values: Vec<_> = gs_desktop::fonts::FontRole::ALL.into_iter().zip(values).map(|(r, v)| (r, v.to_owned())).collect();
        Rc::new(Self { defaults: values.clone(), values: RefCell::new(values), writes: RefCell::default(), resets: Cell::new(0),
                       fail: Cell::new(false), handlers: RefCell::default() })
    }
}

impl gs_desktop::fonts::FontSettings for FakeFonts {
    fn current(&self, role: gs_desktop::fonts::FontRole) -> Option<String> {
        self.values.borrow().iter().find(|(r, _)| *r == role).map(|(_, v)| v.clone())
    }
    fn set(&self, role: gs_desktop::fonts::FontRole, font: &str) -> Result<(), String> {
        self.writes.borrow_mut().push((role, font.to_owned()));
        if self.fail.get() {
            return Err("settings.ini: read-only".into());
        }
        for (r, value) in self.values.borrow_mut().iter_mut() {
            if *r == role {
                *value = font.to_owned();
            }
        }
        Ok(())
    }
    fn is_default(&self) -> bool { *self.values.borrow() == self.defaults }
    fn reset(&self) -> Result<(), String> {
        self.resets.set(self.resets.get() + 1);
        self.values.replace(self.defaults.clone());
        Ok(())
    }
    fn connect_changed(&self, handler: Rc<dyn Fn()>) -> u64 {
        self.handlers.borrow_mut().push(handler);
        1
    }
    fn disconnect(&self, _id: u64) { self.handlers.borrow_mut().clear() }
}

fn font_page(app: &gtk::Application, fonts: Rc<dyn gs_desktop::fonts::FontSettings>) -> (Rc<TestHost>, SettingsPage, Rc<ThemeWallpaperPage>) {
    let (test_host, host) = host(app);
    let dir = scratch("fonts");
    let page = theme::build_theme_page(&host, ThemeOptions {
        bridge: Some(FakeBridge::new()), config_path: Some(dir.join("wallpapers.json")), color_settings: Some(None),
        icon_settings: Some(FakeIcons::new("Papirus-Dark")), icon_dirs: Some(vec![dir.join("icons")]),
        font_settings: Some(fonts), ..Default::default()
    }).unwrap();
    show(&test_host, &page);
    let c = page.controller::<ThemeWallpaperPage>().unwrap();
    (test_host, page, c)
}

fn font_of(button: &gtk::FontDialogButton) -> String {
    button.font_desc().map(|d| d.to_str().to_string()).unwrap_or_default()
}

fn choose_font(button: &gtk::FontDialogButton, font: &str) {
    button.set_font_desc(&gtk::pango::FontDescription::from_string(font));
    settle(0.05);
}

fn font_tests(app: &gtk::Application) {
    use gs_desktop::fonts::FontRole;
    run("fonts_card_shows_the_backend_fonts_and_saves_each_choice", || {
        let backend = FakeFonts::new(["Cantarell 11", "Noto Serif 11", "Source Code Pro 10", "sans 10"]);
        let (test_host, page, c) = font_page(app, backend.clone());
        let fonts = c.fonts.clone();
        // After the Icons card (and the Pointer card when it is there), inside the page.
        assert!(fonts.card.parent().is_some_and(|p| p == c.content));
        let mut sibling = c.icons.card.next_sibling();
        let mut found = false;
        for _ in 0..2 {
            if sibling.as_ref() == Some(fonts.card.upcast_ref()) {
                found = true;
            }
            sibling = sibling.and_then(|s| s.next_sibling());
        }
        assert!(found, "the Fonts card follows the Icons card");
        let shown: Vec<String> = FontRole::ALL.iter().map(|r| font_of(fonts.button(*r))).collect();
        assert_eq!(shown, ["Cantarell 11", "Noto Serif 11", "Source Code Pro 10", "sans 10"]);
        assert!(backend.writes.borrow().is_empty(), "nothing is saved on open");
        assert!(!fonts.reset.is_sensitive(), "nothing differs from the defaults");
        for (role, target) in [(FontRole::Interface, "font_interface"), (FontRole::Document, "font_document"),
                               (FontRole::Monospace, "font_monospace"), (FontRole::Titlebar, "font_titlebar")] {
            let targets = page.search_targets.borrow();
            let widget = targets.get(target).unwrap_or_else(|| panic!("search target {target}"));
            assert!(widget == fonts.button(role).upcast_ref::<gtk::Widget>());
        }
        choose_font(fonts.button(FontRole::Interface), "Noto Sans 10.5");
        choose_font(fonts.button(FontRole::Document), "Noto Serif Italic 12");
        choose_font(fonts.button(FontRole::Monospace), "Fira Code 10");
        choose_font(fonts.button(FontRole::Titlebar), "Fira Code Bold 11");
        assert_eq!(*backend.writes.borrow(), [(FontRole::Interface, "Noto Sans 10.5".to_owned()),
            (FontRole::Document, "Noto Serif Italic 12".to_owned()), (FontRole::Monospace, "Fira Code 10".to_owned()),
            (FontRole::Titlebar, "Fira Code Bold 11".to_owned())]);
        // The same font again saves nothing.
        choose_font(fonts.button(FontRole::Monospace), "Fira Code 10");
        assert_eq!(backend.writes.borrow().len(), 4);
        // The samples use the chosen fonts.
        let attributes = |label: &gtk::Label| label.attributes().map(|a| a.to_str().to_string()).unwrap_or_default();
        assert!(attributes(&fonts.sample).contains("Noto Sans 10.5"), "{}", attributes(&fonts.sample));
        assert!(attributes(&fonts.monospace_sample).contains("Fira Code 10"), "{}", attributes(&fonts.monospace_sample));
        assert!(fonts.reset.is_sensitive());
        assert!(!fonts.status.is_visible());
        fonts.reset.emit_clicked();
        settle(0.05);
        assert_eq!(backend.resets.get(), 1);
        assert!(!fonts.reset.is_sensitive());
        assert_eq!(font_of(fonts.button(FontRole::Interface)), "Cantarell 11");
        assert_eq!(font_of(fonts.button(FontRole::Titlebar)), "sans 10");
        assert_eq!(backend.writes.borrow().len(), 4, "a reset is not a choice");
        // A failed save is reported and the saved font is shown again.
        backend.fail.set(true);
        choose_font(fonts.button(FontRole::Document), "Inter 9");
        assert!(fonts.status.is_visible());
        assert!(fonts.status.text().ends_with(": settings.ini: read-only"), "{}", fonts.status.text());
        assert_eq!(font_of(fonts.button(FontRole::Document)), "Noto Serif 11");
        // Another program changes a font: the card follows without saving.
        backend.fail.set(false);
        backend.values.borrow_mut()[2].1 = "DejaVu Sans Mono 9".into();
        let handlers = backend.handlers.borrow().clone();
        handlers.iter().for_each(|h| h());
        assert_eq!(font_of(fonts.button(FontRole::Monospace)), "DejaVu Sans Mono 9");
        assert_eq!(backend.writes.borrow().len(), 5);
        assert!(fonts.reset.is_sensitive());
        finish(&test_host, &page);
        assert!(backend.handlers.borrow().is_empty());
    });
    run("fonts_system_backend_writes_keyfile_gsettings_ini_and_rc_xml", || {
        let dir = scratch("fonts-system");
        let config = dir.join("config");
        std::fs::create_dir_all(config.join("tessel-wc")).unwrap();
        let rc = config.join("tessel-wc/rc.xml");
        let original = "<?xml version=\"1.0\"?>\n<labwc_config>\n  <theme>\n    <cornerRadius>8</cornerRadius>\n    <font place=\"MenuItem\"><name>Menu</name></font>\n  </theme>\n</labwc_config>\n";
        std::fs::write(&rc, original).unwrap();
        let keyfile = dir.join("dconf.ini");
        let schema = gio::SettingsSchemaSource::default().unwrap().lookup("org.gnome.desktop.interface", true).unwrap();
        let backend = gio::keyfile_settings_backend_new(keyfile.to_str().unwrap(), "/", None);
        let keys = Rc::new(gs_desktop::fonts::GioInterfaceKeys::new(gio::Settings::new_full(&schema, Some(&backend), None)));
        let reloads = Rc::new(Cell::new(0));
        let counter = reloads.clone();
        let system = Rc::new(gs_desktop::fonts::SystemFontSettings::new(Some(keys), config.clone(), rc.clone(),
            Rc::new(move || { counter.set(counter.get() + 1); (true, None) })));
        let (test_host, page, c) = font_page(app, system);
        let fonts = c.fonts.clone();
        assert!(!fonts.reset.is_sensitive());
        choose_font(fonts.button(FontRole::Interface), "Inter 12");
        choose_font(fonts.button(FontRole::Monospace), "Fira Code 10");
        choose_font(fonts.button(FontRole::Titlebar), "Inter Bold Italic 13");
        assert!(wait(|| std::fs::read_to_string(&keyfile).is_ok_and(|t| t.contains("monospace-font-name='Fira Code 10'"))));
        let stored = std::fs::read_to_string(&keyfile).unwrap();
        assert!(stored.contains("font-name='Inter 12'"), "{stored}");
        assert_eq!(std::fs::read_to_string(config.join("gtk-4.0/settings.ini")).unwrap(), "[Settings]\ngtk-font-name=Inter 12\n");
        let text = std::fs::read_to_string(&rc).unwrap();
        assert!(text.contains("<font place=\"MenuItem\"><name>Menu</name></font>\n    <font place=\"ActiveWindow\">\n      <name>Inter</name>\n      <size>13</size>\n      <slant>italic</slant>\n      <weight>bold</weight>"), "{text}");
        assert_eq!(reloads.get(), 1);
        assert_eq!(font_of(fonts.button(FontRole::Titlebar)), "Inter Bold Italic 13");
        assert!(fonts.reset.is_sensitive());
        fonts.reset.emit_clicked();
        settle(0.2);
        assert!(!fonts.reset.is_sensitive());
        // Back to the title font tessel-configure-session writes; the menu font stays.
        let text = std::fs::read_to_string(&rc).unwrap();
        assert!(text.starts_with("<?xml version=\"1.0\"?>\n<labwc_config>\n  <theme>\n    <cornerRadius>8</cornerRadius>\n    <font place=\"MenuItem\"><name>Menu</name></font>\n    <font place=\"ActiveWindow\">\n      <name>Sans</name>\n      <size>10</size>\n      <slant>normal</slant>\n      <weight>semibold</weight>"), "{text}");
        assert_eq!(font_of(fonts.button(FontRole::Titlebar)), "Sans Semi-Bold 10");
        assert_eq!(std::fs::read_to_string(config.join("gtk-4.0/settings.ini")).unwrap(), "[Settings]\n");
        assert_eq!(reloads.get(), 2);
        assert!(!fonts.status.is_visible(), "{}", fonts.status.text());
        finish(&test_host, &page);
    });
    run("fonts_card_screenshots", || {
        let dark = std::env::var("FONTS_DARK").is_ok_and(|v| v == "1");
        if let Some(settings) = gtk::Settings::default() {
            settings.set_gtk_application_prefer_dark_theme(dark);
        }
        let suffix = format!("{}{}", if dark { "dark" } else { "light" },
                             std::env::var("LANGUAGE").map(|l| format!("-{l}")).unwrap_or_default());
        let backend = FakeFonts::new(["Noto Sans 10", "Noto Sans Mono ExtraCondensed ExtraLight Italic 11",
                                      "Noto Sans Mono 10", "Noto Sans Bold 10"]);
        let (test_host, page, c) = font_page(app, backend.clone());
        let _style = gs_base::style::install(&test_host.window);
        test_host.window.set_default_size(900, 760);
        let fonts = c.fonts.clone();
        choose_font(fonts.button(FontRole::Interface), "Noto Sans 11");
        let scrolled = fonts.card.ancestor(gtk::ScrolledWindow::static_type()).and_downcast::<gtk::ScrolledWindow>().unwrap();
        GtkWindowExt::set_focus(&test_host.window, None::<&gtk::Widget>);
        for _ in 0..3 {
            settle(0.3);
            let child = scrolled.child().unwrap();
            let point = fonts.card.compute_point(&child, &gtk::graphene::Point::new(0.0, 0.0)).unwrap();
            let adjustment = scrolled.vadjustment();
            adjustment.set_value(adjustment.value() + point.y() as f64 - 12.0);
        }
        settle(0.4);
        // A long name is shortened, not widening the page.
        for (_, button) in &fonts.buttons {
            let mut stack = vec![button.clone().upcast::<gtk::Widget>()];
            while let Some(widget) = stack.pop() {
                if let Some(label) = widget.downcast_ref::<gtk::Label>() {
                    assert_eq!(label.ellipsize(), gtk::pango::EllipsizeMode::End);
                }
                let mut child = widget.first_child();
                while let Some(next) = child {
                    child = next.next_sibling();
                    stack.push(next);
                }
            }
        }
        assert!(fonts.card.width() <= c.content.width(), "{} > {}", fonts.card.width(), c.content.width());
        assert!(c.content.width() <= test_host.window.width());
        let path = screenshot(&format!("fonts-{suffix}"));
        if let Some(proof) = std::env::var_os("FONTS_PROOF").map(PathBuf::from) {
            std::fs::create_dir_all(&proof).unwrap();
            std::fs::copy(&path, proof.join(path.file_name().unwrap())).unwrap();
        }
        println!("screenshot {}", path.display());
        finish(&test_host, &page);
    });
}

/// `GS_RULES_CLIENT=<app_id>`: one window with that app_id (WM_CLASS on X11)
/// and the title `<app_id> <GS_RULES_TITLE>`, for the workspace rules test.
fn rules_client(app_id: &str) {
    let runtime = std::env::var("XDG_RUNTIME_DIR").unwrap_or_default();
    if runtime.is_empty() || runtime.trim_end_matches('/') == "/run/user/1000" {
        return;
    }
    glib::set_prgname(Some(app_id));
    gtk::init().expect("display");
    let title = format!("{app_id} {}", std::env::var("GS_RULES_TITLE").unwrap_or_default());
    let window = gtk::Window::builder().title(title).default_width(320).default_height(200).build();
    window.present();
    let main = glib::MainLoop::new(None, false);
    let quit = main.clone();
    glib::timeout_add_seconds_local_once(60, move || quit.quit());
    main.run();
}

fn main() {
    if let Ok(app_id) = std::env::var("GS_RULES_CLIENT") {
        rules_client(&app_id);
        return;
    }
    let runtime = std::env::var("XDG_RUNTIME_DIR").unwrap_or_default();
    if std::env::var_os("GS_HEADLESS").is_none() || runtime == "/run/user/1000" || std::env::var_os("WAYLAND_DISPLAY").is_none() {
        println!("desktop_headless: skipped (run it through components/settings/tests/headless.sh)");
        return;
    }
    let bus = std::env::var("DBUS_SESSION_BUS_ADDRESS").unwrap_or_default();
    assert!(!bus.is_empty() && !bus.contains("/run/user/1000/bus"), "private bus only");
    tessel_core::i18n::initialize();
    gtk::init().expect("display");
    let app = gtk::Application::new(Some("org.tessel.GlobalSettings.DesktopTests"), gio::ApplicationFlags::NON_UNIQUE);
    app.register(gio::Cancellable::NONE).unwrap();
    let only = std::env::args().nth(1);
    let groups: Vec<(&str, fn(&gtk::Application))> = vec![("theme", theme_tests), ("icons", icon_tests), ("displays", display_tests), ("dock", dock_tests),
        ("online", online_tests), ("layout", layout_tests), ("lock", lock_tests), ("build", build_page_tests), ("extra", extra_tests),
        ("snap", snap_tests), ("positions", position_tests), ("pointer", pointer_tests), ("fonts", font_tests), ("font-manager", fonts_manager::font_manager_tests), ("packs", theme_pack_tests), ("packs-dock", real_dock_pack_tests),
        ("rules", rule_tests), ("daynight", day_night_tests)];
    for (name, group) in groups {
        if only.as_deref().is_none_or(|o| o == name) {
            group(&app);
        }
    }
    let failed = FAILED.with(|f| f.borrow().clone());
    println!("desktop_headless: {} passed, {} failed {:?}", PASSED.with(|p| p.get()), failed.len(), failed);
    let _ = BTreeSet::<String>::new();
    std::process::exit(if failed.is_empty() { 0 } else { 1 });
}
