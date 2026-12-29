//! Port of tessel_shell_switcher_ui.py: the switcher/overview layer surface, the
//! click-away backdrops, cards and layout. Activation and keyboard policy live
//! in the controller (switcher/mod.rs).

use super::overview::{layout_limits, overview_layout, preview_key, preview_limits, unique_preview_target, CaptureFrame, Key, OverviewCapture,
                      Stage, SWITCHER_PREVIEW};
use gtk::prelude::*;
use gtk::{gdk, gio, pango};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use tessel_core::tr;

pub const STYLE: &str = r#"
window.tessel-shell-switcher, window.tessel-shell-switcher-backdrop {
    background-image: none; background-color: transparent; box-shadow: none;
    border: none; border-radius: 0;
}
.tessel-shell-switcher .switcher-surface {
    background-color: @theme_bg_color; color: @theme_fg_color;
    border: 1px solid alpha(@theme_fg_color, .14); border-radius: 8px; padding: 20px;
}
.tessel-shell-switcher .switcher-heading { font-size: 13pt; font-weight: 700; }
.tessel-shell-switcher .switcher-count, .tessel-shell-switcher .switcher-hint {
    color: alpha(@theme_fg_color, .62); font-size: 9pt;
}
.tessel-shell-switcher .switcher-grid { background: transparent; padding: 0; }
.tessel-shell-switcher .switcher-grid > flowboxchild { padding: 0; margin: 0; }
.tessel-shell-switcher button.switcher-card {
    background-image: none; background-color: alpha(@theme_fg_color, .045);
    color: @theme_fg_color; border: 2px solid transparent; border-radius: 8px;
    padding: 10px 8px; box-shadow: none; text-shadow: none; outline: none;
    transition: none;
}
.tessel-shell-switcher button.switcher-card:hover {
    background-color: alpha(@theme_fg_color, .10);
}
.tessel-shell-switcher button.switcher-card.selected {
    background-color: alpha(@theme_selected_bg_color, .20);
    border-color: @theme_selected_bg_color;
}
.tessel-shell-switcher button.switcher-card-close {
    min-width: 20px; min-height: 20px; padding: 1px; border-radius: 8px;
    border: 1px solid alpha(@theme_fg_color, .12); box-shadow: none;
    background-image: none; background-color: alpha(@theme_fg_color, .05);
    color: @theme_fg_color;
}
.tessel-shell-switcher button.switcher-card-close:hover {
    background-color: alpha(@theme_fg_color, .14);
}
/* Card actions appear only for the card under the pointer or the selected card. */
.tessel-shell-switcher .switcher-tile button.switcher-card-close { opacity: 0; }
.tessel-shell-switcher .switcher-tile:hover button.switcher-card-close,
.tessel-shell-switcher .switcher-tile.selected button.switcher-card-close { opacity: 1; }
.tessel-shell-switcher .switcher-name { font-size: 10pt; font-weight: 600; }
.tessel-shell-switcher .switcher-title { color: alpha(@theme_fg_color, .68); font-size: 9pt; }
.tessel-shell-switcher .switcher-card.minimized image { opacity: .65; }
.tessel-shell-switcher scrolledwindow { background-color: transparent; border: none; }
.tessel-shell-switcher scrolledwindow scrollbar {
    min-width: 8px; min-height: 8px; opacity: 1; background: transparent;
}
.tessel-shell-switcher scrolledwindow scrollbar slider {
    min-width: 6px; min-height: 32px; border-radius: 6px;
    background-color: alpha(@theme_fg_color, .25);
}
.tessel-shell-switcher scrollbar slider { min-width: 6px; min-height: 6px; border: none; padding: 0; margin: 0; }
window.tessel-shell-switcher.activities { background-color: @theme_bg_color; }
.tessel-shell-switcher.activities .switcher-surface {
    background-image: none; background-color: alpha(@theme_bg_color, .40);
    border: none; border-radius: 0; padding: 40px;
}
.tessel-shell-switcher.activities .switcher-grid { padding: 10px; }
.tessel-shell-switcher.activities button.switcher-card { padding: 30px 10px 12px; }
.tessel-shell-switcher.activities .switcher-heading { font-size: 18pt; }
.tessel-shell-switcher .window-preview { background: alpha(@theme_fg_color, .025); border-radius: 8px; }
.tessel-shell-switcher .switcher-tile.dragging { opacity: .35; }
.tessel-shell-switcher .switcher-drag-ghost { opacity: .9; border-radius: 8px; box-shadow: 0 6px 24px alpha(black, .45); }
window.tessel-shell-switcher-backdrop.drop-target { background-color: alpha(@theme_bg_color, .45); }
.switcher-drop-target {
    background-color: alpha(@theme_bg_color, .94); color: @theme_fg_color;
    border: 2px dashed alpha(@theme_fg_color, .40); border-radius: 12px; padding: 28px 44px;
}
.switcher-drop-target.hover {
    background-color: mix(@theme_bg_color, @theme_selected_bg_color, .30); border: 2px solid @theme_selected_bg_color;
}
.switcher-drop-target .switcher-drop-title { font-size: 14pt; font-weight: 700; }
.switcher-drop-target .switcher-drop-name { color: alpha(@theme_fg_color, .70); }
.tessel-shell-switcher .switcher-hint.notice { color: @theme_fg_color; font-weight: 700; }
"#;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Item {
    pub id: String,
    pub name: String,
    pub title: String,
    pub icon: Option<gio::Icon>,
    pub minimized: bool,
    pub app_id: String,
    pub audio_available: bool,
    pub muted: bool,
    /// Connector names of the displays the window shows on.
    pub outputs: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Hidden,
    Keyboard,
    Activities,
}

impl Mode {
    pub fn as_str(self) -> &'static str {
        match self {
            Mode::Hidden => "hidden",
            Mode::Keyboard => "keyboard",
            Mode::Activities => "activities",
        }
    }
}

pub struct Card {
    pub button: gtk::Button,
    pub child: gtk::FlowBoxChild,
    pub tile: gtk::Overlay,
    pub close: gtk::Button,
    pub mute: gtk::Button,
    pub name: gtk::Label,
    pub title: gtk::Label,
    pub image: gtk::Image,
    pub preview: gtk::Picture,
    pub preview_layer: gtk::Overlay,
    pub fallback: gtk::Image,
    pub content: gtk::Box,
    pub caption: gtk::Box,
    icon: RefCell<Option<String>>,
    tooltip: RefCell<Option<String>>,
    preview_key: RefCell<Option<String>>,
}

pub type IdFn = Rc<dyn Fn(&str)>;
/// Move window `id` to the display of connector `output`.
pub type MoveFn = Rc<dyn Fn(&str, &str)>;

/// A pointer drag of a preview (from its press until its release).
#[derive(Clone, Debug)]
struct Drag {
    id: String,
    start: (f64, f64),
    outputs: Vec<String>,
    /// Past the drag threshold: the preview follows the pointer.
    active: bool,
    /// Escape ended it; the rest of the press is ignored.
    cancelled: bool,
    target: Option<String>,
}

/// One display's drop target while a preview is dragged: the click-away
/// backdrop of another display, or the banner of the overview's own.
struct Zone {
    monitor: Option<gdk::Monitor>,
    backdrop: Option<gtk::Window>,
    zone: gtk::Box,
    name: gtk::Label,
}

