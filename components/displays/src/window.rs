//! `TesselDisplaysApp(Gtk.ApplicationWindow)`: the Displays window
//! (tessel-displays:2233-3063).

use crate::color_config::{self, ColorSettings};
use crate::compat::brightness_client::{BrightnessClient, BrightnessModel};
use crate::ipc;
use crate::labwc::{self, HdrConfig};
use crate::layout::MonitorLayout;
use crate::model::{self, transform_text};
use crate::monitor_widget::{monitor_title, MonitorWidget};
use crate::overlay::MonitorOverlay;
use crate::primary::{self, WriteResult};
use crate::style::style_window;
use glib::ControlFlow;
use gtk::prelude::*;
use serde_json::{json, Map, Value};
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::time::Duration;
use tessel_core::pyjson::{py_str, truthy};
use tessel_core::tr;
use tessel_gtk::theme::WindowTheme;

pub use crate::daemon::config::DEFAULT_CALLBACK;

type Ipc = Rc<dyn Fn(&str, &str) -> Result<String, String>>;
type IpcConfig = Rc<dyn Fn(&str, &Value) -> Result<String, String>>;

/// The module functions the Python tests patch (`mock.patch.object(gui, …)`).
#[derive(Clone)]
pub struct Hooks {
    pub ipc_operation: Ipc,
    pub ipc_config_operation: IpcConfig,
    pub get_config_data: Rc<dyn Fn() -> bool>,
    pub get_xwayland_primary_output: Rc<dyn Fn() -> Option<String>>,
    pub apply_xwayland_primary_output: Rc<dyn Fn(Option<&str>) -> (bool, Option<String>)>,
    pub read_labwc_primary_environment: Rc<dyn Fn(&Path) -> Option<String>>,
    pub write_labwc_primary_environment: Rc<dyn Fn(&Path, Option<&str>) -> WriteResult>,
    pub write_labwc_primary_xinitrc: Rc<dyn Fn(&Path, Option<&str>) -> WriteResult>,
    pub read_labwc_hdr_config: Rc<dyn Fn(&Path) -> HdrConfig>,
    pub write_labwc_hdr_overrides: Rc<dyn Fn(&Path, &BTreeMap<String, bool>) -> (bool, Option<String>)>,
    pub reconfigure_labwc: Rc<dyn Fn() -> (bool, Option<String>)>,
    /// How long Apply waits for Keep Changes before reverting. 0 keeps at once.
    pub confirm_seconds: u32,
}

/// Seconds a user has to keep new display settings. Anything else reverts them,
/// including a screen too broken to show the question.
pub const CONFIRM_SECONDS: u32 = 10;
/// How often, and how far apart, a revert asks a busy daemon again.
const REVERT_TRIES: u32 = 20;
const REVERT_PAUSE: Duration = Duration::from_millis(250);

/// Everything Apply changed, to put back unless it is kept.
#[derive(Clone)]
struct Undo {
    before: Value,
    applied: Value,
    enabled: Vec<(String, bool)>,
    /// tessel-wc's files as they were: path, content (`None`: did not exist), mode.
    files: Vec<(PathBuf, Option<Vec<u8>>, u32)>,
    reconfigure: bool,
    primary: Option<String>,
    hdr_managed: BTreeMap<String, bool>,
    hdr_overrides: BTreeMap<String, bool>,
}

struct Trial {
    undo: Undo,
    dialog: gtk::Window,
    countdown: gtk::Label,
    seconds_left: Cell<u32>,
    timer: Cell<Option<glib::SourceId>>,
    root: gtk::Window,
    root_close: Cell<Option<glib::SignalHandlerId>>,
    _theme: WindowTheme,
}

/// The standalone window's size when it was last closed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WindowSize {
    pub width: i32,
    pub height: i32,
    pub maximized: bool,
}

/// Smallest size worth restoring; anything less is a broken file.
const MIN_WINDOW_SIZE: (i32, i32) = (480, 360);

/// `~/.local/state/tessel/displays/window.json` (state, not the daemon's config directory,
/// which it watches).
pub fn window_size_path() -> PathBuf {
    tessel_core::paths::component_state_dir("displays").join("window.json")
}

/// `{"window_size": [width, height], "maximized": bool}`; `None` when missing or unusable.
pub fn read_window_size(path: &Path) -> Option<WindowSize> {
    let data: Value = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    let size = data.get("window_size")?.as_array()?;
    let side = |index: usize| size.get(index).and_then(Value::as_i64).and_then(|v| i32::try_from(v).ok());
    let (width, height) = (side(0)?, side(1)?);
    if width < MIN_WINDOW_SIZE.0 || height < MIN_WINDOW_SIZE.1 {
        return None;
    }
    let maximized = data.get("maximized").and_then(Value::as_bool).unwrap_or(false);
    Some(WindowSize { width, height, maximized })
}

pub fn write_window_size(path: &Path, size: WindowSize) -> Result<(), String> {
    if size.width < MIN_WINDOW_SIZE.0 || size.height < MIN_WINDOW_SIZE.1 {
        return Ok(());
    }
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder).map_err(|e| e.to_string())?;
    }
    let text = json!({"window_size": [size.width, size.height], "maximized": size.maximized}).to_string() + "\n";
    color_config::atomic_write(path, text.as_bytes(), 0o644).map_err(|e| e.to_string())
}

fn snapshot_files(paths: &[PathBuf]) -> Vec<(PathBuf, Option<Vec<u8>>, u32)> {
    paths.iter().map(|path| {
        // A linked file is restored through the link, as it was written.
        let path = std::fs::canonicalize(path).unwrap_or_else(|_| path.clone());
        let content = std::fs::read(&path).ok();
        let mode = std::fs::metadata(&path).map(|m| m.permissions().mode() & 0o7777).unwrap_or(0o644);
        (path, content, mode)
    }).collect()
}

fn restore_files(files: &[(PathBuf, Option<Vec<u8>>, u32)]) {
    for (path, content, mode) in files {
        let current = std::fs::read(path).ok();
        if current == *content {
            continue;
        }
        let result = match content {
            Some(content) => color_config::atomic_write(path, content, *mode).map_err(|e| e.to_string()),
            None => std::fs::remove_file(path).map_err(|e| e.to_string()),
        };
        if let Err(error) = result {
            println!("Failed to restore {}: {error}", path.display());
        }
    }
}

