//! The application menu (dock_ui.py `toggle_app_menu` … `close_app_menu`):
//! search with ranked results, categories (Favorites first and selected on
//! every open, then All Applications), the Frequent row, Favorites stars,
//! keyboard navigation, drag-to-pin, outside-click dismissal.
//!
//! Favorites (the star on a tile, the Favorites category, the Start menu's
//! grid) are the menu's own list, `config.favorites`; the dock's pins are
//! another (issue #104). A tile's right-click menu pins it to the dock or
//! unpins it, and so does dragging it onto the dock.
//!
//! # Public API
//! - [`AppMenu::new(host)`] → `Rc<AppMenu>`, owned by the dock surface; one
//!   per clone. `toggle()` (= `toggle_app_menu`), `close()` (=
//!   `close_app_menu`), `dismiss()` (= `dismiss_app_menu`, returns true),
//!   `is_open()`, `window()` (= `menu_window`), `backdrops()`
//!   (= `menu_backdrops`), `widgets()` (handles for tests/hosts),
//!   `dragging()`, `pins_changed()` (the dock's pins or Favorites changed
//!   while the menu is open: stars and Favorites follow), `open_tile_menu(anchor, id)` (a
//!   tile's secondary-click menu: Add to/Remove from Favorites, Pin to/Unpin
//!   from dock, Properties) and
//!   `show_properties(id)` (the shared launcher Properties dialog; saves go
//!   to the user's copy, then `MenuHost::launcher_changed`).
//! - [`desktop_id(widget)`]/[`category_id(row)`]: the Python `row.desktop_id`
//!   / `row.category_id` attributes; [`FAVORITES_CATEGORY`] is the Favorites
//!   row's id.
//! - [`MenuHost`]: what the dock surface (agent E) must implement (on top of
//!   [`PopupHost`]); see its docs.
//! - [`launch_app`]: `Tessel Dock.launch` (catalog launch through core's
//!   `Launcher`, errors to `show_error`, then the launch history) for the
//!   application object to call from `MenuHost::launch`.
//! - Submodules: [`logic`] (pure: `app_menu_size`, grid, drop ids, popup
//!   arithmetic), [`popup`] (`PopupHost`, `surface`, `icon_image`, pin CSS,
//!   `position_popup`, gtk helpers), [`drag`] (`drag_content`, button drag
//!   source, `DropHost` + drop target for the dock's pinned strip), [`start`]
//!   (the Start menu: the other layout, with this module's behaviour).
//!
//! Surfaces: `tessel-dock-applications` (OVERLAY, keyboard EXCLUSIVE while open,
//! class `<popup_class>-applications`), one `tessel-dock-menu-dismiss` per
//! monitor (OVERLAY, all edges, dismiss on release).

pub mod drag;
pub mod logic;
pub mod popup;
pub mod start;

use gtk::prelude::*;
use gtk::{gdk, glib, pango};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use crate::core::app_catalog::{AppCatalog, AppEntry, DoneFn, LaunchContext, LaunchError, LaunchHistory, Launcher};
use logic::{app_menu_size, available_width, body_height_with_footer, favorite_apps, scaled, text_scale, CATEGORY_SIDE_WIDTH, MENU_ICON_SIZE, MENU_TILE_SPACING, count_text, grid_cells, grid_move, tile_tooltip, GridMove, MenuMetrics};
pub use logic::{DRAG_PREFIX, MENU_MAX_COLUMNS, MENU_TILE_WIDTH};
use popup::{accessible_name, children, keys, menu_icon_image, key_name, named_image, pack, position_popup, surface, toggle_class};
pub use popup::{install_app_menu_pin_style, PopupAnchor, PopupHost, APP_MENU_PIN_CSS};
use tessel_core::tr;

/// Settings and System both resolve to a gear in common icon themes.
pub const MENU_CATEGORY_ICONS: &[(&str, &str)] = &[("System", "computer-symbolic"), (FAVORITES_CATEGORY, "starred-symbolic")];

/// The Favorites row's category id: the user's Favorites (the tiles whose
/// star is on), not the dock's pins. Never a desktop menu category name.
pub const FAVORITES_CATEGORY: &str = "tessel-dock-favorites";

/// The session actions along the menu's bottom, `(action, title, icon,
/// detail)`: the rows of the session popup, in its order and its words.
pub const SESSION_ACTIONS: [(&str, &str, &str, &str); 7] = [
    ("system_info", "System Information", "computer-symbolic", "See this PC's hardware and software."),
    ("lock", "Lock Screen", "changes-prevent-symbolic", "Keep your applications open and require authentication."),
    ("switch_user", "Switch User", "system-users-symbolic", "Lock this session and sign in as another user."),
    ("logout", "Log Out", "system-log-out-symbolic", "End this desktop session."),
    ("sleep", "Sleep", "system-suspend-symbolic", "Lock the screen and suspend the PC."),
    ("restart", "Restart", "system-reboot-symbolic", "Restart the PC."),
    ("poweroff", "Power Off", "system-shutdown-symbolic", "Shut down the PC."),
];


/// What the application menu needs from its dock surface and the app
/// (Python `self` / `self.app` attributes of the same names).
pub trait MenuHost: PopupHost {
    /// `self.app.config.pins`: the dock's pins (the tile menu's Pin to dock
    /// / Unpin from dock).
    fn pins(&self) -> Vec<String>;
    /// `self.app.config.favorites` (stars show them; Favorites lists them in
    /// this order, see [`logic::favorite_apps`]).
    fn favorites(&self) -> Vec<String>;
    /// `self.app.launch_history` (`None` hides the Frequent row).
    fn launch_history(&self) -> Option<Rc<RefCell<LaunchHistory>>>;
    /// `self.app.launch(desktop_id, context)`; see [`launch_app`].
    fn launch(&self, desktop_id: &str, context: Rc<dyn LaunchContext>);
    /// `self.app.toggle_pin(desktop_id)`.
    fn toggle_pin(&self, desktop_id: &str);
    /// `self.app.toggle_favorite(desktop_id)`.
    fn toggle_favorite(&self, desktop_id: &str);
    /// A launcher was edited or restored from its Properties: reload the
    /// application catalog now (the file monitor may lag behind).
    fn launcher_changed(&self, _desktop_id: &str) {}
    /// A menu action failed (Add Desktop Shortcut): `self.app.show_error`.
    fn report_error(&self, message: &str) {
        eprintln!("tessel-dock: {message}");
    }
    /// `self.app.show_settings()`.
    fn show_settings(&self);
    /// Run one of [`SESSION_ACTIONS`], chosen in the menu's bottom row.
    fn session_action(&self, action: &str);
    /// `config.app_menu_session`: whether the menu has its session buttons.
    fn session_buttons(&self) -> bool {
        true
    }
    /// `config.app_menu_style` is "start": the Start menu instead of the
    /// menu with categories.
    fn start_menu(&self) -> bool {
        false
    }
    /// The name in the Start menu's bottom row.
    fn user_name(&self) -> String {
        start::user_name()
    }
    /// Whether Switch User can work here (the display manager offers this
    /// seat); the button stays hidden until this answers yes.
    fn can_switch_user(&self, done: Box<dyn FnOnce(bool)>) {
        done(false)
    }
    /// Start of `toggle_app_menu`: every *other* dock clone closes its menu,
    /// the tray expander and the applications expander collapse.
    fn before_toggle(&self);
    /// `self.close_preview()`.
    fn close_preview(&self);
    /// Geometry for `app_menu_size`.
    fn menu_metrics(&self) -> MenuMetrics;
    /// `dock.enter(zone)` on every clone (`app.docks`, else self) — drags.
    fn enter_all(&self, zone: &str) {
        self.enter(zone)
    }
    fn leave_all(&self, zone: &str) {
        self.leave(zone)
    }
}