/// What a display is called in drop targets and the move menu.
pub fn display_name(monitor: &gdk::Monitor) -> String {
    let connector = monitor.connector().map(|c| c.to_string()).unwrap_or_default();
    match monitor.description().map(|d| d.to_string()).filter(|d| !d.trim().is_empty()) {
        Some(description) if connector.is_empty() || description.contains(&connector) => description,
        Some(description) => format!("{description} ({connector})"),
        None if !connector.is_empty() => connector,
        None => tr!("Display"),
    }
}

fn drop_zone() -> (gtk::Box, gtk::Label) {
    let zone = gtk::Box::new(gtk::Orientation::Vertical, 8);
    zone.add_css_class("switcher-drop-target");
    zone.set_halign(gtk::Align::Center);
    zone.set_valign(gtk::Align::Center);
    zone.set_can_target(false);
    let icon = gtk::Image::from_icon_name("video-display-symbolic");
    icon.set_pixel_size(48);
    zone.append(&icon);
    let title = gtk::Label::new(Some(&tr!("Drop here to move the window to this display")));
    title.add_css_class("switcher-drop-title");
    title.set_wrap(true);
    title.set_justify(gtk::Justification::Center);
    zone.append(&title);
    let name = gtk::Label::new(None);
    name.add_css_class("switcher-drop-name");
    name.set_ellipsize(pango::EllipsizeMode::Middle);
    zone.append(&name);
    zone.set_visible(false);
    (zone, name)
}
pub type WallpaperFn = Rc<dyn Fn(&str) -> Option<gdk::Paintable>>;

/// `update_mute_button` (application_audio.py).
pub fn update_mute_button(button: &gtk::Button, available: bool, muted: bool) {
    button.set_sensitive(available);
    if let Some(image) = button.child().and_downcast::<gtk::Image>() {
        image.set_icon_name(Some(if muted { "audio-volume-muted-symbolic" } else { "audio-volume-high-symbolic" }));
    }
    let tip = if available {
        if muted { tr!("Unmute application") } else { tr!("Mute application") }
    } else {
        tr!("No playback audio for this application")
    };
    button.set_tooltip_text(Some(&tip));
}

pub struct SwitcherView {
    pub window: gtk::Window,
    pub stage: Stage,
    pub surface: gtk::Box,
    pub grid: gtk::FlowBox,
    pub scroller: gtk::ScrolledWindow,
    pub count: gtk::Label,
    pub empty: gtk::Label,
    pub hint: gtk::Label,
    application: gtk::Application,
    on_activate: IdFn,
    on_cancel: Rc<dyn Fn()>,
    pub on_close: RefCell<Option<IdFn>>,
    pub on_mute: RefCell<Option<IdFn>>,
    wallpaper: WallpaperFn,
    pub mode: Cell<Mode>,
    pub capture: RefCell<Option<OverviewCapture>>,
    present_source: RefCell<Option<glib::SourceId>>,
    identities: RefCell<HashMap<Key, usize>>,
    desktop_texture: RefCell<Option<gdk::Texture>>,
    pub cards: RefCell<HashMap<String, Rc<Card>>>,
    items: RefCell<Vec<Item>>,
    order: RefCell<Vec<String>>,
    selected: RefCell<Option<String>>,
    closed: Cell<bool>,
    scroll_idle: RefCell<Option<glib::SourceId>>,
    pub monitor: RefCell<Option<gdk::Monitor>>,
    columns: Cell<i32>,
    size: Cell<Option<(i32, i32)>>,
    pub backdrops: RefCell<Vec<(gdk::Monitor, gtk::Window, gtk::GestureClick)>>,
    primary: RefCell<Option<(gtk::Window, gtk::GestureClick)>>,
    provider: gtk::CssProvider,
    monitors_handler: RefCell<Option<glib::SignalHandlerId>>,
    on_move: RefCell<Option<MoveFn>>,
    drag: RefCell<Option<Drag>>,
    drag_gesture: gtk::GestureDrag,
    drag_layer: gtk::Fixed,
    ghost: gtk::Picture,
    zones: RefCell<Vec<Zone>>,
    here: Zone,
    menu: RefCell<Option<(gtk::Popover, String, Vec<(String, gtk::Button)>)>>,
    notice_source: RefCell<Option<glib::SourceId>>,
    /// Alt+Tab shows window pictures above the names (the switcher's option).
    previews: Cell<bool>,
    /// The Alt+Tab capture starts once the switcher has stayed open briefly.
    preview_source: RefCell<Option<glib::SourceId>>,
    me: RefCell<Weak<SwitcherView>>,
}

/// How long Alt+Tab stays open before window pictures are taken: a quick
/// Alt+Tab to the previous window never captures anything.
pub const PREVIEW_DELAY: std::time::Duration = std::time::Duration::from_millis(120);

fn all_edges() -> [Edge; 4] {
    [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right]
}

