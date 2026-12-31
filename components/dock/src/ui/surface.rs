//! dock_ui.DockSurface: one dock/bar clone on one monitor (contract §6).
//!
//! Surfaces: `tessel-dock` (visual, BOTTOM ↔ TOP with hover, keyboard NONE),
//! `tessel-dock-reveal` (TOP hover sensor; in bar mode its exclusive zone is
//! thickness + gap even while auto-hidden), `tessel-dock-app-reservation`
//! (BOTTOM, empty input region; expanded separate app dock). Popups are
//! F1's `AppMenu` (`tessel-dock-applications`) and `WindowPreview`
//! (`tessel-dock-windows`); context menus are `tessel-dock-context-menu` popovers.
//!
//! API (Python names): `DockSurface::new(app, monitor, name, app_dock,
//! top_bar)` → `Rc<DockSurface>`; `render(items)`, `destroy()`,
//! `set_background(&Background)`, `set_float_mode(b)`, `set_trash_count(n)`,
//! `toggle_app_menu()`, `close_app_menu()`, `close_preview()`, `enter(zone)` /
//! `leave(zone)`, `wake(s)`, `tick()`, `sync_layer()`, `dock_dimensions()`,
//! `resize_sensor()`, `refresh_window_state()`, `refresh_groups()`,
//! `queue_panel_layout()`, `group_zones()`, `custom_group_zones()`,
//! `visible_groups()`, `item_button(id)`, `utility_button(role)`, accessors
//! for the layer windows (`window()`, `sensor()`, `reservation()`), `panel()`,
//! `edge_gap()`, `bar_mode`, `is_app_dock`, `monitor`, `monitor_name`.
//! Implements `ui::host::DockView`, `ui::app_menu::{PopupHost, MenuHost}`,
//! `ui::app_menu::drag::DropHost` and `ui::preview::PreviewHost<Window>`.
//!
//! Workarea rule (§6): a bar reserves thickness + gap on the always-mapped
//! sensor; while any non-minimized maximized window is on its monitor the
//! bar drops the float gap and rounding (reservation = thickness only).

mod groups;
mod items;
mod style;

use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use gtk4_layer_shell::{Edge, Layer, LayerShell};
use indexmap::IndexMap;
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};

use crate::app::App;
use crate::core::app_catalog::{AppCatalog, LaunchContext};
use crate::core::config::DockConfig;
use crate::core::group_layout::{default_app_dock_layout, default_layout, APP_DOCK_GROUPS, POSITIONS};
use crate::core::model::{DockItem, HoverState};
use crate::wl::Window;

use super::app_menu::drag::DropHost;
use super::app_menu::logic::{MenuMetrics, PopupPlacement};
use super::app_menu::{AppMenu, MenuHost, PopupAnchor, PopupHost};
use super::host::{monitors, surface, transparent_area, DockView, MenuEntry};
use super::indicators::DockIndicators;
use super::magnifier::Magnifier;
use super::preview::{PreviewHost, WindowActions, WindowPreview};
use super::tray::TrayExpander;

pub use style::{Background, Material};

pub type Item = DockItem<Window>;
/// Three positions (start, center, end) of group names.
pub type Zones = Vec<Vec<String>>;

fn now() -> f64 { glib::monotonic_time() as f64 / 1_000_000.0 }

const SIDES: [Edge; 4] = [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right];

fn side_index(side: Edge) -> usize { SIDES.iter().position(|s| *s == side).unwrap_or(0) }

fn opposite(side: Edge) -> Edge {
    match side {
        Edge::Top => Edge::Bottom,
        Edge::Bottom => Edge::Top,
        Edge::Left => Edge::Right,
        _ => Edge::Left,
    }
}

pub fn edge_of(name: &str) -> Edge {
    match name {
        "top" => Edge::Top,
        "left" => Edge::Left,
        "right" => Edge::Right,
        _ => Edge::Bottom,
    }
}

/// `preferred(widget, orientation)[1]` (natural size).
pub fn natural(widget: &impl IsA<gtk::Widget>, orientation: gtk::Orientation) -> i32 { widget.measure(orientation, -1).1 }

/// A dock button (`item_button`) and its Python attributes.
pub struct ItemButton {
    pub button: gtk::Button,
    pub icon_override: RefCell<Option<String>>,
    pub app_image: gtk::Image,
    pub item_box: gtk::Box,
    pub magnifier: Magnifier,
    pub count_badge: gtk::Label,
    pub indicator: gtk::Box,
    pub dock_item: RefCell<Option<Item>>,
}

/// Widgets made once by `_build_groups`.
pub struct Groups {
    pub menu_button: gtk::Button,
    pub app_scroll: gtk::ScrolledWindow,
    pub center_strip: gtk::Box,
    pub pinned_box: gtk::Box,
    pub running_box: gtk::Box,
    pub focused_title: gtk::Label,
    pub focused_title_button: gtk::Button,
    pub application_strip: gtk::Box,
    pub activities_button: gtk::Button,
}

pub struct DockSurface {
    app: Weak<App>,
    this: Weak<DockSurface>,
    pub monitor: gdk::Monitor,
    pub monitor_name: String,
    pub config: Rc<DockConfig>,
    pub is_app_dock: bool,
    top_bar: Option<Weak<DockSurface>>,
    pub bar_mode: bool,
    /// A top bar whose middle stays clear of a camera notch (`core::notch`).
    pub avoids_notch: bool,
    pub positioned_layout: bool,
    pub horizontal: bool,
    pub orientation: gtk::Orientation,
    pub edge: Edge,
    /// The pointer's last place on the window, for scrolls in the edge strip.
    strip_pointer: Cell<Option<(f64, f64)>>,
    /// The item highlighted because the pointer is in the edge strip beside it.
    strip_hover: RefCell<Option<gtk::Widget>>,
    requested_float_mode: Cell<bool>,
    float_mode: Cell<bool>,
    has_maximized: Cell<bool>,
    /// The reveal sensor is the thin strip at the screen edge
    /// ([`reveals_at_edge_only`]).
    sensor_strip: Cell<bool>,
    /// Dodge windows: a window overlaps the panel right now (`ui::dodge`).
    overlapped: Cell<bool>,
    hover: RefCell<HoverState>,
    preview: OnceCell<Rc<WindowPreview<Window>>>,
    menu: OnceCell<Rc<AppMenu>>,
    search: OnceCell<Rc<super::search::SearchPanel>>,
    context_menu: RefCell<Option<gtk::Popover>>,
    buttons: RefCell<IndexMap<String, Rc<ItemButton>>>,
    utility_buttons: RefCell<IndexMap<String, Rc<ItemButton>>>,
    utility_items: RefCell<IndexMap<String, Item>>,
    render_items: RefCell<IndexMap<String, Item>>,
    source_items: RefCell<Rc<Vec<Item>>>,
    utility_enabled: Cell<Option<bool>>,
    utility_handlers: RefCell<Option<(u64, (Vec<String>, Vec<String>))>>,
    destroyed: Cell<bool>,
    signature: RefCell<Option<String>>,
    groups: RefCell<IndexMap<String, (gtk::Separator, Vec<gtk::Widget>)>>,
    group_available: RefCell<HashMap<String, bool>>,
    visible_groups: RefCell<Option<Vec<String>>>,
    building_groups: Cell<bool>,
    indicators: RefCell<Option<DockIndicators>>,
    utility_scroll: RefCell<Option<gtk::ScrolledWindow>>,
    start_scroll: RefCell<Option<gtk::ScrolledWindow>>,
    application_expander: RefCell<Option<TrayExpander>>,
    arranged: RefCell<Option<(bool, Option<Zones>)>>,
    title_window_id: RefCell<Option<String>>,
    layout_timer: RefCell<Option<glib::SourceId>>,
    styles: style::Styles,
    pub popup_class: String,
    sensor: gtk::Window,
    sensor_catcher: gtk::DrawingArea,
    window: gtk::Window,
    reservation: Option<gtk::Window>,
    panel: gtk::Widget,
    core: RefCell<gtk::Box>,
    magnify: bool,
    headroom: i32,
    /// Transparent room around the panel for its drop shadow (0: none).
    shadow_room: i32,
    /// Where the panel itself sits from each screen edge (top, bottom, left,
    /// right); the window's layer margins are these minus its shadow room.
    panel_margins: Cell<[i32; 4]>,
    input_bounds: Cell<Option<(i32, i32, i32, i32)>>,
    blur: tessel_gtk::blur::BlurBinding,
    last_geometry: Cell<Option<(i32, i32)>>,
    timer: RefCell<Option<glib::SourceId>>,
    awake_until: Cell<f64>,
    geometry_signals: RefCell<Vec<(glib::Object, glib::SignalHandlerId)>>,
    widgets: OnceCell<Groups>,
    drop_target: RefCell<Option<gtk::DropTarget>>,
}