/// `Tessel Dock.launch(desktop_id, context)`: launch through the catalog; errors
/// (immediate or reported by the service) go to `show_error`; a started
/// launch is recorded in the history.
pub fn launch_app(
    catalog: &AppCatalog,
    launcher: &Launcher,
    history: Option<&RefCell<LaunchHistory>>,
    desktop_id: &str,
    context: Option<Rc<dyn LaunchContext>>,
    show_error: Rc<dyn Fn(&str)>,
) {
    launch_with(AppCatalog::launch, catalog, launcher, history, desktop_id, context, show_error)
}

/// [`launch_app`] for another window of the application (`AppCatalog::launch_new_window`).
pub fn launch_app_window(
    catalog: &AppCatalog,
    launcher: &Launcher,
    history: Option<&RefCell<LaunchHistory>>,
    desktop_id: &str,
    context: Option<Rc<dyn LaunchContext>>,
    show_error: Rc<dyn Fn(&str)>,
) {
    launch_with(AppCatalog::launch_new_window, catalog, launcher, history, desktop_id, context, show_error)
}

type LaunchFn = fn(&AppCatalog, &Launcher, &str, Option<Rc<dyn LaunchContext>>, Option<DoneFn>) -> Result<(), LaunchError>;

fn launch_with(
    launch: LaunchFn,
    catalog: &AppCatalog,
    launcher: &Launcher,
    history: Option<&RefCell<LaunchHistory>>,
    desktop_id: &str,
    context: Option<Rc<dyn LaunchContext>>,
    show_error: Rc<dyn Fn(&str)>,
) {
    let report = show_error.clone();
    let done: DoneFn = Box::new(move |error| {
        if let Some(error) = error {
            report(&error);
        }
    });
    if let Err(error) = launch(catalog, launcher, desktop_id, context, Some(done)) {
        show_error(&error.to_string());
        return;
    }
    if let Some(history) = history {
        history.borrow_mut().record(desktop_id);
    }
}

const DESKTOP_ID: &str = "tessel-dock-desktop-id";
const CATEGORY_ID: &str = "tessel-dock-category-id";

/// `row.desktop_id` (FlowBox tiles and Frequent buttons; padding cells: None).
pub fn desktop_id(widget: &impl IsA<glib::Object>) -> Option<String> {
    // SAFETY: the key only ever stores a String.
    unsafe { widget.data::<String>(DESKTOP_ID).map(|p| p.as_ref().clone()) }
}

/// The menu's text size relative to the default (`logic::text_scale`), from
/// the widget's font and the Xft resolution.
fn menu_text_scale(widget: &impl IsA<gtk::Widget>) -> f64 {
    let font = widget.pango_context().font_description();
    let dpi = gtk::Settings::default().map_or(-1, |settings| settings.gtk_xft_dpi());
    let dpi = if dpi > 0 { dpi as f64 / 1024.0 } else { 96.0 };
    let Some(font) = font else { return 1.0 };
    let size = font.size() as f64 / pango::SCALE as f64;
    // An absolute size is in device pixels already.
    let points = if font.is_size_absolute() { size * 72.0 / dpi } else { size };
    text_scale(points, dpi)
}

/// The page for a search without results.
fn no_results() -> gtk::Box {
    let empty = gtk::Box::new(gtk::Orientation::Vertical, 10);
    empty.set_halign(gtk::Align::Center);
    empty.set_valign(gtk::Align::Center);
    pack(&empty, &named_image("system-search-symbolic", 32), false);
    pack(&empty, &gtk::Label::new(Some(&tr!("No applications found"))), false);
    let hint = gtk::Label::new(Some(&tr!("Try a different search.")));
    hint.add_css_class("tessel-dock-subtitle");
    pack(&empty, &hint, false);
    empty
}

/// A centred tile label: wraps to two lines at most, then ellipsizes.
fn tile_label(text: &str, max_chars: i32) -> gtk::Label {
    let label = gtk::Label::builder().label(text).xalign(0.5).justify(gtk::Justification::Center).hexpand(true).build();
    label.set_wrap(true);
    label.set_wrap_mode(pango::WrapMode::WordChar);
    label.set_lines(2);
    label.set_ellipsize(pango::EllipsizeMode::End);
    // Keep the natural width small so long names never widen the menu.
    label.set_width_chars(1);
    label.set_max_width_chars(max_chars);
    // A word longer than the line breaks without an inserted hyphen.
    let attributes = pango::AttrList::new();
    attributes.insert(pango::AttrInt::new_insert_hyphens(false));
    label.set_attributes(Some(&attributes));
    label
}

/// A grid tile's pin star.
fn pin_button(tile: &gtk::Widget) -> Option<gtk::Widget> {
    children(tile).into_iter().find_map(|child| if child.has_css_class("tessel-dock-app-pin") { Some(child) } else { pin_button(&child) })
}

fn set_desktop_id(widget: &impl IsA<glib::Object>, id: &str) {
    unsafe { widget.set_data(DESKTOP_ID, id.to_owned()) }
}

/// `row.category_id` of a category row: `Some(None)` = All Applications,
/// `Some(Some(FAVORITES_CATEGORY))` = Favorites.
pub fn category_id(row: &impl IsA<glib::Object>) -> Option<Option<String>> {
    // SAFETY: the key only ever stores an Option<String>.
    unsafe { row.data::<Option<String>>(CATEGORY_ID).map(|p| p.as_ref().clone()) }
}

/// Widget handles of an open menu.
#[derive(Clone)]
pub struct MenuWidgets {
    pub popup: gtk::Window,
    pub content: gtk::Box,
    pub header: gtk::Box,
    pub count: gtk::Label,
    pub settings: gtk::Button,
    pub search: gtk::SearchEntry,
    pub categories: gtk::ListBox,
    /// The session buttons under the categories (hidden when switched off).
    pub session: gtk::Box,
    pub section: gtk::Label,
    pub listing: gtk::FlowBox,
    pub scroll: gtk::ScrolledWindow,
    /// Pages "applications", "empty" (no search results) and "favorites-empty"
    /// (nothing pinned yet).
    pub results: gtk::Stack,
    pub frequent: gtk::Box,
    pub frequent_list: gtk::Box,
    pub columns: i32,
    /// Application icon size in the grid and the Frequent row.
    pub icon_size: i32,
    /// The Start menu's own parts; `None` in the menu with categories. The
    /// Start menu leaves `categories` and `frequent` empty and unshown; its
    /// `listing` is the alphabetical list (or the search results) and
    /// `columns` counts its pinned grid.
    pub start: Option<start::StartWidgets>,
}

/// A menu style's widgets, before the behaviour both styles share.
struct Layout {
    widgets: MenuWidgets,
    category_rows: Vec<(Option<String>, gtk::ListBoxRow, String)>,
    search_at_bottom: bool,
    /// Sizes the menu once its content is in its window.
    fit: Box<dyn FnOnce()>,
}

/// The menu content's horizontal padding and border.
fn side_chrome(content: &gtk::Box) -> i32 {
    #[allow(deprecated)]
    let context = content.style_context();
    #[allow(deprecated)]
    let (padding, border) = (context.padding(), context.border());
    (padding.left() + padding.right() + border.left() + border.right()) as i32
}

struct MenuState {
    widgets: MenuWidgets,
    menu: Weak<AppMenu>,
    category_rows: Vec<(Option<String>, gtk::ListBoxRow, String)>,
    search_at_bottom: bool,
    selected_category: RefCell<Option<String>>,
    first_result: RefCell<Option<gtk::FlowBoxChild>>,
    last_query: RefCell<Option<String>>,
    /// The pins and Favorites the tiles were last built from.
    shown_lists: RefCell<(Vec<String>, Vec<String>)>,
    /// Set while the menu itself changes a list (it repopulates by itself).
    changing: Cell<bool>,
    /// The scroll position the next populate keeps (a star click) instead
    /// of returning to the first applications.
    keep_scroll: Cell<Option<f64>>,
}