impl SwitcherView {
    pub fn new(application: &gtk::Application, on_activate: IdFn, on_cancel: Rc<dyn Fn()>, on_close: Option<IdFn>,
               on_mute: Option<IdFn>, wallpaper: WallpaperFn) -> Rc<Self> {
        let window = gtk::Window::builder().application(application).title(tr!("Open windows")).build();
        window.add_css_class("tessel-shell-switcher");
        window.set_decorated(false);
        window.set_resizable(false);
        window.set_hide_on_close(true);
        window.init_layer_shell();
        window.set_namespace(Some("tessel-shell-switcher"));
        window.set_layer(Layer::Overlay);
        window.set_exclusive_zone(-1);
        window.set_keyboard_mode(KeyboardMode::Exclusive);

        let surface = gtk::Box::new(gtk::Orientation::Vertical, 14);
        surface.add_css_class("switcher-surface");
        let stage = Stage::new();
        // Above the overview: the preview being dragged and the drop target
        // of this display; neither takes input.
        let layers = gtk::Overlay::new();
        layers.set_child(Some(&surface));
        let drag_layer = gtk::Fixed::new();
        drag_layer.set_can_target(false);
        let ghost = gtk::Picture::builder().can_shrink(true).content_fit(gtk::ContentFit::Contain).build();
        ghost.add_css_class("switcher-drag-ghost");
        ghost.set_can_target(false);
        ghost.set_visible(false);
        drag_layer.put(&ghost, 0., 0.);
        layers.add_overlay(&drag_layer);
        let (here_zone, here_name) = drop_zone();
        here_zone.set_valign(gtk::Align::Start);
        here_zone.set_margin_top(24);
        layers.add_overlay(&here_zone);
        stage.set_child(&layers);
        window.set_child(Some(&stage));
        let header = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        let heading = gtk::Label::builder().label(tr!("Open windows")).xalign(0.).hexpand(true).build();
        heading.add_css_class("switcher-heading");
        header.append(&heading);
        let count = gtk::Label::new(None);
        count.add_css_class("switcher-count");
        header.append(&count);
        surface.append(&header);

        let grid = gtk::FlowBox::new();
        grid.add_css_class("switcher-grid");
        grid.set_selection_mode(gtk::SelectionMode::None);
        grid.set_homogeneous(true);
        grid.set_row_spacing(10);
        grid.set_column_spacing(10);
        grid.set_valign(gtk::Align::Start);
        let scroller = gtk::ScrolledWindow::new();
        scroller.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        scroller.set_propagate_natural_height(true);
        scroller.set_child(Some(&grid));
        scroller.set_vexpand(true);
        surface.append(&scroller);
        let empty = gtk::Label::new(Some(&tr!("No open windows")));
        empty.set_margin_top(24);
        empty.set_margin_bottom(24);
        surface.append(&empty);
        let hint = gtk::Label::builder().label(tr!("Release Alt to switch  ·  Esc to cancel")).xalign(0.).build();
        hint.set_ellipsize(pango::EllipsizeMode::End);
        hint.add_css_class("switcher-hint");
        surface.append(&hint);

        let provider = gtk::CssProvider::new();
        provider.load_from_string(STYLE);
        gtk::style_context_add_provider_for_display(&WidgetExt::display(&window), &provider, gtk::STYLE_PROVIDER_PRIORITY_USER + 1);

        let view = Rc::new(Self {
            window, stage, surface, grid, scroller, count, empty, hint, application: application.clone(), on_activate, on_cancel,
            on_close: RefCell::new(on_close), on_mute: RefCell::new(on_mute), wallpaper, mode: Cell::new(Mode::Keyboard),
            capture: RefCell::new(None), present_source: RefCell::new(None), identities: RefCell::default(),
            desktop_texture: RefCell::new(None), cards: RefCell::default(), items: RefCell::default(), order: RefCell::default(),
            selected: RefCell::new(None), closed: Cell::new(false), scroll_idle: RefCell::new(None), monitor: RefCell::new(None),
            columns: Cell::new(0), size: Cell::new(None), backdrops: RefCell::default(), primary: RefCell::new(None), provider, monitors_handler: RefCell::new(None),
            on_move: RefCell::new(None), drag: RefCell::new(None), drag_gesture: gtk::GestureDrag::new(), drag_layer, ghost,
            zones: RefCell::default(),
            here: Zone { monitor: None, backdrop: None, zone: here_zone, name: here_name },
            menu: RefCell::new(None), notice_source: RefCell::new(None),
            previews: Cell::new(false), preview_source: RefCell::new(None),
            me: RefCell::new(Weak::new()),
        });
        *view.me.borrow_mut() = Rc::downgrade(&view);

        let weak = Rc::downgrade(&view);
        view.window.connect_close_request(move |_| {
            if let Some(v) = weak.upgrade() {
                (v.on_cancel)();
            }
            glib::Propagation::Stop
        });
        let outside = gtk::GestureClick::new();
        let weak = Rc::downgrade(&view);
        outside.connect_released(move |_, _, x, y| {
            if let Some(v) = weak.upgrade() {
                v.overview_click(x, y);
            }
        });
        view.window.add_controller(outside);
        // A press on a preview that moves past the drag threshold drags it to
        // another display; anything shorter stays the button's click.
        let drag = &view.drag_gesture;
        drag.set_button(gdk::BUTTON_PRIMARY);
        drag.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(&view);
        drag.connect_drag_begin(move |gesture, x, y| {
            if let Some(v) = weak.upgrade() {
                v.drag_begin(gesture, x, y);
            }
        });
        let weak = Rc::downgrade(&view);
        drag.connect_drag_update(move |gesture, dx, dy| {
            if let Some(v) = weak.upgrade() {
                v.drag_update(gesture, dx, dy);
            }
        });
        let weak = Rc::downgrade(&view);
        drag.connect_drag_end(move |_, _, _| {
            if let Some(v) = weak.upgrade() {
                v.drag_end();
            }
        });
        let weak = Rc::downgrade(&view);
        drag.connect_cancel(move |_, _| {
            if let Some(v) = weak.upgrade() {
                v.drag_end();
            }
        });
        view.window.add_controller(drag.clone());
        let monitors = WidgetExt::display(&view.window).monitors();
        let weak = Rc::downgrade(&view);
        let handler = monitors.connect_items_changed(move |_, _, _, _| {
            if let Some(v) = weak.upgrade() {
                if !v.closed.get() && v.window.get_visible() {
                    // Reopening resolves the new output set.
                    (v.on_cancel)();
                }
            }
        });
        *view.monitors_handler.borrow_mut() = Some(handler);
        view.sync_backdrops(None);
        view.layout();
        view
    }

    pub fn columns(&self) -> i32 {
        self.columns.get()
    }

    pub fn set_mode(&self, mode: Mode) {
        if mode != self.mode.get() {
            self.mode.set(mode);
            let activities = mode == Mode::Activities;
            if activities { self.window.add_css_class("activities") } else { self.window.remove_css_class("activities") }
            self.window.set_resizable(activities);
            for edge in all_edges() {
                self.window.set_anchor(edge, activities);
            }
            if !activities {
                self.stop_capture();
                self.stage.set_wallpaper(None);
            }
            self.size.set(None);
            self.layout();
        }
        if mode != Mode::Activities {
            self.cancel_drag();
            self.close_menu();
        }
        if mode == Mode::Keyboard && self.previews.get() && self.window.get_visible() && self.capture.borrow().is_none() {
            // Activities turned into Alt+Tab: its pictures were freed.
            self.queue_previews();
        }
        self.update_hint();
    }

    /// Alt+Tab shows window pictures (`on`) or only icons. Activities always
    /// has pictures.
    pub fn set_previews(&self, on: bool) {
        if on == self.previews.get() {
            return;
        }
        self.previews.set(on);
        if self.mode.get() == Mode::Keyboard {
            if !on {
                self.stop_capture();
            } else if self.window.get_visible() {
                self.queue_previews();
            }
        }
        self.size.set(None);
        self.layout();
    }

    pub fn previews(&self) -> bool {
        self.previews.get()
    }

    /// Alt+Tab with pictures: the cards show icons at once and pictures as
    /// they arrive.
    fn keyboard_previews(&self) -> bool {
        self.previews.get() && self.mode.get() == Mode::Keyboard
    }

    fn queue_previews(&self) {
        if let Some(source) = self.preview_source.borrow_mut().take() {
            source.remove();
        }
        let weak = self.me.borrow().clone();
        let source = glib::timeout_add_local_once(PREVIEW_DELAY, move || {
            if let Some(v) = weak.upgrade() {
                v.preview_source.borrow_mut().take();
                v.start_previews();
            }
        });
        *self.preview_source.borrow_mut() = Some(source);
    }

    /// Activities' capture, for the Alt+Tab cards: no desktop picture, small
    /// window pictures, the selected window and those after it first. It
    /// runs on the main loop in steps (each picture has 1.2 s, all of them
    /// 10 s); closing the switcher stops it and frees the pictures.
    fn start_previews(&self) {
        if self.closed.get() || !self.keyboard_previews() || !self.window.get_visible() || self.capture.borrow().is_some() {
            return;
        }
        let order = {
            let items = self.items.borrow();
            let start = self.selected.borrow().as_ref().and_then(|s| items.iter().position(|i| i.id == *s)).unwrap_or(0);
            let mut order: Vec<Key> = items.iter().skip(start).chain(items.iter().take(start))
                .map(|i| preview_key(&i.app_id, &i.title)).collect();
            order.dedup();
            order
        };
        let weak = self.me.borrow().clone();
        let capture = OverviewCapture::new(move |frame| {
            if let Some(v) = weak.upgrade() {
                v.captured(frame);
            }
        }, || {});
        capture.set_window_limit(SWITCHER_PREVIEW.0 as f64, SWITCHER_PREVIEW.1 as f64);
        capture.set_order(order);
        *self.capture.borrow_mut() = Some(capture.clone());
        capture.start("");
    }

