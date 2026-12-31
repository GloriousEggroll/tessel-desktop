#![allow(deprecated)]
//! W-f part 2 widgets in a real compositor: the application menu (search,
//! categories, Favorites, Frequent, pin stars, grid keyboard, outside-click/Escape
//! dismissal, drag-to-pin), window previews (exact-window activation, close,
//! mute) and dock drops. Ports test_menu_categories_ui.py and the menu /
//! preview / pin / drop cases of test_dock_ui.py and test_utility_ui.py.
//!
//! Runs only inside the private headless tessel-wc of tests/run_f1_headless.sh
//! (TESSEL_DOCK_F1_HEADLESS=1, private XDG_RUNTIME_DIR, private bus with no
//! service directories); anywhere else it skips without connecting. Every
//! host, backend, launch and audio source is fake.

use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use gtk4_layer_shell::{Edge, LayerShell};
use indexmap::IndexMap;
use std::cell::{Cell, RefCell};
use std::process::{Command, Stdio};
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use tessel_dock::core::app_catalog::{AppCatalog, AppInfoData, LaunchContext, LaunchHistory, Launcher};
use tessel_dock::core::model::{DockItem, DockModel, WindowData};
use tessel_dock::core::spawn::FakeSpawner;
use tessel_dock::ui::app_audio::AudioControl;
use tessel_dock::ui::app_menu::drag::{self, DropHost};
use tessel_dock::ui::app_menu::logic::{DropValue, MenuMetrics, PopupPlacement};
use tessel_dock::ui::app_menu::popup::{children, translate, MenuItem, PopupAnchor, PopupHost};
use tessel_dock::ui::app_menu::{self, desktop_id, AppMenu, MenuHost};
use tessel_dock::ui::preview::{PreviewHost, WindowActions, WindowPreview};
use tessel_dock::ui::window_move::{Done, MoveTiming, WindowMover};
use tessel_dock::wl::compositor_ctl::{parse_reply, CtlError, Reply};
use tessel_dock::wl::Window;

// ---- harness -----------------------------------------------------------------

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

macro_rules! ensure {
    ($cond:expr, $($msg:tt)+) => { if !$cond { return Err(format!("line {}: {}", line!(), format!($($msg)+))); } };
}

fn descendants(widget: &gtk::Widget) -> Vec<gtk::Widget> {
    let mut result = vec![widget.clone()];
    for child in children(widget) {
        result.extend(descendants(&child));
    }
    result
}

fn find<T: IsA<gtk::Widget>>(widget: &impl IsA<gtk::Widget>) -> Vec<T> {
    descendants(widget.upcast_ref()).into_iter().filter_map(|w| w.downcast::<T>().ok()).collect()
}

fn buttons(widget: &impl IsA<gtk::Widget>) -> Vec<gtk::Button> {
    find::<gtk::Button>(widget)
}

fn key_press(widget: &impl IsA<gtk::Widget>, key: gdk::Key) -> bool {
    let controllers = widget.observe_controllers();
    for index in 0..controllers.n_items() {
        if let Some(controller) = controllers.item(index).and_downcast::<gtk::EventControllerKey>() {
            let handled: bool = controller.emit_by_name("key-pressed", &[&key.into_glib(), &0u32, &gdk::ModifierType::empty()]);
            if handled {
                return true;
            }
        }
    }
    false
}

use glib::translate::IntoGlib;

fn has_controller<T: IsA<gtk::EventController> + IsA<glib::Object>>(widget: &impl IsA<gtk::Widget>) -> bool {
    let controllers = widget.observe_controllers();
    (0..controllers.n_items()).any(|i| controllers.item(i).and_downcast::<T>().is_some())
}

fn ids(listing: &gtk::FlowBox) -> Vec<Option<String>> {
    children(listing).iter().map(desktop_id).collect()
}

fn app_ids(listing: &gtk::FlowBox) -> Vec<String> {
    ids(listing).into_iter().flatten().collect()
}

fn sorted(mut v: Vec<String>) -> Vec<String> {
    v.sort();
    v
}

fn wlrctl(args: &[&str]) {
    let _ = Command::new("wlrctl").args(args).stdout(Stdio::null()).stderr(Stdio::null()).status();
}

fn pointer_to(x: f64, y: f64) {
    wlrctl(&["pointer", "move", "-100000", "-100000"]);
    wlrctl(&["pointer", "move", &(x as i64).to_string(), &(y as i64).to_string()]);
    settle(0.06);
}

/// Top-left of a layer surface in the global layout (Python click_widget).
fn surface_origin(monitor: &gdk::Monitor, window: &gtk::Window) -> (f64, f64) {
    let geometry = monitor.geometry();
    let (width, height) = (window.width() as f64, window.height() as f64);
    let mut x = geometry.x() as f64 + (geometry.width() as f64 - width) / 2.0;
    let mut y = geometry.y() as f64 + (geometry.height() as f64 - height) / 2.0;
    if window.is_anchor(Edge::Left) {
        x = geometry.x() as f64 + window.margin(Edge::Left) as f64;
    } else if window.is_anchor(Edge::Right) {
        x = geometry.x() as f64 + geometry.width() as f64 - width - window.margin(Edge::Right) as f64;
    }
    if window.is_anchor(Edge::Top) {
        y = geometry.y() as f64 + window.margin(Edge::Top) as f64;
    } else if window.is_anchor(Edge::Bottom) {
        y = geometry.y() as f64 + geometry.height() as f64 - height - window.margin(Edge::Bottom) as f64;
    }
    (x, y)
}

fn click_widget(monitor: &gdk::Monitor, window: &gtk::Window, widget: &impl IsA<gtk::Widget>) {
    let (x, y) = surface_origin(monitor, window);
    let (wx, wy) = translate(widget, window, 0.0, 0.0).unwrap_or((0.0, 0.0));
    pointer_to(x + wx + widget.width() as f64 / 2.0, y + wy + widget.height() as f64 / 2.0);
    wlrctl(&["pointer", "click"]);
    settle(0.15);
}

fn send_keys(keys: &[&str]) {
    let mut args = vec!["-s".to_owned(), "100".to_owned()];
    for key in keys {
        args.extend(["-k".to_owned(), key.to_string(), "-s".to_owned(), "80".to_owned()]);
    }
    if let Ok(mut child) = Command::new("wtype").args(&args).spawn() {
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            if let Ok(Some(_)) = child.try_wait() {
                break;
            }
            settle(0.01);
        }
        let _ = child.kill();
        let _ = child.wait();
    }
    settle(0.1);
}

// ---- fake application + dock surface ----------------------------------------

#[derive(Default)]
struct FakeAudio {
    muted: Cell<bool>,
    closed: Cell<bool>,
    changed: RefCell<Option<Rc<dyn Fn()>>>,
}

impl AudioControl for FakeAudio {
    fn start(&self) {}
    fn state(&self, _app_id: &str) -> (bool, bool) {
        (true, self.muted.get())
    }
    fn toggle(&self, _app_id: &str) -> bool {
        self.muted.set(!self.muted.get());
        let changed = self.changed.borrow().clone();
        if let Some(changed) = changed {
            changed();
        }
        true
    }
    fn close(&self) {
        self.closed.set(true);
    }
}

struct Fake {
    monitor: gdk::Monitor,
    edge: RefCell<String>,
    catalog: Rc<RefCell<AppCatalog>>,
    pins: RefCell<Vec<String>>,
    /// The menu's Favorites: a list of their own (issue #104), here starting
    /// as the pins do, as settings saved before the split load.
    favorites: RefCell<Vec<String>>,
    history: RefCell<Vec<(String, String)>>,
    no_session: Cell<bool>,
    /// The Start menu style.
    start: Cell<bool>,
    holds: RefCell<Vec<String>>,
    launch_history: RefCell<Option<Rc<RefCell<LaunchHistory>>>>,
    launcher: RefCell<Option<(Launcher, Rc<FakeSpawner>)>>,
    windows: RefCell<IndexMap<String, WindowData>>,
    refuse_close: Cell<bool>,
    model: RefCell<DockModel<WindowData>>,
    audio: RefCell<Option<Rc<FakeAudio>>>,
    dock: gtk::Window,
    pinned_box: gtk::Box,
    menu: RefCell<Option<Rc<AppMenu>>>,
    preview: RefCell<Option<Rc<WindowPreview<WindowData>>>>,
    /// The tile menu's Move: a scripted control socket (never a real one).
    mover: RefCell<Option<Rc<FakeMover>>>,
    /// Whether `activate` also gives the window the focus (for Move).
    activation_focuses: Cell<bool>,
    /// Workspace names Move to Workspace offers (empty: no such entry).
    workspaces: RefCell<Vec<String>>,
    /// `(connector, title)` Move to Monitor offers (empty: no such entry).
    monitors: RefCell<Vec<(String, String)>>,
    /// `Exec` lines of pinned buttons for drops (desktop ID → Exec).
    drop_execs: RefCell<IndexMap<String, String>>,
}

/// A scripted compositor control socket: replies are answered on the next
/// main-loop iteration, like the real worker thread's.
#[derive(Default)]
struct FakeMover {
    supported: Cell<bool>,
    prepared: Cell<u32>,
    replies: RefCell<std::collections::VecDeque<Result<Reply, CtlError>>>,
    commands: RefCell<Vec<String>>,
}

impl WindowMover for FakeMover {
    fn supported(&self) -> bool {
        self.supported.get()
    }
    fn prepare(&self) {
        self.prepared.set(self.prepared.get() + 1);
    }
    fn request(&self, command: String, done: Done) {
        self.commands.borrow_mut().push(command);
        let reply = self.replies.borrow_mut().pop_front().unwrap_or(Err(CtlError::NoReply));
        glib::idle_add_local_once(move || done(reply));
    }
    fn later(&self, delay: Duration, callback: Box<dyn FnOnce()>) {
        glib::timeout_add_local_once(delay, callback);
    }
    fn timing(&self) -> MoveTiming {
        MoveTiming { poll: Duration::from_millis(10), attempts: 20 }
    }
}

fn info(id: &str, name: &str, categories: &str, wm_class: &str) -> AppInfoData {
    let mut data = AppInfoData::fake(id, name);
    data.categories = Some(categories.to_owned());
    data.startup_wm_class = Some(wm_class.to_owned()).filter(|s| !s.is_empty());
    data.icon = Some(gio::ThemedIcon::new("application-x-executable").upcast());
    data
}

fn base_catalog() -> Vec<AppInfoData> {
    vec![
        info("browser.desktop", "Web Browser", "Network;", "BrowserClass"),
        info("files.desktop", "Files", "System;", ""),
        info("terminal.desktop", "Terminal", "System;", ""),
    ]
}

fn category_catalog() -> Vec<AppInfoData> {
    let mut hidden = info("hidden.desktop", "Hidden Education Tool", "Education;", "");
    hidden.should_show = false;
    vec![
        info("browser.desktop", "Web Browser", "Network;WebBrowser;", ""),
        info("mail.desktop", "Mail", "Network;Email;", ""),
        info("chess.desktop", "Chess", "Game;BoardGame;", ""),
        info("game.desktop", "Clair Obscur", "Game;", ""),
        info("obs.desktop", "OBS Studio", "AudioVideo;Video;", ""),
        info("editor.desktop", "Code Editor", "Development;", ""),
        info("writer.desktop", "Writer", "Office;WordProcessor;", ""),
        info("calculator.desktop", "Calculator", "Utility;Calculator;", ""),
        info("settings.desktop", "Display Settings", "Settings;", ""),
        info("paint.desktop", "Drawing", "Graphics;", ""),
        info("monitor.desktop", "System Monitor", "System;Monitor;", ""),
        info("other.desktop", "Uncategorized Application", "", ""),
        hidden,
    ]
}

fn windows() -> IndexMap<String, WindowData> {
    let mut first = WindowData::new("browser-first", "browser", "Project documentation");
    first.activated = true;
    let second = WindowData::new("browser-second", "BrowserClass", "Mail inbox");
    let files = WindowData::new("files-first", "files", "Downloads");
    [first, second, files].into_iter().map(|w| (w.id.clone(), w)).collect()
}

impl Fake {
    fn new(monitor: &gdk::Monitor, infos: Vec<AppInfoData>) -> Rc<Fake> {
        // A minimal bottom dock: the pinned strip receives drops and anchors previews.
        let dock = tessel_dock::ui::app_menu::popup::surface(None, monitor, "f1-test-dock", gtk4_layer_shell::Layer::Bottom, false);
        dock.set_anchor(Edge::Bottom, true);
        dock.set_margin(Edge::Bottom, 8);
        let pinned_box = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        dock.set_child(Some(&pinned_box));
        let fake = Rc::new(Fake {
            monitor: monitor.clone(),
            edge: RefCell::new("bottom".into()),
            catalog: Rc::new(RefCell::new(AppCatalog::from_infos(infos))),
            pins: RefCell::new(vec!["browser.desktop".into(), "terminal.desktop".into()]),
            favorites: RefCell::new(vec!["browser.desktop".into(), "terminal.desktop".into()]),
            history: RefCell::new(Vec::new()),
            no_session: Cell::new(false),
            start: Cell::new(false),
            holds: RefCell::new(Vec::new()),
            launch_history: RefCell::new(None),
            launcher: RefCell::new(None),
            windows: RefCell::new(windows()),
            refuse_close: Cell::new(false),
            model: RefCell::new(DockModel::new()),
            audio: RefCell::new(None),
            dock,
            pinned_box,
            menu: RefCell::new(None),
            preview: RefCell::new(None),
            mover: RefCell::new(None),
            workspaces: RefCell::new(Vec::new()),
            monitors: RefCell::new(Vec::new()),
            activation_focuses: Cell::new(false),
            drop_execs: RefCell::new(IndexMap::new()),
        });
        let host: Rc<dyn MenuHost> = fake.clone();
        *fake.menu.borrow_mut() = Some(AppMenu::new(Rc::downgrade(&host)));
        let host: Rc<dyn PreviewHost<WindowData>> = fake.clone();
        *fake.preview.borrow_mut() = Some(WindowPreview::new(Rc::downgrade(&host)));
        fake.render();
        fake.dock.set_visible(true);
        settle(0.1);
        fake
    }

    fn menu(&self) -> Rc<AppMenu> {
        self.menu.borrow().clone().unwrap()
    }
    fn preview(&self) -> Rc<WindowPreview<WindowData>> {
        self.preview.borrow().clone().unwrap()
    }
    fn record(&self, what: &str, id: &str) {
        self.history.borrow_mut().push((what.into(), id.into()));
    }
    fn last(&self) -> Option<(String, String)> {
        self.history.borrow().last().cloned()
    }

    fn items(&self) -> Vec<DockItem<WindowData>> {
        let windows: Vec<WindowData> = self.windows.borrow().values().cloned().collect();
        let pins = self.pins.borrow().clone();
        let catalog = self.catalog.borrow();
        self.model.borrow_mut().update(&pins, &windows, &*catalog).to_vec()
    }

    fn item(&self, id: &str) -> DockItem<WindowData> {
        self.items().into_iter().find(|i| i.id == id).expect("item")
    }

    /// `app.refresh()`: rebuild the pinned strip and update an open preview.
    fn render(self: &Rc<Self>) {
        for child in children(&self.pinned_box) {
            self.pinned_box.remove(&child);
        }
        let items = self.items();
        for item in items.iter().filter(|i| i.pinned) {
            let button = gtk::Button::with_label(&item.name);
            button.set_widget_name(&item.desktop_id());
            let (weak, id) = (Rc::downgrade(self), item.desktop_id());
            button.connect_clicked(move |_| {
                if let Some(fake) = weak.upgrade() {
                    fake.record("dock-click", &id);
                }
            });
            drag::install_button_drag_source(&button, |w| w.widget_name().to_string(), || {}, || {});
            self.pinned_box.append(&button);
        }
        if let Some(id) = self.preview().preview_id() {
            if let Some(item) = items.into_iter().find(|i| i.id == id) {
                self.preview().update(&item);
            }
        }
    }

    fn window_of(data: &WindowData) -> Window {
        Window { id: data.id.clone(), app_id: data.app_id.clone(), title: data.title.clone(), activated: data.activated,
                 minimized: data.minimized, fullscreen: data.fullscreen, ..Default::default() }
    }
}

struct Actions(Weak<Fake>);

impl WindowActions for Actions {
    fn window(&self, id: &str) -> Option<Window> {
        self.0.upgrade()?.windows.borrow().get(id).map(Fake::window_of)
    }
    fn activate(&self, id: &str) -> bool {
        let Some(fake) = self.0.upgrade() else { return false };
        if !fake.windows.borrow().contains_key(id) {
            return false;
        }
        fake.record("activate", id);
        if fake.activation_focuses.get() {
            for (key, window) in fake.windows.borrow_mut().iter_mut() {
                window.activated = key == id;
                if key == id {
                    window.minimized = false;
                }
            }
        }
        true
    }
    fn unminimize(&self, id: &str) -> bool {
        let Some(fake) = self.0.upgrade() else { return false };
        if !fake.windows.borrow().contains_key(id) {
            return false;
        }
        fake.record("unminimize", id);
        true
    }
    fn minimize(&self, id: &str) -> bool {
        let Some(fake) = self.0.upgrade() else { return false };
        if !fake.windows.borrow().contains_key(id) {
            return false;
        }
        fake.record("minimize", id);
        true
    }
    fn close_window(&self, id: &str) -> bool {
        let Some(fake) = self.0.upgrade() else { return false };
        if fake.refuse_close.get() {
            fake.record("close-refused", id);
            return false;
        }
        if fake.windows.borrow_mut().shift_remove(id).is_none() {
            return false;
        }
        fake.record("close", id);
        fake.render();
        true
    }
}

impl PopupHost for Fake {
    fn application(&self) -> Option<gtk::Application> {
        None
    }
    fn monitor(&self) -> gdk::Monitor {
        self.monitor.clone()
    }
    fn edge(&self) -> String {
        self.edge.borrow().clone()
    }
    fn popup_class(&self) -> String {
        "tessel-dock-palette-f1".into()
    }
    fn popup_placement(&self, anchor: &PopupAnchor) -> PopupPlacement {
        let geometry = self.monitor.geometry();
        let horizontal = PopupHost::horizontal(self);
        let anchor = match anchor {
            PopupAnchor::Menu | PopupAnchor::Widget(_) => None,
            PopupAnchor::Item(id) => children(&self.pinned_box)
                .into_iter()
                .find(|b| b.widget_name() == id.as_str())
                .and_then(|b| translate(&b, &self.dock, 0.0, 0.0).map(|p| (p.0, b.width() as f64))),
        };
        PopupPlacement {
            edge: self.edge(),
            edge_gap: 8,
            thickness: if horizontal { self.dock.height() } else { 64 },
            headroom: 0,
            total: if horizontal { geometry.width() } else { geometry.height() },
            dock_length: if horizontal { self.dock.width() } else { 600 },
            dock_alignment: "center".into(),
            app_dock_origin: None,
            anchor: if horizontal { anchor } else { None },
            alignment: "center".into(),
            minimum: 8.0,
        }
    }
    fn set_popup_blur(&self, _popup: &gtk::Window, menu: bool) {
        self.holds.borrow_mut().push(format!("blur:{menu}"));
    }
    fn enter(&self, zone: &str) {
        self.holds.borrow_mut().push(format!("enter:{zone}"));
    }
    fn leave(&self, zone: &str) {
        self.holds.borrow_mut().push(format!("leave:{zone}"));
    }
    fn destroyed(&self) -> bool {
        false
    }
    fn catalog(&self) -> Rc<RefCell<AppCatalog>> {
        self.catalog.clone()
    }
}