impl DockSurface {
    pub fn new(app: &Rc<App>, monitor: &gdk::Monitor, monitor_name: &str, app_dock: bool,
               top_bar: Option<&Rc<DockSurface>>) -> Rc<Self> {
        let mut config = app.config().for_monitor(monitor_name);
        if app_dock {
            config = config.for_app_dock();
        } else {
            // A bar with a set height draws the icon size that fits it.
            config = config.for_sized_bar();
        }
        let config = Rc::new(config);
        let bar_mode = config.mode == "bar" || (app_dock && config.app_dock_expand);
        let positioned_layout = bar_mode || app_dock || config.group_layouts.get(&config.mode).is_some_and(|layout| !layout.is_empty());
        let horizontal = matches!(config.edge.as_str(), "top" | "bottom");
        let avoids_notch = !app_dock && config.mode == "bar" && config.edge == "top" && {
            let geometry = monitor.geometry();
            crate::core::notch::applies(&config.notch_avoidance, crate::core::notch::apple_machine(),
                                        monitor.connector().as_deref().unwrap_or(""), geometry.width(), geometry.height())
        };
        let orientation = if horizontal { gtk::Orientation::Horizontal } else { gtk::Orientation::Vertical };
        let edge = edge_of(&config.edge);
        let float = config.effective_float_mode();
        let application = app.application();
        let hover = HoverState::new(config.hide_on_fullscreen, config.hide_delay_ms as f64 / 1000.0).unwrap_or_default();
        // Fullscreen applications must cover both the dock and its input
        // sensor, so game clicks cannot reveal or interact with hidden icons.
        let sensor = surface(Some(&application), monitor, "tessel-dock-reveal", Layer::Top, false);
        sensor.set_resizable(true);
        sensor.set_default_size(1, 1);
        sensor.set_anchor(edge, true);
        let catcher = transparent_area();
        sensor.set_child(Some(&catcher));
        let window = surface(Some(&application), monitor, "tessel-dock", Layer::Bottom, false);
        // The hover style of the panel's buttons (css/dock.css).
        window.add_css_class(&format!("tessel-dock-hover-{}", config.hover_style));
        // A compact dock that stays on screen keeps windows clear of it (maximized
        // and tiled windows stop at its top edge, as on a Mac); one that hides doesn't.
        let compact_reserves = !bar_mode && reserves_space(&config);
        let reservation = if (app_dock && bar_mode) || compact_reserves {
            // Reserve after the top bar in layer order, without allowing the
            // sidebar to shorten that bar. Spanning the whole edge makes the
            // compositor honor the zone whatever the dock's alignment.
            let reservation = surface(Some(&application), monitor, "tessel-dock-app-reservation", Layer::Bottom, false);
            reservation.set_default_size(1, 1);
            reservation.set_child(Some(&transparent_area()));
            reservation.connect_realize(|window| {
                if let Some(surface) = window.surface() {
                    surface.set_input_region(Some(&gtk::cairo::Region::create()));
                }
            });
            reservation.set_anchor(edge, true);
            let sides = if horizontal { [Edge::Left, Edge::Right] } else { [Edge::Top, Edge::Bottom] };
            for side in sides {
                reservation.set_anchor(side, true);
            }
            Some(reservation)
        } else {
            None
        };
        let gap = if float { config.gap as i32 } else { 0 };
        window.set_anchor(edge, true);
        window.set_margin(edge, gap);
        if bar_mode {
            let sides = if horizontal { [Edge::Left, Edge::Right] } else { [Edge::Top, Edge::Bottom] };
            for win in [&window, &sensor] {
                win.set_resizable(true);
                for side in sides {
                    win.set_anchor(side, true);
                    win.set_margin(side, gap);
                }
            }
        } else if config.alignment != "center" {
            let start = config.alignment == "start";
            let side = if horizontal { if start { Edge::Left } else { Edge::Right } } else if start { Edge::Top } else { Edge::Bottom };
            for win in [&window, &sensor] {
                win.set_anchor(side, true);
                win.set_margin(side, gap);
            }
        }
        let panel: gtk::Widget = if positioned_layout {
            gtk::CenterBox::builder().orientation(orientation).build().upcast()
        } else {
            gtk::Box::new(orientation, 3).upcast()
        };
        panel.add_css_class("tessel-dock-panel");
        let item_icon_size = if config.application_display == "title" { config.icon_size.min(22) } else { config.icon_size } as f64;
        let magnify = !bar_mode && config.magnification && config.hover_scale > 1.0;
        let headroom = if magnify { (item_icon_size * (config.hover_scale - 1.0)) as i32 + 4 } else { 0 };
        let shadow_room = if app_dock && !bar_mode && config.app_dock_shadow { tessel_gtk::palette::SHADOW_ROOM } else { 0 };
        let core = panel.clone().downcast::<gtk::Box>().unwrap_or_else(|_| gtk::Box::new(orientation, 3));
        let dock = Rc::new_cyclic(|this: &Weak<DockSurface>| {
            let popup_class = format!("tessel-dock-palette-{:x}", this.as_ptr() as usize);
            panel.add_css_class(&popup_class);
            DockSurface {
                app: Rc::downgrade(app), this: this.clone(), monitor: monitor.clone(), monitor_name: monitor_name.to_owned(),
                config: config.clone(), is_app_dock: app_dock, top_bar: top_bar.map(Rc::downgrade), bar_mode, avoids_notch,
                positioned_layout, horizontal, orientation, edge, requested_float_mode: Cell::new(float),
                float_mode: Cell::new(float), has_maximized: Cell::new(false), sensor_strip: Cell::new(false), overlapped: Cell::new(false), hover: RefCell::new(hover),
                preview: OnceCell::new(), menu: OnceCell::new(), search: OnceCell::new(), context_menu: RefCell::new(None),
                buttons: RefCell::default(), utility_buttons: RefCell::default(), utility_items: RefCell::default(),
                render_items: RefCell::default(), source_items: RefCell::new(Rc::new(Vec::new())),
                utility_enabled: Cell::new(None), utility_handlers: RefCell::new(None), destroyed: Cell::new(false),
                signature: RefCell::new(None), groups: RefCell::default(), group_available: RefCell::default(),
                visible_groups: RefCell::new(None), building_groups: Cell::new(false), indicators: RefCell::new(None),
                utility_scroll: RefCell::new(None), start_scroll: RefCell::new(None),
                application_expander: RefCell::new(None), arranged: RefCell::new(None),
                title_window_id: RefCell::new(None), layout_timer: RefCell::new(None), styles: style::Styles::default(),
                popup_class, sensor: sensor.clone(), sensor_catcher: catcher.clone(), window: window.clone(), reservation,
                panel: panel.clone(), core: RefCell::new(core), magnify, headroom, shadow_room,
                panel_margins: Cell::new([0; 4]), input_bounds: Cell::new(None),
                strip_pointer: Cell::new(None), strip_hover: RefCell::new(None),
                blur: tessel_gtk::blur::attach(&window, Some("tessel-dock-panel"), true, false), last_geometry: Cell::new(None),
                timer: RefCell::new(None), awake_until: Cell::new(0.0), geometry_signals: RefCell::default(),
                widgets: OnceCell::new(), drop_target: RefCell::new(None),
            }
        });
        dock.init();
        dock
    }