/// The application menu of one dock clone.
pub struct AppMenu {
    host: Weak<dyn MenuHost>,
    state: RefCell<Option<Rc<MenuState>>>,
    backdrops: RefCell<Vec<gtk::Window>>,
    dragging: Cell<bool>,
    this: Weak<AppMenu>,
}

impl AppMenu {
    pub fn new(host: Weak<dyn MenuHost>) -> Rc<Self> {
        Rc::new_cyclic(|this| AppMenu {
            host,
            state: RefCell::new(None),
            backdrops: RefCell::new(Vec::new()),
            dragging: Cell::new(false),
            this: this.clone(),
        })
    }

    pub fn is_open(&self) -> bool {
        self.state.borrow().is_some()
    }

    /// The dock's pins or the Favorites changed while the menu is open (a pin
    /// dragged or removed elsewhere, another dock's menu): the stars and
    /// Favorites follow without closing the menu or losing the search.
    pub fn pins_changed(&self) {
        let Some(state) = self.state.borrow().clone() else { return };
        let Some(host) = self.host.upgrade() else { return };
        if state.changing.get() || (host.pins(), host.favorites()) == *state.shown_lists.borrow() {
            return;
        }
        state.refresh_keeping_place(None);
    }

    /// The right-click menu of an application tile: Add to / Remove from
    /// Favorites (the star's), Pin to / Unpin from dock, Add Desktop Shortcut
    /// (when the entry has a .desktop file; [`popup::desktop_shortcut_row`])
    /// and Properties (when the entry has a file). Returns the open popover.
    pub fn open_tile_menu(&self, anchor: &gtk::Widget, desktop_id: &str) -> Option<gtk::Popover> {
        let state = self.state.borrow().clone()?;
        let host = self.host.upgrade()?;
        let listed = |ids: &[String]| favorite_apps(&host.catalog().borrow(), ids).iter().any(|e| e.id == desktop_id);
        let (favorite, pinned) = (listed(&host.favorites()), listed(&host.pins()));
        let has_file = host.catalog().borrow().get(desktop_id).is_some_and(|e| std::path::Path::new(&e.filename).is_file());
        let change = |dock: bool| -> Rc<dyn Fn()> {
            let (weak, id, state_weak) = (self.this.clone(), desktop_id.to_owned(), Rc::downgrade(&state));
            Rc::new(move || {
                // After the popover is unparented (`unparent_later` runs
                // first): the change rebuilds the tiles, the popover's parent
                // among them, and a tile must not be freed with it attached.
                let (weak, id, state_weak) = (weak.clone(), id.clone(), state_weak.clone());
                glib::idle_add_local_once(move || {
                    if let (Some(menu), Some(state)) = (weak.upgrade(), state_weak.upgrade()) {
                        if dock { menu.pin_from_menu(&id, &state) } else { menu.favorite_from_menu(&id, &state) }
                    }
                });
            })
        };
        let (weak, id) = (self.this.clone(), desktop_id.to_owned());
        let properties: Rc<dyn Fn()> = Rc::new(move || {
            if let Some(menu) = weak.upgrade() {
                // After the popover is gone: the menu closes under it.
                let id = id.clone();
                glib::idle_add_local_once(move || {
                    menu.show_properties(&id);
                });
            }
        });
        let filename = host.catalog().borrow().get(desktop_id).map(|e| e.filename.clone()).unwrap_or_default();
        let weak_host = self.host.clone();
        let report: Rc<dyn Fn(&str)> = Rc::new(move |message| if let Some(host) = weak_host.upgrade() { host.report_error(message) });
        let mut rows: Vec<popup::MenuRow> = vec![
            (if favorite { tr!("Remove from Favorites") } else { tr!("Add to Favorites") }, Some(change(false))),
            (if pinned { tr!("Unpin from dock") } else { tr!("Pin to dock") }, Some(change(true))),
        ];
        rows.extend(popup::desktop_shortcut_row(&filename, report));
        rows.push((tr!("Properties"), has_file.then_some(properties)));
        let menu = popup::context_popover(anchor, &host.popup_class(), &host.edge(), rows);
        menu.connect_closed(popup::unparent_later);
        menu.popup();
        Some(menu)
    }

    /// Properties of an application entry: the menu closes and the shared
    /// dialog opens on the file the menu uses. Saving writes the user's copy
    /// under `$XDG_DATA_HOME/applications` (never the system file), keeping
    /// the desktop ID so pins stay; the catalog reloads after a save or a
    /// Restore Defaults.
    pub fn show_properties(&self, desktop_id: &str) -> Option<tessel_gtk::launcher_properties::PropertiesDialog> {
        use tessel_gtk::launcher_properties::{self as props, Options, Source};
        let host = self.host.upgrade()?;
        let filename = host.catalog().borrow().get(desktop_id).map(|e| e.filename.clone()).filter(|f| !f.is_empty())?;
        self.close();
        let path = std::path::PathBuf::from(&filename);
        let location = props::app_location(&path, desktop_id);
        let changed = |weak: Weak<dyn MenuHost>, id: String| move || if let Some(host) = weak.upgrade() { host.launcher_changed(&id) };
        let saved = changed(self.host.clone(), desktop_id.to_owned());
        let restored = changed(self.host.clone(), desktop_id.to_owned());
        let options = Options {
            path,
            source: Source::AppMenu { desktop_id: desktop_id.to_owned(), location },
            application: host.application(),
            on_saved: Some(Rc::new(move |_| saved())),
            on_restored: Some(Rc::new(restored)),
        };
        match props::show(options) {
            Ok(dialog) => Some(dialog),
            Err(error) => {
                eprintln!("Tessel Dock: {error}");
                None
            }
        }
    }

    /// `self.menu_window`.
    pub fn window(&self) -> Option<gtk::Window> {
        self.state.borrow().as_ref().map(|s| s.widgets.popup.clone())
    }

    pub fn widgets(&self) -> Option<MenuWidgets> {
        self.state.borrow().as_ref().map(|s| s.widgets.clone())
    }

    /// `self.menu_backdrops`.
    pub fn backdrops(&self) -> Vec<gtk::Window> {
        self.backdrops.borrow().clone()
    }

    /// `self._menu_dragging`.
    pub fn dragging(&self) -> bool {
        self.dragging.get()
    }

    /// `dismiss_app_menu`.
    pub fn dismiss(&self) -> bool {
        self.close();
        true
    }

    /// `close_app_menu`.
    pub fn close(&self) {
        let state = self.state.borrow_mut().take();
        let backdrops = std::mem::take(&mut *self.backdrops.borrow_mut());
        if let Some(state) = &state {
            popup::close_blur(&state.widgets.popup);
            state.widgets.popup.destroy();
        }
        for backdrop in backdrops {
            backdrop.destroy();
        }
        if state.is_some() {
            if let Some(host) = self.host.upgrade() {
                host.leave("menu");
            }
            // The menu's tiles, listing and render caches are freed now.
            tessel_gtk::utils::trim_heap_after(std::time::Duration::from_millis(1500));
        }
    }

    fn dismiss_unfocused(&self, popup: &gtk::Window) {
        if self.dragging.get() {
            return;
        }
        if self.window().as_ref() == Some(popup) && !popup.is_active() {
            self.close();
        }
    }