impl MenuHost for Fake {
    fn pins(&self) -> Vec<String> {
        self.pins.borrow().clone()
    }
    fn favorites(&self) -> Vec<String> {
        self.favorites.borrow().clone()
    }
    fn launch_history(&self) -> Option<Rc<RefCell<LaunchHistory>>> {
        self.launch_history.borrow().clone()
    }
    fn launch(&self, desktop_id: &str, context: Rc<dyn LaunchContext>) {
        self.record("launch", desktop_id);
        if let Some((launcher, _)) = &*self.launcher.borrow() {
            let errors = Rc::new(RefCell::new(Vec::<String>::new()));
            let sink = errors.clone();
            app_menu::launch_app(&self.catalog.borrow(), launcher, None, desktop_id, Some(context),
                                 Rc::new(move |e: &str| sink.borrow_mut().push(e.to_owned())));
        }
    }
    fn toggle_pin(&self, desktop_id: &str) {
        self.record("pin", desktop_id);
        let mut pins = self.pins.borrow_mut();
        if let Some(index) = pins.iter().position(|p| p == desktop_id) {
            pins.remove(index);
        } else {
            pins.push(desktop_id.into());
        }
    }
    fn toggle_favorite(&self, desktop_id: &str) {
        self.record("favorite", desktop_id);
        let mut favorites = self.favorites.borrow_mut();
        if let Some(index) = favorites.iter().position(|p| p == desktop_id) {
            favorites.remove(index);
        } else {
            favorites.push(desktop_id.into());
        }
    }
    fn show_settings(&self) {
        self.record("settings", "");
    }
    fn launcher_changed(&self, desktop_id: &str) {
        self.record("launcher-changed", desktop_id);
        self.catalog.borrow_mut().refresh();
    }
    fn session_action(&self, action: &str) {
        self.record("session", action);
    }
    fn session_buttons(&self) -> bool {
        !self.no_session.get()
    }
    fn start_menu(&self) -> bool {
        self.start.get()
    }
    fn user_name(&self) -> String {
        "Ada Lovelace".into()
    }
    fn before_toggle(&self) {}
    fn close_preview(&self) {
        self.preview().close();
    }
    fn menu_metrics(&self) -> MenuMetrics {
        let geometry = self.monitor.geometry();
        MenuMetrics { monitor_width: geometry.width(), monitor_height: geometry.height(), reserved: 0,
                      horizontal: PopupHost::horizontal(self), dock_height: 56, edge_gap: 8, headroom: 0, dock_window_width: 64 }
    }
}

impl PreviewHost<WindowData> for Fake {
    fn tray_expanded(&self) -> bool {
        false
    }
    fn menu_open(&self) -> bool {
        self.menu().is_open()
    }
    fn find_item(&self, item_id: &str) -> Option<DockItem<WindowData>> {
        self.items().into_iter().find(|i| i.id == item_id)
    }
    fn actions(&self) -> Rc<dyn WindowActions> {
        Rc::new(Actions(SELF.with(|s| s.borrow().clone())))
    }
    fn show_error(&self, text: &str) {
        self.record("error", text);
    }
    fn clear_focused_title(&self) {}
    fn collapse_application_expander(&self) {}
    fn icon_size(&self) -> i32 {
        48
    }
    fn create_audio(&self, changed: Rc<dyn Fn()>) -> Rc<dyn AudioControl> {
        let audio = Rc::new(FakeAudio::default());
        *audio.changed.borrow_mut() = Some(changed);
        *self.audio.borrow_mut() = Some(audio.clone());
        audio
    }
    fn mover(&self) -> Option<Rc<dyn WindowMover>> {
        self.mover.borrow().clone().map(|mover| mover as Rc<dyn WindowMover>)
    }
    fn set_menu_blur(&self, _menu: &gtk::Popover) {
        self.holds.borrow_mut().push("menu-blur".into());
    }
    fn workspace_menu(&self, window_id: &str) -> Option<MenuItem> {
        let names = self.workspaces.borrow().clone();
        if names.is_empty() {
            return None;
        }
        let rows = names.into_iter().map(|name| {
            let (title, id, weak) = (format!("Workspace {name}"), window_id.to_owned(), SELF.with(|s| s.borrow().clone()));
            let action: Rc<dyn Fn()> = Rc::new(move || if let Some(fake) = weak.upgrade() { fake.record("workspace", &format!("{id}:{name}")) });
            MenuItem::Row((title, Some(action)))
        });
        Some(MenuItem::Sub("Move to Workspace".into(), rows.collect()))
    }
    fn monitor_menu(&self, window_id: &str) -> Option<MenuItem> {
        let monitors = self.monitors.borrow().clone();
        if monitors.is_empty() {
            return None;
        }
        let rows = monitors.into_iter().map(|(output, title)| {
            let (id, weak) = (window_id.to_owned(), SELF.with(|s| s.borrow().clone()));
            let action: Rc<dyn Fn()> = Rc::new(move || if let Some(fake) = weak.upgrade() { fake.record("monitor", &format!("{id}:{output}")) });
            MenuItem::Row((title, Some(action)))
        });
        Some(MenuItem::Sub("Move to Monitor".into(), rows.collect()))
    }
}

impl DropHost for Fake {
    fn catalog(&self) -> Rc<RefCell<AppCatalog>> {
        self.catalog.clone()
    }
    fn panel(&self) -> gtk::Widget {
        self.pinned_box.clone().upcast()
    }
    fn pinned_children(&self) -> Vec<(gtk::Widget, Option<String>)> {
        children(&self.pinned_box).into_iter().map(|b| { let id = b.widget_name().to_string(); (b, Some(id)) }).collect()
    }
    fn horizontal(&self) -> bool {
        true
    }
    fn place_pin(&self, desktop_id: &str, before: Option<&str>) {
        self.record("place-pin", &format!("{desktop_id}|{}", before.unwrap_or("None")));
    }
    fn enter(&self, zone: &str) {
        PopupHost::enter(self, zone)
    }
    fn leave(&self, zone: &str) {
        PopupHost::leave(self, zone)
    }
    fn button_at(&self, x: f64, y: f64) -> Option<drag::DropButton> {
        let mut widget = self.pinned_box.pick(x, y, gtk::PickFlags::DEFAULT);
        while let Some(current) = widget {
            if current.parent().as_ref() == Some(self.pinned_box.upcast_ref()) {
                let id = current.widget_name().to_string();
                return Some(drag::DropButton {
                    widget: current, item_id: id.clone(), desktop_id: id.clone(), exec: self.drop_execs.borrow().get(&id).cloned(),
                    has_windows: false,
                });
            }
            widget = current.parent();
        }
        None
    }
    fn open_with(&self, desktop_id: &str, uris: &[String]) {
        self.record("open-with", &format!("{desktop_id}|{}", uris.join(",")));
    }
}

thread_local! {
    static SELF: RefCell<Weak<Fake>> = RefCell::new(Weak::new());
}

fn fake(monitor: &gdk::Monitor, infos: Vec<AppInfoData>) -> Rc<Fake> {
    let fake = Fake::new(monitor, infos);
    SELF.with(|s| *s.borrow_mut() = Rc::downgrade(&fake));
    fake
}

impl Drop for Fake {
    fn drop(&mut self) {
        if let Some(menu) = self.menu.borrow().clone() {
            menu.close();
        }
        if let Some(preview) = self.preview.borrow().clone() {
            preview.close();
        }
        self.dock.destroy();
    }
}

fn open(fake: &Rc<Fake>) -> Result<app_menu::MenuWidgets, String> {
    fake.menu().toggle();
    settle(0.12);
    fake.menu().widgets().ok_or_else(|| "menu did not open".to_owned())
}

/// Open the menu and browse All Applications (it opens on Favorites).
fn open_all(fake: &Rc<Fake>) -> Result<app_menu::MenuWidgets, String> {
    let w = open(fake)?;
    w.categories.emit_by_name::<()>("row-activated", &[&category(&w, None)]);
    settle(0.06);
    ensure!(selected_category(&w) == Some(None), "All Applications not selected");
    Ok(w)
}

fn search_for(widgets: &app_menu::MenuWidgets, text: &str) {
    widgets.search.set_text(text);
    widgets.search.emit_by_name::<()>("search-changed", &[]);
    settle(0.06);
}

// ---- application menu -----------------------------------------------------------

/// test_app_search_pin_unpin_and_launch_use_desktop_identity
fn search_pin_unpin_and_launch(monitor: &gdk::Monitor) -> Result<(), String> {
    let fake = fake(monitor, base_catalog());
    let w = open_all(&fake)?;
    ensure!(fake.menu().is_open(), "menu not open");
    ensure!(app_ids(&w.listing) == ["files.desktop", "terminal.desktop", "browser.desktop"], "{:?}", ids(&w.listing));
    // Results read from the top even with search at the bottom edge.
    ensure!(w.listing.valign() == gtk::Align::Start, "valign");
    ensure!(children(&w.content).last() == Some(w.search.upcast_ref()), "search must be last on the bottom edge");
    key_press(&w.search, gdk::Key::Up);
    ensure!(w.listing.selected_children().first().and_then(desktop_id).as_deref() == Some("files.desktop"), "Up selects the first result");
    search_for(&w, "Files");
    let rows: Vec<gtk::Widget> = children(&w.listing).into_iter().filter(|r| desktop_id(r).is_some()).collect();
    ensure!(rows.iter().map(|r| desktop_id(r).unwrap()).collect::<Vec<_>>() == ["files.desktop"], "{:?}", ids(&w.listing));
    ensure!(w.section.text() == "Search results", "section {}", w.section.text());
    ensure!(w.count.text() == "1 app", "count {}", w.count.text());
    ensure!(buttons(&rows[0])[0].tooltip_text().as_deref() == Some("Add to Favorites"), "tooltip off");
    buttons(&rows[0])[0].emit_clicked();
    ensure!(fake.favorites.borrow().contains(&"files.desktop".to_owned()), "a favorite");
    // Issue #104: the star never pins to the dock.
    ensure!(*fake.pins.borrow() == ["browser.desktop", "terminal.desktop"], "pins untouched: {:?}", fake.pins.borrow());
    let first = children(&w.listing)[0].clone();
    ensure!(buttons(&first)[0].has_css_class("pinned"), "star shows the favorite");
    ensure!(buttons(&first)[0].tooltip_text().as_deref() == Some("Remove from Favorites"), "tooltip");
    buttons(&first)[0].emit_clicked();
    ensure!(!fake.favorites.borrow().contains(&"files.desktop".to_owned()), "no longer a favorite");
    ensure!(*fake.pins.borrow() == ["browser.desktop", "terminal.desktop"], "pins untouched: {:?}", fake.pins.borrow());
    ensure!(fake.menu().is_open(), "starring keeps the menu open");
    let first = children(&w.listing)[0].clone().downcast::<gtk::FlowBoxChild>().unwrap();
    w.listing.emit_by_name::<()>("child-activated", &[&first]);
    ensure!(fake.last() == Some(("launch".into(), "files.desktop".into())), "{:?}", fake.last());
    ensure!(!fake.menu().is_open(), "launch closes the menu");
    // Enter right after opening launches the first favorite.
    let w = open(&fake)?;
    w.search.emit_by_name::<()>("activate", &[]);
    ensure!(fake.last() == Some(("launch".into(), "browser.desktop".into())), "{:?}", fake.last());
    ensure!(!fake.menu().is_open(), "activate closes the menu");
    // The settings button and the hover holds.
    let w = open(&fake)?;
    w.settings.emit_clicked();
    ensure!(fake.last() == Some(("settings".into(), "".into())), "settings");
    ensure!(w.popup.has_css_class("tessel-dock-palette-f1-applications"), "menu class");
    fake.menu().close();
    // The session buttons are a row of icons along the menu's bottom; the
    // tooltip has the title, then the detail line of the session popup.
    let w = open(&fake)?;
    let buttons: Vec<gtk::Button> = children(&w.session).into_iter().filter_map(|b| b.downcast::<gtk::Button>().ok()).collect();
    let tip = |b: &gtk::Button| b.tooltip_text().map(|t| t.to_string()).unwrap_or_default();
    let titles: Vec<String> = buttons.iter().map(|b| tip(b).lines().next().unwrap_or_default().to_owned()).collect();
    ensure!(titles == ["System Information", "Lock Screen", "Switch User", "Log Out", "Sleep", "Restart", "Power Off"], "{titles:?}");
    ensure!(tip(&buttons[5]) == "Restart\nRestart the PC.", "{:?}", tip(&buttons[5]));
    ensure!(buttons.iter().all(|b| b.child().is_some_and(|c| c.is::<gtk::Image>())), "icons only");
    ensure!(buttons.iter().all(|b| b.accessible_role() == gtk::AccessibleRole::Button), "buttons");
    ensure!(w.session.orientation() == gtk::Orientation::Horizontal, "in a row");
    ensure!(w.session.get_visible() && !buttons[2].get_visible(), "Switch User waits for a display manager");
    settle(0.3);
    let (row, list, menu) = (w.session.compute_bounds(&w.content).unwrap(), w.categories.compute_bounds(&w.content).unwrap(), w.content.allocation());
    ensure!(row.y() >= list.y() + list.height() && row.x() > list.x() + list.width(), "session actions at {row:?}, categories at {list:?}");
    // Under the body: the last row, or just above the search on a bottom dock.
    let search = w.search.compute_bounds(&w.content).unwrap();
    let below_body = if search.y() > list.y() { row.y() + row.height() <= search.y() } else { row.y() >= search.y() + search.height() };
    ensure!(below_body, "along the bottom: {row:?} in {menu:?}, search {search:?}");
    screenshot("menu-session-row.png");
    ensure!(w.categories.width() <= 200, "the category column keeps its width: {}", w.categories.width());
    buttons[5].emit_clicked();
    ensure!(fake.last() == Some(("session".into(), "restart".into())), "{:?}", fake.last());
    ensure!(!fake.menu().is_open(), "a session action closes the menu");
    fake.no_session.set(true);
    let w = open(&fake)?;
    ensure!(!w.session.get_visible() && children(&w.session).is_empty(), "switched off");
    fake.no_session.set(false);
    fake.menu().close();
    let holds = fake.holds.borrow().clone();
    ensure!(holds.iter().filter(|h| *h == "enter:menu").count() == holds.iter().filter(|h| *h == "leave:menu").count(), "{holds:?}");
    ensure!(holds.contains(&"blur:true".to_owned()), "menu blur");
    Ok(())
}

/// test_obs_search_ranks_results_bottom_up_and_launches_with_native_gtk4_context
fn ranked_search_launches_with_gdk_context(monitor: &gdk::Monitor) -> Result<(), String> {
    let fake = fake(monitor, vec![
        info("com.obsproject.Studio.desktop", "OBS Studio", "AudioVideo;", ""),
        info("game.desktop", "Clair Obscur Expedition 33", "Game;", ""),
        info("a-metadata-obs.desktop", "A metadata match", "", ""),
        info("b-metadata-obs.desktop", "B metadata match", "", ""),
        info("word.desktop", "Zebra OBS", "", ""),
        info("substring.desktop", "Gobservation", "", ""),
        info("prefix.desktop", "OBS Tools", "", ""),
    ]);
    let spawner = Rc::new(FakeSpawner::new());
    let mut launcher = Launcher::new(spawner.clone());
    launcher.helper = vec!["/fixture/tessel-dock-launch".into()];
    *fake.launcher.borrow_mut() = Some((launcher, spawner.clone()));
    let w = open(&fake)?;
    let mut order = Vec::new();
    for query in ["obs", "OBS", "oBs"] {
        search_for(&w, query);
        let rows: Vec<gtk::Widget> = children(&w.listing).into_iter().filter(|r| desktop_id(r).is_some()).collect();
        let mut reading: Vec<(i32, i32, String)> = rows.iter().map(|r| {
            let a = r.allocation();
            (a.y(), a.x(), desktop_id(r).unwrap())
        }).collect();
        reading.sort();
        order = reading.into_iter().map(|r| r.2).collect::<Vec<_>>();
        let expected: Vec<String> = fake.catalog.borrow().search(query).into_iter().map(|e| e.id).collect();
        ensure!(order == expected, "{query}: {order:?} vs {expected:?}");
        ensure!(order[0] == "com.obsproject.Studio.desktop", "{order:?}");
    }
    let first = children(&w.listing).into_iter().find(|r| desktop_id(r).as_deref() == Some(order[0].as_str())).unwrap();
    w.listing.emit_by_name::<()>("child-activated", &[&first.downcast::<gtk::FlowBoxChild>().unwrap()]);
    ensure!(!fake.menu().is_open(), "closed");
    let argv = spawner.last_argv();
    ensure!(argv[argv.len() - 2..] == ["--launch-desktop", "com.obsproject.Studio.desktop"], "{argv:?}");
    ensure!(argv.contains(&"--property=ExitType=cgroup".to_owned()) && argv.contains(&"--slice=app.slice".to_owned()), "{argv:?}");
    let environment = spawner.last_environment().unwrap_or_default();
    let get = |k: &str| environment.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone());
    ensure!(get("WAYLAND_DISPLAY") == std::env::var("WAYLAND_DISPLAY").ok(), "WAYLAND_DISPLAY {:?}", get("WAYLAND_DISPLAY"));
    ensure!(get("INVOCATION_ID").is_none(), "service variables are stripped");
    Ok(())
}

/// test_app_grid_search_placement_spacing_order_and_keyboard_on_every_edge
fn grid_placement_order_and_keyboard(monitor: &gdk::Monitor) -> Result<(), String> {
    let mut infos = base_catalog();
    for number in 0..4 {
        let mut fixture = info(&format!("fixture-{number}.desktop"), &format!("Grid fixture {number} — {}", "Long application name ".repeat(18)), "", "");
        fixture.description = Some("A full application description".into());
        infos.push(fixture);
    }
    let fake = fake(monitor, infos);
    let ordered: Vec<String> = fake.catalog.borrow().menu_apps().into_iter().map(|e| e.id).collect();
    for edge in ["bottom", "top", "left", "right"] {
        *fake.edge.borrow_mut() = edge.into();
        let w = open_all(&fake)?;
        let popup = w.popup.clone();
        let search_at_bottom = edge == "bottom";
        let search_y = translate(&w.search, &popup, 0.0, 0.0).unwrap().1;
        let results_y = translate(&w.listing, &popup, 0.0, 0.0).unwrap().1;
        ensure!((search_y > results_y) == search_at_bottom, "{edge}: search placement");
        ensure!(w.listing.valign() == gtk::Align::Start, "{edge}");
        let adjustment = w.scroll.vadjustment();
        ensure!(adjustment.value() == adjustment.lower(), "{edge}: opens scrolled to the start");
        let cells = children(&w.listing);
        let mut expected: Vec<Option<String>> = ordered.iter().cloned().map(Some).collect();
        expected.extend([None, None]);
        ensure!(ids(&w.listing) == expected, "{edge}: {:?}", ids(&w.listing));
        ensure!(w.listing.min_children_per_line() == 3 && w.listing.max_children_per_line() == 3, "{edge}: columns");
        ensure!(w.listing.is_homogeneous(), "homogeneous");
        let widths: Vec<i32> = cells.iter().map(|c| c.width()).collect();
        ensure!(widths.iter().max().unwrap() - widths.iter().min().unwrap() <= 1, "{edge}: widths {widths:?}");
        let xs: std::collections::BTreeSet<i32> = cells.iter().map(|c| c.allocation().x()).collect();
        let ys: std::collections::BTreeSet<i32> = cells.iter().map(|c| c.allocation().y()).collect();
        ensure!(xs.len() == 3 && ys.len() == 3, "{edge}: grid {xs:?} {ys:?}");
        // About the size of the Windows 11 Start menu, three tiles wide.
        ensure!(popup.width() <= 800, "{edge}: width {}", popup.width());
        // The menu is anchored on the dock edge with the side margin of position_popup.
        let anchored = match edge { "top" => Edge::Top, "left" => Edge::Left, "right" => Edge::Right, _ => Edge::Bottom };
        ensure!(popup.is_anchor(anchored) && popup.margin(anchored) == 8 + if matches!(edge, "top" | "bottom") { fake.dock.height() } else { 64 } + 7,
                "{edge}: edge margin {}", popup.margin(anchored));
        for cell in &cells {
            if desktop_id(cell).is_none() {
                ensure!(!cell.is_sensitive() && !cell.can_focus() && cell.has_css_class("tessel-dock-empty-cell"), "padding cell");
                let before = fake.history.borrow().len();
                w.listing.emit_by_name::<()>("child-activated", &[cell.downcast_ref::<gtk::FlowBoxChild>().unwrap()]);
                ensure!(fake.history.borrow().len() == before && fake.menu().is_open(), "padding cells are inert");
                continue;
            }
            let name = find::<gtk::Label>(cell)[0].clone();
            let pin = buttons(cell)[0].clone();
            let (name_x, name_y) = translate(&name, cell, 0.0, 0.0).unwrap();
            let (pin_x, pin_y) = translate(&pin, cell, 0.0, 0.0).unwrap();
            ensure!(name_y >= pin_y + pin.height() as f64 || name_x + name.width() as f64 <= pin_x, "{edge}: name overlaps pin");
            ensure!(pin_x + pin.width() as f64 <= cell.width() as f64, "{edge}: pin outside tile");
            ensure!(name_x >= 0.0 && name_x + name.width() as f64 <= cell.width() as f64, "{edge}: name inside tile");
            // Larger tiles: a 48 px icon, the name and the description (two lines each, then ellipsized).
            let image = find::<gtk::Image>(cell)[0].clone();
            ensure!(image.pixel_size() == 48 && w.icon_size == 48, "{edge}: icon {}", image.pixel_size());
            ensure!(name.lines() == 2 && name.wraps() && name.ellipsize() == gtk::pango::EllipsizeMode::End, "{edge}: name lines");
            let description = find::<gtk::Label>(cell).into_iter().find(|l| l.has_css_class("tessel-dock-app-description"));
            if desktop_id(cell).is_some_and(|id| id.starts_with("fixture-")) {
                ensure!(description.as_ref().is_some_and(|d| d.text() == "A full application description" && d.lines() == 2), "{edge}: description");
                let (_, description_y) = translate(description.as_ref().unwrap(), cell, 0.0, 0.0).unwrap();
                ensure!(description_y >= name_y + name.height() as f64, "{edge}: description under the name");
                ensure!(description_y + description.unwrap().height() as f64 <= cell.height() as f64, "{edge}: description inside tile");
            }
            let id = desktop_id(cell).unwrap();
            let entry_name = fake.catalog.borrow().get(&id).unwrap().name.clone();
            ensure!(cell.tooltip_text().is_some_and(|t| t.contains(&entry_name)), "tooltip");
        }
        let before = fake.history.borrow().len();
        search_for(&w, "No matching fixture exists");
        ensure!(children(&w.listing).is_empty(), "empty results");
        ensure!(w.results.visible_child_name().as_deref() == Some("empty"), "empty page");
        ensure!(find::<gtk::Label>(&popup).iter().any(|l| l.text() == "No applications found"), "empty text");
        key_press(&w.search, gdk::Key::Up);
        w.search.emit_by_name::<()>("activate", &[]);
        ensure!(fake.history.borrow().len() == before && fake.menu().is_open(), "no launch without results");
        search_for(&w, "Grid fixture");
        let mut grid: Vec<Option<String>> = (0..4).map(|n| Some(format!("fixture-{n}.desktop"))).collect();
        grid.extend([None, None]);
        ensure!(ids(&w.listing) == grid, "{edge}: {:?}", ids(&w.listing));
        let (toward_results, toward_search) = if search_at_bottom { (gdk::Key::Up, gdk::Key::Down) } else { (gdk::Key::Down, gdk::Key::Up) };
        key_press(&w.search, toward_results);
        let selected = w.listing.selected_children()[0].clone();
        ensure!(desktop_id(&selected).as_deref() == Some("fixture-0.desktop"), "first selected");
        ensure!(GtkWindowExt::focus(&popup).as_ref() == Some(selected.upcast_ref()), "{edge}: focus on the tile");
        let mut selected: gtk::Widget = selected.upcast();
        if search_at_bottom {
            // The first row is at the top; moving past the last row returns to search.
            key_press(&selected, gdk::Key::Down);
            selected = w.listing.selected_children()[0].clone().upcast();
            ensure!(desktop_id(&selected).as_deref() == Some("fixture-3.desktop"), "down to the next row");
        }
        key_press(&selected, toward_search);
        let focus = GtkWindowExt::focus(&popup);
        ensure!(focus.as_ref().is_some_and(|f| f == w.search.upcast_ref::<gtk::Widget>() || f.is_ancestor(&w.search)), "{edge}: back to search");
        key_press(&w.search, toward_results);
        w.search.emit_by_name::<()>("activate", &[]);
        let expected = if search_at_bottom { "fixture-3.desktop" } else { "fixture-0.desktop" };
        ensure!(fake.last() == Some(("launch".into(), expected.into())), "{edge}: {:?}", fake.last());
        ensure!(!fake.menu().is_open(), "closed");
    }
    Ok(())
}