    fn init(self: &Rc<Self>) {
        let preview_host: Weak<dyn PreviewHost<Window>> = self.this.clone();
        let _ = self.preview.set(WindowPreview::new(preview_host));
        let menu_host: Weak<dyn MenuHost> = self.this.clone();
        let _ = self.menu.set(AppMenu::new(menu_host));
        let search_host: Weak<dyn MenuHost> = self.this.clone();
        let _ = self.search.set(super::search::SearchPanel::new(search_host));
        let weak = self.this.clone();
        let weak2 = self.this.clone();
        super::host::motion(&self.sensor_catcher,
            move || if let Some(dock) = weak.upgrade() { dock.enter("sensor") },
            move || if let Some(dock) = weak2.upgrade() { dock.leave("sensor") });
        if self.magnify {
            let room = self.headroom;
            let headroom = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            headroom.set_size_request(if self.horizontal { -1 } else { room }, if self.horizontal { room } else { -1 });
            let holder = gtk::Box::new(if self.horizontal { gtk::Orientation::Vertical } else { gtk::Orientation::Horizontal }, 0);
            if matches!(self.config.edge.as_str(), "bottom" | "right") {
                holder.append(&headroom);
                holder.append(&self.panel);
            } else {
                holder.append(&self.panel);
                holder.append(&headroom);
            }
            self.window.set_child(Some(&holder));
            let pointer = gtk::EventControllerMotion::new();
            let weak = self.this.clone();
            pointer.connect_enter(move |_, x, y| if let Some(dock) = weak.upgrade() { dock.magnify_at(Some((x, y))) });
            let weak = self.this.clone();
            pointer.connect_motion(move |_, x, y| if let Some(dock) = weak.upgrade() { dock.magnify_at(Some((x, y))) });
            let weak = self.this.clone();
            pointer.connect_leave(move |_| if let Some(dock) = weak.upgrade() { dock.magnify_at(None) });
            self.panel.add_controller(pointer);
        } else {
            self.window.set_child(Some(&self.panel));
        }
        for side in SIDES {
            self.set_panel_margin(side, self.window.margin(side));
        }
        let (weak, weak2) = (self.this.clone(), self.this.clone());
        super::host::motion(&self.window,
            move || if let Some(dock) = weak.upgrade() { dock.enter("dock") },
            move || if let Some(dock) = weak2.upgrade() { dock.leave("dock") });
        // The strip between a floating dock and the screen edge belongs to the
        // item beside it: throwing the pointer at the edge or into the corner
        // and clicking must not miss.
        let weak = self.this.clone();
        super::host::click(&self.window, 3, false, false, move |_widget, event| {
            weak.upgrade().is_some_and(|dock| {
                dock.edge_strip_click(event.button, event.x, event.y) || dock.background_menu(event.button, event.x, event.y)
            })
        });
        let weak = self.this.clone();
        super::host::click(&self.window, 2, false, false, move |_widget, event| {
            weak.upgrade().is_some_and(|dock| dock.edge_strip_click(event.button, event.x, event.y))
        });
        let weak = self.this.clone();
        super::host::click(&self.window, 1, true, false, move |widget, event| {
            weak.upgrade().is_some_and(|dock| {
                dock.edge_strip_click(event.button, event.x, event.y) || dock.background_activate(widget, event.button, event.x, event.y)
            })
        });
        let pointer = gtk::EventControllerMotion::new();
        let weak = self.this.clone();
        pointer.connect_motion(move |_, x, y| if let Some(dock) = weak.upgrade() { dock.edge_strip_hover(Some((x, y))) });
        let weak = self.this.clone();
        pointer.connect_leave(move |_| if let Some(dock) = weak.upgrade() { dock.edge_strip_hover(None) });
        self.window.add_controller(pointer);
        let weak = self.this.clone();
        super::host::scroll(&self.window, move |_widget, dx, dy| weak.upgrade().is_some_and(|dock| dock.edge_strip_scroll(dx, dy)));
        let weak = self.this.clone();
        let handler = self.window.connect_realize(move |window| {
            if let Some(dock) = weak.upgrade() {
                dock.watch_surface(window);
            }
        });
        self.geometry_signals.borrow_mut().push((self.window.clone().upcast(), handler));
        let weak = self.this.clone();
        let handler = self.monitor.connect_geometry_notify(move |_| {
            if let Some(dock) = weak.upgrade() {
                dock.wake(1.0);
            }
        });
        self.geometry_signals.borrow_mut().push((self.monitor.clone().upcast(), handler));
        self.wake(2.0);
        self.render(Rc::new(Vec::new()));
        if self.bar_mode || self.reservation.is_some() {
            self.resize_sensor();
        }
        if let Some(reservation) = &self.reservation {
            reservation.set_visible(true);
        }
        self.sync_app_dock_placement();
        self.sensor.set_visible(true);
        self.window.set_visible(true);
        self.sync_layer();
    }

    pub fn app(&self) -> Option<Rc<App>> { self.app.upgrade() }
    pub fn rc(&self) -> Option<Rc<DockSurface>> { self.this.upgrade() }
    pub fn window(&self) -> &gtk::Window { &self.window }
    pub fn sensor(&self) -> &gtk::Window { &self.sensor }
    /// The surface carrying the bar's workarea reservation.
    pub fn reservation(&self) -> &gtk::Window { self.reservation.as_ref().unwrap_or(&self.sensor) }
    pub fn panel(&self) -> &gtk::Widget { &self.panel }
    pub fn core(&self) -> gtk::Box { self.core.borrow().clone() }
    pub fn is_destroyed(&self) -> bool { self.destroyed.get() }
    pub fn headroom(&self) -> i32 { self.headroom }
    pub fn shadow_room(&self) -> i32 { self.shadow_room }

    fn panel_margin(&self, side: Edge) -> i32 { self.panel_margins.get()[side_index(side)] }

    /// Whether the window itself covers the gap on `side`, so the pointer at
    /// the screen edge still lands on the dock (see `edge_strip_target`): the
    /// dock's own edge, and the ends of a bar. A paired app dock's other
    /// margins place it beside its bar and are not gaps.
    fn reaches_edge(&self, side: Edge) -> bool {
        self.window.is_anchor(side) && (side == self.edge || (self.bar_mode && !self.is_app_dock))
    }

    /// The transparent room the window keeps on `side` of the panel. Where the
    /// window reaches the screen edge it is the whole gap. Otherwise it is the
    /// room for the shadow: all of it where the window is free (less the
    /// headroom already there), and no more than the gap where the window is
    /// anchored.
    fn shadow_inset(&self, side: Edge) -> i32 {
        if self.reaches_edge(side) {
            self.panel_margin(side).max(0)
        } else if self.shadow_room == 0 {
            0
        } else if self.window.is_anchor(side) {
            self.shadow_room.min(self.panel_margin(side).max(0))
        } else if side == opposite(self.edge) {
            (self.shadow_room - self.headroom).max(0)
        } else {
            self.shadow_room
        }
    }

    /// Place the panel `margin` px from `side`, moving the window out by the
    /// shadow room on that side so the panel itself does not move.
    fn set_panel_margin(&self, side: Edge, margin: i32) {
        let mut margins = self.panel_margins.get();
        margins[side_index(side)] = margin;
        self.panel_margins.set(margins);
        // Margins on free sides are ignored; keep them as given.
        let inset = if self.window.is_anchor(side) { self.shadow_inset(side) } else { 0 };
        self.window.set_margin(side, margin - inset);
        if let Some(content) = self.window.child() {
            content.set_margin_top(self.shadow_inset(Edge::Top));
            content.set_margin_bottom(self.shadow_inset(Edge::Bottom));
            content.set_margin_start(self.shadow_inset(Edge::Left));
            content.set_margin_end(self.shadow_inset(Edge::Right));
        }
    }