impl Default for Hooks {
    fn default() -> Self {
        Self {
            ipc_operation: Rc::new(ipc::ipc_operation),
            ipc_config_operation: Rc::new(ipc::ipc_config_operation),
            get_config_data: Rc::new(ipc::get_config_data),
            get_xwayland_primary_output: Rc::new(primary::get_xwayland_primary_output),
            apply_xwayland_primary_output: Rc::new(primary::apply_xwayland_primary_output),
            read_labwc_primary_environment: Rc::new(primary::read_labwc_primary_environment),
            write_labwc_primary_environment: Rc::new(primary::write_labwc_primary_environment),
            write_labwc_primary_xinitrc: Rc::new(primary::write_labwc_primary_xinitrc),
            read_labwc_hdr_config: Rc::new(labwc::read_labwc_hdr_config),
            write_labwc_hdr_overrides: Rc::new(labwc::write_labwc_hdr_overrides),
            reconfigure_labwc: Rc::new(labwc::reconfigure_labwc),
            confirm_seconds: CONFIRM_SECONDS,
        }
    }
}

thread_local! {
    static DEFAULT_HOOKS: RefCell<Option<Hooks>> = const { RefCell::new(None) };
}

/// Hooks for windows created afterwards (tests: module-level patches).
pub fn set_default_hooks(hooks: Option<Hooks>) {
    DEFAULT_HOOKS.with(|h| h.replace(hooks));
}

fn default_hooks() -> Hooks {
    DEFAULT_HOOKS.with(|h| h.borrow().clone()).unwrap_or_default()
}

pub type ClientFactory = Box<dyn FnOnce(Rc<dyn Fn()>) -> Result<Rc<dyn BrightnessModel>, String>>;

/// `create_brightness_client(on_changed)` (refresh_on_connect=True).
pub fn create_brightness_client(on_changed: Rc<dyn Fn()>) -> Result<Rc<dyn BrightnessModel>, String> {
    Ok(Rc::new(BrightnessClient::new(move || on_changed(), true)))
}

pub struct TesselDisplaysApp {
    pub window: gtk::ApplicationWindow,
    pub embedded: bool,
    initializing: Cell<bool>,
    pub palette: RefCell<Option<WindowTheme>>,
    overlays: RefCell<Vec<MonitorOverlay>>,
    pub new_configs: Cell<i32>,
    pub monitors_notebook: gtk::Notebook,
    pub monitor_widgets: RefCell<Vec<Rc<MonitorWidget>>>,
    monitor_tabs: RefCell<BTreeMap<String, (Rc<MonitorWidget>, gtk::Label)>>,
    monitor_tab_indices: RefCell<BTreeMap<String, u32>>,
    updating_primary: Cell<bool>,
    pub brightness_client: RefCell<Option<Rc<dyn BrightnessModel>>>,
    pub brightness_error: RefCell<String>,
    brightness_closed: Cell<bool>,
    pub labwc_environment_path: RefCell<PathBuf>,
    pub primary_output_name: RefCell<Option<String>>,
    /// The primary as saved, with its monitor's identity (issue #109).
    saved_primary: RefCell<Option<primary::Primary>>,
    pub labwc_config_path: RefCell<PathBuf>,
    labwc_hdr_global: Cell<bool>,
    labwc_hdr_overrides: RefCell<BTreeMap<String, bool>>,
    labwc_managed_hdr_overrides: RefCell<BTreeMap<String, bool>>,
    labwc_hdr_available: bool,
    pub layout_area: RefCell<Option<Rc<MonitorLayout>>>,
    pub layout_frame: gtk::Frame,
    pub notify_toggle: gtk::Switch,
    pub callback_entry: gtk::Entry,
    callback_handler: RefCell<Option<glib::SignalHandlerId>>,
    pub auto_scale_switch: gtk::Switch,
    auto_scale_enabled: Cell<bool>,
    scale_overrides: RefCell<Map<String, Value>>,
    pub save_btn: gtk::Button,
    trial: RefCell<Option<Rc<Trial>>>,
    pub hooks: RefCell<Hooks>,
    pub arrange_mode: RefCell<String>,
}

fn obj<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    value.get(key).filter(|v| truthy(v))
}