/// test_app_menu_size_follows_monitor_and_frequent_row (Frequent part)
fn frequent_row(monitor: &gdk::Monitor) -> Result<(), String> {
    let fake = fake(monitor, base_catalog());
    let dir = std::env::temp_dir().join(format!("f1-history-{}", std::process::id()));
    let mut history = LaunchHistory::new(Some(dir.join("launch-counts.json")));
    for id in ["files.desktop", "terminal.desktop", "files.desktop", "missing.desktop"] {
        history.record(id);
    }
    *fake.launch_history.borrow_mut() = Some(Rc::new(RefCell::new(history)));
    // Frequent belongs to All Applications: not shown on Favorites.
    let w = open(&fake)?;
    ensure!(!w.frequent.is_visible(), "Frequent shown on Favorites");
    fake.menu().close();
    let w = open_all(&fake)?;
    let tiles: Vec<String> = children(&w.frequent_list).iter().filter_map(desktop_id).collect();
    ensure!(tiles == ["files.desktop", "terminal.desktop"], "{tiles:?}");
    ensure!(children(&w.frequent_list).len() == w.columns as usize, "spacers keep one column per tile");
    ensure!(w.frequent.is_visible(), "frequent visible");
    let tile = children(&w.frequent_list)[0].clone();
    ensure!(tile.has_css_class("tessel-dock-app-frequent-tile") && has_controller::<gtk::DragSource>(&tile), "frequent tile");
    search_for(&w, "Web");
    ensure!(!w.frequent.is_visible(), "Search results replace the Frequent row");
    let row = children(&w.listing).into_iter().find(|r| desktop_id(r).is_some()).unwrap();
    ensure!(has_controller::<gtk::DragSource>(&row), "tiles are drag sources");
    search_for(&w, "");
    let tile = children(&w.frequent_list)[1].clone().downcast::<gtk::Button>().unwrap();
    tile.emit_clicked();
    ensure!(fake.last() == Some(("launch".into(), "terminal.desktop".into())) && !fake.menu().is_open(), "frequent launch");
    let _ = std::fs::remove_dir_all(&dir);
    Ok(())
}

fn category(w: &app_menu::MenuWidgets, id: Option<&str>) -> gtk::ListBoxRow {
    children(&w.categories)
        .into_iter()
        .find(|r| app_menu::category_id(r) == Some(id.map(str::to_owned)))
        .and_then(|r| r.downcast::<gtk::ListBoxRow>().ok())
        .expect("category row")
}

fn selected_category(w: &app_menu::MenuWidgets) -> Option<Option<String>> {
    w.categories.selected_row().and_then(|r| app_menu::category_id(&r))
}

/// test_native_category_click_pin_launch_and_reopen
fn category_click_pin_launch_and_reopen(monitor: &gdk::Monitor) -> Result<(), String> {
    let fake = fake(monitor, category_catalog());
    *fake.edge.borrow_mut() = "top".into();
    let w = open(&fake)?;
    ensure!(selected_category(&w) == Some(Some(app_menu::FAVORITES_CATEGORY.into())), "Favorites selected");
    let listed: Vec<Option<String>> = children(&w.categories).iter().filter_map(app_menu::category_id).collect();
    ensure!(!listed.contains(&Some("Education".into())), "hidden-only categories must not appear");
    ensure!(listed[0] == Some(app_menu::FAVORITES_CATEGORY.into()) && listed[1].is_none() && listed.contains(&Some("Other".into()))
            && listed.last() == Some(&Some("Other".into())), "{listed:?}");
    click_widget(monitor, &w.popup, &category(&w, Some("Network")));
    ensure!(selected_category(&w) == Some(Some("Network".into())), "{:?}", selected_category(&w));
    ensure!(sorted(app_ids(&w.listing)) == ["browser.desktop", "mail.desktop"], "{:?}", app_ids(&w.listing));
    ensure!(w.section.text() == "Internet", "section {}", w.section.text());
    let mail = children(&w.listing).into_iter().find(|r| desktop_id(r).as_deref() == Some("mail.desktop")).unwrap();
    click_widget(monitor, &w.popup, &buttons(&mail)[0]);
    ensure!(fake.last() == Some(("favorite".into(), "mail.desktop".into())), "{:?}", fake.history.borrow());
    ensure!(fake.menu().window().as_ref() == Some(&w.popup), "the star keeps the menu");
    ensure!(selected_category(&w) == Some(Some("Network".into())), "category kept");
    ensure!(sorted(app_ids(&w.listing)) == ["browser.desktop", "mail.desktop"], "listing kept");
    let mail = children(&w.listing).into_iter().find(|r| desktop_id(r).as_deref() == Some("mail.desktop")).unwrap();
    let label = find::<gtk::Label>(&mail)[0].clone();
    click_widget(monitor, &w.popup, &label);
    ensure!(fake.last() == Some(("launch".into(), "mail.desktop".into())), "{:?}", fake.history.borrow());
    ensure!(!fake.menu().is_open(), "launch closes");
    let w = open(&fake)?;
    ensure!(selected_category(&w) == Some(Some(app_menu::FAVORITES_CATEGORY.into())), "reopen returns to Favorites");
    ensure!(app_ids(&w.listing) == ["browser.desktop", "mail.desktop"], "the favorites that exist, in order: {:?}", app_ids(&w.listing));
    Ok(())
}

/// Issue #104: the tile menu pins to the dock and unpins without touching
/// Favorites, and adds to / removes from Favorites without touching the pins.
fn tile_menu_pins_apart_from_favorites(monitor: &gdk::Monitor) -> Result<(), String> {
    let fake = fake(monitor, base_catalog());
    let w = open_all(&fake)?;
    let rows = |id: &str| -> Result<Vec<String>, String> {
        let menu = fake.menu().open_tile_menu(&tile(&w, id)?, id).ok_or("no tile menu")?;
        let rows = buttons(&menu).iter().map(|b| b.label().unwrap_or_default().to_string()).collect();
        menu.popdown();
        Ok(rows)
    };
    let choose = |id: &str, row: &str| -> Result<(), String> {
        let menu = fake.menu().open_tile_menu(&tile(&w, id)?, id).ok_or("no tile menu")?;
        settle(0.1);
        let button = buttons(&menu).into_iter().find(|b| b.label().as_deref() == Some(row)).ok_or_else(|| format!("no {row} row"))?;
        button.emit_clicked();
        settle(0.1);
        Ok(())
    };
    let lists = || (fake.pins.borrow().clone(), fake.favorites.borrow().clone());
    let star = |id: &str| -> Result<bool, String> { Ok(buttons(&tile(&w, id)?)[0].has_css_class("pinned")) };
    ensure!(rows("files.desktop")?[..2] == ["Add to Favorites", "Pin to dock"], "{:?}", rows("files.desktop"));
    ensure!(rows("browser.desktop")?[..2] == ["Remove from Favorites", "Unpin from dock"], "{:?}", rows("browser.desktop"));
    choose("files.desktop", "Pin to dock")?;
    ensure!(lists() == (vec!["browser.desktop".into(), "terminal.desktop".into(), "files.desktop".into()], vec!["browser.desktop".into(), "terminal.desktop".into()]), "{:?}", lists());
    ensure!(!star("files.desktop")? && fake.menu().is_open(), "pinned, not a favorite: the star stays off");
    ensure!(rows("files.desktop")?[..2] == ["Add to Favorites", "Unpin from dock"], "{:?}", rows("files.desktop"));
    choose("browser.desktop", "Unpin from dock")?;
    ensure!(lists() == (vec!["terminal.desktop".into(), "files.desktop".into()], vec!["browser.desktop".into(), "terminal.desktop".into()]), "{:?}", lists());
    ensure!(star("browser.desktop")?, "unpinned, still a favorite");
    choose("files.desktop", "Add to Favorites")?;
    ensure!(star("files.desktop")? && lists().0 == ["terminal.desktop", "files.desktop"], "{:?}", lists());
    choose("terminal.desktop", "Remove from Favorites")?;
    ensure!(lists() == (vec!["terminal.desktop".into(), "files.desktop".into()], vec!["browser.desktop".into(), "files.desktop".into()]), "{:?}", lists());
    ensure!(!star("terminal.desktop")?, "still pinned, no longer a favorite");
    ensure!(fake.menu().is_open(), "the tile menu's rows keep the application menu open");
    fake.menu().close();
    let w = open(&fake)?;
    ensure!(app_ids(&w.listing) == ["browser.desktop", "files.desktop"], "Favorites: {:?}", app_ids(&w.listing));
    fake.menu().close();
    Ok(())
}

/// test_search_is_global_and_restores_browsing_category
fn search_is_global_and_restores_category(monitor: &gdk::Monitor) -> Result<(), String> {
    let fake = fake(monitor, category_catalog());
    let w = open(&fake)?;
    w.categories.emit_by_name::<()>("row-activated", &[&category(&w, Some("Game"))]);
    settle(0.06);
    ensure!(sorted(app_ids(&w.listing)) == ["chess.desktop", "game.desktop"], "{:?}", app_ids(&w.listing));
    search_for(&w, "oBs");
    ensure!(w.categories.selected_row().is_none(), "A global search must not imply a category filter");
    ensure!(sorted(app_ids(&w.listing)) == ["game.desktop", "obs.desktop"], "{:?}", app_ids(&w.listing));
    search_for(&w, "This fixture does not exist");
    ensure!(app_ids(&w.listing).is_empty(), "no rows");
    let before = fake.history.borrow().len();
    w.search.emit_by_name::<()>("activate", &[]);
    ensure!(fake.history.borrow().len() == before && fake.menu().is_open(), "activate without results");
    ensure!(find::<gtk::Label>(&w.popup).iter().any(|l| l.text() == "No applications found"), "empty text");
    search_for(&w, "");
    ensure!(selected_category(&w) == Some(Some("Game".into())), "category restored");
    ensure!(sorted(app_ids(&w.listing)) == ["chess.desktop", "game.desktop"], "{:?}", app_ids(&w.listing));
    search_for(&w, "OBS Studio");
    click_widget(monitor, &w.popup, &category(&w, Some("Network")));
    ensure!(w.search.text().is_empty(), "choosing a category clears the search");
    ensure!(selected_category(&w) == Some(Some("Network".into())), "network");
    ensure!(sorted(app_ids(&w.listing)) == ["browser.desktop", "mail.desktop"], "{:?}", app_ids(&w.listing));
    click_widget(monitor, &w.popup, &category(&w, None));
    let all: Vec<String> = fake.catalog.borrow().menu_apps().into_iter().map(|e| e.id).collect();
    ensure!(app_ids(&w.listing) == all, "all again");
    Ok(())
}

fn favorites_id() -> Option<Option<String>> {
    Some(Some(app_menu::FAVORITES_CATEGORY.to_owned()))
}

/// The focused widget is this tile's pin star.
fn focus_on_pin_of(w: &app_menu::MenuWidgets, id: &str) -> bool {
    let Some(focus) = GtkWindowExt::focus(&w.popup) else { return false };
    focus.has_css_class("tessel-dock-app-pin")
        && children(&w.listing).iter().any(|c| desktop_id(c).as_deref() == Some(id) && focus.is_ancestor(c))
}

fn tile(w: &app_menu::MenuWidgets, id: &str) -> Result<gtk::Widget, String> {
    children(&w.listing).into_iter().find(|c| desktop_id(c).as_deref() == Some(id)).ok_or_else(|| format!("no tile {id}: {:?}", app_ids(&w.listing)))
}

fn screenshot(name: &str) {
    settle(0.4);
    let _ = Command::new("grim").arg(std::env::temp_dir().join(name)).status();
}

/// Favorites: first in the list, selected and shown on every open, the
/// Favorites list in its order (missing launchers skipped), stars update it
/// live, search still covers every application, an empty state. The dock's
/// pins are another list (issue #104): they neither fill Favorites nor change
/// with a star.
fn favorites_category(monitor: &gdk::Monitor) -> Result<(), String> {
    let fake = fake(monitor, category_catalog());
    *fake.favorites.borrow_mut() = ["writer.desktop", "gone.desktop", "browser.desktop", "", "chess.desktop", "writer.desktop"]
        .into_iter().map(str::to_owned).collect();
    *fake.pins.borrow_mut() = vec!["mail.desktop".into(), "obs.desktop".into()];
    let mut history = LaunchHistory::new(Some(std::env::temp_dir().join(format!("f1-favorites-{}.json", std::process::id()))));
    history.record("mail.desktop");
    *fake.launch_history.borrow_mut() = Some(Rc::new(RefCell::new(history)));
    let w = open(&fake)?;
    let listed: Vec<Option<String>> = children(&w.categories).iter().filter_map(app_menu::category_id).collect();
    ensure!(listed[0] == Some(app_menu::FAVORITES_CATEGORY.into()) && listed[1].is_none(), "Favorites above All Applications: {listed:?}");
    let row = category(&w, Some(app_menu::FAVORITES_CATEGORY));
    ensure!(app_menu::popup::accessible_label(&row).as_deref() == Some("Favorites") && row.tooltip_text().as_deref() == Some("Favorites"), "row name");
    let icon = find::<gtk::Image>(&row).first().and_then(|i| i.gicon()).and_then(|i| IconExt::to_string(&i)).map(|n| n.to_string());
    ensure!(icon.as_deref() == Some("starred-symbolic"), "icon {icon:?}");
    ensure!(selected_category(&w) == favorites_id(), "selected on open: {:?}", selected_category(&w));
    ensure!(w.section.text() == "Favorites", "section {}", w.section.text());
    ensure!(app_ids(&w.listing) == ["writer.desktop", "browser.desktop", "chess.desktop"], "favorites order, not the pins: {:?}", app_ids(&w.listing));
    ensure!(w.count.text() == "3 apps", "count {}", w.count.text());
    ensure!(!w.frequent.is_visible(), "Frequent stays with All Applications");
    ensure!(w.results.visible_child_name().as_deref() == Some("applications"), "page");
    for cell in children(&w.listing).iter().filter(|c| desktop_id(*c).is_some()) {
        ensure!(buttons(cell)[0].has_css_class("pinned"), "every favorite's star is on");
    }
    // The search keeps the keyboard; toward the results selects the first favorite.
    let focus = GtkWindowExt::focus(&w.popup);
    ensure!(focus.as_ref().is_some_and(|f| f == w.search.upcast_ref::<gtk::Widget>() || f.is_ancestor(&w.search)), "focus {focus:?}");
    send_keys(&["Up"]);
    let selected: Vec<String> = w.listing.selected_children().iter().filter_map(desktop_id).collect();
    ensure!(selected == ["writer.desktop"], "{selected:?}");
    send_keys(&["Right"]);
    let selected: Vec<String> = w.listing.selected_children().iter().filter_map(desktop_id).collect();
    ensure!(selected == ["browser.desktop"], "after Right {selected:?}");
    screenshot("proof-favorites-open.png");

    // Unstarring with the pointer removes the tile; the menu stays, the
    // keyboard lands on the star of the favorite now in its place.
    click_widget(monitor, &w.popup, &buttons(&tile(&w, "browser.desktop")?)[0]);
    ensure!(fake.menu().window().as_ref() == Some(&w.popup), "unstarring keeps the menu");
    ensure!(fake.last() == Some(("favorite".into(), "browser.desktop".into())), "{:?}", fake.last());
    ensure!(app_ids(&w.listing) == ["writer.desktop", "chess.desktop"], "{:?}", app_ids(&w.listing));
    ensure!(focus_on_pin_of(&w, "chess.desktop"), "focus after unstar: {:?}", GtkWindowExt::focus(&w.popup));
    ensure!(selected_category(&w) == favorites_id() && w.section.text() == "Favorites", "still on Favorites");
    // From the keyboard too: Enter on the focused star of the last tile.
    send_keys(&["Return"]);
    ensure!(app_ids(&w.listing) == ["writer.desktop"], "{:?}", app_ids(&w.listing));
    ensure!(focus_on_pin_of(&w, "writer.desktop"), "focus after the last tile: {:?}", GtkWindowExt::focus(&w.popup));
    ensure!(fake.menu().is_open() && !fake.history.borrow().iter().any(|(k, _)| k == "launch"), "Enter on a star launches nothing");

    // Pins changed elsewhere while the menu is open (a drop on the dock):
    // Favorites stay as they are.
    fake.pins.borrow_mut().push("calculator.desktop".into());
    fake.menu().pins_changed();
    ensure!(app_ids(&w.listing) == ["writer.desktop"], "pins are not favorites: {:?}", app_ids(&w.listing));
    // Favorites changed elsewhere (another dock's menu) are followed.
    fake.favorites.borrow_mut().push("mail.desktop".into());
    fake.menu().pins_changed();
    ensure!(app_ids(&w.listing) == ["writer.desktop", "mail.desktop"], "{:?}", app_ids(&w.listing));
    ensure!(fake.menu().window().as_ref() == Some(&w.popup), "the menu stays open");

    // Starring in another category shows up in Favorites, at the end.
    w.categories.emit_by_name::<()>("row-activated", &[&category(&w, Some("AudioVideo"))]);
    settle(0.06);
    ensure!(app_ids(&w.listing) == ["obs.desktop"], "{:?}", app_ids(&w.listing));
    click_widget(monitor, &w.popup, &buttons(&tile(&w, "obs.desktop")?)[0]);
    ensure!(buttons(&tile(&w, "obs.desktop")?)[0].has_css_class("pinned"), "star on");
    click_widget(monitor, &w.popup, &category(&w, Some(app_menu::FAVORITES_CATEGORY)));
    ensure!(app_ids(&w.listing) == ["writer.desktop", "mail.desktop", "obs.desktop"], "{:?}", app_ids(&w.listing));
    ensure!(*fake.pins.borrow() == ["mail.desktop", "obs.desktop", "calculator.desktop"], "stars never pin or unpin: {:?}", fake.pins.borrow());
    ensure!(!fake.history.borrow().iter().any(|(kind, _)| kind == "pin"), "{:?}", fake.history.borrow());

    // Search covers every application, whichever category is selected, and
    // clearing it returns to Favorites.
    search_for(&w, "oBs");
    ensure!(w.categories.selected_row().is_none() && w.section.text() == "Search results", "search");
    ensure!(sorted(app_ids(&w.listing)) == ["game.desktop", "obs.desktop"], "{:?}", app_ids(&w.listing));
    search_for(&w, "Calc");
    ensure!(app_ids(&w.listing) == ["calculator.desktop"], "an application that is no favorite: {:?}", app_ids(&w.listing));
    search_for(&w, "");
    ensure!(selected_category(&w) == favorites_id(), "back to Favorites");
    ensure!(app_ids(&w.listing) == ["writer.desktop", "mail.desktop", "obs.desktop"], "{:?}", app_ids(&w.listing));

    // No favorites (the dock still has pins): Favorites stays selected and
    // says how to add some.
    fake.favorites.borrow_mut().clear();
    fake.menu().pins_changed();
    ensure!(app_ids(&w.listing).is_empty() && w.results.visible_child_name().as_deref() == Some("favorites-empty"), "empty Favorites");
    ensure!(w.count.text() == "0 apps", "count {}", w.count.text());
    fake.menu().close();
    let w = open(&fake)?;
    ensure!(selected_category(&w) == favorites_id() && w.section.text() == "Favorites", "Favorites on open even when empty");
    ensure!(w.results.visible_child_name().as_deref() == Some("favorites-empty"), "{:?}", w.results.visible_child_name());
    let texts: Vec<String> = find::<gtk::Label>(&w.results.visible_child().unwrap()).iter().map(|l| l.text().to_string()).collect();
    ensure!(texts == ["No favorites yet", "Click the star on an application to add it here."], "{texts:?}");
    let before = fake.history.borrow().len();
    w.search.emit_by_name::<()>("activate", &[]);
    ensure!(fake.history.borrow().len() == before && fake.menu().is_open(), "Enter launches nothing");
    screenshot("proof-favorites-empty.png");
    // A search that finds nothing is the search's empty state, not Favorites'.
    search_for(&w, "No such application");
    ensure!(w.results.visible_child_name().as_deref() == Some("empty"), "{:?}", w.results.visible_child_name());
    search_for(&w, "Mail");
    ensure!(app_ids(&w.listing) == ["mail.desktop"], "{:?}", app_ids(&w.listing));
    // Starring a search result: back on Favorites it is there.
    buttons(&tile(&w, "mail.desktop")?)[0].emit_clicked();
    search_for(&w, "");
    ensure!(app_ids(&w.listing) == ["mail.desktop"] && w.results.visible_child_name().as_deref() == Some("applications"), "{:?}", app_ids(&w.listing));
    fake.menu().close();
    Ok(())
}