    /// The window's (horizontal, vertical) shadow room in total.
    fn shadow_insets(&self) -> (i32, i32) {
        (self.shadow_inset(Edge::Left) + self.shadow_inset(Edge::Right),
         self.shadow_inset(Edge::Top) + self.shadow_inset(Edge::Bottom))
    }
    pub fn magnify(&self) -> bool { self.magnify }
    pub fn hover_layer(&self) -> &'static str { self.hover.borrow().layer() }
    pub fn hover_active(&self) -> bool { self.hover.borrow().active() }
    pub fn timer_running(&self) -> bool { self.timer.borrow().is_some() }
    pub fn float_mode(&self) -> bool { self.float_mode.get() }
    pub fn has_maximized(&self) -> bool { self.has_maximized.get() }
    pub fn app_menu(&self) -> Rc<AppMenu> { self.menu.get().expect("menu").clone() }
    pub fn preview(&self) -> Rc<WindowPreview<Window>> { self.preview.get().expect("preview").clone() }
    pub fn menu_window(&self) -> Option<gtk::Window> { self.menu.get().and_then(|menu| menu.window()) }
    pub fn context_menu(&self) -> Option<gtk::Popover> { self.context_menu.borrow().clone() }
    pub fn indicators(&self) -> Option<DockIndicators> { self.indicators.borrow().clone() }
    pub fn application_expander(&self) -> Option<TrayExpander> { self.application_expander.borrow().clone() }
    pub fn widgets(&self) -> Option<&Groups> { self.widgets.get() }
    pub fn visible_groups(&self) -> Vec<String> { self.visible_groups.borrow().clone().unwrap_or_default() }
    pub fn start_scroll(&self) -> Option<gtk::ScrolledWindow> { self.start_scroll.borrow().clone() }
    pub fn utility_scroll(&self) -> Option<gtk::ScrolledWindow> { self.utility_scroll.borrow().clone() }
    pub fn item_button(&self, id: &str) -> Option<Rc<ItemButton>> { self.buttons.borrow().get(id).cloned() }
    pub fn item_buttons(&self) -> Vec<(String, Rc<ItemButton>)> {
        self.buttons.borrow().iter().map(|(k, v)| (k.clone(), v.clone())).collect()
    }
    pub fn utility_button(&self, role: &str) -> Option<Rc<ItemButton>> { self.utility_buttons.borrow().get(role).cloned() }
    pub fn group_widgets(&self, name: &str) -> Option<(gtk::Separator, Vec<gtk::Widget>)> { self.groups.borrow().get(name).cloned() }
    pub fn group_names(&self) -> Vec<String> { self.groups.borrow().keys().cloned().collect() }
    pub fn source_items(&self) -> Rc<Vec<Item>> { self.source_items.borrow().clone() }
    pub fn signature_reset(&self) { self.signature.replace(None); }

    /// `edge_gap`: the float gap, or 0.
    pub fn edge_gap(&self) -> i32 { if self.float_mode.get() { self.config.gap as i32 } else { 0 } }

    /// The bar's set height (its width on a side edge), when it has one
    /// (`DockConfig::sized_bar_height`); `None` for docks, app docks and bars
    /// sized by their contents.
    pub fn sized_bar_height(&self) -> Option<i32> {
        if !self.bar_mode || self.is_app_dock {
            return None;
        }
        self.config.sized_bar_height().map(|height| height as i32)
    }

    /// `item_icon_size`.
    pub fn item_icon_size(&self) -> i32 {
        (if self.config.application_display == "title" { self.config.icon_size.min(22) } else { self.config.icon_size }) as i32
    }

    pub fn custom_group_zones(&self) -> Option<Zones> {
        let to_zones = |layout: &crate::core::group_layout::Layout| -> Zones {
            POSITIONS.iter().map(|(position, _)| layout.get(*position).cloned().unwrap_or_default()).collect()
        };
        if self.is_app_dock {
            let layout = if self.config.app_dock_group_layout.is_empty() {
                default_app_dock_layout(self.bar_mode)
            } else {
                self.config.app_dock_group_layout.clone()
            };
            return Some(to_zones(&layout));
        }
        let layout = self.config.group_layouts.get(&self.config.mode).filter(|l| !l.is_empty()).cloned();
        if self.avoids_notch {
            // The camera covers the middle of this bar: what the layout puts
            // there goes after the system tray, before the session buttons.
            let layout = layout.unwrap_or_else(|| default_layout(&self.config.mode, &self.config.application_display));
            let separate = self.config.uses_separate_app_dock();
            let zones = to_zones(&layout).into_iter()
                .map(|zone| zone.into_iter().filter(|name| !separate || !APP_DOCK_GROUPS.contains(&name.as_str())).collect())
                .collect();
            return Some(crate::core::notch::clear_center(zones));
        }
        if self.config.uses_separate_app_dock() {
            let layout = layout.unwrap_or_else(|| default_layout(&self.config.mode, &self.config.application_display));
            return Some(to_zones(&layout).into_iter()
                .map(|zone| zone.into_iter().filter(|name| !APP_DOCK_GROUPS.contains(&name.as_str())).collect())
                .collect());
        }
        layout.map(|layout| to_zones(&layout))
    }

    /// Where the application menu opens: centred across the monitor, at the
    /// top or the bottom of the screen. A top or bottom dock opens it on its
    /// own edge, clear of the panel; a left or right dock opens it at the end
    /// of the screen its menu button is nearer to.
    fn menu_placement(&self) -> PopupPlacement {
        let geometry = self.monitor.geometry();
        let height = self.dock_dimensions().1;
        let (edge, edge_gap, thickness, headroom) = if self.horizontal {
            (self.config.edge.clone(), self.edge_gap(), height, self.headroom)
        } else {
            let button = self.widgets.get().map(|groups| groups.menu_button.clone()).filter(|button| button.get_visible());
            let lower_half = button.and_then(|button| button.compute_bounds(&self.panel))
                .is_some_and(|bounds| bounds.y() + bounds.height() / 2.0 > self.panel.height() as f32 / 2.0);
            // `popup_margins` adds 7 to the gap: 8 px from the screen edge,
            // below a separate top bar when there is one.
            if lower_half { ("bottom".to_owned(), 1, 0, 0) } else { ("top".to_owned(), self.top_bar_span() + 1, 0, 0) }
        };
        PopupPlacement {
            edge,
            edge_gap,
            thickness,
            headroom,
            total: geometry.width(),
            dock_length: geometry.width(),
            dock_alignment: "center".into(),
            app_dock_origin: None,
            anchor: None,
            alignment: "center".into(),
            minimum: 8.0,
        }
    }

    /// Whether this panel shows the application menu button.
    pub fn shows_menu_button(&self) -> bool {
        self.widgets.get().is_some_and(|groups| groups.menu_button.is_visible() && groups.menu_button.compute_bounds(&self.panel).is_some())
    }

    /// The menu button the application menu opens at, with
    /// `app_menu_position` "button" and the button shown in this panel.
    fn menu_button_anchor(&self) -> Option<gtk::Widget> {
        if self.config.app_menu_position != "button" {
            return None;
        }
        self.shows_menu_button().then(|| self.widgets.get().map(|groups| groups.menu_button.clone().upcast())).flatten()
    }

    fn top_bar(&self) -> Option<Rc<DockSurface>> { self.top_bar.as_ref().and_then(Weak::upgrade).filter(|bar| !bar.destroyed.get()) }

    /// The strip of the screen edge a separate top bar spans (its reservation,
    /// or its thickness plus gap when it reserves nothing).
    fn top_bar_span(&self) -> i32 {
        self.top_bar().map(|bar| {
            let zone = bar.sensor.exclusive_zone();
            if zone > 0 { zone } else { bar.edge_span() }
        }).unwrap_or(0)
    }

    /// Thickness plus edge gap: what the dock reserves when it reserves.
    fn edge_span(&self) -> i32 {
        let (width, height) = self.dock_dimensions();
        (if self.horizontal { height } else { width }) + self.edge_gap()
    }

    fn sync_app_dock_placement(&self) {
        if !self.is_app_dock || self.horizontal {
            return;
        }
        let top = self.top_bar_span();
        let margin = if self.bar_mode {
            top + self.edge_gap()
        } else {
            let height = self.monitor.geometry().height();
            top + self.edge_gap().max((height - top - self.dock_dimensions().1).div_euclid(2))
        };
        let changed = self.panel_margin(Edge::Top) != margin;
        for window in [&self.window, &self.sensor] {
            window.set_anchor(Edge::Top, true);
        }
        self.sensor.set_margin(Edge::Top, margin);
        self.set_panel_margin(Edge::Top, margin);
        if changed {
            self.queue_panel_layout();
            self.reposition_popups();
        }
    }

    fn reposition_popups(&self) {
        if let Some(menu) = self.menu_window() {
            super::app_menu::popup::position_popup(self, &menu, &PopupAnchor::Menu);
        }
        if let (Some(popup), Some(id)) = (self.preview().window(), self.preview().preview_id()) {
            super::app_menu::popup::position_popup(self, &popup, &PopupAnchor::Item(id));
        }
    }

    pub fn set_float_mode(&self, enabled: bool) {
        if self.destroyed.get() {
            return;
        }
        self.requested_float_mode.set(enabled);
        self.refresh_window_state();
        self.wake(1.0);
    }