    fn hint_text(&self) -> String {
        match self.mode.get() {
            Mode::Activities if self.can_move() => {
                tr!("Select a window  ·  Enter to switch  ·  Drag it to another display or press Menu to move it  ·  Esc to close")
            }
            Mode::Activities => tr!("Select a window  ·  Enter to switch  ·  Esc to close"),
            _ => tr!("Release Alt to switch  ·  Esc to cancel"),
        }
    }

    fn update_hint(&self) {
        if self.notice_source.borrow().is_none() {
            self.hint.remove_css_class("notice");
            self.hint.set_label(&self.hint_text());
        }
    }

    /// Shows `text` in place of the hint for a few seconds (a failed move).
    pub fn show_notice(&self, text: &str) {
        if let Some(source) = self.notice_source.borrow_mut().take() {
            source.remove();
        }
        self.hint.add_css_class("notice");
        self.hint.set_label(text);
        let weak = self.me.borrow().clone();
        let source = glib::timeout_add_local_once(std::time::Duration::from_secs(5), move || {
            if let Some(v) = weak.upgrade() {
                v.notice_source.borrow_mut().take();
                v.update_hint();
            }
        });
        *self.notice_source.borrow_mut() = Some(source);
    }

    pub fn notice(&self) -> Option<String> {
        self.notice_source.borrow().is_some().then(|| self.hint.label().to_string())
    }

    /// Previews can be moved to other displays through `handler` (`None`:
    /// the compositor cannot, so no drags and no move menu).
    pub fn set_move_handler(&self, handler: Option<MoveFn>) {
        if handler.is_none() {
            self.cancel_drag();
            self.close_menu();
        }
        *self.on_move.borrow_mut() = handler;
        self.update_hint();
    }

    fn displays(&self) -> Vec<gdk::Monitor> {
        crate::monitors::monitor_list(&WidgetExt::display(&self.window))
    }

    /// Moving is possible: a handler, the overview, and more than one display.
    pub fn can_move(&self) -> bool {
        self.on_move.borrow().is_some() && self.mode.get() == Mode::Activities && self.displays().len() > 1
    }

    fn outputs_of(&self, ident: &str) -> Vec<String> {
        self.items.borrow().iter().find(|i| i.id == ident).map(|i| i.outputs.clone()).unwrap_or_default()
    }

    /// The card whose tile holds the widget at (x, y) of the window; `None`
    /// over its close and mute buttons or outside cards.
    fn card_at(&self, x: f64, y: f64) -> Option<String> {
        let cards = self.cards.borrow();
        let mut widget = self.window.pick(x, y, gtk::PickFlags::DEFAULT);
        while let Some(w) = widget {
            for (ident, card) in cards.iter() {
                if w == *card.close.upcast_ref::<gtk::Widget>() || w == *card.mute.upcast_ref::<gtk::Widget>() {
                    return None;
                }
                if w == *card.tile.upcast_ref::<gtk::Widget>() {
                    return Some(ident.clone());
                }
            }
            widget = w.parent();
        }
        None
    }

    fn drag_begin(&self, gesture: &gtk::GestureDrag, x: f64, y: f64) {
        let ident = if self.can_move() && !self.menu_open() { self.card_at(x, y) } else { None };
        match ident {
            Some(id) => {
                let outputs = self.outputs_of(&id);
                *self.drag.borrow_mut() = Some(Drag { id, start: (x, y), outputs, active: false, cancelled: false, target: None });
            }
            None => {
                self.drag.borrow_mut().take();
                gesture.set_state(gtk::EventSequenceState::Denied);
            }
        }
    }

    fn drag_update(&self, gesture: &gtk::GestureDrag, dx: f64, dy: f64) {
        let Some(drag) = self.drag.borrow().clone() else { return };
        if drag.cancelled {
            return;
        }
        if !drag.active {
            let threshold = gtk::Settings::default().map(|s| s.gtk_dnd_drag_threshold()).unwrap_or(8).max(4) as f64;
            if dx.hypot(dy) < threshold || !self.can_move() {
                return;
            }
            // The click on the preview's button is over: this press is the drag.
            gesture.set_state(gtk::EventSequenceState::Claimed);
            self.start_drag(&drag);
        }
        self.drag_to(drag.start.0 + dx, drag.start.1 + dy);
    }

    fn start_drag(&self, drag: &Drag) {
        if let Some(d) = self.drag.borrow_mut().as_mut() {
            d.active = true;
        }
        self.close_menu();
        let card = self.cards.borrow().get(&drag.id).cloned();
        if let Some(card) = card {
            card.tile.add_css_class("dragging");
            let paintable: gdk::Paintable = match card.preview.paintable() {
                Some(p) => p,
                None => gtk::WidgetPaintable::new(Some(&card.content)).upcast(),
            };
            let width = (card.tile.width() as f64 * 0.6).clamp(120., 360.);
            let ratio = paintable.intrinsic_aspect_ratio();
            let ratio = if ratio > 0. { ratio } else { card.content.width().max(1) as f64 / card.content.height().max(1) as f64 };
            self.ghost.set_paintable(Some(&paintable));
            self.ghost.set_size_request(width as i32, (width / ratio.max(0.2)).min(360.) as i32);
            self.ghost.set_visible(true);
        }
        let own = self.monitor.borrow().clone();
        for zone in self.zones.borrow().iter() {
            let (Some(monitor), Some(backdrop)) = (&zone.monitor, &zone.backdrop) else { continue };
            let connector = monitor.connector().map(|c| c.to_string()).unwrap_or_default();
            let shown = Some(monitor) != own.as_ref() && super::compositor::moves_to(&drag.outputs, &connector);
            zone.name.set_label(&display_name(monitor));
            zone.zone.set_visible(shown);
            if shown { backdrop.add_css_class("drop-target") } else { backdrop.remove_css_class("drop-target") }
        }
        let own_connector = own.as_ref().and_then(|m| m.connector()).map(|c| c.to_string()).unwrap_or_default();
        if let Some(monitor) = &own {
            self.here.name.set_label(&display_name(monitor));
        }
        self.here.zone.set_visible(own.is_some() && super::compositor::moves_to(&drag.outputs, &own_connector));
    }