    /// `toggle_app_menu`.
    pub fn toggle(&self) {
        let Some(host) = self.host.upgrade() else { return };
        host.before_toggle();
        if self.is_open() {
            self.close();
            return;
        }
        host.close_preview();
        host.enter("menu");
        let application = host.application();
        let monitor = host.monitor();
        let popup = surface(application.as_ref(), &monitor, "tessel-dock-applications", Layer::Overlay, true);
        popup.add_css_class(&format!("{}-applications", host.popup_class()));
        install_app_menu_pin_style(Some(&WidgetExt::display(&popup)));
        // Layer surfaces cannot observe clicks outside their own input region.
        // Temporary transparent surfaces catch dismissal clicks on every output.
        // Map them first so the actual menu remains above them.
        let display = monitor.display();
        for each in popup::monitors(&display) {
            let backdrop = surface(application.as_ref(), &each, "tessel-dock-menu-dismiss", Layer::Overlay, false);
            backdrop.set_resizable(true);
            backdrop.set_child(Some(&popup::transparent_area()));
            for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
                backdrop.set_anchor(edge, true);
            }
            // Close on release so the rest of the click cannot reach a window
            // underneath the dismissed surface.
            let gesture = gtk::GestureClick::new();
            gesture.set_button(0);
            let menu = self.this.clone();
            gesture.connect_released(move |gesture, _n, _x, _y| {
                if let Some(menu) = menu.upgrade() {
                    if menu.dismiss() {
                        gesture.set_state(gtk::EventSequenceState::Claimed);
                    }
                }
            });
            backdrop.add_controller(gesture);
            self.backdrops.borrow_mut().push(backdrop.clone());
            backdrop.set_visible(true);
        }
        // ON_DEMAND waits for a click inside the menu before giving it keys.
        // This focus exists only for the lifetime of the open menu.
        popup.set_keyboard_mode(KeyboardMode::Exclusive);
        let layout = if host.start_menu() { start::layout(self, &host, &popup) } else { self.categories_layout(&host, &popup) };
        let Layout { widgets, category_rows, search_at_bottom, fit } = layout;
        let MenuWidgets { content, search, categories, .. } = widgets.clone();
        let state = Rc::new(MenuState {
            widgets,
            menu: self.this.clone(),
            category_rows,
            search_at_bottom,
            // Every open starts on Favorites (no category is remembered).
            selected_category: RefCell::new(Some(FAVORITES_CATEGORY.to_owned())),
            first_result: RefCell::new(None),
            last_query: RefCell::new(None),
            shown_lists: RefCell::new((Vec::new(), Vec::new())),
            changing: Cell::new(false),
            keep_scroll: Cell::new(None),
        });
        *self.state.borrow_mut() = Some(state.clone());
        host.set_popup_blur(&popup, true);