    pub fn refresh_window_state(&self) {
        // Maximization suppresses floating only for bars; compact docks keep
        // their gap (and their reservation) when windows maximize.
        if self.destroyed.get() {
            return;
        }
        let has_maximized = self.bar_mode && self.app().and_then(|app| app.backend()).is_some_and(|backend| {
            backend.windows().values().any(|w| !w.minimized && w.maximized && w.outputs.contains(&self.monitor_name))
        });
        let enabled = self.requested_float_mode.get() && !has_maximized;
        let float_changed = self.float_mode.get() != enabled;
        let appearance_changed = float_changed || self.has_maximized.get() != has_maximized;
        self.has_maximized.set(has_maximized);
        self.float_mode.set(enabled);
        if appearance_changed {
            self.restyle();
        }
        if !float_changed {
            return;
        }
        let gap = self.edge_gap();
        self.set_panel_margin(self.edge, gap);
        // The reveal sensor always reaches the screen edge; only its side
        // alignment follows the floating dock's inset.
        for side in SIDES {
            if side != self.edge && self.window.is_anchor(side) {
                self.sensor.set_margin(side, gap);
                self.set_panel_margin(side, gap);
            }
        }
        self.resize_sensor();
        self.queue_panel_layout();
    }

    /// `_panel_frost_geometry()`: (monitor width, height, panel x, y).
    pub fn panel_frost_geometry(&self) -> (i32, i32, i32, i32) {
        let geometry = self.monitor.geometry();
        let (width, height) = self.dock_dimensions();
        let position = |extent: i32, size: i32, start: Edge, end: Edge| {
            let (first, last) = (self.window.is_anchor(start), self.window.is_anchor(end));
            let (low, high) = (self.panel_margin(start), self.panel_margin(end));
            if first && last {
                low + (extent - low - high - size).div_euclid(2)
            } else if first {
                low
            } else if last {
                extent - high - size
            } else {
                (extent - size).div_euclid(2)
            }
        };
        (geometry.width(), geometry.height(), position(geometry.width(), width, Edge::Left, Edge::Right),
         position(geometry.height(), height, Edge::Top, Edge::Bottom))
    }

    /// `screen_position(widget, x, y)`: global logical screen coordinates.
    pub fn screen_position(&self, widget: &gtk::Widget, x: f64, y: f64) -> Option<(i32, i32)> {
        let point = super::host::translate(widget, &self.window, x, y)?;
        let geometry = self.monitor.geometry();
        let (_w, _h, origin_x, origin_y) = self.panel_frost_geometry();
        Some(((geometry.x() as f64 + origin_x as f64 + point.0).round_ties_even() as i32,
              (geometry.y() as f64 + origin_y as f64 + point.1).round_ties_even() as i32))
    }

    pub fn enter(&self, zone: &str) {
        self.hover.borrow_mut().enter(zone, now());
        self.window.set_visible(true);
        self.sync_layer();
        self.wake(1.0);
    }

    pub fn leave(&self, zone: &str) {
        self.hover.borrow_mut().leave(zone, now());
        self.wake(1.0);
    }

    /// Keep the state tick running for a short while after an event.
    pub fn wake(&self, seconds: f64) {
        if self.destroyed.get() {
            return;
        }
        self.awake_until.set(self.awake_until.get().max(now() + seconds));
        if self.timer.borrow().is_none() {
            let weak = self.this.clone();
            let source = glib::timeout_add_local(std::time::Duration::from_millis(80), move || {
                let Some(dock) = weak.upgrade() else { return glib::ControlFlow::Break };
                if dock.tick() {
                    glib::ControlFlow::Continue
                } else {
                    dock.timer.borrow_mut().take();
                    glib::ControlFlow::Break
                }
            });
            self.timer.replace(Some(source));
        }
    }

    fn watch_surface(&self, window: &gtk::Window) {
        if let Some(native) = window.surface() {
            let weak = self.this.clone();
            let handler = native.connect_layout(move |_, _, _| {
                if let Some(dock) = weak.upgrade() {
                    dock.wake(0.5);
                }
            });
            self.geometry_signals.borrow_mut().push((native.upcast(), handler));
            self.wake(0.5);
        }
    }

    fn needs_tick(&self, geometry_changed: bool) -> bool {
        let expanded = self.indicators().and_then(|i| i.tray_expander()).is_some_and(|e| e.expanded())
            || self.application_expander().is_some_and(|e| e.expanded());
        geometry_changed || self.hover.borrow().active() || now() < self.awake_until.get() || self.preview().is_open()
            || self.menu_window().is_some() || self.context_menu.borrow().is_some() || expanded
    }

    pub fn sync_layer(&self) {
        // An edge-only reveal sensor grows to the dock's area while the dock is
        // shown and shrinks back to the edge strip once it hides again.
        if reveals_at_edge_only(&self.config, self.hover.borrow().active()) != self.sensor_strip.get() {
            self.resize_sensor();
        }
        let layer = if self.hover.borrow().layer() == "top" { Layer::Top } else { Layer::Bottom };
        if self.window.layer() == layer {
            return;
        }
        // Commit the new layer immediately without unmapping: hiding/showing
        // a visible bar here flashes the whole surface on hover changes.
        self.window.set_layer(layer);
        self.window.queue_draw();
        if let Some(surface) = self.window.surface() {
            surface.queue_render();
        }
        if layer == Layer::Top {
            if let Some(corners) = self.app().and_then(|app| app.hot_corners()) {
                corners.raise_for_monitor(&self.monitor_name);
            }
        }
    }

    /// Apply pending hover/geometry state; returns whether to tick again.
    pub fn tick(&self) -> bool {
        if self.destroyed.get() {
            return false;
        }
        self.refresh_window_state();
        self.sync_app_dock_placement();
        self.sync_input_region();
        if let Some(expander) = self.indicators().and_then(|i| i.tray_expander()) {
            expander.sync();
        }
        if let Some(expander) = self.application_expander() {
            expander.sync();
        }
        let geometry = self.dock_dimensions();
        let geometry_changed = Some(geometry) != self.last_geometry.get();
        if geometry_changed {
            self.last_geometry.set(Some(geometry));
            self.resize_sensor();
            self.queue_panel_layout();
        }
        self.hover.borrow_mut().tick(now());
        if !self.hover.borrow().active() {
            self.close_preview();
            if self.hides_now() {
                self.window.set_visible(false);
            } else if self.config.dodge_windows && !self.window.is_visible() {
                // The last window moved off the panel: dodge mode shows it again.
                self.window.set_visible(true);
            }
        }
        self.sync_layer();
        self.needs_tick(geometry_changed)
    }

    /// Whether the panel is hidden while the pointer is away: auto-hide, or
    /// dodge windows with a window over the panel.
    pub fn hides_now(&self) -> bool {
        self.config.auto_hide || (self.config.dodge_windows && self.overlapped.get())
    }

    /// Dodge windows: whether a window overlaps the panel changed.
    pub fn set_overlapped(&self, overlapped: bool) {
        if self.overlapped.replace(overlapped) != overlapped {
            self.wake(1.0);
        }
    }

    /// The panel's area in global (output layout) coordinates: x, y, width,
    /// height. What a window must overlap for dodge windows to hide the panel.
    pub fn panel_area(&self) -> (i32, i32, i32, i32) {
        let geometry = self.monitor.geometry();
        let (_w, _h, x, y) = self.panel_frost_geometry();
        let (width, height) = self.dock_dimensions();
        (geometry.x() + x, geometry.y() + y, width, height)
    }

    /// `dock_dimensions()`: the panel's (width, height) without headroom.
    pub fn dock_dimensions(&self) -> (i32, i32) {
        let (pad_x, pad_y) = self.shadow_insets();
        let (width, height) = (self.window.width() - pad_x, self.window.height() - pad_y);
        let room = self.headroom;
        let size = if self.horizontal { (width, height - room) } else { (width - room, height) };
        if size.0 > 0 && size.1 > 0 {
            return size;
        }
        if let Some(last) = self.last_geometry.get().filter(|(w, h)| *w > 0 && *h > 0) {
            return last;
        }
        (natural(&self.panel, gtk::Orientation::Horizontal).max(1), natural(&self.panel, gtk::Orientation::Vertical).max(1))
    }