    /// The pointer is at (x, y) of the overview window during an active drag.
    fn drag_to(&self, x: f64, y: f64) {
        let Some(origin) = self.monitor.borrow().as_ref().map(|m| m.geometry()) else { return };
        let rects: Vec<(String, i32, i32, i32, i32)> = self.displays().iter().filter_map(|m| {
            let g = m.geometry();
            m.connector().map(|c| (c.to_string(), g.x(), g.y(), g.width(), g.height()))
        }).collect();
        let outputs = self.drag.borrow().as_ref().map(|d| d.outputs.clone()).unwrap_or_default();
        let target = super::compositor::monitor_at(&rects, origin.x() as f64 + x, origin.y() as f64 + y)
            .filter(|c| super::compositor::moves_to(&outputs, c));
        let (w, h) = self.ghost.size_request();
        self.drag_layer.move_(&self.ghost, x - w as f64 / 2., y - h as f64 / 2.);
        self.set_drop_target(target);
    }

    fn set_drop_target(&self, target: Option<String>) {
        if let Some(d) = self.drag.borrow_mut().as_mut() {
            d.target = target.clone();
        }
        let own = self.monitor.borrow().as_ref().and_then(|m| m.connector()).map(|c| c.to_string());
        for zone in self.zones.borrow().iter().chain(std::iter::once(&self.here)) {
            let connector = match &zone.monitor {
                Some(m) => m.connector().map(|c| c.to_string()),
                None => own.clone(),
            };
            let hover = target.is_some() && connector == target && zone.zone.is_visible();
            if hover { zone.zone.add_css_class("hover") } else { zone.zone.remove_css_class("hover") }
        }
    }

    fn clear_drag_visuals(&self, ident: Option<&str>) {
        if let Some(card) = ident.and_then(|i| self.cards.borrow().get(i).cloned()) {
            card.tile.remove_css_class("dragging");
        }
        self.ghost.set_visible(false);
        self.ghost.set_paintable(None::<&gdk::Paintable>);
        for zone in self.zones.borrow().iter().chain(std::iter::once(&self.here)) {
            zone.zone.set_visible(false);
            zone.zone.remove_css_class("hover");
            if let Some(backdrop) = &zone.backdrop {
                backdrop.remove_css_class("drop-target");
            }
        }
    }

    fn drag_end(&self) {
        let Some(drag) = self.drag.borrow_mut().take() else { return };
        if !drag.active {
            return;
        }
        self.clear_drag_visuals(Some(&drag.id));
        if drag.cancelled {
            return;
        }
        let handler = self.on_move.borrow().clone();
        if let (Some(handler), Some(target)) = (handler, drag.target) {
            handler(&drag.id, &target);
        }
    }

    /// Escape: the dragged preview goes back and nothing moves.
    pub fn cancel_drag(&self) -> bool {
        let ident = {
            let mut drag = self.drag.borrow_mut();
            match drag.as_mut() {
                Some(d) if d.active && !d.cancelled => {
                    d.cancelled = true;
                    d.target = None;
                    Some(d.id.clone())
                }
                _ => None,
            }
        };
        match ident {
            Some(id) => {
                self.clear_drag_visuals(Some(&id));
                true
            }
            None => false,
        }
    }

    /// A preview follows the pointer.
    pub fn dragging(&self) -> bool {
        self.drag.borrow().as_ref().is_some_and(|d| d.active && !d.cancelled)
    }

    /// The display (connector) a drop would move the dragged window to.
    pub fn drag_target(&self) -> Option<String> {
        self.drag.borrow().as_ref().filter(|d| d.active && !d.cancelled).and_then(|d| d.target.clone())
    }

    /// The drop targets shown: (connector, highlighted); the overview's own
    /// display included when it is one.
    pub fn drop_targets(&self) -> Vec<(String, bool)> {
        let own = self.monitor.borrow().as_ref().and_then(|m| m.connector()).map(|c| c.to_string()).unwrap_or_default();
        let mut shown: Vec<(String, bool)> = self.zones.borrow().iter().chain(std::iter::once(&self.here))
            .filter(|z| z.zone.is_visible())
            .map(|z| (z.monitor.as_ref().and_then(|m| m.connector()).map(|c| c.to_string()).unwrap_or_else(|| own.clone()), z.zone.has_css_class("hover")))
            .collect();
        shown.sort();
        shown
    }

    /// The move menu of preview `ident` (right click, Menu, Shift+F10): one
    /// entry per other display.
    pub fn open_move_menu(&self, ident: &str) -> bool {
        self.close_menu();
        if !self.can_move() || self.dragging() {
            return false;
        }
        let Some(card) = self.cards.borrow().get(ident).cloned() else { return false };
        let outputs = self.outputs_of(ident);
        let entries: Vec<(String, String)> = self.displays().iter().filter_map(|m| {
            let connector = m.connector()?.to_string();
            super::compositor::moves_to(&outputs, &connector).then(|| (connector, display_name(m)))
        }).collect();
        if entries.is_empty() {
            return false;
        }
        let popover = gtk::Popover::new();
        popover.add_css_class("menu");
        let list = gtk::Box::new(gtk::Orientation::Vertical, 2);
        let mut buttons = Vec::new();
        for (connector, name) in entries {
            let button = gtk::Button::with_label(&tr!("Move to {display}", display = name));
            button.add_css_class("flat");
            if let Some(label) = button.child().and_downcast::<gtk::Label>() {
                label.set_xalign(0.);
            }
            let weak = self.me.borrow().clone();
            let (id, target) = (ident.to_string(), connector.clone());
            button.connect_clicked(move |_| {
                if let Some(v) = weak.upgrade() {
                    v.close_menu();
                    let handler = v.on_move.borrow().clone();
                    if let Some(handler) = handler {
                        handler(&id, &target);
                    }
                }
            });
            list.append(&button);
            buttons.push((connector, button));
        }
        popover.set_child(Some(&list));
        popover.set_parent(&card.tile);
        popover.set_position(gtk::PositionType::Bottom);
        let weak = self.me.borrow().clone();
        popover.connect_closed(move |_| {
            if let Some(v) = weak.upgrade() {
                // After the click handler: drop it on idle.
                glib::idle_add_local_once(move || v.close_menu_if_hidden());
            }
        });
        *self.menu.borrow_mut() = Some((popover.clone(), ident.to_string(), buttons.clone()));
        popover.popup();
        if let Some((_, first)) = buttons.first() {
            first.grab_focus();
        }
        true
    }

    fn close_menu_if_hidden(&self) {
        let hidden = self.menu.borrow().as_ref().is_some_and(|(p, _, _)| !p.is_visible());
        if hidden {
            self.close_menu();
        }
    }

    pub fn close_menu(&self) {
        let menu = self.menu.borrow_mut().take();
        if let Some((popover, _, _)) = menu {
            popover.popdown();
            popover.unparent();
        }
    }

    /// The open move menu: (window id, [(connector, entry)]).
    pub fn move_menu(&self) -> Option<(String, Vec<(String, gtk::Button)>)> {
        self.menu.borrow().as_ref().filter(|(p, _, _)| p.is_visible()).map(|(_, id, entries)| (id.clone(), entries.clone()))
    }

    pub fn menu_open(&self) -> bool {
        self.move_menu().is_some()
    }

    fn overview_click(&self, x: f64, y: f64) {
        if self.mode.get() != Mode::Activities {
            return;
        }
        let mut widget = self.window.pick(x, y, gtk::PickFlags::DEFAULT);
        while let Some(w) = widget {
            if w.is::<gtk::Button>() || w.is::<gtk::Scrollbar>() {
                return;
            }
            widget = w.parent();
        }
        (self.on_cancel)();
    }