        let weak = Rc::downgrade(&state);
        let on_category = move |row: Option<&gtk::ListBoxRow>| {
            if let (Some(state), Some(row)) = (weak.upgrade(), row) {
                state.select_category(row);
            }
        };
        let selected = on_category.clone();
        categories.connect_row_selected(move |_list, row| selected(row));
        categories.connect_row_activated(move |_list, row| on_category(Some(row)));
        for tiles in state.tile_boxes() {
            let weak = Rc::downgrade(&state);
            tiles.connect_child_activated(move |_list, child| {
                if let Some(state) = weak.upgrade() {
                    state.launch(Some(child.upcast_ref()));
                }
            });
        }
        // Clearing a query while choosing a category updates immediately.
        // Ignore SearchEntry's later notification for that same text so it
        // cannot replace an app tile while the user is clicking it.
        let weak = Rc::downgrade(&state);
        search.connect_search_changed(move |search| {
            if let Some(state) = weak.upgrade() {
                let text = tessel_core::pyjson::py_strip(&search.text()).to_owned();
                if state.last_query.borrow().as_deref() != Some(text.as_str()) {
                    state.populate();
                }
            }
        });
        let weak = Rc::downgrade(&state);
        search.connect_activate(move |_| {
            if let Some(state) = weak.upgrade() {
                let row = state.selected_result();
                state.launch(row.as_ref().map(|r| r.upcast_ref()));
            }
        });
        let weak = Rc::downgrade(&state);
        keys(&search, move |_widget, key| weak.upgrade().is_some_and(|state| state.search_key(key)));
        let menu = self.this.clone();
        search.connect_stop_search(move |_| {
            if let Some(menu) = menu.upgrade() {
                menu.dismiss();
            }
        });
        popup.set_child(Some(&content));
        fit();
        let menu = self.this.clone();
        keys(&popup, move |_widget, key| {
            key == gdk::Key::Escape && menu.upgrade().is_some_and(|menu| menu.dismiss())
        });
        let menu = self.this.clone();
        popup.connect_is_active_notify(move |popup| {
            let (menu, popup) = (menu.clone(), popup.clone());
            glib::idle_add_local_once(move || {
                if let Some(menu) = menu.upgrade() {
                    menu.dismiss_unfocused(&popup);
                }
            });
        });
        let menu = self.this.clone();
        popup.connect_close_request(move |_| {
            if let Some(menu) = menu.upgrade() {
                menu.dismiss();
            }
            glib::Propagation::Stop
        });
        state.populate();
        content.set_visible(true);
        position_popup(&*host, &popup, &PopupAnchor::Menu);
        popup.set_visible(true);
        blur_after_first_layout(self.host.clone(), &popup);
        search.grab_focus();
    }

    /// The menu with categories (`app_menu_style` "categories", the default).
    fn categories_layout(&self, host: &Rc<dyn MenuHost>, popup: &gtk::Window) -> Layout {
        let content = gtk::Box::new(gtk::Orientation::Vertical, 14);
        content.add_css_class("tessel-dock-popup");
        content.add_css_class("tessel-dock-app-menu");
        let header = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        header.add_css_class("tessel-dock-app-menu-header");
        let title = gtk::Label::builder().label(tr!("Applications")).xalign(0.0).build();
        title.add_css_class("tessel-dock-title");
        pack(&header, &title, true);
        let count = gtk::Label::new(None);
        count.add_css_class("tessel-dock-subtitle");
        pack(&header, &count, false);
        let settings = gtk::Button::from_icon_name("emblem-system-symbolic");
        settings.add_css_class("tessel-dock-app-menu-settings");
        settings.set_tooltip_text(Some(&tr!("Dock settings")));
        accessible_name(&settings, &tr!("Dock settings"));
        let weak_host = self.host.clone();
        settings.connect_clicked(move |_| {
            if let Some(host) = weak_host.upgrade() {
                host.show_settings();
            }
        });
        header.append(&settings);
        pack(&content, &header, false);
        let search = gtk::SearchEntry::builder().placeholder_text(tr!("Search all applications")).build();
        // The search field sits on the side of the menu nearer the screen edge.
        let search_at_bottom = host.popup_placement(&PopupAnchor::Menu).edge == "bottom";
        let scroll = gtk::ScrolledWindow::new();
        scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        // Leave space for the dock, header and search on smaller screens.
        // Keep long names ellipsized inside this width instead of enlarging it.
        let metrics = host.menu_metrics();
        let available = available_width(&metrics);
        let chrome = side_chrome(&content);
        let body = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        // Tiles, icons and the height follow the text size.
        let scale = menu_text_scale(&content);
        let side_width = scaled(CATEGORY_SIDE_WIDTH, scale);
        let (body_width, body_height, columns) = app_menu_size(&metrics, available, chrome, side_width, scale);
        body.set_size_request(body_width, body_height);
        let category_scroll = gtk::ScrolledWindow::new();
        category_scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        category_scroll.set_size_request(side_width, -1);
        let categories = gtk::ListBox::new();
        categories.add_css_class("tessel-dock-app-categories");
        categories.set_selection_mode(gtk::SelectionMode::Single);
        categories.set_activate_on_single_click(true);
        accessible_name(&categories, &tr!("Application categories"));
        let favorites_icon = MENU_CATEGORY_ICONS.iter().find(|(id, _)| *id == FAVORITES_CATEGORY).map_or("starred-symbolic", |(_, icon)| *icon);
        let mut entries: Vec<(Option<String>, String, String)> = vec![
            (Some(FAVORITES_CATEGORY.to_owned()), tr!("Favorites"), favorites_icon.to_owned()),
            (None, tr!("All Applications"), "view-app-grid-symbolic".into()),
        ];
        let catalog = host.catalog();
        entries.extend(catalog.borrow().menu_categories().into_iter().map(|category| {
            let icon = MENU_CATEGORY_ICONS.iter().find(|(id, _)| *id == category.id).map(|(_, icon)| *icon).unwrap_or(category.icon);
            (Some(category.id.to_owned()), tessel_core::i18n::translate(category.name), icon.to_owned())
        }));
        let mut category_rows = Vec::new();
        for (id, name, icon) in entries {
            let row = gtk::ListBoxRow::new();
            unsafe { row.set_data(CATEGORY_ID, id.clone()) };
            row.set_tooltip_text(Some(&name));
            accessible_name(&row, &name);
            let line = gtk::Box::new(gtk::Orientation::Horizontal, 10);
            line.append(&named_image(&icon, 18));
            let label = gtk::Label::builder().label(&name).xalign(0.0).hexpand(true).build();
            label.set_ellipsize(pango::EllipsizeMode::End);
            line.append(&label);
            row.set_child(Some(&line));
            categories.append(&row);
            category_rows.push((id, row, name));
        }
        // The categories fill the column; the session actions are a row of
        // icons along the menu's bottom (`session_footer()`).
        let side = gtk::Box::new(gtk::Orientation::Vertical, 8);
        let category_list = gtk::ScrolledWindow::new();
        category_list.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Never);
        category_list.set_vexpand(true);
        category_list.set_child(Some(&categories));
        side.append(&category_list);
        let (footer, session) = self.session_footer(host);
        category_scroll.set_child(Some(&side));
        body.append(&category_scroll);
        body.append(&gtk::Separator::new(gtk::Orientation::Vertical));
        let browser = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(8).hexpand(true).build();
        let section = gtk::Label::builder().label(tr!("Favorites")).xalign(0.0).build();
        section.add_css_class("tessel-dock-app-section");
        browser.append(&section);
        body.append(&browser);
        let listing = gtk::FlowBox::new();
        listing.set_homogeneous(true);
        listing.set_min_children_per_line(columns as u32);
        listing.set_max_children_per_line(columns as u32);
        listing.set_column_spacing(MENU_TILE_SPACING as u32);
        listing.set_row_spacing(MENU_TILE_SPACING as u32);
        listing.set_selection_mode(gtk::SelectionMode::Single);
        listing.set_activate_on_single_click(true);
        // Results always read top to bottom from A, so the menu opens on the
        // first applications even before any scroll adjustment is applied.
        listing.set_valign(gtk::Align::Start);
        scroll.set_child(Some(&listing));
        let results = gtk::Stack::new();
        results.set_vexpand(true);
        results.add_named(&scroll, Some("applications"));
        results.add_named(&no_results(), Some("empty"));
        // Favorites with nothing pinned yet: how to add some.
        let no_favorites = gtk::Box::new(gtk::Orientation::Vertical, 10);
        no_favorites.set_halign(gtk::Align::Center);
        no_favorites.set_valign(gtk::Align::Center);
        pack(&no_favorites, &named_image("starred-symbolic", 32), false);
        pack(&no_favorites, &gtk::Label::new(Some(&tr!("No favorites yet"))), false);
        let hint = gtk::Label::builder().label(tr!("Click the star on an application to add it here.")).wrap(true).justify(gtk::Justification::Center).max_width_chars(48).build();
        hint.add_css_class("tessel-dock-subtitle");
        pack(&no_favorites, &hint, false);
        results.add_named(&no_favorites, Some("favorites-empty"));
        // Most-launched applications, shown only while browsing everything.
        let frequent = gtk::Box::new(gtk::Orientation::Vertical, 4);
        frequent.add_css_class("tessel-dock-app-frequent");
        let frequent_title = gtk::Label::builder().label(tr!("Frequent")).xalign(0.0).build();
        frequent_title.add_css_class("tessel-dock-app-section");
        // A single row of buttons: Tab reaches each, Enter/click launches.
        let frequent_list = gtk::Box::builder().spacing(MENU_TILE_SPACING).homogeneous(true).build();
        frequent_list.add_css_class("tessel-dock-app-frequent-list");
        accessible_name(&frequent_list, &tr!("Frequent"));
        frequent.append(&frequent_title);
        frequent.append(&frequent_list);
        frequent.set_visible(false);
        if !search_at_bottom {
            pack(&content, &search, false);
        }
        browser.append(&frequent);
        browser.append(&results);
        pack(&content, &body, true);
        // The session row runs along the bottom; on a bottom dock the search
        // stays the nearest the dock, under it.
        pack(&content, &footer, false);
        if search_at_bottom {
            pack(&content, &search, false);
        }
        listing.set_vadjustment(&scroll.vadjustment());

        let widgets = MenuWidgets {
            popup: popup.clone(), content, header, count, settings, search, categories: categories.clone(), session: session.clone(),
            section, listing, start: None, scroll, results, frequent, frequent_list, columns, icon_size: scaled(MENU_ICON_SIZE, scale),
        };
        // Once in its window: room for the session row under the body.
        let fit = {
            let (body, footer) = (body.clone(), footer.clone());
            move || {
                if footer.get_visible() {
                    let row = footer.measure(gtk::Orientation::Vertical, -1).1 + 14;
                    body.set_size_request(body_width, body_height_with_footer(&metrics, body_height, row));
                }
            }
        };
        Layout { widgets, category_rows, search_at_bottom, fit: Box::new(fit) }
    }

    /// The bottom row of the categories menu: who is signed in, then the
    /// session actions as icons whose tooltips carry their names and details.
    /// Returns the row and the box of the actions (hidden without them).
    fn session_footer(&self, host: &Rc<dyn MenuHost>) -> (gtk::Box, gtk::Box) {
        let footer = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        footer.add_css_class("tessel-dock-app-menu-session");
        footer.add_css_class("tessel-dock-app-menu-footer");
        let avatar = named_image("avatar-default-symbolic", 20);
        avatar.set_margin_start(8);
        footer.append(&avatar);
        let user = gtk::Label::builder().label(host.user_name()).xalign(0.0).hexpand(true).build();
        user.set_ellipsize(pango::EllipsizeMode::End);
        user.add_css_class("tessel-dock-start-user");
        footer.append(&user);
        let session = gtk::Box::new(gtk::Orientation::Horizontal, 2);
        session.set_visible(host.session_buttons());
        if host.session_buttons() {
            for (action, title, icon, detail) in SESSION_ACTIONS {
                let button = start::footer_button(icon, &tr!(title), &tr!(detail));
                session.append(&button);
                if action == "system_info" {
                    let separator = gtk::Separator::new(gtk::Orientation::Vertical);
                    separator.add_css_class("tessel-dock-app-menu-session-separator");
                    session.append(&separator);
                }
                self.connect_session_button(host, &button, action);
            }
        }
        footer.append(&session);
        // Nothing to show: no session actions and the user is in the header's count anyway.
        footer.set_visible(host.session_buttons());
        (footer, session)
    }

    /// A click on a session button closes the menu and runs its action;
    /// Switch User stays hidden until it is known to work here.
    fn connect_session_button(&self, host: &Rc<dyn MenuHost>, button: &gtk::Button, action: &'static str) {
        let (menu, weak_host) = (self.this.clone(), self.host.clone());
        button.connect_clicked(move |_| {
            if let Some(menu) = menu.upgrade() {
                menu.close();
            }
            if let Some(host) = weak_host.upgrade() {
                host.session_action(action);
            }
        });
        if action == "switch_user" {
            button.set_visible(false);
            let weak = button.downgrade();
            host.can_switch_user(Box::new(move |possible| {
                if let Some(button) = weak.upgrade() {
                    button.set_visible(possible);
                }
            }));
        }
    }

    /// A star click (or the tile menu's Favorites row): the menu stays open
    /// where it was; an unstarred favorite leaves the Favorites grid. The
    /// dock's pins stay as they are.
    fn favorite_from_menu(&self, desktop_id: &str, state: &Rc<MenuState>) {
        self.change_list(desktop_id, state, |host, id| host.toggle_favorite(id));
    }

    /// `pin_from_menu(desktop_id, refresh)`: the tile menu's Pin to dock /
    /// Unpin from dock. Favorites stay as they are.
    fn pin_from_menu(&self, desktop_id: &str, state: &Rc<MenuState>) {
        self.change_list(desktop_id, state, |host, id| host.toggle_pin(id));
    }

    fn change_list(&self, desktop_id: &str, state: &Rc<MenuState>, change: impl FnOnce(&dyn MenuHost, &str)) {
        if let Some(host) = self.host.upgrade() {
            state.changing.set(true);
            change(&*host, desktop_id);
            state.changing.set(false);
        }
        state.refresh_keeping_place(Some(desktop_id));
    }

    /// `_menu_drag_source(row, desktop_id)`: menu tiles can be dragged onto the dock.
    fn menu_drag_source(&self, widget: &impl IsA<gtk::Widget>, desktop_id: &str) {
        let source = gtk::DragSource::new();
        source.set_actions(gdk::DragAction::COPY);
        let id = desktop_id.to_owned();
        source.connect_prepare(move |_s, _x, _y| Some(drag::drag_content(&id)));
        let menu = self.this.clone();
        source.connect_drag_begin(move |_s, _d| {
            if let Some(menu) = menu.upgrade() {
                menu.drag_began();
            }
        });
        let menu = self.this.clone();
        source.connect_drag_end(move |_s, _d, _delete| {
            if let Some(menu) = menu.upgrade() {
                menu.drag_ended();
            }
        });
        widget.add_controller(source);
    }

    /// `_menu_drag_began`: let the dock underneath receive the drop (the
    /// dismissal backdrops sit above every dock surface while the menu is open).
    pub fn drag_began(&self) {
        self.dragging.set(true);
        for backdrop in self.backdrops.borrow().iter() {
            backdrop.set_visible(false);
        }
        if let Some(host) = self.host.upgrade() {
            host.enter_all("drag");
        }
    }

    /// `_menu_drag_ended`.
    pub fn drag_ended(&self) {
        self.dragging.set(false);
        if let Some(host) = self.host.upgrade() {
            host.leave_all("drag");
        }
        let menu = self.this.clone();
        glib::idle_add_local_once(move || {
            if let Some(menu) = menu.upgrade() {
                if menu.host.upgrade().is_some_and(|h| !h.destroyed()) {
                    menu.close();
                }
            }
        });
    }
}