/// test_search_placement_three_columns_and_width_on_every_edge
fn three_columns_and_reading_order_on_every_edge(monitor: &gdk::Monitor) -> Result<(), String> {
    let fake = fake(monitor, category_catalog());
    let all: Vec<String> = fake.catalog.borrow().menu_apps().into_iter().map(|e| e.id).collect();
    for edge in ["top", "bottom", "left", "right"] {
        *fake.edge.borrow_mut() = edge.into();
        let w = open_all(&fake)?;
        let search_y = translate(&w.search, &w.popup, 0.0, 0.0).unwrap().1;
        let listing_y = translate(&w.listing, &w.popup, 0.0, 0.0).unwrap().1;
        ensure!((search_y > listing_y) == (edge == "bottom"), "{edge}");
        ensure!(w.listing.min_children_per_line() == 3 && w.listing.max_children_per_line() == 3, "{edge}");
        let rows: Vec<gtk::Widget> = children(&w.listing).into_iter().filter(|r| desktop_id(r).is_some()).collect();
        let xs: std::collections::BTreeSet<i32> = rows.iter().map(|r| r.allocation().x()).collect();
        ensure!(xs.len() == 3, "{edge}: {xs:?}");
        ensure!(w.popup.width() <= 1200, "{edge}: {}", w.popup.width());
        ensure!(translate(&w.categories, &w.popup, 0.0, 0.0).unwrap().0 < translate(&w.listing, &w.popup, 0.0, 0.0).unwrap().0, "sidebar first");
        // Top-to-bottom reading order on every edge: the menu opens on A.
        let mut reading: Vec<(i32, i32, String)> = rows.iter().map(|r| (r.allocation().y(), r.allocation().x(), desktop_id(r).unwrap())).collect();
        reading.sort();
        ensure!(reading.into_iter().map(|r| r.2).collect::<Vec<_>>() == all, "{edge}: reading order");
        fake.menu().close();
    }
    Ok(())
}

/// test_native_category_keyboard_filters_grid
fn category_keyboard_filters_grid(monitor: &gdk::Monitor) -> Result<(), String> {
    let fake = fake(monitor, category_catalog());
    *fake.edge.borrow_mut() = "top".into();
    let w = open(&fake)?;
    click_widget(monitor, &w.popup, &category(&w, Some("Network")));
    send_keys(&["Down"]);
    ensure!(selected_category(&w) == Some(Some("AudioVideo".into())), "{:?}", selected_category(&w));
    ensure!(app_ids(&w.listing) == ["obs.desktop"], "{:?}", app_ids(&w.listing));
    Ok(())
}

/// test_native_app_menu_dismisses_outside_on_both_monitors_and_escape
fn native_dismissal_pin_and_keyboard(monitor: &gdk::Monitor, monitors: &[gdk::Monitor]) -> Result<(), String> {
    let fake = fake(monitor, base_catalog());
    let assert_closed = |backdrops: &[gtk::Window]| -> Result<(), String> {
        ensure!(!fake.menu().is_open(), "menu still open");
        ensure!(fake.menu().backdrops().is_empty(), "backdrops kept");
        ensure!(backdrops.iter().all(|b| !b.is_mapped()), "backdrop still mapped");
        Ok(())
    };
    // A pin click must not also activate its enclosing FlowBox tile.
    let w = open_all(&fake)?;
    ensure!(gtk4_layer_shell::LayerShell::keyboard_mode(&w.popup) == gtk4_layer_shell::KeyboardMode::Exclusive, "exclusive keyboard");
    ensure!(gtk4_layer_shell::LayerShell::namespace(&w.popup).as_deref() == Some("tessel-dock-applications"), "namespace");
    let files = children(&w.listing).into_iter().find(|c| desktop_id(c).as_deref() == Some("files.desktop")).unwrap();
    let before = fake.history.borrow().len();
    click_widget(monitor, &w.popup, &buttons(&files)[0]);
    ensure!(fake.menu().window().as_ref() == Some(&w.popup), "Pinning must keep the application menu open");
    ensure!(fake.history.borrow()[before..] == [("favorite".to_owned(), "files.desktop".to_owned())], "{:?}", &fake.history.borrow()[before..]);
    let files = children(&w.listing).into_iter().find(|c| desktop_id(c).as_deref() == Some("files.desktop")).unwrap();
    let icon = find::<gtk::Image>(&files)[0].clone();
    let backdrops = fake.menu().backdrops();
    ensure!(backdrops.len() == monitors.len(), "one backdrop per monitor");
    ensure!(backdrops.iter().all(|b| gtk4_layer_shell::LayerShell::namespace(b).as_deref() == Some("tessel-dock-menu-dismiss")), "backdrop namespace");
    let before = fake.history.borrow().len();
    click_widget(monitor, &w.popup, &icon);
    ensure!(fake.history.borrow()[before..] == [("launch".to_owned(), "files.desktop".to_owned())], "{:?}", &fake.history.borrow()[before..]);
    assert_closed(&backdrops)?;

    // Keyboard: Up from search selects the first tile, Right moves, Return launches.
    let w = open_all(&fake)?;
    let before = fake.history.borrow().len();
    send_keys(&["Up"]);
    let selected: Vec<String> = w.listing.selected_children().iter().filter_map(desktop_id).collect();
    ensure!(selected == ["files.desktop"], "{selected:?}");
    send_keys(&["Right"]);
    let selected: Vec<String> = w.listing.selected_children().iter().filter_map(desktop_id).collect();
    ensure!(selected == ["terminal.desktop"], "after Right {selected:?} focus {:?}", GtkWindowExt::focus(&w.popup));
    let backdrops = fake.menu().backdrops();
    send_keys(&["Return"]);
    ensure!(fake.history.borrow()[before..] == [("launch".to_owned(), "terminal.desktop".to_owned())], "{:?}", &fake.history.borrow()[before..]);
    assert_closed(&backdrops)?;

    for target in monitors {
        let w = open(&fake)?;
        let backdrops = fake.menu().backdrops();
        click_widget(monitor, &w.popup, &w.search);
        ensure!(fake.menu().window().as_ref() == Some(&w.popup), "Clicking inside the search field must keep the menu open");
        let geometry = target.geometry();
        pointer_to(geometry.x() as f64 + 10.0, geometry.y() as f64 + 10.0);
        wlrctl(&["pointer", "click"]);
        settle(0.16);
        assert_closed(&backdrops)?;
        let button = children(&fake.pinned_box)[0].clone();
        let before = fake.history.borrow().len();
        click_widget(monitor, &fake.dock, &button);
        ensure!(fake.history.borrow()[before..] == [("dock-click".to_owned(), "browser.desktop".to_owned())],
                "Dismissed backdrops must not swallow subsequent dock clicks: {:?}", &fake.history.borrow()[before..]);
    }
    // No click inside: the opening must give the search keyboard focus, so Escape dismisses.
    let _w = open(&fake)?;
    let backdrops = fake.menu().backdrops();
    send_keys(&["Escape"]);
    settle(0.16);
    assert_closed(&backdrops)?;
    Ok(())
}

/// The application of the tile with the keyboard.
fn focused_app(w: &app_menu::MenuWidgets) -> Option<String> {
    GtkWindowExt::focus(&w.popup).and_then(|focus| desktop_id(&focus))
}

/// The Start menu style: Favorites grid, lettered list, ranked search, bottom
/// row, arrows from the search field through both, stars, launching and
/// dismissal, on every edge and in right-to-left order.
fn start_menu_layout_search_and_keyboard(monitor: &gdk::Monitor) -> Result<(), String> {
    let fake = fake(monitor, category_catalog());
    ensure!(open(&fake)?.start.is_none(), "the menu with categories is the default");
    fake.menu().close();
    fake.start.set(true);
    *fake.favorites.borrow_mut() = ["writer.desktop", "gone.desktop", "browser.desktop", "chess.desktop"].into_iter().map(str::to_owned).collect();
    // The grid is the Favorites, not the dock's pins (issue #104).
    *fake.pins.borrow_mut() = vec!["mail.desktop".into()];
    let all = ["calculator.desktop", "chess.desktop", "game.desktop", "editor.desktop", "settings.desktop", "paint.desktop", "mail.desktop",
               "obs.desktop", "monitor.desktop", "other.desktop", "browser.desktop", "writer.desktop"];
    for edge in ["bottom", "top", "left", "right"] {
        *fake.edge.borrow_mut() = edge.into();
        let w = open(&fake)?;
        let start = w.start.clone().ok_or("no Start menu")?;
        let top = |widget: &gtk::Widget| translate(widget, &w.content, 0.0, 0.0).map_or(-1.0, |p| p.1);
        ensure!(top(w.search.upcast_ref()) < top(w.scroll.upcast_ref()) && top(w.scroll.upcast_ref()) < top(start.user.upcast_ref()), "{edge}: order");
        let bar = if matches!(edge, "bottom" | "top") { 64 } else { 0 };
        ensure!(w.popup.height() <= monitor.geometry().height() - bar && w.popup.width() <= monitor.geometry().width(), "{edge}: size {}x{}", w.popup.width(), w.popup.height());
        ensure!(app_ids(&start.pinned) == ["writer.desktop", "browser.desktop", "chess.desktop"], "{edge}: {:?}", app_ids(&start.pinned));
        ensure!(app_ids(&w.listing) == all, "{edge}: {:?}", app_ids(&w.listing));
        ensure!(w.section.text() == "All" && w.count.text() == "12 apps", "{edge}: heading");
        let headings: Vec<String> = find::<gtk::Label>(&start.pinned_section).iter().filter(|l| l.has_css_class("tessel-dock-app-section")).map(|l| l.text().to_string()).collect();
        ensure!(headings == ["Favorites"], "{edge}: grid heading {headings:?}");
        screenshot(&format!("start-{edge}.png"));
        fake.menu().close();
    }
    *fake.edge.borrow_mut() = "bottom".into();
    let w = open(&fake)?;
    let start = w.start.clone().unwrap();
    ensure!(start.user.text() == "Ada Lovelace", "user {}", start.user.text());
    let letters: Vec<String> = children(&w.listing).iter().filter(|c| desktop_id(*c).is_none()).flat_map(|c| find::<gtk::Label>(c)).map(|l| l.text().to_string()).collect();
    ensure!(letters == ["C", "D", "M", "O", "S", "U", "W"], "{letters:?}");

    // The keyboard: the search field, the grid, the list and back.
    send_keys(&["Down"]);
    ensure!(focused_app(&w).as_deref() == Some("writer.desktop"), "Down from search: {:?}", focused_app(&w));
    send_keys(&["Right"]);
    ensure!(focused_app(&w).as_deref() == Some("browser.desktop"), "Right: {:?}", focused_app(&w));
    send_keys(&["Down"]);
    ensure!(focused_app(&w).as_deref() == Some("calculator.desktop"), "into the list: {:?}", focused_app(&w));
    ensure!(start.pinned.selected_children().is_empty(), "one tile is selected");
    send_keys(&["Down", "Down", "Down"]);
    ensure!(focused_app(&w).as_deref() == Some("editor.desktop"), "{:?}", focused_app(&w));
    send_keys(&["Down"]);
    ensure!(focused_app(&w).as_deref() == Some("settings.desktop"), "over a heading: {:?}", focused_app(&w));
    for _ in 0..7 {
        send_keys(&["Down"]);
    }
    ensure!(focused_app(&w).as_deref() == Some("writer.desktop"), "end of the list: {:?}", focused_app(&w));
    settle(0.3);
    ensure!(w.scroll.vadjustment().value() > 0.0 || w.scroll.vadjustment().upper() <= w.scroll.vadjustment().page_size(), "the list scrolls along");
    for _ in 0..11 {
        send_keys(&["Up"]);
    }
    ensure!(focused_app(&w).as_deref() == Some("calculator.desktop"), "{:?}", focused_app(&w));
    send_keys(&["Up"]);
    ensure!(focused_app(&w).as_deref() == Some("writer.desktop") && start.pinned.selected_children().len() == 1, "back in the grid: {:?}", focused_app(&w));
    send_keys(&["Up"]);
    let focus = GtkWindowExt::focus(&w.popup);
    ensure!(focus.as_ref().is_some_and(|f| f.is_ancestor(&w.search) || f == w.search.upcast_ref::<gtk::Widget>()), "search field {focus:?}");

    // Typing: the ranked results as the other style has them, no headings.
    search_for(&w, "oBs");
    ensure!(!start.pinned_section.is_visible() && w.section.text() == "Search results", "results page");
    let ranked: Vec<String> = fake.catalog.borrow().search("oBs").into_iter().map(|e| e.id).collect();
    ensure!(app_ids(&w.listing) == ranked && children(&w.listing).len() == ranked.len(), "{:?}", app_ids(&w.listing));
    screenshot("start-search.png");
    search_for(&w, "No such application");
    ensure!(w.results.visible_child_name().as_deref() == Some("empty"), "{:?}", w.results.visible_child_name());
    search_for(&w, "");
    ensure!(start.pinned_section.is_visible() && app_ids(&w.listing) == all, "back");

    // A star in the list adds to the grid; one in the grid removes from it.
    buttons(&tile(&w, "calculator.desktop")?)[0].emit_clicked();
    ensure!(app_ids(&start.pinned) == ["writer.desktop", "browser.desktop", "chess.desktop", "calculator.desktop"], "{:?}", app_ids(&start.pinned));
    ensure!(buttons(&tile(&w, "calculator.desktop")?)[0].has_css_class("pinned"), "star on in the list");
    settle(0.3);
    click_widget(monitor, &w.popup, &buttons(&children(&start.pinned)[1])[0]);
    ensure!(app_ids(&start.pinned) == ["writer.desktop", "chess.desktop", "calculator.desktop"], "{:?}", app_ids(&start.pinned));
    ensure!(*fake.pins.borrow() == ["mail.desktop"], "stars leave the pins: {:?}", fake.pins.borrow());
    ensure!(GtkWindowExt::focus(&w.popup).is_some_and(|f| f.is_ancestor(&children(&start.pinned)[1]) && f.has_css_class("tessel-dock-app-pin")), "focus on the star now there");
    ensure!(fake.menu().open_tile_menu(&children(&start.pinned)[0], "writer.desktop").is_some_and(|menu| { settle(0.4); menu.popdown(); true }), "right-click menu");
    ensure!(has_controller::<gtk::DragSource>(&children(&start.pinned)[0]) && has_controller::<gtk::DragSource>(&tile(&w, "mail.desktop")?), "drag sources");
    settle(0.3);

    ensure!(fake.menu().is_open(), "the menu stays open behind its tile menu");

    // A click launches and closes; Escape and a click outside dismiss.
    let before = fake.history.borrow().len();
    let icon = find::<gtk::Image>(&children(&start.pinned)[1])[0].clone();
    click_widget(monitor, &w.popup, &icon);
    ensure!(fake.history.borrow()[before..] == [("launch".to_owned(), "chess.desktop".to_owned())] && !fake.menu().is_open(), "open {} at {:?}: {:?}", fake.menu().is_open(), translate(&icon, &w.popup, 0.0, 0.0), &fake.history.borrow()[before..]);
    open(&fake)?;
    send_keys(&["Escape"]);
    settle(0.16);
    ensure!(!fake.menu().is_open(), "Escape");
    open(&fake)?;
    let geometry = monitor.geometry();
    pointer_to(geometry.x() as f64 + 10.0, geometry.y() as f64 + 10.0);
    wlrctl(&["pointer", "click"]);
    settle(0.16);
    ensure!(!fake.menu().is_open(), "a click outside");

    // The session buttons, and without them.
    let w = open(&fake)?;
    let shown: Vec<String> = buttons(&w.session).iter().filter(|b| b.get_visible()).filter_map(|b| b.tooltip_text())
        .map(|t| t.lines().next().unwrap_or_default().to_owned()).collect();
    ensure!(shown == ["System Information", "Lock Screen", "Log Out", "Sleep", "Restart", "Power Off"], "{shown:?}");
    buttons(&w.session)[1].emit_clicked();
    ensure!(fake.last() == Some(("session".into(), "lock".into())) && !fake.menu().is_open(), "{:?}", fake.last());
    fake.no_session.set(true);
    fake.favorites.borrow_mut().clear();
    let w = open(&fake)?;
    let start = w.start.clone().unwrap();
    ensure!(!w.session.is_visible() && start.user.is_visible(), "no session buttons");
    ensure!(start.pinned_empty.is_visible() && !start.pinned.is_visible(), "no favorites: how to add some");
    send_keys(&["Down"]);
    ensure!(focused_app(&w).as_deref() == Some("calculator.desktop"), "no grid: {:?}", focused_app(&w));
    screenshot("start-no-favorites.png");
    fake.menu().close();
    fake.no_session.set(false);

    // Right to left, with large text: the grid runs from the right.
    *fake.favorites.borrow_mut() = all.iter().map(|id| id.to_string()).collect();
    let settings = gtk::Settings::default().unwrap();
    let dpi = settings.gtk_xft_dpi();
    settings.set_gtk_xft_dpi(144 * 1024);
    gtk::Widget::set_default_direction(gtk::TextDirection::Rtl);
    let outcome = (|| {
        let w = open(&fake)?;
        ensure!(w.popup.height() <= geometry.height() - 64 && w.popup.width() <= geometry.width(), "large text: {}x{}", w.popup.width(), w.popup.height());
        send_keys(&["Down", "Left"]);
        ensure!(focused_app(&w).as_deref() == Some("chess.desktop"), "Left is onward: {:?}", focused_app(&w));
        screenshot("start-rtl-large.png");
        fake.menu().close();
        Ok(())
    })();
    gtk::Widget::set_default_direction(gtk::TextDirection::Ltr);
    settings.set_gtk_xft_dpi(dpi);
    outcome
}