    pub fn resize_sensor(&self) {
        let (mut width, mut height) = self.dock_dimensions();
        if self.horizontal {
            height += self.edge_gap();
        } else {
            width += self.edge_gap();
        }
        let span = if self.horizontal { height } else { width };
        let strip = reveals_at_edge_only(&self.config, self.hover.borrow().active());
        self.sensor_strip.set(strip);
        if strip {
            if self.horizontal { height = REVEAL_STRIP } else { width = REVEAL_STRIP }
        }
        self.sensor_catcher.set_content_width(if self.bar_mode && self.horizontal { 1 } else { width });
        self.sensor_catcher.set_content_height(if self.horizontal || !self.bar_mode { height } else { 1 });
        if self.bar_mode {
            // Opposite anchors stretch the long dimension; a stale explicit
            // size would prevent shrinking when Float changes.
            self.sensor.set_size_request(if self.horizontal { -1 } else { width }, if self.horizontal { height } else { -1 });
            self.sensor.set_default_size(if self.horizontal { 1 } else { width }, if self.horizontal { height } else { 1 });
        } else {
            self.sensor.set_size_request(width, height);
            self.sensor.set_default_size(width, height);
        }
        // A bar owns a strip of the monitor's usable workspace, reserved on
        // the always-mapped reveal surface (it reaches the edge, so this size
        // includes the floating gap). A compact dock reserves its unmagnified
        // size plus the gap. Nothing reserves while it auto-hides or when
        // Reserve space is off.
        let zone = if reserves_space(&self.config) { span } else { -1 };
        let reservation = self.reservation();
        if self.reservation.is_some() {
            reservation.set_size_request(1, 1);
        }
        if reservation.exclusive_zone() != zone {
            reservation.set_exclusive_zone(zone);
            if let Some(app) = self.app() {
                app.queue_workareas_changed();
                // A paired app dock follows this bar's reserved span.
                for dock in app.docks() {
                    if !std::ptr::eq(Rc::as_ptr(&dock), self as *const DockSurface) && dock.top_bar.as_ref().is_some_and(|bar| bar.as_ptr() == self as *const _) {
                        dock.wake(1.0);
                    }
                }
            }
            reservation.queue_draw();
            if let Some(surface) = reservation.surface() {
                surface.queue_render();
            }
        }
        self.sync_app_dock_placement();
        self.reposition_popups();
    }

    /// `launch_context()`: the display's launch context, timestamp 0.
    pub fn launch_context(&self) -> Rc<dyn LaunchContext> {
        let context = WidgetExt::display(&self.window).app_launch_context();
        context.set_timestamp(0);
        Rc::new(context.upcast::<gio::AppLaunchContext>())
    }

    pub fn close_preview(&self) {
        if let Some(preview) = self.preview.get() {
            preview.close();
        }
    }

    pub fn close_app_menu(&self) {
        if let Some(menu) = self.menu.get() {
            menu.close();
        }
    }

    /// The pins or Favorites may have changed: an open application menu
    /// updates its stars, Favorites and Pin to dock rows.
    pub fn app_menu_pins_changed(&self) {
        if let Some(menu) = self.menu.get() {
            menu.pins_changed();
        }
    }

    pub fn toggle_app_menu(&self) {
        self.close_search();
        self.app_menu().toggle();
    }

    pub fn search_panel(&self) -> Rc<super::search::SearchPanel> { self.search.get().expect("search").clone() }

    pub fn close_search(&self) {
        if let Some(search) = self.search.get() {
            search.close();
        }
    }

    /// The Search button: its own flyout, not the application menu.
    pub fn toggle_search(&self, anchor: &gtk::Widget) {
        self.close_app_menu();
        // A full Search box is typed into in place; a bare magnifier is not.
        let boxed = self.horizontal && anchor.first_child().and_then(|content| content.last_child()).is_some_and(|label| label.get_visible());
        // Its outline (padding included) in the dock window, then on the monitor.
        let outline = if boxed { anchor.compute_bounds(&self.window) } else { None };
        let pill = outline.zip(self.screen_position(self.window.upcast_ref(), 0.0, 0.0)).map(|(bounds, (x, y))| {
            let geometry = self.monitor.geometry();
            (x - geometry.x() + bounds.x().round() as i32, y - geometry.y() + bounds.y().round() as i32,
             bounds.width().round() as i32, bounds.height().round() as i32)
        });
        self.search_panel().toggle(anchor, pill);
    }

    pub fn destroy(&self) {
        if self.destroyed.replace(true) {
            return;
        }
        self.blur.close();
        if let Some(source) = self.layout_timer.borrow_mut().take() {
            source.remove();
        }
        self.close_preview();
        self.close_app_menu();
        self.close_search();
        let context = self.context_menu.borrow().clone();
        if let Some(menu) = context {
            menu.popdown();
        }
        if let Some(expander) = self.application_expander() {
            expander.close();
        }
        if let Some(indicators) = self.indicators() {
            // Release timers and tray subscriptions, including Bar's second group.
            indicators.close();
        }
        self.styles.close(&WidgetExt::display(&self.window));
        if let Some(source) = self.timer.borrow_mut().take() {
            source.remove();
        }
        for (object, handler) in self.geometry_signals.borrow_mut().drain(..) {
            object.disconnect(handler);
        }
        self.sensor.destroy();
        if let Some(reservation) = &self.reservation {
            reservation.destroy();
        }
        self.window.destroy();
    }
}

// ------------------------------------------------------------ host traits

impl DockView for DockSurface {
    fn config(&self) -> Rc<DockConfig> { self.config.clone() }
    fn window(&self) -> gtk::Window { self.window.clone() }
    fn orientation(&self) -> gtk::Orientation { self.orientation }
    fn horizontal(&self) -> bool { self.horizontal }
    fn edge_gap(&self) -> i32 { DockSurface::edge_gap(self) }
    fn monitor(&self) -> gdk::Monitor { self.monitor.clone() }
    fn monitor_name(&self) -> String { self.monitor_name.clone() }
    fn destroyed(&self) -> bool { self.destroyed.get() }
    fn is_app_dock(&self) -> bool { self.is_app_dock }
    fn panel(&self) -> Option<gtk::Widget> { Some(self.panel.clone()) }
    fn popup_class(&self) -> Option<String> { Some(self.popup_class.clone()) }
    fn enter(&self, token: &str) { DockSurface::enter(self, token) }
    fn leave(&self, token: &str) { DockSurface::leave(self, token) }
    fn queue_panel_layout(&self) { DockSurface::queue_panel_layout(self) }
    fn refresh_groups(&self) { DockSurface::refresh_groups(self) }
    fn add_group(&self, name: &str, parent: &gtk::Box, widget: &gtk::Widget, available: bool) {
        self.add_group_widgets(name, parent, std::slice::from_ref(widget), available);
    }
    fn context_menu(&self) -> Option<gtk::Popover> { DockSurface::context_menu(self) }
    fn popup_menu(&self, anchor: &gtk::Widget, _position: Option<(f64, f64)>, entries: Vec<MenuEntry>) {
        let entries = entries.into_iter().map(|(title, action)| (title, Some(action))).collect();
        DockSurface::popup_menu(self, anchor, entries);
    }
    fn close_preview(&self) { DockSurface::close_preview(self) }
    fn close_app_menu(&self) { DockSurface::close_app_menu(self) }
    fn application_expander(&self) -> Option<TrayExpander> { DockSurface::application_expander(self) }
    fn indicators(&self) -> Option<DockIndicators> { DockSurface::indicators(self) }
    fn screen_position(&self, widget: &gtk::Widget, x: f64, y: f64) -> Option<(i32, i32)> {
        DockSurface::screen_position(self, widget, x, y)
    }
    fn dock_dimensions(&self) -> (i32, i32) { DockSurface::dock_dimensions(self) }
    fn panel_frost_geometry(&self) -> (i32, i32, i32, i32) { DockSurface::panel_frost_geometry(self) }
    fn place_popup(&self, popup: &gtk::Window, anchor: &gtk::Widget) -> Option<(i32, i32)> {
        use super::app_menu::logic::popup_margins;
        self.set_window_popup_blur(popup, false);
        let anchor = PopupAnchor::Widget(anchor.clone());
        super::app_menu::popup::position_popup(self, popup, &anchor);
        // Where that put it, for the dismissal surfaces and tray clicks.
        let placement = self.popup_placement(&anchor);
        let (width, height) = (popup.measure(gtk::Orientation::Horizontal, -1).1, popup.measure(gtk::Orientation::Vertical, -1).1);
        let (edge, side) = popup_margins(&placement, if self.horizontal { width } else { height });
        let geometry = self.monitor.geometry();
        Some(match self.config.edge.as_str() {
            "top" => (side, edge),
            "left" => (edge, side),
            "right" => (geometry.width() - edge - width, side),
            _ => (side, geometry.height() - edge - height),
        })
    }
}