impl MenuState {
    fn host(&self) -> Option<(Rc<AppMenu>, Rc<dyn MenuHost>)> {
        let menu = self.menu.upgrade()?;
        let host = menu.host.upgrade()?;
        Some((menu, host))
    }

    fn is_current(&self, menu: &AppMenu) -> bool {
        menu.window().as_ref() == Some(&self.widgets.popup)
    }

    fn selected_result(&self) -> Option<gtk::FlowBoxChild> {
        self.tile_boxes().iter().find_map(|tiles| tiles.selected_children().into_iter().next()).or_else(|| self.first_result.borrow().clone())
    }

    /// The boxes of application tiles, in reading order: the Start menu's
    /// pinned grid, then the listing.
    fn tile_boxes(&self) -> Vec<gtk::FlowBox> {
        let pinned = self.widgets.start.as_ref().map(|start| start.pinned.clone());
        pinned.into_iter().chain([self.widgets.listing.clone()]).collect()
    }

    /// Select a tile (and no other) and give it the keyboard.
    fn focus_tile(&self, tile: &gtk::FlowBoxChild) {
        for tiles in self.tile_boxes() {
            if tile.parent().as_ref() == Some(tiles.upcast_ref()) {
                tiles.select_child(tile);
            } else {
                tiles.unselect_all();
            }
        }
        tile.grab_focus();
    }

    /// Rebuild the results (stars, Favorites) where the user is: the same
    /// scroll position, and keyboard focus that was in the grid moves to the
    /// star of the tile now at the clicked tile's place (the next favorite
    /// after an unstarred one), or to the search when no tile is left.
    fn refresh_keeping_place(self: &Rc<Self>, clicked: Option<&str>) {
        let w = &self.widgets;
        let focus = GtkWindowExt::focus(&w.popup);
        // The Start menu's pinned grid when the focus is there, else the listing.
        let tile_box = self.tile_boxes().into_iter().find(|tiles| focus.as_ref().is_some_and(|f| f.is_ancestor(tiles))).unwrap_or_else(|| w.listing.clone());
        let app_tiles = || -> Vec<gtk::Widget> { children(&tile_box).into_iter().filter(|c| desktop_id(c).is_some()).collect() };
        let cells = app_tiles();
        let focused_cell = focus.as_ref().and_then(|f| cells.iter().position(|c| f == c || f.is_ancestor(c)));
        let index = clicked.and_then(|id| cells.iter().position(|c| desktop_id(c).as_deref() == Some(id))).or(focused_cell);
        self.keep_scroll.set(Some(w.scroll.vadjustment().value()));
        self.populate();
        let (Some(_), Some(index)) = (focused_cell, index) else { return };
        let tiles = app_tiles();
        match tiles.get(index.min(tiles.len().saturating_sub(1))) {
            Some(tile) => {
                match pin_button(tile) {
                    Some(pin) => pin.grab_focus(),
                    None => tile.grab_focus(),
                };
            }
            None => {
                w.search.grab_focus();
            }
        }
    }

    fn select_category(self: &Rc<Self>, row: &gtk::ListBoxRow) {
        let Some(id) = category_id(row) else { return };
        let searching = !tessel_core::pyjson::py_strip(&self.widgets.search.text()).is_empty();
        if id == *self.selected_category.borrow() && !searching {
            return;
        }
        *self.selected_category.borrow_mut() = id;
        self.widgets.search.set_text("");
        self.populate();
    }

    /// `launch(_list, row)`.
    fn launch(&self, row: Option<&gtk::Widget>) {
        let Some(ident) = row.and_then(desktop_id) else { return };
        let Some((menu, host)) = self.host() else { return };
        let context: Rc<dyn LaunchContext> = Rc::new(popup::launch_context(&WidgetExt::display(&self.widgets.popup)));
        host.launch(&ident, context);
        menu.close();
    }

    /// `search_key`: toward the results selects the current (or first) result.
    fn search_key(&self, key: gdk::Key) -> bool {
        let name = key_name(key);
        let toward_results: &[&str] = if self.search_at_bottom { &["Up", "KP_Up"] } else { &["Down", "KP_Down"] };
        if toward_results.contains(&name.as_str()) && self.first_result.borrow().is_some() {
            if let Some(row) = self.selected_result() {
                self.focus_tile(&row);
            }
            return true;
        }
        false
    }

    /// `grid_key(row, event)`: arrows move between applications; Tab still
    /// reaches each tile's pin button without turning Enter on that button
    /// into a launch.
    fn grid_key(&self, row: &gtk::Widget, key: gdk::Key) -> bool {
        if GtkWindowExt::focus(&self.widgets.popup).as_ref() != Some(row) {
            return false;
        }
        let name = key_name(key);
        if matches!(name.as_str(), "Return" | "KP_Enter" | "space") {
            self.launch(Some(row));
            return true;
        }
        let Some(direction) = logic::arrow_direction(&name) else { return false };
        if let Some(start) = &self.widgets.start {
            self.move_in_start(start, row, direction);
            return true;
        }
        let cells = children(&self.widgets.listing);
        let has_app: Vec<bool> = cells.iter().map(|c| desktop_id(c).is_some()).collect();
        let index = row.downcast_ref::<gtk::FlowBoxChild>().map(|c| c.index()).unwrap_or(0).max(0) as usize;
        match grid_move(index, self.widgets.columns as usize, &has_app, direction, self.search_at_bottom) {
            GridMove::Search => {
                self.widgets.search.grab_focus();
            }
            GridMove::Select(target) => {
                if let Some(child) = cells[target].downcast_ref::<gtk::FlowBoxChild>() {
                    self.focus_tile(child);
                }
            }
            GridMove::Stay => {}
        }
        true
    }