    fn sync_backdrops(&self, primary: Option<&gdk::Monitor>) {
        let current = crate::monitors::monitor_list(&WidgetExt::display(&self.window));
        let mut backdrops = self.backdrops.borrow_mut();
        backdrops.retain(|(monitor, window, _)| {
            let keep = current.contains(monitor);
            if !keep {
                window.destroy();
            }
            keep
        });
        self.zones.borrow_mut().retain(|z| z.monitor.as_ref().is_some_and(|m| current.contains(m)));
        for monitor in &current {
            let existing = backdrops.iter().find(|(m, _, _)| m == monitor).map(|(_, w, _)| w.clone());
            let backdrop = match existing {
                Some(b) => b,
                None => {
                    let backdrop = gtk::Window::builder().application(&self.application).title(tr!("Window switcher backdrop")).build();
                    backdrop.add_css_class("tessel-shell-switcher-backdrop");
                    backdrop.set_decorated(false);
                    // Fixed-size GTK4 windows ignore the full-output configure.
                    backdrop.set_resizable(true);
                    backdrop.init_layer_shell();
                    backdrop.set_namespace(Some("tessel-shell-switcher-backdrop"));
                    backdrop.set_layer(Layer::Overlay);
                    backdrop.set_exclusive_zone(-1);
                    backdrop.set_keyboard_mode(KeyboardMode::None);
                    for edge in all_edges() {
                        backdrop.set_anchor(edge, true);
                    }
                    backdrop.set_monitor(Some(monitor));
                    // A transparent Cairo node gives the surface a real buffer to catch input.
                    let catcher = gtk::DrawingArea::builder().hexpand(true).vexpand(true).build();
                    catcher.set_draw_func(|_, cr, _, _| {
                        cr.set_source_rgba(0., 0., 0., 0.);
                        let _ = cr.paint();
                    });
                    let layers = gtk::Overlay::new();
                    layers.set_child(Some(&catcher));
                    let (zone, name) = drop_zone();
                    layers.add_overlay(&zone);
                    backdrop.set_child(Some(&layers));
                    self.zones.borrow_mut().push(Zone { monitor: Some(monitor.clone()), backdrop: Some(backdrop.clone()), zone, name });
                    let click = gtk::GestureClick::new();
                    click.set_button(0);
                    click.set_propagation_phase(gtk::PropagationPhase::Capture);
                    let weak = self.me.borrow().clone();
                    click.connect_released(move |_, _, _, _| {
                        if let Some(v) = weak.upgrade() {
                            (v.on_cancel)();
                        }
                    });
                    backdrop.add_controller(click.clone());
                    backdrops.push((monitor.clone(), backdrop.clone(), click));
                    backdrop
                }
            };
            let geometry = monitor.geometry();
            backdrop.set_default_size(geometry.width(), geometry.height());
        }
        let chosen = primary.and_then(|p| backdrops.iter().find(|(m, _, _)| m == p)).or_else(|| backdrops.first())
            .map(|(_, w, g)| (w.clone(), g.clone()));
        *self.primary.borrow_mut() = chosen;
    }

    /// The primary monitor's click-away backdrop (Python `view.backdrop`).
    pub fn backdrop(&self) -> Option<gtk::Window> {
        self.primary.borrow().as_ref().map(|(w, _)| w.clone())
    }

    /// Its outside-click gesture (Python `view._outside_click`).
    pub fn outside_click(&self) -> Option<gtk::GestureClick> {
        self.primary.borrow().as_ref().map(|(_, g)| g.clone())
    }

    fn new_card(&self, ident: &str) -> Rc<Card> {
        let button = gtk::Button::new();
        button.add_css_class("switcher-card");
        // Arrow/Tab semantics belong to the controller, not GTK focus traversal.
        button.set_focusable(false);
        button.set_hexpand(true);
        let weak = self.me.borrow().clone();
        let id = ident.to_string();
        button.connect_clicked(move |_| {
            if let Some(v) = weak.upgrade() {
                (v.on_activate)(&id);
            }
        });
        let has_close = self.on_close.borrow().is_some();
        let content = gtk::Box::new(gtk::Orientation::Vertical, 4);
        if has_close {
            content.set_margin_top(16);
        }
        let image = gtk::Image::new();
        image.set_pixel_size(44);
        image.set_margin_bottom(3);
        content.append(&image);
        // SCALE_DOWN keeps small dialogs at their real size.
        let preview = gtk::Picture::builder().can_shrink(true).content_fit(gtk::ContentFit::ScaleDown).build();
        preview.add_css_class("window-preview");
        preview.set_visible(false);
        let preview_layer = gtk::Overlay::new();
        preview_layer.set_child(Some(&preview));
        let fallback = gtk::Image::builder().pixel_size(72).halign(gtk::Align::Center).valign(gtk::Align::Center).build();
        preview_layer.add_overlay(&fallback);
        let fb = fallback.clone();
        preview.connect_paintable_notify(move |picture| fb.set_visible(picture.paintable().is_none()));
        preview_layer.set_visible(false);
        content.prepend(&preview_layer);
        let name = gtk::Label::new(None);
        name.add_css_class("switcher-name");
        name.set_ellipsize(pango::EllipsizeMode::End);
        name.set_max_width_chars(18);
        name.set_width_chars(9);
        content.append(&name);
        let title = gtk::Label::new(None);
        title.add_css_class("switcher-title");
        title.set_ellipsize(pango::EllipsizeMode::End);
        title.set_max_width_chars(23);
        title.set_width_chars(9);
        content.append(&title);
        button.set_child(Some(&content));
        let tile = gtk::Overlay::new();
        tile.add_css_class("switcher-tile");
        tile.set_child(Some(&button));
        let close = gtk::Button::new();
        close.add_css_class("switcher-card-close");
        close.set_focusable(false);
        close.set_halign(gtk::Align::End);
        close.set_valign(gtk::Align::Start);
        close.set_margin_top(4);
        close.set_margin_end(4);
        close.set_tooltip_text(Some(&tr!("Close window")));
        let close_image = gtk::Image::from_icon_name("window-close-symbolic");
        close_image.set_pixel_size(12);
        close.set_child(Some(&close_image));
        let weak = self.me.borrow().clone();
        let id = ident.to_string();
        close.connect_clicked(move |_| {
            if let Some(v) = weak.upgrade() {
                v.close_card(&id);
            }
        });
        close.set_visible(has_close);
        tile.add_overlay(&close);
        let mute = gtk::Button::new();
        mute.add_css_class("switcher-card-close");
        let mute_image = gtk::Image::from_icon_name("audio-volume-high-symbolic");
        mute_image.set_pixel_size(12);
        mute.set_child(Some(&mute_image));
        mute.set_focusable(false);
        mute.set_halign(gtk::Align::End);
        mute.set_valign(gtk::Align::Start);
        mute.set_margin_top(4);
        mute.set_margin_end(32);
        mute.set_visible(false);
        let weak = self.me.borrow().clone();
        let id = ident.to_string();
        mute.connect_clicked(move |_| {
            if let Some(v) = weak.upgrade() {
                let cb = v.on_mute.borrow().clone();
                if let Some(cb) = cb {
                    cb(&id);
                }
            }
        });
        tile.add_overlay(&mute);
        let secondary = gtk::GestureClick::new();
        secondary.set_button(gdk::BUTTON_SECONDARY);
        let weak = self.me.borrow().clone();
        let id = ident.to_string();
        secondary.connect_pressed(move |gesture, _, _, _| {
            if let Some(v) = weak.upgrade() {
                if v.open_move_menu(&id) {
                    gesture.set_state(gtk::EventSequenceState::Claimed);
                }
            }
        });
        tile.add_controller(secondary);
        let child = gtk::FlowBoxChild::new();
        child.set_focusable(false);
        child.set_child(Some(&tile));
        Rc::new(Card {
            button, child, tile, close, mute, name, title, image, preview, preview_layer, fallback, content,
            caption: gtk::Box::builder().spacing(8).halign(gtk::Align::Center).build(),
            icon: RefCell::new(None), tooltip: RefCell::new(None), preview_key: RefCell::new(None),
        })
    }