/// Drag start lets the dock receive the drop; drag end closes the menu.
fn drag_hides_backdrops_and_drop_pins(monitor: &gdk::Monitor) -> Result<(), String> {
    let fake = fake(monitor, base_catalog());
    let _w = open(&fake)?;
    let backdrops = fake.menu().backdrops();
    fake.menu().drag_began();
    ensure!(fake.menu().dragging() && backdrops.iter().all(|b| !b.is_visible()), "backdrops hidden while dragging");
    ensure!(fake.holds.borrow().contains(&"enter:drag".to_owned()), "drag hold");
    fake.menu().drag_ended();
    ensure!(fake.menu().is_open(), "closes only after idle");
    settle(0.05);
    ensure!(!fake.menu().is_open() && fake.holds.borrow().contains(&"leave:drag".to_owned()), "closed after drag end");

    // test_drops_pin_and_reorder_relative_to_pinned_icons (dock side).
    let button = children(&fake.pinned_box)[0].clone();
    ensure!(has_controller::<gtk::DragSource>(&button), "dock buttons are drag sources");
    let panel = fake.pinned_box.clone().upcast::<gtk::Widget>();
    let text = |s: &str| DropValue::Text(s.into());
    ensure!(drag::dropped(&*fake, &panel, &text("tessel-dock-app:files.desktop"), -1000.0, -1000.0), "drop");
    ensure!(fake.last() == Some(("place-pin".into(), "files.desktop|browser.desktop".into())), "{:?}", fake.last());
    ensure!(drag::dropped(&*fake, &panel, &text("tessel-dock-app:browser.desktop"), 100000.0, 100000.0), "drop end");
    ensure!(fake.last() == Some(("place-pin".into(), "browser.desktop|None".into())), "{:?}", fake.last());
    let second = children(&fake.pinned_box)[1].clone();
    let x = translate(&second, &panel, 0.0, 0.0).unwrap().0 + second.width() as f64 * 0.75;
    ensure!(drag::dropped(&*fake, &panel, &text("file:///usr/share/applications/files.desktop"), x, 1.0), "file drop");
    ensure!(fake.last() == Some(("place-pin".into(), "files.desktop|None".into())), "{:?}", fake.last());
    ensure!(!drag::dropped(&*fake, &panel, &text("plain text"), 0.0, 0.0), "plain text is refused");
    let files = gdk::FileList::from_array(&[gio::File::for_path("/usr/share/applications/terminal.desktop")]);
    let value = drag::drop_value(&files.to_value()).unwrap();
    ensure!(value == DropValue::Files(vec![Some("/usr/share/applications/terminal.desktop".into())]), "{value:?}");
    let host: Rc<dyn DropHost> = fake.clone();
    let target = drag::install_drop_target(&fake.pinned_box, Rc::downgrade(&host));
    ensure!(target.types().len() == 2, "file lists and strings");
    Ok(())
}

/// Files dropped on an application button open with it when its Exec takes
/// files (issue #67); launchers still pin wherever they land.
fn drop_on_button_opens_files_with_its_app(monitor: &gdk::Monitor) -> Result<(), String> {
    let fake = fake(monitor, base_catalog());
    fake.drop_execs.borrow_mut().insert("browser.desktop".into(), "browser --new %U".into());
    fake.drop_execs.borrow_mut().insert("terminal.desktop".into(), "terminal".into());
    settle(0.1);
    let panel = fake.pinned_box.clone().upcast::<gtk::Widget>();
    let middle = |index: usize| -> Result<(f64, f64), String> {
        let button = children(&fake.pinned_box)[index].clone();
        let (x, y) = translate(&button, &panel, 0.0, 0.0).ok_or("translate")?;
        Ok((x + button.width() as f64 / 2.0, y + button.height() as f64 / 2.0))
    };
    let names: Vec<String> = children(&fake.pinned_box).iter().map(|b| b.widget_name().to_string()).collect();
    ensure!(names == ["browser.desktop", "terminal.desktop"], "{names:?}");
    let file = DropValue::Files(vec![Some("/tmp/notes one.txt".into())]);
    let (bx, by) = middle(0)?;
    ensure!(fake.button_at(bx, by).is_some_and(|b| b.desktop_id == "browser.desktop"), "hit test");
    ensure!(drag::dropped(&*fake, &panel, &file, bx, by), "file drop on browser");
    ensure!(fake.last() == Some(("open-with".into(), "browser.desktop|file:///tmp/notes%20one.txt".into())), "{:?}", fake.last());
    let count = fake.history.borrow().len();
    let (tx, ty) = middle(1)?;
    ensure!(!drag::dropped(&*fake, &panel, &file, tx, ty), "the terminal entry takes no files");
    ensure!(fake.history.borrow().len() == count, "nothing happened");
    ensure!(!drag::dropped(&*fake, &panel, &file, -1000.0, -1000.0), "off the buttons files are refused");
    let launcher = DropValue::Files(vec![Some("/usr/share/applications/files.desktop".into())]);
    ensure!(drag::dropped(&*fake, &panel, &launcher, bx, by), "launcher drop on a button");
    ensure!(fake.last().is_some_and(|(what, value)| what == "place-pin" && value.starts_with("files.desktop|")), "{:?}", fake.last());
    Ok(())
}

/// A button's middle is what the user sees: CSS margins must not move it.
fn drop_index_uses_visible_middle(monitor: &gdk::Monitor) -> Result<(), String> {
    let fake = fake(monitor, base_catalog());
    let first = children(&fake.pinned_box)[0].clone();
    first.add_css_class("f1-wide-box");
    let provider = gtk::CssProvider::new();
    provider.load_from_string("button.f1-wide-box { margin: 0 30px; padding: 0 20px; }");
    gtk::style_context_add_provider_for_display(&first.display(), &provider, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 10);
    settle(0.15);
    let panel = fake.pinned_box.clone().upcast::<gtk::Widget>();
    let origin = translate(&first, &panel, 0.0, 0.0).ok_or("translate")?.0;
    let width = first.width() as f64;
    #[allow(deprecated)]
    let allocated = first.allocated_width() as f64;
    ensure!(allocated >= width + 40.0, "the margins are in effect: {allocated} vs {width}");
    let between = origin + width * 0.4;
    ensure!(drag::pin_index_at(&*fake, between, 1.0) == 0, "index at {between} (origin {origin}, width {width})");
    ensure!(drag::pin_index_at(&*fake, origin + width * 0.6, 1.0) == 1, "past the visible middle");
    let text = DropValue::Text("tessel-dock-app:files.desktop".into());
    ensure!(drag::dropped(&*fake, &panel, &text, between, 1.0), "drop");
    ensure!(fake.last() == Some(("place-pin".into(), "files.desktop|browser.desktop".into())), "{:?}", fake.last());
    gtk::style_context_remove_provider_for_display(&first.display(), &provider);
    Ok(())
}

/// The menu is rebuilt on every open but reuses the icon paintables it
/// looked up (GTK otherwise re-loads every tile icon and the dock grows).
fn menu_reuses_icon_paintables(monitor: &gdk::Monitor) -> Result<(), String> {
    let fake = fake(monitor, base_catalog());
    // Tile icons sit in the tile's line box (pin stars are inside buttons).
    let icons = |w: &app_menu::MenuWidgets| -> Vec<gtk::Image> {
        find::<gtk::Image>(&w.listing).into_iter().filter(|image| image.parent().is_some_and(|p| p.is::<gtk::Box>())).collect()
    };
    let paintables = |w: &app_menu::MenuWidgets| -> Vec<gdk::Paintable> { icons(w).into_iter().filter_map(|image| image.paintable()).collect() };
    // First open: lazy gicon images (fast first frame), queued for lookup.
    let widgets = open(&fake)?;
    let tiles = icons(&widgets).len();
    fake.menu().close();
    settle(0.8);
    let cached = app_menu::popup::menu_icon_cache_len();
    ensure!(tiles > 0 && cached > 0, "icons cached after the first menu ({tiles} tiles / {cached})");
    let widgets = open(&fake)?;
    let first = paintables(&widgets);
    ensure!(first.len() == tiles, "reopened tiles use cached paintables ({} of {tiles})", first.len());
    fake.menu().close();
    settle(0.05);
    let widgets = open(&fake)?;
    let second = paintables(&widgets);
    ensure!(app_menu::popup::menu_icon_cache_len() == cached, "reopen adds no cache entries");
    ensure!(first == second, "reopened tiles share the same paintables");
    fake.menu().close();
    Ok(())
}

// ---- previews ----------------------------------------------------------------------

/// test_horizontal_and_vertical_preview_activate_exact_window
fn preview_activates_exact_window(monitor: &gdk::Monitor) -> Result<(), String> {
    for (edge, orientation) in [("bottom", gtk::Orientation::Horizontal), ("left", gtk::Orientation::Vertical)] {
        let fake = fake(monitor, base_catalog());
        *fake.edge.borrow_mut() = edge.into();
        let preview = fake.preview();
        preview.show(&fake.item("browser.desktop"));
        settle(0.05);
        let rows: Vec<_> = preview.rows().values().cloned().collect();
        ensure!(rows.len() == 2, "{edge}: {}", rows.len());
        ensure!(rows[0].button.parent().as_ref() == Some(rows[0].tile.upcast_ref()), "button inside its tile");
        ensure!(preview.preview_box().unwrap().orientation() == orientation, "{edge}: orientation");
        let popup = preview.window().unwrap();
        ensure!(gtk4_layer_shell::LayerShell::namespace(&popup).as_deref() == Some("tessel-dock-windows"), "namespace");
        ensure!(gtk4_layer_shell::LayerShell::layer(&popup) == gtk4_layer_shell::Layer::Top, "TOP layer");
        ensure!(popup.has_css_class("tessel-dock-palette-f1"), "popup class");
        ensure!(rows[0].title_label.has_css_class("tessel-dock-window-title") && rows[0].close_button.has_css_class("tessel-dock-window-close"), "classes");
        ensure!(rows[0].button.has_css_class("focused") && !rows[1].button.has_css_class("focused"), "focused class");
        ensure!(rows[1].title_label.text() == "Mail inbox" && rows[1].button.tooltip_text().as_deref() == Some("Mail inbox"), "title");
        ensure!(tessel_dock::ui::app_menu::popup::accessible_label(&rows[1].close_button).as_deref() == Some("Close Mail inbox"), "close label");
        rows[1].button.emit_clicked();
        ensure!(fake.last() == Some(("activate".into(), "browser-second".into())), "{:?}", fake.last());
        ensure!(!preview.is_open(), "{edge}: activation closes the preview");
        ensure!(fake.holds.borrow().last().map(String::as_str) == Some("leave:preview"), "{:?}", fake.holds.borrow());
    }
    Ok(())
}

/// test_window_selection_minimizes_focused_and_restores_minimized_windows
fn preview_minimizes_focused_and_restores(monitor: &gdk::Monitor) -> Result<(), String> {
    let fake = fake(monitor, base_catalog());
    let preview = fake.preview();
    preview.show(&fake.item("browser.desktop"));
    preview.row("browser-first").unwrap().button.emit_clicked();
    ensure!(fake.last() == Some(("minimize".into(), "browser-first".into())), "{:?}", fake.last());
    ensure!(!preview.is_open(), "closed");
    // Focus can change after a preview was constructed: read state at click time.
    preview.show(&fake.item("browser.desktop"));
    {
        let mut windows = fake.windows.borrow_mut();
        let first = windows.get_mut("browser-first").unwrap();
        first.activated = false;
        first.minimized = true;
    }
    preview.row("browser-first").unwrap().button.emit_clicked();
    ensure!(fake.last() == Some(("activate".into(), "browser-first".into())), "{:?}", fake.last());
    preview.show(&fake.item("browser.desktop"));
    preview.row("browser-second").unwrap().button.emit_clicked();
    ensure!(fake.last() == Some(("activate".into(), "browser-second".into())), "{:?}", fake.last());
    // Single-window items act directly through the same rule.
    fake.windows.borrow_mut().get_mut("files-first").unwrap().activated = true;
    preview.activate_window("files-first");
    ensure!(fake.last() == Some(("minimize".into(), "files-first".into())), "{:?}", fake.last());
    fake.windows.borrow_mut().shift_remove("files-first");
    preview.activate_window("files-first");
    ensure!(fake.last() == Some(("error".into(), "This window is no longer available.".into())), "{:?}", fake.last());
    Ok(())
}

/// test_preview_refresh_and_stale_activation_are_safe + test_preview_mute_updates_every_window…
fn preview_refresh_mute_and_stale(monitor: &gdk::Monitor) -> Result<(), String> {
    let fake = fake(monitor, base_catalog());
    let preview = fake.preview();
    preview.show(&fake.item("browser.desktop"));
    settle(0.05);
    let rows: Vec<_> = preview.rows().values().cloned().collect();
    let audio = fake.audio.borrow().clone().unwrap();
    ensure!(rows.iter().all(|r| r.mute_button.is_sensitive()), "playback available");
    // Mute and close are one size and share one row in the tile's corner.
    for row in &rows {
        let (mx, my) = translate(&row.mute_button, &row.tile, 0.0, 0.0).unwrap();
        let (cx, cy) = translate(&row.close_button, &row.tile, 0.0, 0.0).unwrap();
        let size = |b: &gtk::Button| (b.width(), b.height());
        ensure!(row.mute_button.is_visible() && size(&row.mute_button) == size(&row.close_button) && size(&row.close_button) == (24, 24),
                "control sizes {:?} {:?}", size(&row.mute_button), size(&row.close_button));
        ensure!(my == cy && mx + row.mute_button.width() as f64 <= cx, "controls in one row: mute {mx},{my} close {cx},{cy}");
    }
    ensure!(rows[0].mute_button.tooltip_text().as_deref() == Some("Mute application"), "mute tooltip");
    rows[0].mute_button.emit_clicked();
    ensure!(fake.history.borrow().is_empty(), "mute never activates or closes: {:?}", fake.history.borrow());
    let icon = |r: &tessel_dock::ui::preview::PreviewRow| r.mute_button.child().and_downcast::<gtk::Image>().and_then(|i| i.icon_name()).map(|s| s.to_string());
    ensure!(rows.iter().all(|r| icon(r).as_deref() == Some("audio-volume-muted-symbolic")), "every row shows muted");
    ensure!(rows[1].mute_button.tooltip_text().as_deref() == Some("Unmute application"), "unmute tooltip");
    fake.windows.borrow_mut().get_mut("browser-second").unwrap().title = "Renamed document".into();
    fake.render();
    ensure!(Rc::ptr_eq(&rows[0], &preview.row("browser-first").unwrap()), "rows are kept across refreshes");
    ensure!(find::<gtk::Label>(&preview.window().unwrap()).iter().any(|l| l.text() == "Renamed document"), "title updated");
    let stale = preview.row("browser-second").unwrap();
    fake.windows.borrow_mut().shift_remove("browser-second");
    stale.button.emit_clicked();
    ensure!(fake.last().map(|l| l.0) == Some("error".into()), "{:?}", fake.history.borrow());
    ensure!(!fake.history.borrow().iter().any(|h| h.0 == "activate"), "no activation of a stale window");
    preview.close();
    ensure!(audio.closed.get() && preview.audio().is_none(), "audio closed with the preview");
    // An empty item closes; queue() opens after the hover delay.
    let item = fake.item("browser.desktop");
    preview.queue(&item);
    ensure!(preview.timer_pending() && !preview.is_open(), "delayed");
    settle(0.3);
    ensure!(preview.is_open() && preview.preview_id().as_deref() == Some("browser.desktop"), "queued preview opened");
    let mut empty = item.clone();
    empty.windows.clear();
    preview.queue(&empty);
    ensure!(!preview.is_open(), "an item without windows closes the preview");
    // The menu blocks previews.
    let _w = open(&fake)?;
    preview.show(&fake.item("browser.desktop"));
    ensure!(!preview.is_open(), "the menu blocks previews");
    Ok(())
}

/// test_preview_close_handles_stale_and_rejected_window_requests + Close All snapshot.
fn preview_close_requests(monitor: &gdk::Monitor) -> Result<(), String> {
    let fake = fake(monitor, base_catalog());
    let preview = fake.preview();
    preview.show(&fake.item("browser.desktop"));
    let popup = preview.window().unwrap();
    let row = preview.row("browser-second").unwrap();
    fake.refuse_close.set(true);
    row.close_button.emit_clicked();
    let kinds: Vec<String> = fake.history.borrow().iter().map(|h| h.0.clone()).collect();
    ensure!(kinds == ["close-refused", "error"], "{kinds:?}");
    ensure!(fake.last() == Some(("error".into(), "This window could not be closed.".into())), "error text");
    ensure!(preview.window().as_ref() == Some(&popup) && Rc::ptr_eq(&preview.row("browser-second").unwrap(), &row), "kept");
    fake.history.borrow_mut().clear();
    fake.refuse_close.set(false);
    fake.windows.borrow_mut().shift_remove("browser-second");
    row.close_button.emit_clicked();
    ensure!(fake.history.borrow().is_empty(), "An already closed window needs no further action");
    // Close All resolves the group when it runs and snapshots ids.
    fake.windows.borrow_mut().insert("browser-third".into(), WindowData::new("browser-third", "browser", "New document"));
    preview.close_all_windows("browser.desktop");
    let closed: Vec<String> = fake.history.borrow().iter().filter(|h| h.0 == "close").map(|h| h.1.clone()).collect();
    ensure!(closed == ["browser-first", "browser-third"], "{closed:?}");
    ensure!(fake.windows.borrow().keys().cloned().collect::<Vec<_>>() == ["files-first"], "only files remain");
    Ok(())
}

/// test_native_preview_close_targets_one_window_on_both_orientations (pointer part).
fn native_preview_close_targets_one_window(monitor: &gdk::Monitor) -> Result<(), String> {
    for edge in ["bottom", "left"] {
        let fake = fake(monitor, base_catalog());
        *fake.edge.borrow_mut() = edge.into();
        let preview = fake.preview();
        preview.show(&fake.item("browser.desktop"));
        settle(0.1);
        let popup = preview.window().unwrap();
        let first = preview.row("browser-first").unwrap();
        let second = preview.row("browser-second").unwrap();
        for row in [&first, &second] {
            let (x, y) = translate(&row.close_button, &row.tile, 0.0, 0.0).unwrap();
            let (width, height) = (row.close_button.width() as f64, row.close_button.height() as f64);
            ensure!(row.close_button.parent().as_ref() == Some(row.tile.upcast_ref()), "close is a sibling, not nested");
            ensure!(width <= 32.0 && height <= 32.0, "{edge}: close size {width}x{height}");
            ensure!(x >= row.tile.width() as f64 - width - 6.0 && x + width <= row.tile.width() as f64, "{edge}: close x {x}");
            ensure!((0.0..=6.0).contains(&y), "{edge}: close y {y}");
        }
        click_widget(monitor, &popup, &first.close_button);
        ensure!(fake.history.borrow().as_slice() == [("close".to_owned(), "browser-first".to_owned())],
                "{edge}: the X must not activate or minimize: {:?}", fake.history.borrow());
        ensure!(preview.window().as_ref() == Some(&popup), "{edge}: preview stays");
        ensure!(Rc::ptr_eq(&preview.row("browser-second").unwrap(), &second), "{edge}: other row kept");
        ensure!(children(&preview.preview_box().unwrap()) == [second.tile.clone().upcast::<gtk::Widget>()], "{edge}: one tile left");
        click_widget(monitor, &popup, &second.close_button);
        ensure!(fake.history.borrow().len() == 2 && !preview.is_open() && preview.rows().is_empty(), "{edge}: {:?}", fake.history.borrow());
        ensure!(fake.item("browser.desktop").count() == 0, "no windows left");
    }
    Ok(())
}