    /// A tile's face: the icon above the name (two lines at most) and, in
    /// the grid, the description (two muted lines) under it.
    fn entry_content(entry: &AppEntry, monitor: &gdk::Monitor, icon_size: i32, description: bool) -> gtk::Box {
        let tile = gtk::Box::new(gtk::Orientation::Vertical, 4);
        tile.add_css_class("tessel-dock-app-tile");
        tile.set_valign(gtk::Align::Start);
        let icon = menu_icon_image(entry.icon.as_ref(), icon_size, monitor);
        icon.set_halign(gtk::Align::Center);
        icon.set_margin_bottom(4);
        tile.append(&icon);
        let label = tile_label(&entry.name, 12);
        label.add_css_class("tessel-dock-app-name");
        tile.append(&label);
        if description && !entry.description.is_empty() {
            let detail = tile_label(&entry.description, 16);
            detail.add_css_class("tessel-dock-app-description");
            tile.append(&detail);
        }
        tile
    }

    /// `populate()`.
    fn populate(self: &Rc<Self>) {
        let Some((menu, host)) = self.host() else { return };
        let w = &self.widgets;
        *self.first_result.borrow_mut() = None;
        for child in children(&w.listing) {
            w.listing.remove(&child);
        }
        let query = tessel_core::pyjson::py_strip(&w.search.text()).to_owned();
        *self.last_query.borrow_mut() = Some(query.clone());
        if let Some(start) = &self.widgets.start {
            self.populate_start(start, &menu, &host, &query);
            self.restore_scroll(&menu);
            return;
        }
        let catalog = host.catalog();
        let selected = self.selected_category.borrow().clone();
        let favorite_list = host.favorites();
        *self.shown_lists.borrow_mut() = (host.pins(), favorite_list.clone());
        // Stars follow the Favorites, resolved as the dock resolves its pins.
        let starred = favorite_apps(&catalog.borrow(), &favorite_list);
        let starred_ids: Vec<String> = starred.iter().map(|e| e.id.clone()).collect();
        let favorites = selected.as_deref() == Some(FAVORITES_CATEGORY);
        let entries = if !query.is_empty() {
            let entries = catalog.borrow().search(&query);
            w.categories.unselect_all();
            w.section.set_text(&tr!("Search results"));
            entries
        } else {
            let entries = if favorites { starred } else { catalog.borrow().apps_in_category(selected.as_deref()) };
            if let Some((_, row, name)) = self.category_rows.iter().find(|(id, _, _)| *id == selected) {
                w.categories.select_row(Some(row));
                w.section.set_text(name);
            }
            entries
        };
        w.count.set_text(&count_text(entries.len()));
        for child in children(&w.frequent_list) {
            w.frequent_list.remove(&child);
        }
        let columns = w.columns as usize;
        let monitor = host.monitor();
        let common = match host.launch_history() {
            Some(history) if query.is_empty() && selected.is_none() => history.borrow().frequent(&catalog.borrow(), columns),
            _ => Vec::new(),
        };
        for entry in &common {
            let tile = gtk::Button::new();
            tile.add_css_class("tessel-dock-app-frequent-tile");
            set_desktop_id(&tile, &entry.id);
            tile.set_tooltip_text(Some(&entry.name));
            accessible_name(&tile, &entry.name);
            tile.set_child(Some(&Self::entry_content(entry, &monitor, w.icon_size, false)));
            menu.menu_drag_source(&tile, &entry.id);
            tile_menu_gesture(&menu, &tile, &entry.id);
            let weak = Rc::downgrade(self);
            tile.connect_clicked(move |button| {
                if let Some(state) = weak.upgrade() {
                    state.launch(Some(button.upcast_ref()));
                }
            });
            w.frequent_list.append(&tile);
        }
        // Keep tiles the width of one grid column.
        let target = if common.is_empty() { 0 } else { columns };
        for _ in common.len()..target {
            let spacer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            spacer.set_can_target(false);
            w.frequent_list.append(&spacer);
        }
        w.frequent.set_visible(!common.is_empty());
        for (index, cell) in grid_cells(&entries, columns).into_iter().enumerate() {
            let row = gtk::FlowBoxChild::new();
            let Some(entry) = cell else {
                row.set_sensitive(false);
                row.set_focusable(false);
                row.set_can_focus(false);
                row.add_css_class("tessel-dock-empty-cell");
                w.listing.append(&row);
                continue;
            };
            let face = Self::entry_content(&entry, &monitor, w.icon_size, true);
            // The Favorites star sits in the tile's top corner, beside the icon.
            self.fill_tile(&menu, &row, &entry, &face, starred_ids.contains(&entry.id), gtk::Align::Start);
            if index == 0 {
                *self.first_result.borrow_mut() = Some(row.clone());
            }
            w.listing.append(&row);
        }
        w.listing.unselect_all();
        w.listing.set_visible(true);
        let page = match () {
            _ if !entries.is_empty() => "applications",
            _ if favorites && query.is_empty() => "favorites-empty",
            _ => "empty",
        };
        w.results.set_visible_child_name(page);
        self.restore_scroll(&menu);
    }

    /// An application's tile: `face` with the Favorites star over its end
    /// (at `star`), the keys, the drag onto the dock and the right-click menu.
    /// The star keeps the `tessel-dock-app-pin` / `pinned` style classes.
    fn fill_tile(self: &Rc<Self>, menu: &Rc<AppMenu>, row: &gtk::FlowBoxChild, entry: &AppEntry, face: &gtk::Box, favorite: bool, star: gtk::Align) {
        set_desktop_id(row, &entry.id);
        let weak = Rc::downgrade(self);
        keys(row, move |row, key| weak.upgrade().is_some_and(|state| state.grid_key(row, key)));
        row.set_tooltip_text(Some(&tile_tooltip(entry)));
        let line = gtk::Overlay::new();
        line.set_child(Some(face));
        let pin = gtk::Button::from_icon_name(if favorite { "starred-symbolic" } else { "non-starred-symbolic" });
        pin.add_css_class("tessel-dock-app-pin");
        toggle_class(&pin, "pinned", favorite);
        let action = if favorite { tr!("Remove from Favorites") } else { tr!("Add to Favorites") };
        pin.set_tooltip_text(Some(&action));
        accessible_name(&pin, &format!("{action}: {}", entry.name));
        let (weak, key) = (Rc::downgrade(self), entry.id.clone());
        pin.connect_clicked(move |_| {
            if let Some(state) = weak.upgrade() {
                if let Some(menu) = state.menu.upgrade() {
                    menu.favorite_from_menu(&key, &state);
                }
            }
        });
        pin.set_halign(gtk::Align::End);
        pin.set_valign(star);
        line.add_overlay(&pin);
        row.set_child(Some(&line));
        menu.menu_drag_source(row, &entry.id);
        tile_menu_gesture(&menu, row, &entry.id);
    }

    /// Back to the first applications, or to where a star click was.
    fn restore_scroll(self: &Rc<Self>, menu: &Rc<AppMenu>) {
        let keep = self.keep_scroll.take();
        let (weak, menu) = (Rc::downgrade(self), Rc::downgrade(menu));
        glib::idle_add_local_once(move || {
            if let (Some(state), Some(menu)) = (weak.upgrade(), menu.upgrade()) {
                if state.is_current(&menu) {
                    let adjustment = state.widgets.scroll.vadjustment();
                    adjustment.set_value(keep.unwrap_or(adjustment.lower()));
                }
            }
        });
    }
}