impl PopupHost for DockSurface {
    fn application(&self) -> Option<gtk::Application> { self.app().map(|app| app.application()) }
    fn monitor(&self) -> gdk::Monitor { self.monitor.clone() }
    fn edge(&self) -> String { self.config.edge.clone() }
    fn horizontal(&self) -> bool { self.horizontal }
    fn popup_class(&self) -> String { self.popup_class.clone() }
    fn popup_placement(&self, anchor: &PopupAnchor) -> PopupPlacement {
        let (width, height) = self.dock_dimensions();
        let geometry = self.monitor.geometry();
        let widget: Option<gtk::Widget> = match anchor {
            // The application menu is centred on the screen, or with
            // `app_menu_position` "button" opens at its button: its leading
            // edge at the button's, kept on screen, as a classic Start menu.
            PopupAnchor::Menu => match self.menu_button_anchor() {
                Some(button) => Some(button),
                None => return self.menu_placement(),
            },
            PopupAnchor::Item(id) => self.item_anchor(id).map(|button| button.upcast()),
            PopupAnchor::Widget(widget) => Some(widget.clone()),
        };
        let alignment = if matches!(anchor, PopupAnchor::Menu) { "start" } else { "center" }.to_owned();
        // An island is anchored by its outline (its origin is inside its padding).
        let outline = widget.as_ref().filter(|widget| widget.has_css_class("tessel-dock-island") && self.islands_active())
            .and_then(|island| island.compute_bounds(&self.panel))
            .map(|bounds| if self.horizontal { (bounds.x() as f64, bounds.width() as f64) } else { (bounds.y() as f64, bounds.height() as f64) });
        let anchor = outline.or_else(|| widget.and_then(|widget| {
            super::host::translate(&widget, &self.panel, 0.0, 0.0).map(|point| {
                // Python's get_allocated_width/height: the margin box.
                #[allow(deprecated)]
                let extent = if self.horizontal { widget.allocated_width() } else { widget.allocated_height() };
                (if self.horizontal { point.0 } else { point.1 }, extent as f64)
            })
        }));
        let frost = self.panel_frost_geometry();
        PopupPlacement {
            edge: self.config.edge.clone(),
            edge_gap: self.edge_gap(),
            thickness: if self.horizontal { height } else { width },
            headroom: self.headroom,
            total: if self.horizontal { geometry.width() } else { geometry.height() },
            dock_length: if self.horizontal { width } else { height },
            dock_alignment: self.config.alignment.clone(),
            app_dock_origin: self.is_app_dock.then(|| if self.horizontal { frost.2 } else { frost.3 } as f64),
            anchor,
            alignment,
            minimum: if self.is_app_dock && !self.horizontal { (self.top_bar_span() + 8) as f64 } else { 8.0 },
        }
    }
    fn set_popup_blur(&self, popup: &gtk::Window, menu: bool) { self.set_window_popup_blur(popup, menu) }
    fn enter(&self, zone: &str) { DockSurface::enter(self, zone) }
    fn leave(&self, zone: &str) { DockSurface::leave(self, zone) }
    fn destroyed(&self) -> bool { self.destroyed.get() }
    fn catalog(&self) -> Rc<RefCell<AppCatalog>> {
        self.app().map(|app| app.catalog()).unwrap_or_else(|| Rc::new(RefCell::new(AppCatalog::from_infos(Vec::new()))))
    }
}

impl MenuHost for DockSurface {
    fn pins(&self) -> Vec<String> { self.app().map(|app| app.config().pins.clone()).unwrap_or_default() }
    fn favorites(&self) -> Vec<String> { self.app().map(|app| app.config().favorites.clone()).unwrap_or_default() }
    fn launch_history(&self) -> Option<Rc<RefCell<crate::core::app_catalog::LaunchHistory>>> {
        self.app().and_then(|app| app.launch_history())
    }
    fn launch(&self, desktop_id: &str, context: Rc<dyn LaunchContext>) {
        if let Some(app) = self.app() {
            app.launch(desktop_id, Some(context));
        }
    }
    fn toggle_pin(&self, desktop_id: &str) {
        if let Some(app) = self.app() {
            app.toggle_pin(desktop_id);
        }
    }
    fn toggle_favorite(&self, desktop_id: &str) {
        if let Some(app) = self.app() {
            app.toggle_favorite(desktop_id);
        }
    }
    fn show_settings(&self) {
        if let Some(app) = self.app() {
            app.show_settings();
        }
    }
    fn launcher_changed(&self, _desktop_id: &str) {
        if let Some(app) = self.app() {
            app.catalog_changed();
        }
    }
    fn report_error(&self, message: &str) {
        if let Some(app) = self.app() {
            app.show_error(message);
        }
    }
    fn session_action(&self, action: &str) {
        if let Some(app) = self.app() {
            app.session_action(action);
        }
    }
    fn session_buttons(&self) -> bool { self.config.app_menu_session }
    fn start_menu(&self) -> bool { self.config.app_menu_style == "start" }
    fn can_switch_user(&self, done: Box<dyn FnOnce(bool)>) {
        // As the session popup decides it: the display manager lists this seat.
        const MANAGER: &str = "org.freedesktop.DisplayManager";
        gio::bus_get(gio::BusType::System, gio::Cancellable::NONE, move |bus| {
            let Ok(bus) = bus else { return done(false) };
            bus.set_exit_on_close(false);
            bus.call(Some(MANAGER), "/org/freedesktop/DisplayManager", "org.freedesktop.DBus.Properties", "Get",
                     Some(&(MANAGER, "Seats").to_variant()), None, gio::DBusCallFlags::NO_AUTO_START, 3000, gio::Cancellable::NONE,
                     move |reply| {
                         let seat = std::env::var("XDG_SEAT_PATH").unwrap_or_else(|_| "/org/freedesktop/DisplayManager/Seat0".into());
                         done(reply.ok().and_then(|value| value.try_child_value(0)).and_then(|value| value.as_variant())
                             .is_some_and(|seats| seats.is_container() && seats.iter().any(|path| path.str() == Some(seat.as_str()))));
                     });
        });
    }
    fn before_toggle(&self) {
        if let Some(app) = self.app() {
            for dock in app.docks() {
                if dock.as_ref() as *const _ != self as *const _ {
                    dock.close_app_menu();
                    dock.close_search();
                }
            }
        }
        if let Some(expander) = self.indicators().and_then(|i| i.tray_expander()) {
            expander.set_expanded(false);
        }
        if let Some(expander) = self.application_expander() {
            expander.set_expanded(false);
        }
    }
    fn close_preview(&self) { DockSurface::close_preview(self) }
    fn menu_metrics(&self) -> MenuMetrics {
        let geometry = self.monitor.geometry();
        let mut reserved = 0;
        if let Some(app) = self.app() {
            for dock in app.docks() {
                if dock.monitor == self.monitor && !dock.destroyed.get() {
                    let zone = dock.reservation().exclusive_zone();
                    if zone > 0 && dock.horizontal {
                        reserved += zone;
                    }
                }
            }
        }
        let (_width, height) = self.dock_dimensions();
        MenuMetrics {
            monitor_width: geometry.width(), monitor_height: geometry.height(), reserved, horizontal: self.horizontal,
            dock_height: height, edge_gap: self.edge_gap(), headroom: self.headroom, dock_window_width: self.window.width() - self.shadow_insets().0,
        }
    }
    fn enter_all(&self, zone: &str) {
        match self.app() {
            Some(app) => app.docks().iter().for_each(|dock| dock.enter(zone)),
            None => self.enter(zone),
        }
    }
    fn leave_all(&self, zone: &str) {
        match self.app() {
            Some(app) => app.docks().iter().for_each(|dock| dock.leave(zone)),
            None => self.leave(zone),
        }
    }
}