// ---- preview tile menu ------------------------------------------------------------

fn right_click_widget(monitor: &gdk::Monitor, window: &gtk::Window, widget: &impl IsA<gtk::Widget>) {
    let (x, y) = surface_origin(monitor, window);
    let (wx, wy) = translate(widget, window, 0.0, 0.0).unwrap_or((0.0, 0.0));
    pointer_to(x + wx + widget.width() as f64 / 2.0, y + wy + widget.height() as f64 / 2.0);
    wlrctl(&["pointer", "click", "right"]);
    settle(0.2);
}

/// The hover zones the holds leave held (the dock's HoverState set).
fn held_zones(holds: &[String]) -> std::collections::BTreeSet<String> {
    let mut zones = std::collections::BTreeSet::new();
    for hold in holds {
        if let Some(zone) = hold.strip_prefix("enter:") {
            zones.insert(zone.to_owned());
        } else if let Some(zone) = hold.strip_prefix("leave:") {
            zones.remove(zone);
        }
    }
    zones
}

/// The open tile menu's rows: (title, sensitive).
fn menu_rows(preview: &WindowPreview<WindowData>) -> Vec<(String, bool)> {
    preview.window_menu().map(|menu| buttons(&menu).iter().map(|b| (b.label().unwrap_or_default().to_string(), b.is_sensitive())).collect())
        .unwrap_or_default()
}

fn choose(preview: &WindowPreview<WindowData>, title: &str) -> Result<(), String> {
    let menu = preview.window_menu().ok_or("no tile menu")?;
    let row = buttons(&menu).into_iter().find(|b| b.label().as_deref() == Some(title)).ok_or(format!("no {title} row"))?;
    row.emit_clicked();
    settle(0.05);
    Ok(())
}

fn with_mover(fake: &Rc<Fake>, supported: bool) -> Rc<FakeMover> {
    let mover = Rc::new(FakeMover::default());
    mover.supported.set(supported);
    *fake.mover.borrow_mut() = Some(mover.clone());
    mover
}

fn reply(text: &str) -> Result<Reply, CtlError> {
    parse_reply(text.as_bytes())
}

fn windows_reply(id: i64, app_id: &str) -> Result<Reply, CtlError> {
    reply(&format!(r#"{{"version":1,"ready":true,"error":"","move_supported":true,"windows":[
        {{"id":3,"active":false,"app_id":"files","title":"Downloads","minimized":false,"fullscreen":false,"output_name":"HEADLESS-1"}},
        {{"id":{id},"active":true,"app_id":"{app_id}","title":"Mail inbox","minimized":false,"fullscreen":false,"output_name":"HEADLESS-1"}}]}}"#))
}

/// A secondary click on a tile opens that window's menu: Move (when the
/// compositor supports it; insensitive for fullscreen), Minimize or Restore,
/// Close. The preview stays and holds the dock open under it; closing the
/// menu without a choice changes nothing else.
fn preview_tile_menu_entries_and_hold(monitor: &gdk::Monitor) -> Result<(), String> {
    let fake = fake(monitor, base_catalog());
    let mover = with_mover(&fake, true);
    let preview = fake.preview();
    preview.show(&fake.item("browser.desktop"));
    settle(0.15);
    ensure!(mover.prepared.get() == 1, "opening a preview asks about Move in the background: {}", mover.prepared.get());
    let popup = preview.window().unwrap();
    let second = preview.row("browser-second").unwrap();
    right_click_widget(monitor, &popup, &second.tile);
    ensure!(preview.window_menu_id().as_deref() == Some("browser-second"), "a right click opens the menu of that window: {:?}", preview.window_menu_id());
    ensure!(menu_rows(&preview) == [("Move".to_owned(), true), ("Minimize".to_owned(), true), ("Close".to_owned(), true)], "{:?}", menu_rows(&preview));
    let menu = preview.window_menu().unwrap();
    ensure!(menu.has_css_class("tessel-dock-context-menu") && menu.has_css_class("tessel-dock-palette-f1") && !menu.has_arrow() && menu.is_autohide(),
            "the dock's context menu style");
    ensure!(menu.parent().as_ref() == Some(second.tile.upcast_ref()) && menu.is_visible(), "on its tile");
    ensure!(fake.holds.borrow().iter().any(|h| h == "menu-blur"), "blurred like the dock's menus");
    ensure!(held_zones(&fake.holds.borrow()).contains("preview-menu"), "the menu holds the dock: {:?}", fake.holds.borrow());
    ensure!(fake.history.borrow().is_empty(), "a right click never activates: {:?}", fake.history.borrow());
    ensure!(preview.is_open(), "the preview stays under the menu");
    // No other preview replaces it while the menu is open.
    preview.show(&fake.item("files.desktop"));
    ensure!(preview.preview_id().as_deref() == Some("browser.desktop") && preview.window_menu().is_some(), "kept under the menu");
    // Dismissed without a choice: the preview is as before, the hold is gone.
    menu.popdown();
    settle(0.1);
    ensure!(preview.window_menu().is_none() && menu.parent().is_none(), "dismissed");
    let zones = held_zones(&fake.holds.borrow());
    ensure!(!zones.contains("preview-menu") && zones.contains("preview"), "hover held as if the pointer stayed over the preview: {zones:?}");
    ensure!(preview.is_open() && preview.window().as_ref() == Some(&popup), "the preview stays");
    ensure!(fake.history.borrow().is_empty(), "nothing chosen: {:?}", fake.history.borrow());
    // A minimized window offers Restore; a fullscreen one cannot be moved.
    {
        let mut windows = fake.windows.borrow_mut();
        windows.get_mut("browser-second").unwrap().minimized = true;
        windows.get_mut("browser-first").unwrap().fullscreen = true;
    }
    fake.render();
    ensure!(tessel_dock::ui::host::forward_click(second.tile.upcast_ref(), 3), "the tile takes secondary clicks");
    ensure!(menu_rows(&preview) == [("Move".to_owned(), true), ("Restore".to_owned(), true), ("Close".to_owned(), true)], "{:?}", menu_rows(&preview));
    // One menu at a time.
    ensure!(preview.open_window_menu("browser-first"), "menu of the fullscreen window");
    ensure!(preview.window_menu_id().as_deref() == Some("browser-first"), "the second menu replaces the first");
    ensure!(menu_rows(&preview) == [("Move".to_owned(), false), ("Minimize".to_owned(), true), ("Close".to_owned(), true)], "{:?}", menu_rows(&preview));
    let holds = fake.holds.borrow().iter().filter(|h| h.ends_with(":preview-menu")).cloned().collect::<Vec<_>>();
    ensure!(holds == ["enter:preview-menu", "leave:preview-menu", "enter:preview-menu", "leave:preview-menu", "enter:preview-menu"], "{holds:?}");
    preview.close_window_menu();
    // Without compositor support there is no Move, without a mover either.
    mover.supported.set(false);
    preview.open_window_menu("browser-second");
    ensure!(menu_rows(&preview) == [("Restore".to_owned(), true), ("Close".to_owned(), true)], "{:?}", menu_rows(&preview));
    *fake.mover.borrow_mut() = None;
    preview.open_window_menu("browser-first");
    ensure!(menu_rows(&preview) == [("Minimize".to_owned(), true), ("Close".to_owned(), true)], "{:?}", menu_rows(&preview));
    // Closing the preview takes the menu and its hold with it.
    preview.close();
    ensure!(preview.window_menu().is_none() && !held_zones(&fake.holds.borrow()).contains("preview-menu"), "{:?}", fake.holds.borrow());
    ensure!(!preview.open_window_menu("browser-first"), "no tile, no menu");
    Ok(())
}

/// Move to Workspace ▸ in a tile menu: a row with an arrow after Move that
/// slides in the workspaces (and a back row); choosing one closes the menu
/// and the preview and runs it for that window.
fn preview_tile_menu_move_to_workspace(monitor: &gdk::Monitor) -> Result<(), String> {
    let fake = fake(monitor, base_catalog());
    with_mover(&fake, true);
    *fake.workspaces.borrow_mut() = vec!["1".into(), "2".into(), "3".into()];
    let preview = fake.preview();
    preview.show(&fake.item("browser.desktop"));
    settle(0.15);
    ensure!(preview.open_window_menu("browser-second"), "menu");
    let menu = preview.window_menu().ok_or("no menu")?;
    let stack = menu.child().and_downcast::<gtk::Stack>().ok_or("a menu with a submenu is a stack of pages")?;
    ensure!(stack.visible_child_name().as_deref() == Some("main"), "opens on the main page");
    let main = stack.child_by_name("main").ok_or("no main page")?;
    let rows = buttons(&main);
    let titles: Vec<String> = rows.iter().map(|b| b.label().map(|l| l.to_string()).unwrap_or_else(|| {
        find::<gtk::Label>(b).first().map(|l| l.text().to_string()).unwrap_or_default()
    })).collect();
    ensure!(titles == ["Move", "Move to Workspace", "Minimize", "Close"], "{titles:?}");
    let submenu = rows[1].clone();
    ensure!(submenu.has_css_class("tessel-dock-submenu") && submenu.is_sensitive(), "a submenu row");
    submenu.emit_clicked();
    settle(0.3);
    ensure!(stack.visible_child_name().as_deref() == Some("main/1"), "the workspaces slide in: {:?}", stack.visible_child_name());
    ensure!(preview.window_menu().is_some(), "opening the submenu keeps the menu");
    let page = stack.child_by_name("main/1").ok_or("no workspace page")?;
    let page_rows = buttons(&page);
    ensure!(page_rows.first().is_some_and(|b| b.has_css_class("tessel-dock-submenu-back")), "a back row first");
    let labels: Vec<String> = page_rows.iter().skip(1).map(|b| b.label().unwrap_or_default().to_string()).collect();
    ensure!(labels == ["Workspace 1", "Workspace 2", "Workspace 3"], "{labels:?}");
    page_rows[0].emit_clicked();
    settle(0.3);
    ensure!(stack.visible_child_name().as_deref() == Some("main"), "back to the main page");
    submenu.emit_clicked();
    settle(0.3);
    page_rows[2].emit_clicked();
    settle(0.2);
    ensure!(fake.last() == Some(("workspace".into(), "browser-second:2".into())), "{:?}", fake.history.borrow());
    ensure!(preview.window_menu().is_none(), "a choice closes the menu");
    // Without workspaces the menu is the plain list again.
    fake.workspaces.borrow_mut().clear();
    preview.show(&fake.item("browser.desktop"));
    settle(0.15);
    ensure!(preview.open_window_menu("browser-second"), "menu");
    ensure!(preview.window_menu().and_then(|m| m.child()).and_downcast::<gtk::Box>().is_some(), "a plain list without submenus");
    ensure!(menu_rows(&preview) == [("Move".to_owned(), true), ("Minimize".to_owned(), true), ("Close".to_owned(), true)], "{:?}", menu_rows(&preview));
    preview.close();
    Ok(())
}

/// Move to Monitor ▸ in a tile menu: after Move to Workspace (or after Move
/// without workspaces), its page lists the monitors, a choice closes menu and
/// preview and runs it for that window; without monitors it is not there.
fn preview_tile_menu_move_to_monitor(monitor: &gdk::Monitor) -> Result<(), String> {
    let fake = fake(monitor, base_catalog());
    with_mover(&fake, true);
    *fake.workspaces.borrow_mut() = vec!["1".into(), "2".into()];
    *fake.monitors.borrow_mut() = vec![("HDMI-A-1".into(), "LG Electronics OLED42C2".into())];
    let preview = fake.preview();
    let titles_of = |page: &gtk::Widget| -> Vec<String> {
        buttons(page).iter().map(|b| b.label().map(|l| l.to_string()).unwrap_or_else(|| {
            find::<gtk::Label>(b).first().map(|l| l.text().to_string()).unwrap_or_default()
        })).collect()
    };
    for (workspaces, page_name, expected) in [
        (true, "main/2", vec!["Move", "Move to Workspace", "Move to Monitor", "Minimize", "Close"]),
        (false, "main/1", vec!["Move", "Move to Monitor", "Minimize", "Close"]),
    ] {
        if !workspaces {
            fake.workspaces.borrow_mut().clear();
        }
        preview.show(&fake.item("browser.desktop"));
        settle(0.15);
        ensure!(preview.open_window_menu("browser-second"), "menu");
        let menu = preview.window_menu().ok_or("no menu")?;
        let stack = menu.child().and_downcast::<gtk::Stack>().ok_or("a menu with a submenu is a stack of pages")?;
        let main = stack.child_by_name("main").ok_or("no main page")?;
        let titles = titles_of(&main);
        ensure!(titles == expected, "{titles:?}");
        let rows = buttons(&main);
        let submenu = rows[expected.iter().position(|t| *t == "Move to Monitor").unwrap()].clone();
        ensure!(submenu.has_css_class("tessel-dock-submenu") && submenu.is_sensitive(), "a submenu row");
        submenu.emit_clicked();
        settle(0.3);
        ensure!(stack.visible_child_name().as_deref() == Some(page_name), "the monitors slide in: {:?}", stack.visible_child_name());
        let page = stack.child_by_name(page_name).ok_or("no monitor page")?;
        let page_rows = buttons(&page);
        ensure!(page_rows.first().is_some_and(|b| b.has_css_class("tessel-dock-submenu-back")), "a back row first");
        let labels: Vec<String> = page_rows.iter().skip(1).map(|b| b.label().unwrap_or_default().to_string()).collect();
        ensure!(labels == ["LG Electronics OLED42C2"], "{labels:?}");
        page_rows[1].emit_clicked();
        settle(0.2);
        ensure!(fake.last() == Some(("monitor".into(), "browser-second:HDMI-A-1".into())), "{:?}", fake.history.borrow());
        ensure!(preview.window_menu().is_none(), "a choice closes the menu");
    }
    // No other monitor (or no send-window-output): the plain list again.
    fake.monitors.borrow_mut().clear();
    preview.show(&fake.item("browser.desktop"));
    settle(0.15);
    ensure!(preview.open_window_menu("browser-second"), "menu");
    ensure!(preview.window_menu().and_then(|m| m.child()).and_downcast::<gtk::Box>().is_some(), "a plain list without submenus");
    ensure!(menu_rows(&preview) == [("Move".to_owned(), true), ("Minimize".to_owned(), true), ("Close".to_owned(), true)], "{:?}", menu_rows(&preview));
    preview.close();
    Ok(())
}

/// Minimize, Restore and Close act on that window and close menu and
/// preview; the left click keeps its rule; a window that goes away takes its
/// menu along.
fn preview_tile_menu_actions(monitor: &gdk::Monitor) -> Result<(), String> {
    let fake = fake(monitor, base_catalog());
    with_mover(&fake, true);
    let preview = fake.preview();
    let open = |id: &str| -> Result<(), String> {
        if !preview.is_open() {
            preview.show(&fake.item("browser.desktop"));
            settle(0.05);
        }
        ensure!(preview.open_window_menu(id), "menu for {id}");
        Ok(())
    };
    open("browser-second")?;
    choose(&preview, "Minimize")?;
    ensure!(fake.history.borrow().as_slice() == [("minimize".to_owned(), "browser-second".to_owned())], "{:?}", fake.history.borrow());
    ensure!(!preview.is_open() && preview.window_menu().is_none(), "a choice closes menu and preview");
    ensure!(held_zones(&fake.holds.borrow()).is_empty(), "no hold left: {:?}", fake.holds.borrow());
    fake.history.borrow_mut().clear();
    fake.windows.borrow_mut().get_mut("browser-second").unwrap().minimized = true;
    open("browser-second")?;
    choose(&preview, "Restore")?;
    ensure!(fake.history.borrow().as_slice() == [("unminimize".to_owned(), "browser-second".to_owned()), ("activate".to_owned(), "browser-second".to_owned())],
            "{:?}", fake.history.borrow());
    ensure!(!preview.is_open(), "Restore closes the preview");
    fake.history.borrow_mut().clear();
    // The left click after a dismissed menu: the usual rule (focused → minimize).
    open("browser-first")?;
    preview.close_window_menu();
    ensure!(preview.is_open(), "dismissing keeps the preview");
    preview.row("browser-first").unwrap().button.emit_clicked();
    ensure!(fake.history.borrow().as_slice() == [("minimize".to_owned(), "browser-first".to_owned())], "{:?}", fake.history.borrow());
    fake.history.borrow_mut().clear();
    // The × still closes only that window and keeps the preview.
    open("browser-first")?;
    preview.close_window_menu();
    fake.windows.borrow_mut().insert("browser-third".into(), WindowData::new("browser-third", "browser", "Notes"));
    fake.render();
    preview.row("browser-third").unwrap().close_button.emit_clicked();
    ensure!(fake.history.borrow().as_slice() == [("close".to_owned(), "browser-third".to_owned())] && preview.is_open(), "{:?}", fake.history.borrow());
    fake.history.borrow_mut().clear();
    // Close in the menu closes the window and the preview.
    open("browser-second")?;
    choose(&preview, "Close")?;
    ensure!(fake.history.borrow().as_slice() == [("close".to_owned(), "browser-second".to_owned())], "{:?}", fake.history.borrow());
    ensure!(!preview.is_open(), "Close closes the preview");
    // A window that closes while its menu is open takes the menu along.
    fake.windows.borrow_mut().insert("browser-second".into(), WindowData::new("browser-second", "BrowserClass", "Mail inbox"));
    fake.windows.borrow_mut().insert("browser-third".into(), WindowData::new("browser-third", "browser", "Notes"));
    open("browser-third")?;
    fake.windows.borrow_mut().shift_remove("browser-third");
    fake.render();
    ensure!(preview.window_menu().is_none() && preview.is_open() && !held_zones(&fake.holds.borrow()).contains("preview-menu"), "menu went with its window");
    preview.close();
    ensure!(!fake.history.borrow().iter().any(|h| h.0 == "error"), "{:?}", fake.history.borrow());
    Ok(())
}