impl TesselDisplaysApp {
    pub fn new(application: &gtk::Application, factory: Option<ClientFactory>, embedded: bool) -> Rc<Self> {
        let hooks = default_hooks();
        let window = gtk::ApplicationWindow::new(application);
        window.set_title(Some(&tr!("Displays")));
        let monitors = WidgetExt::display(&window).monitors();
        let geometry = monitors.item(0).and_downcast::<gtk::gdk::Monitor>().map(|m| m.geometry());
        // The standalone window opens at the size it was closed at, as Files does.
        let saved = if embedded { None } else { read_window_size(&window_size_path()) };
        let (width, height, maximized) = saved.map(|s| (s.width, s.height, s.maximized)).unwrap_or((980, 780, false));
        window.set_default_size(geometry.map(|g| width.min(g.width() - 60)).unwrap_or(width),
                                geometry.map(|g| height.min(g.height() - 100)).unwrap_or(height));
        if maximized {
            window.maximize();
        }
        window.set_resizable(true);
        window.set_decorated(true);
        let palette = style_window(&window, false);
        let header = gtk::HeaderBar::new();
        header.set_title_widget(Some(&gtk::Label::new(Some(&tr!("Displays")))));
        header.set_show_title_buttons(true);
        window.set_titlebar(Some(&header));

        let cfg = ipc::config_data().get("CFG").filter(|v| truthy(v)).cloned().unwrap_or_else(|| json!({}));
        let (callback_cmd, persisted_primary) = primary::parse_primary_callback(
            &cfg.get("CALLBACK_CMD").map(py_str).unwrap_or_default());
        let environment_path = primary::labwc_environment_path();
        let environment_primary = (hooks.read_labwc_primary_environment)(&environment_path);
        let saved_primary = persisted_primary.or_else(|| environment_primary.map(|output| primary::Primary { output, identity: None }));
        let primary_name = saved_primary.as_ref().map(|saved| saved.output.clone()).or_else(|| (hooks.get_xwayland_primary_output)());
        let config_path = labwc::labwc_config_path();
        let hdr = (hooks.read_labwc_hdr_config)(&config_path);
        let desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default().to_lowercase();
        let hdr_available = std::env::var("TESSEL_WC_PID").is_ok_and(|v| !v.is_empty()) || desktop.split(':').any(|name| name == "tessel");

        let layout_frame = gtk::Frame::new(None);
        layout_frame.set_hexpand(true);
        // A fixed arrangement area keeps the display cards in view on tall windows.
        layout_frame.set_size_request(-1, 300);
        layout_frame.set_vexpand(false);

        let save_btn = gtk::Button::with_label(&tr!("Apply"));
        save_btn.add_css_class("primary");
        save_btn.set_halign(gtk::Align::End);
        save_btn.set_hexpand(true);
        save_btn.set_sensitive(false);

        let this = Rc::new(Self {
            window: window.clone(), embedded, initializing: Cell::new(true), palette: RefCell::new(Some(palette)),
            overlays: RefCell::new(Vec::new()), new_configs: Cell::new(1), monitors_notebook: gtk::Notebook::new(),
            monitor_widgets: RefCell::new(Vec::new()), monitor_tabs: RefCell::new(BTreeMap::new()),
            monitor_tab_indices: RefCell::new(BTreeMap::new()), updating_primary: Cell::new(false),
            brightness_client: RefCell::new(None), brightness_error: RefCell::new(String::new()), brightness_closed: Cell::new(false),
            labwc_environment_path: RefCell::new(environment_path), primary_output_name: RefCell::new(primary_name),
            saved_primary: RefCell::new(saved_primary),
            labwc_config_path: RefCell::new(config_path), labwc_hdr_global: Cell::new(hdr.global),
            labwc_hdr_overrides: RefCell::new(hdr.overrides), labwc_managed_hdr_overrides: RefCell::new(hdr.managed),
            labwc_hdr_available: hdr_available, layout_area: RefCell::new(None), layout_frame,
            notify_toggle: gtk::Switch::new(), callback_entry: gtk::Entry::new(), callback_handler: RefCell::new(None),
            auto_scale_switch: gtk::Switch::new(), auto_scale_enabled: Cell::new(false), scale_overrides: RefCell::new(Map::new()),
            save_btn, trial: RefCell::new(None), hooks: RefCell::new(hooks), arrange_mode: RefCell::new(String::new()),
        });

        let weak = Rc::downgrade(&this);
        let refresh: Rc<dyn Fn()> = Rc::new(move || {
            if let Some(this) = weak.upgrade() {
                this.refresh_brightness();
            }
        });
        let factory = factory.unwrap_or_else(|| Box::new(create_brightness_client));
        match factory(refresh) {
            Ok(client) => {
                this.brightness_client.replace(Some(client));
            }
            Err(error) => {
                this.brightness_error.replace(error);
            }
        }
        let weak = Rc::downgrade(&this);
        window.connect_close_request(move |window| {
            if let Some(this) = weak.upgrade() {
                this.close_brightness();
                if !this.embedded {
                    // default_size follows the user's resizing, not a maximized size.
                    let (width, height) = window.default_size();
                    let size = WindowSize { width, height, maximized: window.is_maximized() };
                    if let Err(error) = write_window_size(&window_size_path(), size) {
                        eprintln!("Could not save the window size: {error}");
                    }
                }
            }
            glib::Propagation::Proceed
        });

        // Notifications and global auto scale are not shown: the callback
        // keeps its saved command (it also carries the primary output), and
        // each display's Automatic scaling switch replaces the global toggle.
        let weak = Rc::downgrade(&this);
        let handler = this.callback_entry.connect_changed(move |entry| {
            if let Some(this) = weak.upgrade() {
                this.on_callback_entry_changed(entry);
            }
        });
        this.callback_handler.replace(Some(handler));
        let weak = Rc::downgrade(&this);
        this.notify_toggle.connect_active_notify(move |switch| {
            if let Some(this) = weak.upgrade() {
                this.on_notify_toggle(switch.is_active());
            }
        });
        if !callback_cmd.is_empty() {
            this.callback_entry.set_text(&callback_cmd);
            this.notify_toggle.set_active(true);
        }
        let weak = Rc::downgrade(&this);
        this.save_btn.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.save_config();
            }
        });

        let save_bar = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).margin_start(12).margin_end(12)
            .margin_top(6).margin_bottom(6).build();
        save_bar.append(&this.save_btn);
        let main_content = gtk::Box::new(gtk::Orientation::Vertical, 12);
        let page_heading = gtk::Box::new(gtk::Orientation::Vertical, 6);
        let heading = gtk::Label::builder().label(tr!("Displays")).xalign(0.0).build();
        heading.add_css_class("page-title");
        let subtitle = gtk::Label::builder().label(tr!("Arrange your screens and adjust their display settings.")).xalign(0.0).build();
        subtitle.add_css_class("subtitle");
        page_heading.append(&heading);
        page_heading.append(&subtitle);
        main_content.append(&page_heading);
        main_content.append(&this.layout_frame);
        main_content.append(&this.monitors_notebook);
        main_content.append(&save_bar);
        let scroll = gtk::ScrolledWindow::new();
        scroll.set_widget_name("main-scroll");
        scroll.set_policy(gtk::PolicyType::Automatic, gtk::PolicyType::Automatic);
        let inner = gtk::Box::builder().orientation(gtk::Orientation::Vertical).margin_start(30).margin_end(30).margin_bottom(30).build();
        inner.append(&main_content);
        scroll.set_child(Some(&inner));
        let outer = gtk::Box::new(gtk::Orientation::Vertical, 0);
        scroll.set_vexpand(true);
        outer.append(&scroll);
        window.set_child(Some(&outer));

        this.load_monitor_data();
        this.reload_layout();
        this.initializing.set(false);
        if !embedded {
            let weak = Rc::downgrade(&this);
            glib::idle_add_local_once(move || {
                if let Some(this) = weak.upgrade() {
                    this.apply_primary_output();
                }
            });
        }
        let client = this.brightness_client.borrow().clone();
        if let Some(client) = client {
            if let Err(error) = client.start() {
                this.brightness_error.replace(error);
                this.refresh_brightness();
            }
        }
        this
    }

    pub fn refresh_brightness(&self) {
        if self.brightness_closed.get() {
            return;
        }
        let widgets = self.monitor_widgets.borrow().clone();
        for widget in widgets {
            widget.brightness_controls.client_error.replace(self.brightness_error.borrow().clone());
            widget.brightness_controls.refresh();
        }
    }

    pub fn close_brightness(&self) {
        for overlay in self.overlays.take() {
            overlay.destroy();
        }
        if !self.brightness_closed.get() {
            self.brightness_closed.set(true);
            let widgets = self.monitor_widgets.borrow().clone();
            for widget in widgets {
                widget.brightness_controls.close();
                widget.color_controls.close();
            }
            let client = self.brightness_client.borrow().clone();
            if let Some(client) = client {
                client.close();
            }
        }
    }

    pub fn on_monitor_toggle_changed(&self) {
        if self.new_configs.get() == 0 {
            self.save_btn.set_sensitive(true);
        }
    }

    pub fn load_monitor_data(self: &Rc<Self>) {
        let data = ipc::config_data();
        let cfg = model::resolved_cfg(&data.get("CFG").cloned().unwrap_or_else(|| json!({})), &model::state_heads(&data));
        let global_auto_scale = cfg.get("AUTO_SCALE").is_some_and(truthy);
        self.auto_scale_switch.set_active(global_auto_scale);
        self.auto_scale_enabled.set(global_auto_scale);
        let scale_overrides = obj(&cfg, "SCALE").and_then(Value::as_object).cloned().unwrap_or_default();
        self.scale_overrides.replace(scale_overrides.clone());

        // Runtime monitor info; tessel-displays 2.0 keeps per-display overrides in keyed maps.
        let transform_overrides = obj(&cfg, "TRANSFORM").cloned().unwrap_or_else(|| json!({}));
        let full_monitors: Vec<Value> = ipc::with_config_data(|data| {
            let Some(heads) = data.get_mut("STATE").and_then(|s| s.get_mut("HEADS")).and_then(Value::as_array_mut) else {
                return Vec::new();
            };
            // state_by_desc = {DESCRIPTION: head}: first position, last head.
            let mut order: Vec<String> = Vec::new();
            let mut last: BTreeMap<String, usize> = BTreeMap::new();
            for (index, head) in heads.iter().enumerate() {
                let desc = head.get("DESCRIPTION").map(py_str).unwrap_or_default();
                if !order.contains(&desc) {
                    order.push(desc.clone());
                }
                last.insert(desc, index);
            }
            let mut result = Vec::new();
            for desc in order {
                let head = &mut heads[last[&desc]];
                if let Some(transform) = transform_overrides.get(&desc) {
                    if !head.get("CURRENT").is_some_and(Value::is_object) {
                        head["CURRENT"] = json!({});
                    }
                    head["CURRENT"]["TRANSFORM"] = transform.clone();
                }
                if let Some(scale) = scale_overrides.get(&desc).filter(|v| v.is_number()) {
                    if head.get("CURRENT").is_some_and(Value::is_object) {
                        head["CURRENT"]["SCALE"] = scale.clone();
                    }
                }
                if let Some(current) = head.get_mut("CURRENT").and_then(Value::as_object_mut) {
                    current.entry("TRANSFORM").or_insert_with(|| json!("NORMAL"));
                }
                result.push(head.clone());
            }
            result
        });

        // Rebuild UI.
        let old = self.monitor_widgets.borrow().clone();
        for widget in &old {
            widget.brightness_controls.close();
            widget.color_controls.close();
        }
        while self.monitors_notebook.n_pages() > 0 {
            self.monitors_notebook.remove_page(None);
        }
        self.monitor_widgets.borrow_mut().clear();
        self.monitor_tabs.borrow_mut().clear();
        self.monitor_tab_indices.borrow_mut().clear();

        for (index, monitor) in full_monitors.iter().enumerate() {
            let name = monitor.get("NAME").map(py_str);
            let hdr_enabled = name.as_ref().and_then(|n| self.labwc_hdr_overrides.borrow().get(n).copied())
                .unwrap_or(self.labwc_hdr_global.get());
            let desc = monitor.get("DESCRIPTION").map(py_str).unwrap_or_default();
            let primary = monitor.get("NAME").filter(|v| !v.is_null()).map(py_str) == *self.primary_output_name.borrow();
            let widget = MonitorWidget::new(monitor.clone(), Rc::downgrade(self), primary, hdr_enabled, self.labwc_hdr_available,
                self.layout_area.borrow().clone(), self.brightness_client.borrow().clone(), &self.brightness_error.borrow(),
                self.labwc_config_path.borrow().clone(),
                self.auto_scale_enabled.get() && !scale_overrides.contains_key(&desc));
            self.monitor_widgets.borrow_mut().push(widget.clone());
            let mut label_text = monitor_title(monitor);
            if !monitor.get("CURRENT").and_then(|c| c.get("ENABLED")).is_none_or(truthy) {
                label_text = tr!("{display} (Disabled)", display = label_text);
            }
            let label = gtk::Label::new(Some(&label_text));
            self.monitors_notebook.append_page(&widget.root, Some(&label));
            self.monitor_tabs.borrow_mut().insert(desc.clone(), (widget, label));
            self.monitor_tab_indices.borrow_mut().insert(desc, index as u32);
        }

        let enabled: Vec<Value> = full_monitors.iter()
            .filter(|m| m.get("CURRENT").and_then(|c| c.get("ENABLED")).is_none_or(truthy)).cloned().collect();
        let align = cfg.get("ALIGN").map(py_str).unwrap_or_else(|| "TOP".into());
        let arrange = cfg.get("ARRANGE").map(py_str).unwrap_or_else(|| "ROW".into());
        let mirroring = self.mirroring();
        let placed: Vec<Value> = enabled.iter().filter(|m| !mirroring.contains_key(&m.get("DESCRIPTION").map(py_str).unwrap_or_default())).cloned().collect();
        let layout = MonitorLayout::new(&placed, &self.monitors_notebook, self.monitor_tab_indices.borrow().clone(),
                                        Some(&align), Some(&arrange), None, None, Rc::downgrade(self));
        self.layout_area.replace(Some(layout));
        for monitor in &enabled {
            let desc = monitor.get("DESCRIPTION").map(py_str).unwrap_or_default();
            let widget = self.monitor_tabs.borrow().get(&desc).map(|t| t.0.clone());
            if let Some(widget) = widget {
                let transform = widget.get_transform();
                self.on_transform_change(&desc, transform.as_deref());
            }
        }
    }

    /// The screens that show another one's picture as chosen here: description
    /// of the screen and of the other one. Both have to be on.
    fn mirroring(&self) -> BTreeMap<String, String> {
        let widgets = self.monitor_widgets.borrow();
        let on = |desc: &str| widgets.iter().any(|w| w.desc() == desc && w.enable_switch.is_active());
        widgets.iter().filter(|w| w.enable_switch.is_active())
            .filter_map(|w| Some((w.desc(), w.mirror().filter(|source| on(source))?))).collect()
    }

    /// No chains: the screen that is shown elsewhere shows its own picture, and
    /// a screen that shows another one's is not shown elsewhere.
    pub fn on_mirror_changed(self: &Rc<Self>, widget: &Rc<MonitorWidget>) {
        if let Some(source) = widget.mirror() {
            let others = self.monitor_widgets.borrow().clone();
            for other in others.iter().filter(|other| !Rc::ptr_eq(other, widget)) {
                if other.mirror().is_some() && (other.desc() == source || other.mirror() == Some(widget.desc())) {
                    other.set_mirror(None);
                }
            }
        }
        self.arrange_mirrors();
    }

    /// Keep the arrangement to the screens that have a place of their own, each
    /// with the names of those that show the same picture.
    fn arrange_mirrors(self: &Rc<Self>) {
        let Some(layout) = self.layout_area.borrow().clone() else { return };
        let mirroring = self.mirroring();
        let widgets = self.monitor_widgets.borrow().clone();
        for widget in &widgets {
            let desc = widget.desc();
            if mirroring.contains_key(&desc) {
                layout.remove_monitor(&desc);
            } else if widget.enable_switch.is_active() && layout.shape(&desc).is_none() {
                layout.add_monitor(&widget.monitor.borrow());
                self.on_transform_change(&desc, widget.get_transform().as_deref());
            }
        }
        for widget in &widgets {
            let desc = widget.desc();
            let names: Vec<String> = widgets.iter().filter(|other| mirroring.get(&other.desc()) == Some(&desc)).filter_map(|other| other.name()).collect();
            layout.set_mirrors(&desc, &names);
        }
    }

    fn on_callback_entry_changed(&self, entry: &gtk::Entry) {
        if self.initializing.get() {
            return;
        }
        let text = entry.text().trim().to_owned();
        if !text.is_empty() {
            let ipc = self.hooks.borrow().ipc_config_operation.clone();
            if let Err(error) = ipc("CFG_SET", &json!({"CALLBACK_CMD": self.get_callback_command()})) {
                eprintln!("{error}");
            }
        }
    }

    pub fn get_callback_command(&self) -> String {
        let name = self.primary_output_name.borrow().clone();
        let identity = name.as_deref().and_then(|name| self.primary_identity(name));
        primary::compose_primary_callback_with(&self.callback_entry.text(), name.as_deref(), identity.as_deref())
    }

    /// The monitor on primary output `name`: the one connected there, else
    /// the one saved with it (a primary whose monitor is away keeps it).
    fn primary_identity(&self, name: &str) -> Option<String> {
        let widget = self.monitor_widgets.borrow().iter().find(|widget| widget.name().as_deref() == Some(name)).cloned();
        match widget {
            Some(widget) => tessel_core::display_identity::identity_of(&widget.desc(), name).map(str::to_owned),
            None => self.saved_primary.borrow().as_ref().filter(|saved| saved.output == name).and_then(|saved| saved.identity.clone()),
        }
    }

    fn on_notify_toggle(&self, enabled: bool) {
        if self.initializing.get() {
            return;
        }
        let current = self.callback_entry.text().trim().to_owned();
        let hooks = self.hooks.borrow().clone();
        let result = if enabled {
            self.callback_entry.set_sensitive(true);
            if current.is_empty() {
                self.callback_entry.set_text(DEFAULT_CALLBACK);
            }
            (hooks.ipc_config_operation)("CFG_SET", &json!({"CALLBACK_CMD": self.get_callback_command()}))
        } else {
            self.callback_entry.set_sensitive(false);
            self.callback_entry.set_text("");
            let callback = self.get_callback_command();
            if !callback.is_empty() {
                (hooks.ipc_config_operation)("CFG_SET", &json!({"CALLBACK_CMD": callback}))
            } else {
                (hooks.ipc_config_operation)("CFG_DEL", &json!({"CALLBACK_CMD": ""}))
            }
        };
        if let Err(error) = result {
            eprintln!("{error}");
            return;
        }
        (hooks.get_config_data)();
    }

    pub fn on_transform_change(&self, desc: &str, transform: Option<&str>) {
        let Some(layout) = self.layout_area.borrow().clone() else { return };
        if layout.shape(desc).is_none() {
            return;
        }
        let transform = transform.map(String::from).unwrap_or_else(|| transform_text(None));
        let tab = self.monitor_tabs.borrow().get(desc).map(|t| t.0.clone());
        let mode = tab.and_then(|t| t.get_desired_state())
            .and_then(|state| Some((state.width.as_f64()? as i64, state.height.as_f64()? as i64)));
        layout.update_widget_transform(desc, &transform, mode);
    }

    pub fn on_monitor_enabled_toggled(self: &Rc<Self>, monitor: &Value, enabled: bool) {
        let desc = monitor.get("DESCRIPTION").map(py_str).unwrap_or_else(|| tr!("Unknown"));
        println!("[TOGGLE] {desc} -> {}", if enabled { "ENABLED" } else { "DISABLED" });
        let label = self.monitor_tabs.borrow().get(&desc).map(|t| t.1.clone());
        if let Some(label) = label {
            label.set_text(&if enabled { desc.clone() } else { tr!("{value1} (Disabled)", value1 = desc.as_str()) });
        }
        let Some(layout) = self.layout_area.borrow().clone() else { return };
        if enabled {
            layout.remove_monitor(&desc);
            layout.add_monitor(monitor);
        } else {
            layout.add_monitor(monitor);
            layout.remove_monitor(&desc);
        }
        self.arrange_mirrors();
    }

    pub fn on_primary_toggled(&self, widget: &Rc<MonitorWidget>, active: bool) {
        if self.updating_primary.get() {
            return;
        }
        let Some(output) = widget.name().filter(|n| !n.is_empty()) else { return };
        if active && !widget.enable_switch.is_active() {
            self.updating_primary.set(true);
            widget.primary_switch.set_active(false);
            self.updating_primary.set(false);
            return;
        }
        self.updating_primary.set(true);
        if active {
            self.primary_output_name.replace(Some(output));
            let others = self.monitor_widgets.borrow().clone();
            for other in others {
                if !Rc::ptr_eq(&other, widget) && other.primary_switch.is_active() {
                    other.primary_switch.set_active(false);
                }
            }
        } else if self.primary_output_name.borrow().as_deref() == Some(output.as_str()) {
            self.primary_output_name.replace(None);
        }
        self.updating_primary.set(false);
        self.on_monitor_toggle_changed();
    }

    pub fn apply_primary_output(&self) {
        let apply = self.hooks.borrow().apply_xwayland_primary_output.clone();
        let (success, error) = apply(self.primary_output_name.borrow().as_deref());
        if !success {
            println!("Failed to apply primary output: {}", error.unwrap_or_else(|| "None".into()));
        }
    }

    fn color_error(&self, error: &str) {
        let widgets = self.monitor_widgets.borrow().clone();
        for widget in widgets {
            widget.color_controls.error.replace(error.to_owned());
            widget.color_controls.refresh();
        }
    }

    pub fn save_config(self: &Rc<Self>) {
        if self.trial.borrow().is_some() {
            return;
        }
        let hooks = self.hooks.borrow().clone();
        let confirm = hooks.confirm_seconds > 0;
        if confirm {
            // What a revert returns to is what is in effect, not an old read.
            (hooks.get_config_data)();
        }
        let data = ipc::config_data();
        let widgets = self.monitor_widgets.borrow().clone();
        let mut color_changes: BTreeMap<String, ColorSettings> = BTreeMap::new();
        for widget in &widgets {
            if widget.color_controls.changed() {
                color_changes.insert(widget.name().unwrap_or_else(|| "None".into()), widget.color_controls.get_state());
            }
        }
        if !color_changes.is_empty() {
            let check = (|| {
                if color_config::read_status().is_empty() {
                    return Err("The running compositor does not support these color controls.".to_owned());
                }
                for value in color_changes.values() {
                    color_config::validate_profile(&value.profile).map_err(|e| e.to_string())?;
                }
                color_config::read_colors(&self.labwc_config_path.borrow()).map_err(|e| e.to_string())?;
                Ok(())
            })();
            if let Err(error) = check {
                self.color_error(&error);
                return;
            }
        }
        let states: Vec<_> = widgets.iter().map(|w| w.get_desired_state()).collect();
        let callback = self.get_callback_command();
        let layout = self.layout_area.borrow().clone();
        let layout_model = layout.as_ref().map(|l| l.model.borrow().clone());
        let plan = model::save_plan(data.get("CFG"), &states, &callback, layout_model.as_ref(),
                                    &self.labwc_managed_hdr_overrides.borrow(), &model::state_heads(&data));
        for index in &plan.enabled_changed {
            if let Some(state) = &states[*index] {
                widgets[*index].initial_enabled.set(state.enabled);
            }
        }
        if let Some(arrange) = plan.cfg.get("ARRANGE").and_then(Value::as_str) {
            self.arrange_mode.replace(arrange.to_owned());
        }

        let mut reconfigure = false;
        let environment = self.labwc_environment_path.borrow().clone();
        let primary_name = self.primary_output_name.borrow().clone();
        let before = data.get("CFG").filter(|v| truthy(v)).cloned().unwrap_or_else(|| json!({}));
        let files = if confirm {
            snapshot_files(&[self.labwc_config_path.borrow().clone(), environment.clone(), environment.with_file_name("xinitrc")])
        } else {
            Vec::new()
        };
        let primary_before = primary::split_primary_callback(&before.get("CALLBACK_CMD").map(py_str).unwrap_or_default()).1
            .or_else(|| (hooks.read_labwc_primary_environment)(&environment));
        let hdr_managed = self.labwc_managed_hdr_overrides.borrow().clone();
        let hdr_overrides = self.labwc_hdr_overrides.borrow().clone();
        let (ok, error, _) = (hooks.write_labwc_primary_xinitrc)(&environment.with_file_name("xinitrc"), primary_name.as_deref());
        if !ok {
            println!("Failed to update Labwc primary-output xinitrc: {}", error.unwrap_or_default());
        }
        let (ok, error, changed) = (hooks.write_labwc_primary_environment)(&environment, primary_name.as_deref());
        if ok {
            reconfigure = changed;
        } else {
            println!("Failed to update Labwc primary-output environment: {}", error.unwrap_or_default());
        }
        if !plan.hdr_changed.is_empty() {
            let (ok, error) = (hooks.write_labwc_hdr_overrides)(&self.labwc_config_path.borrow(), &plan.hdr_overrides);
            if ok {
                self.labwc_managed_hdr_overrides.replace(plan.hdr_overrides.clone());
                self.labwc_hdr_overrides.borrow_mut().extend(plan.hdr_overrides.clone());
                for index in &plan.hdr_changed {
                    widgets[*index].initial_hdr.set(widgets[*index].hdr_switch.is_active());
                }
                reconfigure = true;
            } else {
                println!("Failed to apply Labwc HDR configuration: {}", error.unwrap_or_default());
            }
        }
        let mut transaction = None;
        if !color_changes.is_empty() {
            match color_config::write_colors(&self.labwc_config_path.borrow(), &color_changes) {
                Ok(tx) => transaction = Some(tx),
                Err(error) => {
                    restore_files(&files);
                    self.color_error(&error.to_string());
                    return;
                }
            }
        }
        let labwc_changed = reconfigure || transaction.is_some();
        if reconfigure || transaction.is_some() {
            let (ok, error) = (hooks.reconfigure_labwc)();
            let mut error = error.unwrap_or_else(|| "None".into());
            if let Some(tx) = &transaction {
                if ok {
                    for widget in &widgets {
                        widget.color_controls.saved();
                    }
                } else {
                    if let Err(rollback) = color_config::rollback(tx) {
                        error = format!("{error} {rollback}");
                    }
                    restore_files(&files);
                    self.color_error(&error);
                    return;
                }
            }
            if !ok {
                println!("Failed to reload Labwc configuration: {error}");
            }
        }

        let result = (|| {
            if plan.del_cfg.as_object().is_some_and(|m| !m.is_empty()) {
                (hooks.ipc_config_operation)("CFG_DEL", &plan.del_cfg)?;
            }
            (hooks.ipc_config_operation)("CFG_SET", &plan.cfg)?;
            if !confirm {
                (hooks.ipc_operation)("CFG_WRITE", "")?;
            }
            Ok::<(), String>(())
        })();
        let undo = Undo {
            before, applied: plan.cfg.clone(),
            enabled: plan.enabled_changed.iter().filter_map(|index| {
                states[*index].as_ref().map(|state| (widgets[*index].desc(), state.enabled))
            }).collect(),
            files, reconfigure: labwc_changed, primary: primary_before, hdr_managed, hdr_overrides,
        };
        if let Err(error) = result {
            // Python raised here: the rest of the Apply did not run.
            eprintln!("Traceback (most recent call last):\n  save_config\n{error}");
            // No answer in time: the daemon may still be applying the change (a
            // screen turning off can take longer). Ask anyway, so that it is
            // kept or reverted, instead of reverting into a daemon still busy.
            if !(confirm && error == "timed out") {
                if confirm {
                    self.undo_changes(undo);
                }
                return;
            }
        }
        for widget in &widgets {
            widget.initial_vrr.set(widget.vrr_mode());
            widget.initial_mirror.replace(widget.mirror());
        }
        self.apply_primary_output();
        // Output changes can make XWayland rebuild its RandR topology just
        // after the IPC request completes, so retry once after it has settled.
        let weak = Rc::downgrade(self);
        glib::timeout_add_local(Duration::from_millis(500), move || {
            if let Some(this) = weak.upgrade() {
                this.apply_primary_output();
            }
            ControlFlow::Break
        });
        // Refresh only Adaptive Sync after Apply. Other editors must not turn
        // a stale choice into a saved preference.
        if (hooks.get_config_data)() {
            let data = ipc::config_data();
            let heads: Vec<Value> = data.get("STATE").and_then(|s| s.get("HEADS")).and_then(Value::as_array).cloned().unwrap_or_default();
            let cfg = data.get("CFG").cloned().unwrap_or_else(|| json!({}));
            self.new_configs.set(1);
            for widget in &widgets {
                let name = widget.monitor.borrow().get("NAME").cloned().unwrap_or(Value::Null);
                let head = heads.iter().rev().find(|h| h.get("NAME").cloned().unwrap_or(Value::Null) == name);
                if let Some(head) = head {
                    let mode = model::vrr_mode_of(head, &cfg, &heads);
                    widget.initial_vrr.set(mode);
                    widget.set_vrr_mode(mode);
                    widget.set_vrr_capable(model::vrr_capable_of(head));
                }
            }
        }
        self.new_configs.set(0);
        self.save_btn.set_sensitive(false);
        let weak = Rc::downgrade(self);
        glib::timeout_add_local(Duration::from_millis(250), move || {
            if let Some(this) = weak.upgrade() {
                let get_config_data = this.hooks.borrow().get_config_data.clone();
                get_config_data();
                this.reload_layout();
            }
            ControlFlow::Break
        });
        if confirm {
            self.start_trial(undo, hooks.confirm_seconds);
        }
    }

    /// Ask whether to keep what Apply just did. The timer holds the window, so it
    /// reverts even if the question never reaches a working screen.
    fn start_trial(self: &Rc<Self>, undo: Undo, seconds: u32) {
        let root = self.save_btn.root().and_downcast::<gtk::Window>().unwrap_or_else(|| self.window.clone().upcast());
        let dialog = gtk::Window::builder().title(tr!("Displays")).modal(true).transient_for(&root).resizable(false).build();
        dialog.set_application(root.application().as_ref());
        let theme = style_window(&dialog, false);
        let content = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(12).margin_start(24).margin_end(24)
            .margin_top(24).margin_bottom(24).width_request(380).build();
        let title = gtk::Label::builder().label(tr!("Keep these display settings?")).xalign(0.0).wrap(true).build();
        title.add_css_class("page-title");
        let body = gtk::Label::builder().label(tr!("Your previous settings will come back when the countdown ends, unless you choose Keep Changes."))
            .xalign(0.0).wrap(true).max_width_chars(44).build();
        let countdown = gtk::Label::new(Some(&seconds.to_string()));
        countdown.add_css_class("page-title");
        let revert = gtk::Button::with_label(&tr!("Revert"));
        let keep = gtk::Button::with_label(&tr!("Keep Changes"));
        keep.add_css_class("primary");
        let buttons = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(8).halign(gtk::Align::End).build();
        buttons.append(&revert);
        buttons.append(&keep);
        content.append(&title);
        content.append(&body);
        content.append(&countdown);
        content.append(&buttons);
        dialog.set_child(Some(&content));
        // Enter or a stray key press must never keep a setting.
        dialog.set_default_widget(Some(&revert));
        GtkWindowExt::set_focus(&dialog, Some(&revert));

        let this = self.clone();
        revert.connect_clicked(move |_| this.revert_display_changes());
        let this = self.clone();
        keep.connect_clicked(move |_| this.keep_display_changes());
        let this = self.clone();
        dialog.connect_close_request(move |_| {
            this.revert_display_changes();
            glib::Propagation::Stop
        });
        let escape = gtk::EventControllerKey::new();
        let this = self.clone();
        escape.connect_key_pressed(move |_, key, _, _| {
            if key == gtk::gdk::Key::Escape {
                this.revert_display_changes();
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        dialog.add_controller(escape);
        let this = self.clone();
        let root_close = root.connect_close_request(move |_| {
            this.revert_display_changes();
            glib::Propagation::Proceed
        });

        let trial = Rc::new(Trial {
            undo, dialog: dialog.clone(), countdown, seconds_left: Cell::new(seconds), timer: Cell::new(None), root,
            root_close: Cell::new(Some(root_close)), _theme: theme,
        });
        let this = self.clone();
        let ticking = trial.clone();
        let timer = glib::timeout_add_local(Duration::from_secs(1), move || {
            let left = ticking.seconds_left.get().saturating_sub(1);
            ticking.seconds_left.set(left);
            ticking.countdown.set_text(&left.to_string());
            if left > 0 {
                return ControlFlow::Continue;
            }
            // This source ends by returning Break.
            ticking.timer.take();
            this.revert_display_changes();
            ControlFlow::Break
        });
        trial.timer.set(Some(timer));
        self.trial.replace(Some(trial));
        dialog.present();
    }

    /// The question while new display settings are on trial.
    pub fn trial_dialog(&self) -> Option<gtk::Window> {
        self.trial.borrow().as_ref().map(|trial| trial.dialog.clone())
    }

    fn end_trial(&self) -> Option<Rc<Trial>> {
        let trial = self.trial.borrow_mut().take()?;
        if let Some(timer) = trial.timer.take() {
            timer.remove();
        }
        if let Some(handler) = trial.root_close.take() {
            glib::prelude::ObjectExt::disconnect(&trial.root, handler);
        }
        trial.dialog.destroy();
        Some(trial)
    }

    pub fn keep_display_changes(self: &Rc<Self>) {
        if self.end_trial().is_some() {
            let write = self.hooks.borrow().ipc_operation.clone();
            if let Err(error) = write("CFG_WRITE", "") {
                eprintln!("Failed to save display settings: {error}");
            }
        }
    }

    pub fn revert_display_changes(self: &Rc<Self>) {
        if let Some(trial) = self.end_trial() {
            self.undo_changes(trial.undo.clone());
        }
    }

    fn undo_changes(self: &Rc<Self>, undo: Undo) {
        let hooks = self.hooks.borrow().clone();
        // What is in effect now, in case the Apply stopped part way.
        let after = if (hooks.get_config_data)() {
            ipc::config_data().get("CFG").cloned().unwrap_or(undo.applied)
        } else {
            undo.applied
        };
        let (set, del) = model::revert_plan(&undo.before, &after, &undo.enabled);
        // Each runs regardless: put back as much as possible. A daemon still busy
        // with the change (a screen turning off can take a while) is asked again.
        let send = |operation: &str, cfg: &Value| {
            ipc::retry_while_busy(REVERT_TRIES, REVERT_PAUSE, || (hooks.ipc_config_operation)(operation, cfg))
        };
        if del.as_object().is_some_and(|m| !m.is_empty()) {
            if let Err(error) = send("CFG_DEL", &del) {
                eprintln!("Failed to revert display settings: {error}");
            }
        }
        if let Err(error) = send("CFG_SET", &set) {
            eprintln!("Failed to revert display settings: {error}");
        }
        restore_files(&undo.files);
        if undo.reconfigure {
            let (ok, error) = (hooks.reconfigure_labwc)();
            if !ok {
                println!("Failed to reload Labwc configuration: {}", error.unwrap_or_default());
            }
        }
        self.labwc_managed_hdr_overrides.replace(undo.hdr_managed);
        self.labwc_hdr_overrides.replace(undo.hdr_overrides);
        self.primary_output_name.replace(undo.primary);
        self.apply_primary_output();
        (hooks.get_config_data)();
        self.new_configs.set(1);
        self.load_monitor_data();
        self.reload_layout();
        self.new_configs.set(0);
        self.save_btn.set_sensitive(false);
    }

    pub fn reload_layout(self: &Rc<Self>) {
        let cfg = ipc::resolved_cfg();
        let arrange = cfg.get("ARRANGE").map(py_str).unwrap_or_else(|| "ROW".into());
        let align = cfg.get("ALIGN").map(py_str).unwrap_or_else(|| "TOP".into());
        let order: Vec<String> = obj(&cfg, "ORDER").and_then(Value::as_array).map(|o| o.iter().map(py_str).collect()).unwrap_or_default();
        let transform_overrides = obj(&cfg, "TRANSFORM").and_then(Value::as_object).cloned().unwrap_or_default();
        if self.layout_frame.child().is_some() {
            self.layout_frame.set_child(gtk::Widget::NONE);
        }
        let widgets = self.monitor_widgets.borrow().clone();
        if widgets.is_empty() {
            println!("[ERROR] No monitor widgets found — skipping layout generation.");
            return;
        }
        let desc_to_tab_index: BTreeMap<String, u32> = widgets.iter().enumerate().map(|(i, w)| (w.desc(), i as u32)).collect();
        // The daemon's state now, not each tab's copy from when the window opened:
        // its DESIRED transform and mode win over the configuration's.
        let heads: Vec<Value> = ipc::config_data().get("STATE").and_then(|s| s.get("HEADS")).and_then(Value::as_array)
            .cloned().unwrap_or_default();
        let mirroring = self.mirroring();
        let monitors: Vec<Value> = widgets.iter().filter(|w| !mirroring.contains_key(&w.desc())).map(|w| {
            let desc = w.desc();
            heads.iter().rev().find(|h| h.get("DESCRIPTION").map(py_str).as_deref() == Some(desc.as_str())).cloned()
                .unwrap_or_else(|| w.monitor.borrow().clone())
        }).collect();
        let layout = MonitorLayout::new(&monitors, &self.monitors_notebook, desc_to_tab_index, Some(&align), Some(&arrange),
                                        Some(&order), Some(transform_overrides), Rc::downgrade(self));
        self.layout_frame.set_child(Some(&layout.fixed));
        self.layout_area.replace(Some(layout.clone()));
        for widget in &widgets {
            widget.layout_area.replace(Some(layout.clone()));
        }
        self.arrange_mirrors();
        for overlay in self.overlays.take() {
            overlay.destroy();
        }
        // Embedded pages identify displays only on an explicit request.
        if self.embedded {
            self.new_configs.set(0);
            return;
        }
        for meta in layout.entries() {
            let (weak, layout) = (Rc::downgrade(self), Rc::downgrade(&layout));
            glib::idle_add_local_once(move || {
                let (Some(this), Some(layout)) = (weak.upgrade(), layout.upgrade()) else { return };
                if let Some(overlay) = layout.show_overlay(&meta.desc, meta.orig_width, meta.orig_height, &meta.name) {
                    this.overlays.borrow_mut().push(overlay);
                }
            });
        }
        self.new_configs.set(0);
    }

    pub fn overlay_count(&self) -> usize {
        self.overlays.borrow().len()
    }

    /// Global Settings' "Identify displays" keeps the overlays it shows here
    /// (Python appends to `owner.overlays`).
    pub fn push_overlay(&self, overlay: MonitorOverlay) {
        self.overlays.borrow_mut().push(overlay);
    }

    /// Destroy every identify overlay (Python `for o in owner.overlays: o.destroy(); owner.overlays = []`).
    pub fn hide_overlays(&self) {
        for overlay in self.overlays.take() {
            overlay.destroy();
        }
    }
}

/// Python's `MainApp(Gtk.Application)` → `do_activate`.
pub fn run() -> glib::ExitCode {
    let app = gtk::Application::new(Some("org.tessel.Displays"), gio::ApplicationFlags::empty());
    let windows: Rc<RefCell<Vec<Rc<TesselDisplaysApp>>>> = Rc::default();
    app.connect_activate(move |app| {
        ipc::get_config_data();
        let window = TesselDisplaysApp::new(app, None, false);
        window.window.present();
        let list = windows.clone();
        let weak: Weak<TesselDisplaysApp> = Rc::downgrade(&window);
        window.window.connect_destroy(move |_| {
            list.borrow_mut().retain(|w| !Weak::ptr_eq(&Rc::downgrade(w), &weak));
        });
        windows.borrow_mut().push(window);
    });
    app.run()
}