impl DropHost for DockSurface {
    fn catalog(&self) -> Rc<RefCell<AppCatalog>> { PopupHost::catalog(self) }
    fn panel(&self) -> gtk::Widget { self.panel.clone() }
    fn pinned_children(&self) -> Vec<(gtk::Widget, Option<String>)> {
        let Some(groups) = self.widgets.get() else { return Vec::new() };
        let buttons = self.buttons.borrow();
        super::app_menu::popup::children(&groups.pinned_box).into_iter().map(|child| {
            let id = buttons.values().find(|b| b.button.upcast_ref::<gtk::Widget>() == &child)
                .and_then(|b| b.dock_item.borrow().as_ref().map(|item| item.desktop_id()));
            (child, id)
        }).collect()
    }
    fn horizontal(&self) -> bool { self.horizontal }
    fn place_pin(&self, desktop_id: &str, before: Option<&str>) {
        if let Some(app) = self.app() {
            app.place_pin(desktop_id, before);
        }
    }
    fn enter(&self, zone: &str) { DockSurface::enter(self, zone) }
    fn leave(&self, zone: &str) { DockSurface::leave(self, zone) }
    fn button_at(&self, x: f64, y: f64) -> Option<super::app_menu::drag::DropButton> {
        let mut widget = self.panel.pick(x, y, gtk::PickFlags::DEFAULT);
        let buttons = self.buttons.borrow();
        while let Some(current) = widget.filter(|w| *w != self.panel) {
            if let Some(entry) = buttons.values().find(|b| b.button.upcast_ref::<gtk::Widget>() == &current) {
                let item = entry.dock_item.borrow().clone()?;
                let exec = item.app.as_ref().and_then(|app| app.info.as_ref()).and_then(|info| info.commandline());
                return Some(super::app_menu::drag::DropButton {
                    widget: current,
                    item_id: item.id.clone(),
                    desktop_id: item.app.as_ref().map(|app| app.id.clone()).unwrap_or_default(),
                    exec: exec.map(|path| path.to_string_lossy().into_owned()),
                    has_windows: !item.windows.is_empty(),
                });
            }
            widget = current.parent();
        }
        None
    }
    fn open_with(&self, desktop_id: &str, uris: &[String]) {
        if let Some(app) = self.app() {
            app.launch_with_uris(desktop_id, uris, Some(self.launch_context()));
        }
    }
    fn spring_activate(&self, item_id: &str) {
        let Some(item) = self.find_item(item_id).filter(|item| !item.windows.is_empty()) else { return };
        let window = if item.windows.len() == 1 {
            Some(item.windows[0].id.clone())
        } else {
            self.app().and_then(|app| app.last_used_window(&item.windows))
        };
        let Some(window) = window else { return };
        self.close_preview();
        // Like a click, but a focused window stays: a click would minimize it.
        let actions = <Self as PreviewHost<Window>>::actions(self);
        if !actions.window(&window).is_some_and(|w| w.activated && !w.minimized) {
            actions.activate(&window);
        }
    }
}

impl PreviewHost<Window> for DockSurface {
    fn tray_expanded(&self) -> bool { self.indicators().and_then(|i| i.tray_expander()).is_some_and(|e| e.expanded()) }
    fn menu_open(&self) -> bool { self.menu_window().is_some() || self.context_menu.borrow().is_some() }
    fn find_item(&self, item_id: &str) -> Option<Item> { DockSurface::find_item(self, item_id) }
    fn actions(&self) -> Rc<dyn WindowActions> {
        match self.app().and_then(|app| app.backend()) {
            Some(backend) => Rc::new(backend),
            None => Rc::new(NoWindows),
        }
    }
    fn show_error(&self, text: &str) {
        if let Some(app) = self.app() {
            app.show_error(text);
        }
    }
    fn clear_focused_title(&self) {
        if let Some(app) = self.app() {
            app.focused_title().borrow_mut().clear();
        }
    }
    fn collapse_application_expander(&self) {
        if let Some(expander) = self.application_expander() {
            expander.set_expanded(false);
        }
    }
    fn icon_size(&self) -> i32 { self.config.icon_size as i32 }
    fn mover(&self) -> Option<Rc<dyn super::window_move::WindowMover>> {
        self.app().map(|app| app.window_mover() as Rc<dyn super::window_move::WindowMover>)
    }
    fn set_menu_blur(&self, menu: &gtk::Popover) { self.set_popover_blur(menu) }
    fn workspace_menu(&self, window_id: &str) -> Option<super::app_menu::popup::MenuItem> {
        self.workspace_rows(window_id).map(|rows| super::app_menu::popup::MenuItem::Sub(tessel_core::tr!("Move to Workspace"), rows))
    }
    fn monitor_menu(&self, window_id: &str) -> Option<super::app_menu::popup::MenuItem> {
        self.monitor_rows(window_id).map(|rows| super::app_menu::popup::MenuItem::Sub(tessel_core::tr!("Move to Monitor"), rows))
    }
}

/// How thick the reveal sensor is at the screen edge with Reveal only at the
/// screen edge.
pub const REVEAL_STRIP: i32 = 2;

/// Whether the dock hides by itself: auto-hide, or dodge windows (hidden
/// while a window overlaps it).
pub fn hides_automatically(config: &DockConfig) -> bool { config.auto_hide || config.dodge_windows }

/// Whether the dock keeps windows (and desktop icons) clear of its strip of
/// the screen: never while it hides by itself or with Reserve space off.
pub fn reserves_space(config: &DockConfig) -> bool { config.reserve_space && !hides_automatically(config) }

/// Whether the reveal sensor is only the [`REVEAL_STRIP`] at the screen edge
/// while the dock is not shown right now (`active`): always for a dock that
/// hides by itself (auto-hide, dodge windows), so that pointing near the
/// bottom of a video does not bring it back (#72); for a dock kept behind
/// windows when Reveal only at the screen edge is on.
pub fn reveals_at_edge_only(config: &DockConfig, active: bool) -> bool {
    !active && (hides_automatically(config) || (config.reveal_at_edge && config.hide_on_fullscreen))
}

struct NoWindows;
impl WindowActions for NoWindows {
    fn window(&self, _id: &str) -> Option<Window> { None }
    fn activate(&self, _id: &str) -> bool { false }
    fn minimize(&self, _id: &str) -> bool { false }
    fn unminimize(&self, _id: &str) -> bool { false }
    fn close_window(&self, _id: &str) -> bool { false }
}

/// Every GDK monitor (re-exported for the app).
pub fn display_monitors() -> Vec<gdk::Monitor> { monitors(None) }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_dock_that_stays_on_screen_reserves_space() {
        let config = DockConfig::default();
        assert!(reserves_space(&config), "the default dock keeps windows clear of it");
        assert!(!reserves_space(&DockConfig { auto_hide: true, ..config.clone() }), "auto-hide never reserves");
        assert!(!reserves_space(&DockConfig { mode: "bar".into(), auto_hide: true, ..config.clone() }), "nor does an auto-hiding bar");
        assert!(!reserves_space(&DockConfig { dodge_windows: true, ..config.clone() }), "nor does a dock that dodges windows");
        assert!(!reserves_space(&DockConfig { reserve_space: false, ..config.clone() }));
        assert!(reserves_space(&DockConfig { mode: "bar".into(), ..config }));
    }

    #[test]
    fn the_edge_strip_applies_only_to_a_hidden_dock_with_the_option_on() {
        let config = DockConfig::default();
        assert!(!reveals_at_edge_only(&config, false), "off by default");
        let edge = DockConfig { reveal_at_edge: true, ..config };
        assert!(reveals_at_edge_only(&edge, false), "behind windows (the default)");
        assert!(!reveals_at_edge_only(&edge, true), "a shown dock keeps its whole area");
        assert!(reveals_at_edge_only(&DockConfig { hide_on_fullscreen: false, auto_hide: true, ..edge.clone() }, false));
        assert!(!reveals_at_edge_only(&DockConfig { hide_on_fullscreen: false, auto_hide: false, ..edge }, false),
                "a dock that is always on top never hides");
    }

    #[test]
    fn a_dock_that_hides_by_itself_reveals_only_at_the_screen_edge() {
        // #72: the reveal sensor used to cover the whole hidden dock, so
        // pointing near the bottom of the screen brought it back.
        let config = DockConfig { reveal_at_edge: false, hide_on_fullscreen: false, ..DockConfig::default() };
        for hiding in [DockConfig { auto_hide: true, ..config.clone() }, DockConfig { dodge_windows: true, ..config.clone() },
                       DockConfig { auto_hide: true, hide_on_fullscreen: true, ..config.clone() }] {
            assert!(hides_automatically(&hiding));
            assert!(reveals_at_edge_only(&hiding, false), "hidden: only the edge strip");
            assert!(!reveals_at_edge_only(&hiding, true), "shown: the whole area keeps it shown");
        }
        assert!(!hides_automatically(&config));
        assert!(!reveals_at_edge_only(&DockConfig { hide_on_fullscreen: true, ..config }, false),
                "behind windows without the option: its whole area");
        assert!(REVEAL_STRIP > 0 && REVEAL_STRIP <= 4, "a thin strip, but one the pointer can reach");
    }
}