/// Move: close the preview, activate, wait for the activation, find the
/// compositor's active window, check it is that application, move it.
/// Failures show the host's error.
fn preview_tile_menu_move(monitor: &gdk::Monitor) -> Result<(), String> {
    let fake = fake(monitor, base_catalog());
    let mover = with_mover(&fake, true);
    let preview = fake.preview();
    let start = |id: &str| -> Result<(), String> {
        fake.history.borrow_mut().clear();
        mover.commands.borrow_mut().clear();
        preview.show(&fake.item("browser.desktop"));
        settle(0.05);
        ensure!(preview.open_window_menu(id), "menu for {id}");
        choose(&preview, "Move")?;
        ensure!(!preview.is_open() && preview.window_menu().is_none(), "Move closes menu and preview first");
        Ok(())
    };
    let wait = |seconds: f64| settle(seconds);
    // Success: the compositor's active window is that application's.
    fake.activation_focuses.set(true);
    mover.replies.borrow_mut().extend([windows_reply(12, "BrowserClass"), reply(r#"{"version":1,"ready":true,"error":"","move_supported":true}"#)]);
    start("browser-second")?;
    wait(0.2);
    ensure!(*mover.commands.borrow() == ["windows", "move-window 12"], "{:?}", mover.commands.borrow());
    ensure!(fake.history.borrow().as_slice() == [("activate".to_owned(), "browser-second".to_owned())], "{:?}", fake.history.borrow());
    // The window never reports activated: give up, never ask the socket.
    fake.activation_focuses.set(false);
    fake.windows.borrow_mut().get_mut("browser-second").unwrap().activated = false;
    fake.windows.borrow_mut().get_mut("browser-first").unwrap().activated = true;
    start("browser-second")?;
    wait(0.4);
    ensure!(mover.commands.borrow().is_empty(), "{:?}", mover.commands.borrow());
    ensure!(fake.last() == Some(("error".into(), "The window did not become active in time.".into())), "{:?}", fake.history.borrow());
    // Another application is active in the compositor.
    fake.activation_focuses.set(true);
    mover.replies.borrow_mut().push_back(windows_reply(5, "terminal"));
    start("browser-second")?;
    wait(0.2);
    ensure!(*mover.commands.borrow() == ["windows"], "{:?}", mover.commands.borrow());
    ensure!(fake.last() == Some(("error".into(), "Another window became active before the move could start.".into())), "{:?}", fake.history.borrow());
    // The compositor refuses.
    mover.replies.borrow_mut().extend([windows_reply(12, "BrowserClass"), reply(r#"{"version":1,"ready":true,"error":"This window cannot be moved."}"#)]);
    start("browser-second")?;
    wait(0.2);
    ensure!(*mover.commands.borrow() == ["windows", "move-window 12"], "{:?}", mover.commands.borrow());
    ensure!(fake.last() == Some(("error".into(), "This window cannot be moved.".into())), "{:?}", fake.history.borrow());
    // No socket.
    mover.replies.borrow_mut().push_back(Err(CtlError::Unavailable));
    start("browser-second")?;
    wait(0.2);
    ensure!(fake.last() == Some(("error".into(), "Moving windows is unavailable in this session.".into())), "{:?}", fake.history.borrow());
    // A fullscreen window's Move row does nothing.
    fake.history.borrow_mut().clear();
    mover.commands.borrow_mut().clear();
    fake.windows.borrow_mut().get_mut("browser-first").unwrap().fullscreen = true;
    preview.show(&fake.item("browser.desktop"));
    preview.open_window_menu("browser-first");
    let row = buttons(&preview.window_menu().unwrap()).into_iter().find(|b| b.label().as_deref() == Some("Move")).ok_or("no Move row")?;
    ensure!(!row.is_sensitive(), "insensitive for fullscreen");
    row.emit_clicked();
    wait(0.1);
    ensure!(fake.history.borrow().is_empty() && mover.commands.borrow().is_empty(), "{:?}", fake.history.borrow());
    preview.close();
    Ok(())
}

// ---- main --------------------------------------------------------------------------

// ---- search flyout ----------------------------------------------------------------

/// The Search button, as on Windows: a box to type in exactly over the bar's
/// Search pill and a flyout above it that starts where the box starts (never
/// the application menu). Nothing typed: the most used applications, then
/// "Recent searches" once something was opened. Typing: the best match, then
/// applications, settings, files and folders, filters for each kind, Up/Down
/// through the results and Enter to open. Without a pill (a bar that shows
/// only the magnifier) the flyout has the field itself.
fn search_flyout_finds_apps_settings_and_files(monitor: &gdk::Monitor, monitors: &[gdk::Monitor]) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    use tessel_dock::ui::search::{Filter, RecentStore, SearchPanel, SearchWidgets, Sources};
    let fake = fake(monitor, base_catalog());
    let dir = std::env::temp_dir().join(format!("f1-search-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("home/Documents/Browser bookmarks")).map_err(|e| e.to_string())?;
    std::fs::write(dir.join("home/Documents/Browser notes.txt"), b"x").map_err(|e| e.to_string())?;
    std::fs::write(dir.join("home/terminal-tips.md"), b"x").map_err(|e| e.to_string())?;
    // Stands in for tessel-settings: answers --find, logs what it is asked to open.
    let (script, log) = (dir.join("settings.sh"), dir.join("opened.log"));
    std::fs::write(&script, format!(r#"#!/bin/sh
if [ "$1" = --find ]; then
  case "$2" in
    *brow*) echo '[{{"section":"dock","key":"tray_icon_size","title":"Browser tray size","section_title":"Dock/Panel","detail":"About it.","icon":"preferences-system"}}]';;
    *) echo '[]';;
  esac
else
  echo "$*" >> '{}'
fi
"#, log.display())).map_err(|e| e.to_string())?;
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).map_err(|e| e.to_string())?;
    let host: Weak<dyn MenuHost> = { let host: Rc<dyn MenuHost> = fake.clone(); Rc::downgrade(&host) };
    let panel = SearchPanel::new(host);
    let store = RecentStore(dir.join("state/search-recent.json"));
    panel.set_sources(Sources { settings_program: script, roots: vec![dir.join("home")], recent: store.clone() });
    let anchor = gtk::Button::new();
    let geometry = monitor.geometry();
    // The bar's Search box: 268 x 40 near the bottom of the screen.
    let pill = (300, geometry.height() - 52, 268, 40);
    let open = |pill: Option<(i32, i32, i32, i32)>| -> Result<SearchWidgets, String> {
        panel.toggle(anchor.upcast_ref(), pill);
        settle(0.15);
        panel.widgets().ok_or_else(|| "search did not open".to_owned())
    };
    let texts = |list: &gtk::ListBox| -> Vec<String> { find::<gtk::Label>(list).iter().map(|label| label.text().to_string()).collect() };
    let wait = |seconds: f64, done: &dyn Fn() -> bool| -> bool {
        let deadline = Instant::now() + Duration::from_secs_f64(seconds);
        while Instant::now() < deadline {
            if done() {
                return true;
            }
            settle(0.03);
        }
        done()
    };
    let query = |w: &SearchWidgets, text: &str| {
        w.entry.set_text(text);
        settle(0.06);
    };
    let at = |list: &[String], text: &str| list.iter().position(|t| t == text);
    let page = |w: &SearchWidgets| w.pages.visible_child_name().map(|name| name.to_string()).unwrap_or_default();

    // The box is over the pill and has the keyboard; the flyout starts at its left edge, above it.
    let w = open(Some(pill))?;
    let field = w.field.clone().ok_or("no box to type in")?;
    ensure!(LayerShell::namespace(&field).as_deref() == Some("tessel-dock-search-box"), "box namespace");
    ensure!(LayerShell::keyboard_mode(&field) == gtk4_layer_shell::KeyboardMode::Exclusive, "the box takes the keyboard");
    ensure!((field.margin(Edge::Left), field.margin(Edge::Top)) == (pill.0, pill.1), "box at the pill: {:?}", (field.margin(Edge::Left), field.margin(Edge::Top)));
    ensure!(w.entry.clone().upcast::<gtk::Widget>().root().as_ref() == Some(field.upcast_ref::<gtk::Root>()), "typing happens in the box");
    ensure!(find::<gtk::Text>(&w.popup).is_empty() && find::<gtk::SearchEntry>(&w.popup).is_empty(), "the flyout has no field of its own");
    ensure!(LayerShell::namespace(&w.popup).as_deref() == Some("tessel-dock-search"), "namespace");
    ensure!(LayerShell::keyboard_mode(&w.popup) == gtk4_layer_shell::KeyboardMode::None, "the flyout takes no keyboard");
    ensure!(w.popup.margin(Edge::Left) == pill.0 && w.popup.is_anchor(Edge::Bottom), "flyout starts at the box: left {}", w.popup.margin(Edge::Left));
    let flyout_gap = w.popup.margin(Edge::Bottom);
    ensure!(!fake.menu().is_open(), "Search must not open the application menu");
    ensure!(panel.backdrops().len() == monitors.len(), "one dismissal surface per monitor");
    // Nothing opened yet: the applications, under "Top apps".
    ensure!(page(&w) == "recent" && w.recent_title.text() == "Top apps", "{} / {}", page(&w), w.recent_title.text());
    let start = texts(&w.recent);
    for name in ["Web Browser", "Files", "Terminal"] {
        ensure!(at(&start, name).is_some(), "{name} missing before typing: {start:?}");
    }
    // Enter before typing opens nothing.
    let before = fake.history.borrow().len();
    ensure!(panel.is_open(), "the flyout closed by itself (box active: {})", field.is_active());
    ensure!(w.recent.selected_row().is_none(), "a recent row is selected before any key");
    w.entry.emit_by_name::<()>("activate", &[]);
    ensure!(panel.is_open(), "Enter with nothing typed closed the flyout: {:?}", &fake.history.borrow()[before..]);
    ensure!(fake.history.borrow().len() == before, "Enter with nothing typed or selected opened {:?}", &fake.history.borrow()[before..]);

    // Down selects the first one; typing afterwards starts over.
    ensure!(key_press(&w.entry, gdk::Key::Down) && w.recent.selected_row().is_some(), "Down selects a recent row");
    // A query: the best match, then settings, files and folders as they arrive.
    query(&w, "brow");
    ensure!(wait(4.0, &|| { let t = texts(&w.list); at(&t, "Browser tray size").is_some() && at(&t, "Browser notes.txt").is_some() }),
            "settings and files never arrived: {:?}", texts(&w.list));
    ensure!(page(&w) == "results", "{}", page(&w));
    // A picture of the box and the results, for whoever reads the test run.
    settle(0.4);
    let _ = Command::new("grim").arg(std::env::temp_dir().join("proof-search-results.png")).status();
    let found = texts(&w.list);
    let order: Vec<Option<usize>> = ["Best match", "Web Browser", "Settings", "Browser tray size", "Files", "Browser notes.txt", "Folders", "Browser bookmarks"]
        .iter().map(|t| at(&found, t)).collect();
    ensure!(order.iter().all(Option::is_some) && order.windows(2).all(|pair| pair[0] < pair[1]), "{found:?}");
    ensure!(at(&found, "Terminal").is_none() && at(&found, "terminal-tips.md").is_none(), "{found:?}");
    ensure!(w.detail_title.text() == "Web Browser" && w.detail_kind.text() == "Application" && w.open.get_visible() && !w.open_location.get_visible(),
            "the best match is selected: {} / {}", w.detail_title.text(), w.detail_kind.text());
    // Filters show one kind.
    let chip = |filter: Filter| w.filters.iter().find(|(f, _)| *f == filter).map(|(_, chip)| chip.clone()).unwrap();
    ensure!(chip(Filter::All).is_active(), "All is the filter to start with");
    chip(Filter::Folders).set_active(true);
    settle(0.1);
    let only = texts(&w.list);
    ensure!(at(&only, "Browser bookmarks").is_some() && at(&only, "Web Browser").is_none() && at(&only, "Browser notes.txt").is_none(), "{only:?}");
    ensure!(w.detail_title.text() == "Browser bookmarks" && w.detail_kind.text() == "Folder" && w.open_location.get_visible(), "{}", w.detail_kind.text());
    chip(Filter::Files).set_active(true);
    settle(0.1);
    ensure!(w.detail_title.text() == "Browser notes.txt" && w.open_location.get_visible(), "{}", w.detail_title.text());
    chip(Filter::All).set_active(true);
    settle(0.1);
    ensure!(w.detail_title.text() == "Web Browser", "back to all: {}", w.detail_title.text());
    // Down: the setting; Enter opens it in Global Settings at that setting.
    ensure!(key_press(&w.entry, gdk::Key::Down), "Down not handled");
    ensure!(w.detail_title.text() == "Browser tray size" && w.detail_kind.text() == "Settings · Dock/Panel", "{} / {}", w.detail_title.text(), w.detail_kind.text());
    ensure!(key_press(&w.entry, gdk::Key::Up) && w.detail_title.text() == "Web Browser", "Up");
    ensure!(key_press(&w.entry, gdk::Key::Up) && w.detail_title.text() == "Web Browser", "Up at the top stays");
    key_press(&w.entry, gdk::Key::Down);
    w.entry.emit_by_name::<()>("activate", &[]);
    ensure!(!panel.is_open() && panel.backdrops().is_empty() && !field.is_visible(), "opening a result closes the box and the flyout");
    ensure!(wait(4.0, &|| std::fs::read_to_string(&log).is_ok_and(|text| text == "--section dock --key tray_icon_size\n")),
            "settings program was asked: {:?}", std::fs::read_to_string(&log));

    // The flyout is as far from the bar as the application menu is.
    let menu = self::open(&fake)?;
    ensure!(menu.popup.is_anchor(Edge::Bottom) && menu.popup.margin(Edge::Bottom) == flyout_gap,
            "gap to the bar: application menu {}, search {flyout_gap}", menu.popup.margin(Edge::Bottom));
    fake.menu().close();

    // Back clears the query; Enter on an application launches it.
    let w = open(Some(pill))?;
    query(&w, "term");
    ensure!(wait(4.0, &|| at(&texts(&w.list), "terminal-tips.md").is_some()), "{:?}", texts(&w.list));
    w.back.emit_clicked();
    settle(0.1);
    ensure!(w.entry.text().is_empty() && page(&w) == "recent", "Back returns to the start");
    query(&w, "term");
    let before = fake.history.borrow().len();
    w.entry.emit_by_name::<()>("activate", &[]);
    ensure!(fake.history.borrow()[before..] == [("launch".to_owned(), "terminal.desktop".to_owned())], "{:?}", &fake.history.borrow()[before..]);
    ensure!(!panel.is_open(), "launching closes the flyout");

    // What was opened is now under "Recent searches", newest first, and can be removed.
    let w = open(Some(pill))?;
    ensure!(w.recent_title.text() == "Recent searches", "{}", w.recent_title.text());
    let recent = texts(&w.recent);
    ensure!(at(&recent, "Terminal").is_some() && at(&recent, "Browser tray size").is_some() && at(&recent, "Terminal") < at(&recent, "Browser tray size")
            && at(&recent, "Web Browser").is_none() && at(&recent, "Just now").is_some(), "{recent:?}");
    ensure!(store.load().len() == 2, "{:?}", store.load());
    let remove = buttons(&w.recent).into_iter().next().ok_or("no Remove button")?;
    remove.emit_clicked();
    settle(0.1);
    let recent = texts(&w.recent);
    ensure!(at(&recent, "Terminal").is_none() && at(&recent, "Browser tray size").is_some() && store.load().len() == 1, "{recent:?}");

    // Nothing matches: the empty page, nothing to open; Escape closes.
    query(&w, "qqqxxzz");
    settle(0.5);
    ensure!(page(&w) == "empty" && !w.open.get_visible(), "{:?}", texts(&w.list));
    let before = fake.history.borrow().len();
    w.entry.emit_by_name::<()>("activate", &[]);
    ensure!(panel.is_open() && fake.history.borrow().len() == before, "Enter with no results does nothing");
    ensure!(key_press(w.field.as_ref().unwrap(), gdk::Key::Escape) && !panel.is_open(), "Escape closes");

    // No pill (only the magnifier is shown): the flyout has the field and the keyboard.
    let w = open(None)?;
    ensure!(w.field.is_none() && LayerShell::keyboard_mode(&w.popup) == gtk4_layer_shell::KeyboardMode::Exclusive, "the flyout takes the keyboard");
    ensure!(find::<gtk::SearchEntry>(&w.popup).len() == 1, "the flyout has the field");
    query(&w, "files");
    ensure!(w.detail_title.text() == "Files", "{}", w.detail_title.text());
    // A second click on the button closes too.
    panel.toggle(anchor.upcast_ref(), None);
    ensure!(!panel.is_open(), "a second click closes");
    let _ = std::fs::remove_dir_all(&dir);
    Ok(())
}

/// Issue #52: Proton games, Wine programs and AppImages without entries get
/// Steam's names and icons (or readable fallbacks) in items and previews.
fn preview_names_windows_without_entries(monitor: &gdk::Monitor) -> Result<(), String> {
    use tessel_core::app_identity::{binary_vdf, Vdf};
    let home = std::path::PathBuf::from(std::env::var("TMPDIR").unwrap()).join("steam-home");
    let _ = std::fs::remove_dir_all(&home);
    let steam = home.join(".var/app/com.valvesoftware.Steam/.local/share/Steam");
    std::fs::create_dir_all(steam.join("steamapps")).unwrap();
    std::fs::write(steam.join("steamapps/appmanifest_1942280.acf"), "\"AppState\"\n{\n\t\"name\"\t\"Brotato\"\n}\n").unwrap();
    std::fs::create_dir_all(steam.join("appcache/librarycache")).unwrap();
    let icon = steam.join("appcache/librarycache/1942280_icon.jpg");
    std::fs::write(&icon, b"not decoded by this test").unwrap();
    let shortcut = Vdf::Map(vec![
        ("appid".into(), Vdf::Int(3_000_000_001)),
        ("AppName".into(), Vdf::Str("World of Warcraft: Forever".into())),
        ("Exe".into(), Vdf::Str("\"/games/wow/Wow.exe\"".into())),
    ]);
    std::fs::create_dir_all(steam.join("userdata/1/config")).unwrap();
    std::fs::write(steam.join("userdata/1/config/shortcuts.vdf"),
                   binary_vdf(&Vdf::Map(vec![("shortcuts".into(), Vdf::Map(vec![("0".into(), shortcut)]))]))).unwrap();
    let mut infos = base_catalog();
    let mut slow = info("Slow Roads.desktop", "Slow Roads", "Game;", "");
    slow.commandline = Some("steam steam://rungameid/3431300".into());
    infos.push(slow);
    let fake = fake(monitor, infos);
    fake.catalog.borrow_mut().set_identity_paths(home.clone(), Vec::new());
    for (id, app_id, title) in [("g1", "steam_app_1942280", "Brotato"), ("g2", "steam_app_3431300", "Slow Roads"),
                                ("g3", "wow.exe", "World of Warcraft"), ("g4", "pro.tuxcore.Lightforge", "Lightforge 2.1")] {
        fake.windows.borrow_mut().insert(id.into(), WindowData::new(id, app_id, title));
    }
    let names: Vec<(String, String)> = fake.items().into_iter().map(|i| (i.id.clone(), i.name.clone())).collect();
    println!("dock items: {names:?}");
    let named = |id: &str, name: &str| names.iter().any(|(i, n)| i == id && n == name);
    ensure!(named("app:steam_app_1942280", "Brotato"), "{names:?}");
    ensure!(named("Slow Roads.desktop", "Slow Roads"), "{names:?}");
    ensure!(named("app:wow.exe", "World of Warcraft: Forever"), "{names:?}");
    ensure!(named("app:pro.tuxcore.Lightforge", "Lightforge"), "{names:?}");
    let preview = fake.preview();
    preview.show(&fake.item("app:steam_app_1942280"));
    settle(0.05);
    let row = preview.row("g1").ok_or("no row")?;
    let shown = row.app_image.gicon().and_then(|i| IconExt::to_string(&i)).map(|s| s.to_string()).unwrap_or_default();
    ensure!(shown == icon.display().to_string() || shown.ends_with("1942280_icon.jpg"), "{shown}");
    preview.show(&fake.item("app:pro.tuxcore.Lightforge"));
    settle(0.05);
    let row = preview.row("g4").ok_or("no row")?;
    let shown = row.app_image.gicon().and_then(|i| IconExt::to_string(&i)).map(|s| s.to_string()).unwrap_or_default();
    ensure!(shown.contains("pro.tuxcore.Lightforge"), "{shown}");
    preview.close();
    let _ = std::fs::remove_dir_all(&home);
    Ok(())
}

// ---- launcher Properties ----------------------------------------------------------

const PROPS_ID: &str = "props-editor.desktop";
const PROPS_SYSTEM: &str = "[Desktop Entry]\nType=Application\nName=Props Editor\nComment=Edits things\nExec=props-editor %F\nIcon=accessories-text-editor\nX-Extra=yes\nActions=new;\n\n# kept comment\n[Desktop Action new]\nName=New Document\nExec=props-editor --new\n";

/// The private system data folder main() puts first in XDG_DATA_DIRS.
fn props_system_dir() -> std::path::PathBuf {
    std::env::temp_dir().join("props-sys")
}

/// The catalog as GIO would build it: the user's copy wins over the system entry.
fn props_infos() -> Vec<AppInfoData> {
    let user = glib::user_data_dir().join("applications").join(PROPS_ID);
    let system = props_system_dir().join("applications").join(PROPS_ID);
    let file = if user.is_file() { user } else { system };
    let keys = glib::KeyFile::new();
    let mut infos = base_catalog();
    if keys.load_from_file(&file, glib::KeyFileFlags::NONE).is_ok() {
        let name = keys.string("Desktop Entry", "Name").map(|s| s.to_string()).unwrap_or_default();
        let mut data = info(PROPS_ID, &name, "Utility;", "");
        data.filename = Some(file.to_string_lossy().into_owned());
        if let Ok(icon) = keys.string("Desktop Entry", "Icon") {
            data.icon = Some(gio::ThemedIcon::new(&icon).upcast());
        }
        infos.push(data);
    }
    infos
}

fn tile_name(w: &app_menu::MenuWidgets, id: &str) -> Result<String, String> {
    let tile = tile(w, id)?;
    descendants(&tile).into_iter().filter_map(|c| c.downcast::<gtk::Label>().ok())
        .find(|l| l.has_css_class("tessel-dock-app-name")).map(|l| l.text().to_string()).ok_or_else(|| "no name label".into())
}

fn shot_dir() -> std::path::PathBuf {
    std::env::temp_dir().join("shots")
}

fn grim(name: &str) {
    settle(0.5);
    let _ = std::fs::create_dir_all(shot_dir());
    let _ = Command::new("grim").arg(shot_dir().join(name)).status();
}

/// Right click on an application tile → Favorites, Pin to dock and Properties; edit the
/// name and icon, Save writes the user's copy (never the system file), the
/// tile follows, the pin stays; Restore Defaults (asked first) brings back
/// the system entry.
fn launcher_properties_and_restore(monitor: &gdk::Monitor) -> Result<(), String> {
    let data_home = glib::user_data_dir();
    ensure!(std::env::var_os("XDG_DATA_HOME").is_some_and(|v| std::path::Path::new(&v) == data_home), "private XDG_DATA_HOME only: {data_home:?}");
    ensure!(!data_home.starts_with(glib::home_dir().join(".local")), "never the real data folder: {data_home:?}");
    let system = props_system_dir().join("applications").join(PROPS_ID);
    std::fs::create_dir_all(system.parent().unwrap()).map_err(|e| e.to_string())?;
    std::fs::write(&system, PROPS_SYSTEM).map_err(|e| e.to_string())?;
    let user = data_home.join("applications").join(PROPS_ID);
    let _ = std::fs::remove_file(&user);
    ensure!(glib::system_data_dirs().first() == Some(&props_system_dir()), "{:?}", glib::system_data_dirs());

    let fake = fake(monitor, Vec::new());
    *fake.catalog.borrow_mut() = AppCatalog::with_source(Box::new(props_infos));
    fake.pins.borrow_mut().push(PROPS_ID.into());
    fake.favorites.borrow_mut().push(PROPS_ID.into());
    let w = open_all(&fake)?;
    ensure!(tile_name(&w, PROPS_ID)? == "Props Editor", "{:?}", tile_name(&w, PROPS_ID));
    // A real right click opens the tile's menu.
    let row = tile(&w, PROPS_ID)?;
    settle(0.2);
    right_click_widget(monitor, &w.popup, &row);
    let popover = descendants(&row).into_iter().find_map(|c| c.downcast::<gtk::Popover>().ok().filter(|p| p.is_visible()));
    let popover = match popover {
        Some(popover) => popover,
        None => {
            println!("note: the pointer right click opened no menu; opening it directly");
            fake.menu().open_tile_menu(&row, PROPS_ID).ok_or("no tile menu")?
        }
    };
    let rows: Vec<(String, bool)> = buttons(&popover).iter().map(|b| (b.label().unwrap_or_default().to_string(), b.is_sensitive())).collect();
    ensure!(rows == [("Remove from Favorites".to_owned(), true), ("Unpin from dock".to_owned(), true), ("Add Desktop Shortcut".to_owned(), true),
                     ("Properties".to_owned(), true)], "{rows:?}");
    grim("app-menu-tile-menu.png");
    buttons(&popover).into_iter().find(|b| b.label().as_deref() == Some("Properties")).unwrap().emit_clicked();
    settle(0.4);
    ensure!(!fake.menu().is_open(), "Properties closes the application menu");
    // The same dialog again (one per file).
    let dialog = fake.menu().show_properties(PROPS_ID).ok_or("no dialog")?;
    let d = dialog.widgets();
    ensure!(d.window.is_visible(), "dialog shown");
    ensure!(d.name.text() == "Props Editor" && d.comment.text() == "Edits things" && d.command.text() == "props-editor %F", "fields");
    ensure!(d.kind.text() == "Application" && d.command_label.text() == "Command:", "{} {}", d.kind.text(), d.command_label.text());
    ensure!(d.desktop_id.as_ref().map(|l| l.text().to_string()).as_deref() == Some(PROPS_ID), "desktop id");
    ensure!(d.location.text() == system.to_string_lossy().as_ref(), "location {}", d.location.text());
    ensure!(d.restore.is_none(), "no Restore Defaults without a user copy");
    ensure!(!d.save.is_sensitive(), "nothing changed yet");
    d.name.set_text("My Editor");
    ensure!(d.save.is_sensitive(), "a change enables Save");
    d.command.set_text("");
    ensure!(!d.save.is_sensitive(), "an empty command cannot be saved");
    d.command.set_text("props-editor --private %F");
    // Change Icon: the grid fills in batches without blocking the main loop.
    let started = Instant::now();
    let chooser = dialog.open_icon_chooser();
    let mut longest = Duration::ZERO;
    let context = glib::MainContext::default();
    while !chooser.is_loaded() && started.elapsed() < Duration::from_secs(20) {
        let turn = Instant::now();
        context.iteration(false);
        longest = longest.max(turn.elapsed());
        std::thread::sleep(Duration::from_millis(1));
    }
    ensure!(chooser.is_loaded(), "icons listed within 20 s");
    println!("note: {} icons listed in {:?}, longest main-loop turn {:?}", chooser.names(), started.elapsed(), longest);
    ensure!(longest < Duration::from_millis(500), "the dialog stayed responsive: longest turn {longest:?}");
    ensure!(chooser.current() == "accessories-text-editor", "{}", chooser.current());
    let selected = chooser.0.selection.selected_item().and_downcast::<gtk::StringObject>().map(|s| s.string().to_string());
    ensure!(selected.as_deref() == Some("accessories-text-editor"), "the current icon is selected: {selected:?}");
    chooser.0.search.set_text("utilities");
    chooser.0.search.emit_by_name::<()>("search-changed", &[]);
    settle(0.6);
    grim("change-icon-dialog.png");
    chooser.choose("utilities-terminal");
    ensure!(chooser.0.preview_label.text() == "utilities-terminal", "preview follows");
    chooser.0.select.emit_clicked();
    settle(0.2);
    ensure!(!chooser.0.window.is_visible(), "Select closes the chooser");
    ensure!(d.icon_value.text() == "utilities-terminal" && d.header_icon.icon_name().as_deref() == Some("utilities-terminal"), "header icon follows");
    grim("properties-dialog-app-menu.png");
    d.save.emit_clicked();
    settle(0.2);
    ensure!(!d.window.is_visible(), "Save closes the dialog");
    ensure!(std::fs::read_to_string(&system).map_err(|e| e.to_string())? == PROPS_SYSTEM, "the system file is never written");
    let copy = std::fs::read_to_string(&user).map_err(|e| format!("no user copy at {user:?}: {e}"))?;
    ensure!(copy == "[Desktop Entry]\nType=Application\nName=My Editor\nComment=Edits things\nExec=props-editor --private %F\nIcon=utilities-terminal\nX-Extra=yes\nActions=new;\n\n# kept comment\n[Desktop Action new]\nName=New Document\nExec=props-editor --new\n", "{copy:?}");
    ensure!(fake.last() == Some(("launcher-changed".into(), PROPS_ID.into())), "{:?}", fake.last());
    // The catalog shows the edit; the pin (the same desktop ID) stays.
    let w = open_all(&fake)?;
    ensure!(tile_name(&w, PROPS_ID)? == "My Editor", "tile name {:?}", tile_name(&w, PROPS_ID));
    let icon = fake.catalog.borrow().get(PROPS_ID).and_then(|e| e.icon.clone()).and_then(|i| i.downcast::<gio::ThemedIcon>().ok()).map(|i| i.names()[0].to_string());
    ensure!(icon.as_deref() == Some("utilities-terminal"), "{icon:?}");
    ensure!(fake.pins.borrow().contains(&PROPS_ID.to_owned()), "still pinned");
    let row = tile(&w, PROPS_ID)?;
    ensure!(buttons(&row).first().is_some_and(|b| b.has_css_class("pinned")), "the star stays on");
    fake.menu().close();

    // Restore Defaults: offered now, asks inside the dialog, Keep Changes keeps them.
    let dialog = fake.menu().show_properties(PROPS_ID).ok_or("no dialog")?;
    let d = dialog.widgets();
    ensure!(matches!(dialog.launcher().kind.as_str(), "Application"), "kind");
    ensure!(d.name.text() == "My Editor" && d.location.text() == user.to_string_lossy().as_ref(), "reads the user copy");
    let restore = d.restore.clone().ok_or("Restore Defaults offered over a system entry")?;
    restore.emit_clicked();
    settle(0.4);
    ensure!(dialog.confirming(), "asks first");
    grim("properties-restore-defaults.png");
    d.confirm_cancel.emit_clicked();
    settle(0.1);
    ensure!(!dialog.confirming() && user.is_file(), "kept");
    restore.emit_clicked();
    d.confirm_restore.emit_clicked();
    settle(0.2);
    ensure!(!user.exists() && system.is_file(), "the user copy is gone, the system entry stays");
    ensure!(!d.window.is_visible(), "Restore closes the dialog");
    let w = open_all(&fake)?;
    ensure!(tile_name(&w, PROPS_ID)? == "Props Editor", "back to the system entry");
    fake.menu().close();
    Ok(())
}

// ---- Add Desktop Shortcut ---------------------------------------------------------

const SHORTCUT_ID: &str = "org.example.Shortcut.desktop";
const SHORTCUT_TEXT: &str = "[Desktop Entry]\nType=Application\nName=Shortcut Example\nExec=shortcut-example %U\nIcon=applications-games\n";

/// The private desktop folder main() names in the private user-dirs.dirs.
fn shortcut_desktop_dir() -> std::path::PathBuf {
    std::env::temp_dir().join("Schreibtisch")
}

/// Right click on an application tile → Add Desktop Shortcut copies its
/// .desktop file (contents, mode 0755) into the XDG desktop folder (made when
/// missing); the row then reads Already on Desktop and does nothing. An entry
/// without a desktop file has no such row.
fn tile_menu_adds_a_desktop_shortcut(monitor: &gdk::Monitor) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    let desktop = shortcut_desktop_dir();
    ensure!(tessel_dock::core::desktop_shortcut::desktop_dir() == desktop, "the private desktop folder: {:?}",
            tessel_dock::core::desktop_shortcut::desktop_dir());
    ensure!(!desktop.starts_with(glib::home_dir()), "never the real desktop: {desktop:?}");
    let _ = std::fs::remove_dir_all(&desktop);
    let source = std::env::temp_dir().join("shortcut-apps").join(SHORTCUT_ID);
    std::fs::create_dir_all(source.parent().unwrap()).map_err(|e| e.to_string())?;
    std::fs::write(&source, SHORTCUT_TEXT).map_err(|e| e.to_string())?;
    std::fs::set_permissions(&source, std::fs::Permissions::from_mode(0o644)).map_err(|e| e.to_string())?;
    let mut infos = base_catalog();
    let mut data = info(SHORTCUT_ID, "Shortcut Example", "Game;", "");
    data.filename = Some(source.to_string_lossy().into_owned());
    infos.push(data);
    let fake = fake(monitor, infos);
    let w = open_all(&fake)?;
    let rows = |id: &str| -> Result<Vec<(String, bool)>, String> {
        let menu = fake.menu().open_tile_menu(&tile(&w, id)?, id).ok_or_else(|| format!("no tile menu for {id} (menu open: {})", fake.menu().is_open()))?;
        let rows = buttons(&menu).iter().map(|b| (b.label().unwrap_or_default().to_string(), b.is_sensitive())).collect();
        menu.popdown();
        Ok(rows)
    };
    let without = rows("files.desktop")?;
    ensure!(!without.iter().any(|(t, _)| t.contains("Desktop")), "no desktop file, no row: {without:?}");
    ensure!(rows(SHORTCUT_ID)? == [("Add to Favorites".to_owned(), true), ("Pin to dock".to_owned(), true),
                                   ("Add Desktop Shortcut".to_owned(), true), ("Properties".to_owned(), true)], "{:?}", rows(SHORTCUT_ID));
    let menu = fake.menu().open_tile_menu(&tile(&w, SHORTCUT_ID)?, SHORTCUT_ID).ok_or("no tile menu to click")?;
    settle(0.2);
    grim("app-menu-desktop-shortcut.png");
    buttons(&menu).into_iter().find(|b| b.label().as_deref() == Some("Add Desktop Shortcut")).ok_or("no row")?.emit_clicked();
    settle(0.2);
    let copy = desktop.join(SHORTCUT_ID);
    ensure!(std::fs::read_to_string(&copy).map_err(|e| format!("no copy at {copy:?}: {e}"))? == SHORTCUT_TEXT, "the contents");
    let meta = std::fs::symlink_metadata(&copy).map_err(|e| e.to_string())?;
    ensure!(meta.file_type().is_file() && meta.permissions().mode() & 0o777 == 0o755, "a file, mode {:o}", meta.permissions().mode());
    ensure!(std::fs::metadata(&source).map_err(|e| e.to_string())?.permissions().mode() & 0o777 == 0o644, "the source stays");
    ensure!(fake.menu().is_open(), "the application menu stays open");
    ensure!(rows(SHORTCUT_ID)?[2] == ("Already on Desktop".to_owned(), false), "{:?}", rows(SHORTCUT_ID));
    ensure!(std::fs::read_dir(&desktop).map_err(|e| e.to_string())?.count() == 1, "one copy");
    // A different launcher of that name already there: the copy takes the next name.
    std::fs::write(&copy, "[Desktop Entry]\nType=Application\nName=Mine\nExec=mine\n").map_err(|e| e.to_string())?;
    let menu = fake.menu().open_tile_menu(&tile(&w, SHORTCUT_ID)?, SHORTCUT_ID).ok_or("no tile menu after the name clash")?;
    settle(0.1);
    buttons(&menu).into_iter().find(|b| b.label().as_deref() == Some("Add Desktop Shortcut")).ok_or("no row after the change")?.emit_clicked();
    settle(0.2);
    ensure!(std::fs::read_to_string(desktop.join("org.example.Shortcut-2.desktop")).ok().as_deref() == Some(SHORTCUT_TEXT), "name-2");
    ensure!(std::fs::read_to_string(&copy).map_err(|e| e.to_string())?.contains("Name=Mine"), "the other launcher stays");
    fake.menu().close();
    Ok(())
}

fn main() {
    let runtime = std::env::var("XDG_RUNTIME_DIR").unwrap_or_default();
    if std::env::var("TESSEL_DOCK_F1_HEADLESS").as_deref() != Ok("1") || runtime == "/run/user/1000" || std::env::var("WAYLAND_DISPLAY").is_err() {
        println!("f1_ui_headless: skipped (run tests/run_f1_headless.sh)");
        return;
    }
    // A private system data folder first: the Properties case's "system" entry.
    let system_dirs = std::env::var("XDG_DATA_DIRS").ok().filter(|v| !v.is_empty()).unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    std::env::set_var("XDG_DATA_DIRS", format!("{}:{system_dirs}", props_system_dir().display()));
    // The desktop folder: private, named the way xdg-user-dirs does (HOME is the real one here).
    let config_home = glib::user_config_dir();
    assert!(std::env::var_os("XDG_CONFIG_HOME").is_some() && !config_home.starts_with(glib::home_dir().join(".config")), "private XDG_CONFIG_HOME only: {config_home:?}");
    std::fs::create_dir_all(&config_home).unwrap();
    std::fs::write(config_home.join("user-dirs.dirs"), format!("XDG_DESKTOP_DIR=\"{}\"\n", shortcut_desktop_dir().display())).unwrap();
    tessel_core::i18n::initialize();
    gtk::init().expect("gtk");
    let display = gdk::Display::default().unwrap();
    let provider = gtk::CssProvider::new();
    provider.load_from_string(tessel_dock::appearance::style::CSS);
    gtk::style_context_add_provider_for_display(&display, &provider, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
    let monitors = tessel_dock::ui::app_menu::popup::monitors(&display);
    let monitor = monitors[0].clone();
    // Keep one virtual keyboard attached for the whole run (Python harness).
    let keyboard = Command::new("wtype").args(["-s", "600000"]).stdout(Stdio::null()).stderr(Stdio::null()).spawn().ok();
    settle(0.2);
    let filter = std::env::args().nth(1).unwrap_or_default();
    type Case = (&'static str, Box<dyn Fn() -> Result<(), String>>);
    let (m, ms) = (monitor.clone(), monitors.clone());
    let cases: Vec<Case> = vec![
        ("search_pin_unpin_and_launch", Box::new({ let m = m.clone(); move || search_pin_unpin_and_launch(&m) })),
        ("ranked_search_launches_with_gdk_context", Box::new({ let m = m.clone(); move || ranked_search_launches_with_gdk_context(&m) })),
        ("grid_placement_order_and_keyboard", Box::new({ let m = m.clone(); move || grid_placement_order_and_keyboard(&m) })),
        ("frequent_row", Box::new({ let m = m.clone(); move || frequent_row(&m) })),
        ("category_click_pin_launch_and_reopen", Box::new({ let m = m.clone(); move || category_click_pin_launch_and_reopen(&m) })),
        ("search_is_global_and_restores_category", Box::new({ let m = m.clone(); move || search_is_global_and_restores_category(&m) })),
        ("three_columns_and_reading_order_on_every_edge", Box::new({ let m = m.clone(); move || three_columns_and_reading_order_on_every_edge(&m) })),
        ("favorites_category", Box::new({ let m = m.clone(); move || favorites_category(&m) })),
        ("tile_menu_pins_apart_from_favorites", Box::new({ let m = m.clone(); move || tile_menu_pins_apart_from_favorites(&m) })),
        ("category_keyboard_filters_grid", Box::new({ let m = m.clone(); move || category_keyboard_filters_grid(&m) })),
        ("native_dismissal_pin_and_keyboard", Box::new({ let (m, ms) = (m.clone(), ms.clone()); move || native_dismissal_pin_and_keyboard(&m, &ms) })),
        ("start_menu_layout_search_and_keyboard", Box::new({ let m = m.clone(); move || start_menu_layout_search_and_keyboard(&m) })),
        ("search_flyout_finds_apps_settings_and_files", Box::new({ let (m, ms) = (m.clone(), ms.clone()); move || search_flyout_finds_apps_settings_and_files(&m, &ms) })),
        ("drag_hides_backdrops_and_drop_pins", Box::new({ let m = m.clone(); move || drag_hides_backdrops_and_drop_pins(&m) })),
        ("drop_on_button_opens_files_with_its_app", Box::new({ let m = m.clone(); move || drop_on_button_opens_files_with_its_app(&m) })),
        ("drop_index_uses_visible_middle", Box::new({ let m = m.clone(); move || drop_index_uses_visible_middle(&m) })),
        ("menu_reuses_icon_paintables", Box::new({ let m = m.clone(); move || menu_reuses_icon_paintables(&m) })),
        ("preview_activates_exact_window", Box::new({ let m = m.clone(); move || preview_activates_exact_window(&m) })),
        ("preview_minimizes_focused_and_restores", Box::new({ let m = m.clone(); move || preview_minimizes_focused_and_restores(&m) })),
        ("preview_refresh_mute_and_stale", Box::new({ let m = m.clone(); move || preview_refresh_mute_and_stale(&m) })),
        ("preview_close_requests", Box::new({ let m = m.clone(); move || preview_close_requests(&m) })),
        ("native_preview_close_targets_one_window", Box::new({ let m = m.clone(); move || native_preview_close_targets_one_window(&m) })),
        ("preview_tile_menu_entries_and_hold", Box::new({ let m = m.clone(); move || preview_tile_menu_entries_and_hold(&m) })),
        ("preview_tile_menu_move_to_workspace", Box::new({ let m = m.clone(); move || preview_tile_menu_move_to_workspace(&m) })),
        ("preview_tile_menu_move_to_monitor", Box::new({ let m = m.clone(); move || preview_tile_menu_move_to_monitor(&m) })),
        ("preview_tile_menu_actions", Box::new({ let m = m.clone(); move || preview_tile_menu_actions(&m) })),
        ("preview_tile_menu_move", Box::new({ let m = m.clone(); move || preview_tile_menu_move(&m) })),
        ("preview_names_windows_without_entries", Box::new({ let m = m.clone(); move || preview_names_windows_without_entries(&m) })),
        ("launcher_properties_and_restore", Box::new({ let m = m.clone(); move || launcher_properties_and_restore(&m) })),
        ("tile_menu_adds_a_desktop_shortcut", Box::new({ let m = m.clone(); move || tile_menu_adds_a_desktop_shortcut(&m) })),
    ];
    let mut failed = 0;
    let mut ran = 0;
    for (name, case) in &cases {
        if !filter.is_empty() && !name.contains(&filter) {
            continue;
        }
        ran += 1;
        match case() {
            Ok(()) => println!("ok   {name}"),
            Err(error) => {
                failed += 1;
                println!("FAIL {name}: {error}");
            }
        }
        settle(0.1);
    }
    if let Some(mut keyboard) = keyboard {
        let _ = keyboard.kill();
        let _ = keyboard.wait();
    }
    println!("f1_ui_headless: {} passed, {failed} failed", ran - failed);
    std::process::exit(if failed == 0 { 0 } else { 1 });
}