    fn close_card(&self, ident: &str) {
        let cb = self.on_close.borrow().clone();
        if !self.closed.get() && self.cards.borrow().contains_key(ident) {
            if let Some(cb) = cb {
                cb(ident);
            }
        }
    }

    pub fn render(&self, items: &[Item], selected_id: Option<&str>) {
        if self.closed.get() {
            return;
        }
        let selection_changed = selected_id.map(str::to_string) != *self.selected.borrow();
        // Defensive deduplication (dict semantics: last value, first position).
        let mut unique: Vec<Item> = Vec::new();
        for item in items {
            match unique.iter_mut().find(|u| u.id == item.id) {
                Some(slot) => *slot = item.clone(),
                None => unique.push(item.clone()),
            }
        }
        let order: Vec<String> = unique.iter().map(|i| i.id.clone()).collect();
        *self.items.borrow_mut() = unique.clone();
        let gone: Vec<String> = self.cards.borrow().keys().filter(|k| !order.contains(k)).cloned().collect();
        for ident in gone {
            if self.menu.borrow().as_ref().is_some_and(|(_, id, _)| *id == ident) {
                self.close_menu();
            }
            if self.drag.borrow().as_ref().is_some_and(|d| d.id == ident) {
                self.cancel_drag();
            }
            if let Some(card) = self.cards.borrow_mut().remove(&ident) {
                self.grid.remove(&card.child);
            }
        }
        let has_mute = self.on_mute.borrow().is_some();
        for item in &unique {
            let existing = self.cards.borrow().get(&item.id).cloned();
            let card = match existing {
                Some(c) => c,
                None => {
                    let c = self.new_card(&item.id);
                    self.cards.borrow_mut().insert(item.id.clone(), c.clone());
                    c
                }
            };
            update_mute_button(&card.mute, item.audio_available, item.muted);
            card.mute.set_visible(has_mute && item.audio_available);
            if card.preview_key.borrow().as_deref() != Some(item.app_id.as_str()) {
                card.preview.set_paintable(None::<&gdk::Paintable>);
                *card.preview_key.borrow_mut() = Some(item.app_id.clone());
            }
            let name = if item.name.is_empty() { tr!("Application") } else { item.name.clone() };
            let title = if item.title.is_empty() { tr!("Untitled window") } else { item.title.clone() };
            if card.name.label() != name {
                card.name.set_label(&name);
            }
            if card.title.label() != title {
                card.title.set_label(&title);
            }
            let icon_key = item.icon.as_ref().and_then(|i| IconExt::to_string(i)).map(|s| s.to_string())
                .unwrap_or_else(|| "application-x-executable".into());
            if card.icon.borrow().as_deref() != Some(icon_key.as_str()) {
                match &item.icon {
                    Some(icon) => {
                        card.image.set_from_gicon(icon);
                        card.fallback.set_from_gicon(icon);
                    }
                    None => {
                        card.image.set_icon_name(Some("application-x-executable"));
                        card.fallback.set_icon_name(Some("application-x-executable"));
                    }
                }
                *card.icon.borrow_mut() = Some(icon_key);
            }
            let selected = Some(item.id.as_str()) == selected_id;
            for widget in [card.button.upcast_ref::<gtk::Widget>(), card.tile.upcast_ref()] {
                if selected { widget.add_css_class("selected") } else { widget.remove_css_class("selected") }
            }
            if item.minimized { card.button.add_css_class("minimized") } else { card.button.remove_css_class("minimized") }
            let tooltip = format!("{name}\n{title}{}", if item.minimized { "\nMinimized" } else { "" });
            if card.tooltip.borrow().as_deref() != Some(tooltip.as_str()) {
                card.button.set_tooltip_text(Some(&tooltip));
                *card.tooltip.borrow_mut() = Some(tooltip);
            }
        }
        if order != *self.order.borrow() {
            // Reparent only when the actual ordering changes.
            for ident in &order {
                let child = self.cards.borrow()[ident].child.clone();
                if child.parent().as_ref() == Some(self.grid.upcast_ref()) {
                    self.grid.remove(&child);
                }
                self.grid.insert(&child, -1);
            }
            *self.order.borrow_mut() = order.clone();
        }
        *self.selected.borrow_mut() = selected_id.map(str::to_string);
        self.count.set_label(&order.len().to_string());
        self.scroller.set_visible(!order.is_empty());
        self.empty.set_visible(order.is_empty());
        self.layout();
        // Metadata updates must not pull the viewport back while browsing.
        if selection_changed {
            self.queue_scroll();
        }
    }

    pub fn layout(&self) {
        let geometry = self.monitor.borrow().as_ref().map(|m| m.geometry());
        let (width, height) = geometry.map(|g| (g.width(), g.height())).unwrap_or((1024, 768));
        let activities = self.mode.get() == Mode::Activities;
        let previews = self.keyboard_previews();
        let count = self.items.borrow().len();
        let limits = if activities {
            overview_layout(width, height, count)
        } else if previews {
            preview_limits(width, height, count)
        } else {
            layout_limits(width, height, count)
        };
        if limits.columns != self.columns.get() {
            self.columns.set(limits.columns);
            self.grid.set_min_children_per_line(limits.columns as u32);
            self.grid.set_max_children_per_line(limits.columns as u32);
        }
        self.scroller.set_max_content_height(limits.content_height);
        let has_close = self.on_close.borrow().is_some();
        for card in self.cards.borrow().values() {
            let (content, caption) = (&card.content, &card.caption);
            if activities && caption.parent().is_none() {
                for child in [card.image.upcast_ref::<gtk::Widget>(), card.title.upcast_ref()] {
                    content.remove(child);
                    caption.append(child);
                }
                content.append(caption);
            } else if !activities && caption.parent().is_some() {
                for child in [card.image.upcast_ref::<gtk::Widget>(), card.title.upcast_ref()] {
                    caption.remove(child);
                }
                content.remove(caption);
                content.insert_child_after(&card.image, Some(&card.preview_layer));
                content.append(&card.title);
            }
            card.name.set_visible(!activities);
            content.set_margin_top(if activities { 0 } else if has_close { 16 } else { 0 });
            card.preview.set_visible(activities || previews);
            card.preview_layer.set_visible(activities || previews);
            let (picture_width, picture_height) = if activities {
                (-1, limits.preview_height)
            } else if previews {
                SWITCHER_PREVIEW
            } else {
                (-1, -1)
            };
            card.preview.set_size_request(picture_width, picture_height);
            card.fallback.set_pixel_size(if previews { 48 } else { 72 });
            card.image.set_pixel_size(if activities || previews { 24 } else { 44 });
        }
        self.grid.set_valign(if activities { gtk::Align::Center } else { gtk::Align::Start });
        let size = if activities { (width, height) } else { (limits.width, limits.height) };
        if Some(size) != self.size.get() {
            self.window.set_default_size(size.0, size.1);
            self.size.set(Some(size));
        }
    }