/// Issue #65: the blur region must arrive with the menu's first buffer. The
/// blur binding measures the menu when it is mapped, but GTK maps a window
/// before its first allocation, so that region was a stray 34×18 px box and
/// the real one followed only with the blur binding's next 200 ms poll: the
/// menu showed unblurred for 0.1–0.2 s (more on a slow first frame). GTK
/// allocates the window in the frame clock's layout phase and draws and
/// commits it in the paint phase of the same frame, so measuring again right
/// after that first layout puts the right region into the first commit.
fn blur_after_first_layout(host: Weak<dyn MenuHost>, popup: &gtk::Window) {
    let Some(clock) = popup.frame_clock() else { return };
    let handler: Rc<RefCell<Option<glib::SignalHandlerId>>> = Rc::default();
    let (weak, slot) = (popup.downgrade(), handler.clone());
    // Connected after GDK's and GTK's own layout handlers, so this runs once
    // the window has its size for this frame and before it is drawn.
    let id = clock.connect_layout(move |clock| {
        let Some(popup) = weak.upgrade().filter(|popup| popup.is_mapped()) else {
            if let Some(id) = slot.take() {
                clock.disconnect(id);
            }
            return;
        };
        if popup.width() <= 0 || popup.height() <= 0 {
            return;
        }
        if let Some(id) = slot.take() {
            clock.disconnect(id);
        }
        if let Some(host) = host.upgrade() {
            host.set_popup_blur(&popup, true);
        }
    });
    handler.replace(Some(id));
}

/// A secondary click on a tile opens its menu ([`AppMenu::open_tile_menu`]).
fn tile_menu_gesture(menu: &Rc<AppMenu>, tile: &impl IsA<gtk::Widget>, desktop_id: &str) {
    let gesture = gtk::GestureClick::new();
    gesture.set_button(3);
    let (weak, id) = (Rc::downgrade(menu), desktop_id.to_owned());
    gesture.connect_pressed(move |gesture, _, _, _| {
        gesture.set_state(gtk::EventSequenceState::Claimed);
        if let (Some(menu), Some(widget)) = (weak.upgrade(), gesture.widget()) {
            menu.open_tile_menu(&widget, &id);
        }
    });
    tile.add_controller(gesture);
}

/// Port of test_app_popup_style.py: application-menu/preview transparency
/// stays independent of panel styling (CSS from `appearance::style`).
#[cfg(test)]
mod popup_style_tests {
    use crate::appearance::style::{background_css, popup_css, BackgroundRequest};
    use tessel_gtk::palette::color_palette;

    fn popup(dark: bool, wallpaper: Option<[u8; 3]>, transparency: i64, frosted: bool, rounded: bool, strength: i64) -> String {
        popup_css("test", dark, wallpaper, transparency, frosted, rounded, strength, None).unwrap()
    }

    #[test]
    fn background_alpha_changes_without_fading_content_or_styling_panel() {
        for dark in [false, true] {
            let colors = color_palette(dark, Some([80, 130, 200]));
            let join = |c: [u8; 3]| c.iter().map(|v| v.to_string()).collect::<Vec<_>>().join(", ");
            let (background, foreground) = (join(colors.background), join(colors.foreground));
            // Light surfaces stay at least 85% opaque over dark wallpapers.
            for (amount, alpha) in [(0, "1.000"), (50, if dark { "0.500" } else { "0.850" }), (100, if dark { "0.000" } else { "0.850" })] {
                let css = popup(dark, Some([80, 130, 200]), amount, false, true, 50);
                assert!(css.contains(&format!("background-color: rgba({background}, {alpha});")), "{dark} {amount}");
                assert!(css.contains(&format!("color: rgb({foreground});")));
                assert!(css.contains("popover.test.tessel-dock-context-menu { background-image: none; background-color: transparent;"));
                assert!(!css.contains("opacity:"));
                assert!(!css.contains(".tessel-dock-panel"));
            }
            assert_eq!(popup(dark, None, 0, false, true, 50), popup_css("test", dark, None, 0, false, true, 50, None).unwrap());
        }
    }

    #[test]
    fn frosted_popup_and_corners_are_independent_of_dock() {
        for dark in [false, true] {
            for rounded in [false, true] {
                let css = popup(dark, None, 0, true, rounded, 100);
                assert!(!css.contains("url("));
                assert!(css.contains("background-color: transparent;"));
                assert!(css.contains("1.000)"));
                assert!(css.contains(&format!("border-radius: {}px;", if rounded { tessel_core::look::CORNER_RADIUS } else { 0 })));
                assert!(!css.contains("opacity:"));
                assert!(!css.contains(".tessel-dock-panel"));
                assert!(css.contains("popover.test.tessel-dock-context-menu { background-image: none; background-color: transparent;"));
            }
        }
    }

    fn panel(request: BackgroundRequest) -> String {
        background_css(true, &request).unwrap()
    }

    #[test]
    fn edge_squared_bar_keeps_requested_workspace_corners() {
        let css = panel(BackgroundRequest { rounded_corners: false, inner_rounded_corners: Some(true), ..Default::default() });
        assert!(css.contains("border-radius: 0px;"));
        assert!(css.contains("button.tessel-dock-workspace { border-radius: 8px; }"));
        let css = panel(BackgroundRequest { rounded_corners: true, inner_rounded_corners: Some(false), ..Default::default() });
        assert!(css.contains("button.tessel-dock-workspace { border-radius: 0px; }"));
        assert!(panel(BackgroundRequest::default()).contains("button.tessel-dock-workspace { border-radius: 8px; }"));
    }

    #[test]
    fn dock_shine_is_a_top_highlight_beside_bar_borders() {
        assert!(panel(BackgroundRequest::default()).contains("box-shadow: none;"));
        let shine = panel(BackgroundRequest { shine: true, ..Default::default() });
        assert!(shine.contains("inset 0 1px 0 0 rgba(255, 255, 255, 0.16)"));
        let both = panel(BackgroundRequest { shine: true, border_sides: vec!["bottom".into()], ..Default::default() });
        assert!(both.contains("rgba(255, 255, 255, 0.16), inset 0px -1px"));
    }

    #[test]
    fn frosted_panel_styles_only_the_panel() {
        for dark in [false, true] {
            for rounded in [false, true] {
                let css = background_css(dark, &BackgroundRequest { transparency: 50, frosted: true, rounded_corners: rounded, ..Default::default() }).unwrap();
                assert!(!css.contains("cross-fade("));
                assert!(css.contains(if dark { "0.500)" } else { "0.850)" }));
                assert!(!css.contains("background-size:"));
                assert!(!css.contains("url("));
                assert!(css.contains(&format!("border-radius: {}px;", if rounded { tessel_core::look::CORNER_RADIUS } else { 0 })));
                assert!(!css.contains("opacity:"));
                assert!(!css.contains("window"));
                assert!(!css.contains(".tessel-dock-popup"));
                assert!(!css.contains("popover"));
            }
        }
        let missing = panel(BackgroundRequest { transparency: 100, frosted: true, ..Default::default() });
        assert!(missing.contains("background-color: rgba(0,0,0,0.000);"));
    }

    #[test]
    fn invalid_percentages_are_rejected() {
        for invalid in [-1, 101] {
            assert!(popup_css("test", true, None, invalid, false, true, 50, None).is_err());
            assert!(popup_css("test", true, None, 0, false, true, invalid, None).is_err());
            assert!(background_css(true, &BackgroundRequest { frost_strength: invalid, ..Default::default() }).is_err());
        }
    }
}