    fn queue_scroll(&self) {
        if self.scroll_idle.borrow().is_some() {
            return;
        }
        let weak = self.me.borrow().clone();
        let id = glib::idle_add_local_once(move || {
            if let Some(v) = weak.upgrade() {
                v.scroll_idle.borrow_mut().take();
                v.scroll_selected();
            }
        });
        *self.scroll_idle.borrow_mut() = Some(id);
    }

    fn scroll_selected(&self) {
        if self.closed.get() {
            return;
        }
        let selected = self.selected.borrow().clone();
        let card = selected.and_then(|s| self.cards.borrow().get(&s).cloned());
        if let Some(card) = card {
            if let Some(bounds) = card.child.compute_bounds(&self.grid) {
                self.scroller.vadjustment().clamp_page(bounds.y() as f64, (bounds.y() + bounds.height()) as f64);
            }
        }
    }

    pub fn show(&self, monitor: Option<gdk::Monitor>) {
        if self.closed.get() {
            return;
        }
        let monitor = monitor.or_else(|| crate::monitors::monitor_list(&WidgetExt::display(&self.window)).into_iter().next());
        if self.window.get_visible() && monitor != *self.monitor.borrow() {
            // A layer surface's output is immutable after its first configure.
            self.dismiss();
        }
        *self.monitor.borrow_mut() = monitor.clone();
        #[cfg(feature = "theme")]
        tessel_theme::set_window_monitor(&self.window, monitor.as_ref());
        if let Some(m) = &monitor {
            self.window.set_monitor(Some(m));
        }
        self.sync_backdrops(monitor.as_ref());
        self.layout();
        if self.mode.get() == Mode::Activities {
            self.stop_capture();
            let connector = monitor.as_ref().and_then(|m| m.connector()).map(|c| c.to_string()).unwrap_or_default();
            self.stage.set_wallpaper((self.wallpaper)(&connector));
            let weak = self.me.borrow().clone();
            let weak2 = weak.clone();
            let capture = OverviewCapture::new(
                move |frame| {
                    if let Some(v) = weak.upgrade() {
                        v.captured(frame);
                    }
                },
                move || {
                    if let Some(v) = weak2.upgrade() {
                        v.present();
                    }
                },
            );
            *self.capture.borrow_mut() = Some(capture.clone());
            // Capture the desktop before mapping, with a short deadline.
            let weak = self.me.borrow().clone();
            let id = glib::timeout_add_local_once(std::time::Duration::from_millis(220), move || {
                if let Some(v) = weak.upgrade() {
                    v.present_source.borrow_mut().take();
                    v.present();
                }
            });
            *self.present_source.borrow_mut() = Some(id);
            capture.start(&connector);
        } else {
            self.stop_capture();
            self.present();
            if self.keyboard_previews() {
                self.queue_previews();
            }
        }
    }

    pub fn present(&self) {
        if let Some(source) = self.present_source.borrow_mut().take() {
            source.remove();
        }
        if self.closed.get() || (self.mode.get() == Mode::Activities && self.capture.borrow().is_none()) {
            return;
        }
        if self.window.get_visible() {
            return;
        }
        for (_, backdrop, _) in self.backdrops.borrow().iter() {
            backdrop.set_visible(true);
        }
        self.window.present();
        if self.mode.get() == Mode::Activities {
            let desktop = self.desktop_texture.borrow_mut().take();
            self.stage.animate(desktop);
        }
        self.queue_scroll();
    }

    fn captured(&self, frame: CaptureFrame) {
        let wanted = self.mode.get() == Mode::Activities || self.keyboard_previews();
        if self.closed.get() || !wanted || self.capture.borrow().is_none() {
            return;
        }
        match frame {
            CaptureFrame::Identities(keys) => {
                let mut counts = HashMap::new();
                for key in keys {
                    *counts.entry(key).or_insert(0) += 1;
                }
                *self.identities.borrow_mut() = counts;
            }
            CaptureFrame::Desktop(texture) => {
                if self.mode.get() == Mode::Activities && !self.window.get_visible() {
                    *self.desktop_texture.borrow_mut() = Some(texture);
                    self.present();
                }
            }
            CaptureFrame::Window { key, texture } => {
                let target = {
                    let items = self.items.borrow();
                    let identities = self.identities.borrow();
                    unique_preview_target(&key, items.iter().map(|i| (i.id.as_str(), i.app_id.as_str(), i.title.as_str())), &identities)
                };
                if let Some(card) = target.and_then(|t| self.cards.borrow().get(&t).cloned()) {
                    card.preview.set_paintable(Some(&texture));
                }
            }
        }
    }

    pub fn identities(&self) -> HashMap<Key, usize> {
        self.identities.borrow().clone()
    }

    fn stop_capture(&self) {
        for slot in [&self.present_source, &self.preview_source] {
            if let Some(source) = slot.borrow_mut().take() {
                source.remove();
            }
        }
        if let Some(capture) = self.capture.borrow_mut().take() {
            capture.close();
        }
        self.identities.borrow_mut().clear();
        self.desktop_texture.borrow_mut().take();
        self.stage.stop();
        for card in self.cards.borrow().values() {
            card.preview.set_paintable(None::<&gdk::Paintable>);
        }
        let _ = preview_key;
    }

    pub fn dismiss(&self) {
        self.cancel_drag();
        self.drag.borrow_mut().take();
        self.clear_drag_visuals(None);
        self.close_menu();
        if let Some(source) = self.notice_source.borrow_mut().take() {
            source.remove();
        }
        self.update_hint();
        self.stop_capture();
        self.stage.set_wallpaper(None);
        if let Some(source) = self.scroll_idle.borrow_mut().take() {
            source.remove();
        }
        self.window.set_visible(false);
        for (_, backdrop, _) in self.backdrops.borrow().iter() {
            backdrop.set_visible(false);
        }
    }

    pub fn close(&self) {
        if self.closed.replace(true) {
            return;
        }
        if let Some(handler) = self.monitors_handler.borrow_mut().take() {
            WidgetExt::display(&self.window).monitors().disconnect(handler);
        }
        self.dismiss();
        gtk::style_context_remove_provider_for_display(&WidgetExt::display(&self.window), &self.provider);
        self.window.destroy();
        self.primary.borrow_mut().take();
        for (_, backdrop, _) in self.backdrops.borrow_mut().drain(..) {
            backdrop.destroy();
        }
        self.cards.borrow_mut().clear();
    }

    pub fn is_closed(&self) -> bool {
        self.closed.get()
    }
}
