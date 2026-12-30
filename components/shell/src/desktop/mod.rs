//! Desktop layer (tessel-shell DesktopView + the desktop half of DesktopApp).
//! OWNED BY THE DESKTOP AGENT. The application (src/app.rs) uses only the
//! `Desktops` API below; keep these signatures stable.
pub mod chooser;
pub mod config;
pub mod icon_layout;
pub mod icon_store;
pub mod launch;
pub mod menus;
pub mod settings;
pub mod thumbnails;
pub mod trash;
pub mod view;
pub mod wallpaper;
pub mod workarea;

use gio::prelude::*;
use gtk::gdk;
use gtk::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use icon_layout::{icon_area, IconSize, Point, Positions, Rect, Region};
use icon_store::{MonitorInfo, Screen, Store};
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::ops::Deref;
use std::rc::{Rc, Weak};
use crate::wallpaper_slideshow::{self, Slideshow};
use view::DesktopView;
use workarea::{Areas, WorkareaClient, WorkareaSource};

/// Milliseconds after starting mpvpaper at which the desktop grids are raised
/// over its surface again (besides once on idle), see `start_mpvpaper`.
pub const VIDEO_RAISE_DELAYS_MS: [u64; 7] = [120, 300, 700, 1500, 3000, 6000, 10000];

pub struct Desktops {
    inner: Rc<DesktopsInner>,
}

impl Deref for Desktops {
    type Target = Rc<DesktopsInner>;
    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}

impl Desktops {
    /// Created once in `startup`; nothing is shown yet.
    pub fn new(app: &gtk::Application) -> Rc<Self> {
        Rc::new(Self { inner: DesktopsInner::new(app) })
    }
    /// do_activate's desktop part (idempotent): one grid window per monitor,
    /// saved wallpaper, workarea client, monitor hotplug watching.
    pub fn start(self: &Rc<Self>) {
        self.inner.start();
    }
    /// True once the desktop windows exist (do_activate idempotence).
    pub fn started(&self) -> bool {
        !self.inner.grids.borrow().is_empty()
    }
    /// `_apply_wallpaper_to_keys` (wallpapers.json merge-write included).
    pub fn apply_wallpaper_to_keys(&self, keys: &[String], file_path: Option<&str>, mode: &str, color: &gdk::RGBA) {
        self.inner.apply_wallpaper_to_keys(keys, file_path, mode, color);
    }
    /// The wallpaper paintable currently shown on that connector (overview backdrop).
    pub fn wallpaper_paintable(&self, connector: &str) -> Option<gdk::Paintable> {
        self.inner.monitor_desktop(connector)?.background.paintable()
    }
    /// The wallpaper colour on that connector (overview backdrop when there is no image).
    pub fn wallpaper_color(&self, connector: &str) -> Option<gdk::RGBA> {
        *self.inner.monitor_desktop(connector)?.wallpaper_rgba.borrow()
    }
    /// do_shutdown's desktop part.
    pub fn shutdown(&self) {
        self.inner.shutdown();
    }
}

pub struct DesktopsInner {
    pub app: gtk::Application,
    /// Every live DesktopView (Python `app.get_windows()` filtered).
    pub views: RefCell<Vec<Rc<DesktopView>>>,
    /// `monitor_grids` == `monitor_desktops`, in insertion order.
    pub grids: RefCell<Vec<(String, Rc<DesktopView>)>>,
    pub textures: RefCell<wallpaper::TextureCache>,
    pub mpv: RefCell<wallpaper::MpvSupervisor>,
    refresh_id: RefCell<Option<glib::SourceId>>,
    workarea: RefCell<Option<Rc<dyn WorkareaSource>>>,
    workarea_refresh: RefCell<Option<glib::SourceId>>,
    icon_workareas: RefCell<Areas>,
    trash: RefCell<Option<crate::fileops::TrashWatcher>>,
    /// The desktop's Icon Size on every monitor (`_view_prefs.icon_size`).
    icon_size: Cell<IconSize>,
    /// `wallpapers.json` watch: Global Settings saves Show Trash there.
    prefs_monitor: RefCell<Option<(gio::FileMonitor, glib::SignalHandlerId)>>,
    prefs_check: RefCell<Option<glib::SourceId>>,
    /// Pictures of the files shown, for every monitor.
    pub thumbnails: thumbnails::Thumbnails,
    /// Files' Show Previews, and the watch on its preferences.
    show_previews: Cell<bool>,
    previews_monitor: RefCell<Option<(gio::FileMonitor, glib::SignalHandlerId)>>,
    /// Folder icons the dock recoloured after a wallpaper change (issue #92).
    icon_watch: RefCell<Option<tessel_gtk::icon_watch::IconThemeWatch>>,
    monitor_list: RefCell<Option<(gio::ListModel, glib::SignalHandlerId)>>,
    geometry_handlers: RefCell<Vec<(gdk::Monitor, glib::SignalHandlerId)>>,
    monitor_check: RefCell<Option<glib::SourceId>>,
    pub monitor_snapshot: RefCell<Vec<Rect>>,
    pub wallpaper_window: RefCell<Option<Rc<settings::WallpaperWindow>>>,
    /// The wallpaper slideshow, followed from `start` on.
    slideshow: RefCell<Option<Rc<Slideshow>>>,
    pub wallpaper_style: RefCell<Option<gtk::CssProvider>>,
    /// Number of BACKGROUND→BOTTOM→BACKGROUND bounces started (tests).
    pub layer_bounces: Cell<u32>,
    /// Tests: called instead of `rebuild_desktops` after a topology change.
    pub rebuild_hook: RefCell<Option<Rc<dyn Fn()>>>,
    me: RefCell<Weak<DesktopsInner>>,
}

fn connector_key(monitor: &gdk::Monitor, index: u32) -> String {
    monitor.connector().map(|c| c.to_string()).filter(|c| !c.is_empty()).unwrap_or_else(|| format!("Monitor-{}", index + 1))
}

/// The GDK monitors as icon screens (see `DesktopsInner::screens`).
pub fn screens_with(source: Option<&Rc<dyn WorkareaSource>>) -> Vec<Screen> {
    let monitors = gdk::Display::default().map(|d| crate::monitors::monitors_by_key(&d)).unwrap_or_default();
    let infos: Vec<MonitorInfo> = monitors
        .iter()
        .map(|(key, monitor)| MonitorInfo {
            connector: key.clone(),
            description: monitor.description().map(|d| d.to_string()),
            manufacturer: monitor.manufacturer().map(|d| d.to_string()),
            model: monitor.model().map(|d| d.to_string()),
        })
        .collect();
    let ids = icon_store::monitor_ids(&infos);
    let mut screens: Vec<Screen> = monitors
        .iter()
        .zip(ids)
        .map(|((key, monitor), id)| {
            let geometry = rect_of(monitor);
            let connector = monitor.connector().map(|c| c.to_string());
            let usable = match source {
                Some(s) => s.rectangle(connector.as_deref(), geometry),
                None => geometry,
            };
            Screen { id, connector: key.clone(), geometry, area: icon_area(usable) }
        })
        .collect();
    screens.sort_by_key(|s| (s.geometry.0, s.geometry.1));
    screens
}

/// The saved icons in global pixels on the monitors shown now (tests, tools).
pub fn saved_global_positions() -> Positions {
    let screens = screens_with(None);
    let store = config::load_store().unwrap_or_else(|| Store::migrate(&config::load_legacy_positions(), &screens));
    icon_store::global_points(&store, &screens)
}

fn rect_of(monitor: &gdk::Monitor) -> Rect {
    let g = monitor.geometry();
    (g.x() as i64, g.y() as i64, g.width() as i64, g.height() as i64)
}

impl DesktopsInner {
    pub fn new(app: &gtk::Application) -> Rc<Self> {
        let inner = Rc::new(Self {
            app: app.clone(),
            views: RefCell::default(),
            grids: RefCell::default(),
            textures: RefCell::default(),
            mpv: RefCell::default(),
            refresh_id: RefCell::default(),
            workarea: RefCell::default(),
            workarea_refresh: RefCell::default(),
            icon_workareas: RefCell::default(),
            trash: RefCell::default(),
            icon_size: Cell::new(IconSize::default()),
            prefs_monitor: RefCell::default(),
            prefs_check: RefCell::default(),
            thumbnails: thumbnails::Thumbnails::new(thumbnails::Config::from_env()),
            show_previews: Cell::new(thumbnails::load_show_previews()),
            previews_monitor: RefCell::default(),
            icon_watch: RefCell::default(),
            monitor_list: RefCell::default(),
            geometry_handlers: RefCell::default(),
            monitor_check: RefCell::default(),
            monitor_snapshot: RefCell::default(),
            wallpaper_window: RefCell::default(),
            slideshow: RefCell::default(),
            wallpaper_style: RefCell::default(),
            layer_bounces: Cell::new(0),
            rebuild_hook: RefCell::default(),
            me: RefCell::default(),
        });
        inner.me.replace(Rc::downgrade(&inner));
        inner.use_icon_size(config::load_icon_size());
        inner
    }

    fn weak(&self) -> Weak<Self> {
        self.me.borrow().clone()
    }

    pub fn monitors(&self) -> Vec<(String, gdk::Monitor)> {
        gdk::Display::default().map(|d| crate::monitors::monitors_by_key(&d)).unwrap_or_default()
    }

    // ---------------------------------------------------------------- start

    pub fn start(&self) {
        if !self.grids.borrow().is_empty() {
            return;
        }
        self.use_icon_size(config::load_icon_size());
        self.follow_monitors();
        for (index, (_, monitor)) in self.monitors().into_iter().enumerate() {
            self.make_grid_window(&monitor, index as u32);
        }
        if self.workarea.borrow().is_none() {
            let weak = self.weak();
            let client = WorkareaClient::new(move || if let Some(d) = weak.upgrade() { d.workareas_changed() });
            client.start();
            self.workarea.replace(Some(Rc::new(client)));
        }
        self.workareas_changed();
        self.monitor_snapshot.replace(self.snapshot_monitors());
        self.watch_monitors();
        self.watch_view_prefs();
        self.watch_previews();
        self.icon_watch.replace(gdk::Display::default().map(|display| tessel_gtk::icon_watch::IconThemeWatch::new(&display)));
        if self.slideshow.borrow().is_none() {
            let target = Rc::new(SlideshowTarget(self.weak()));
            let slideshow = Slideshow::start(wallpaper_slideshow::config_path(), wallpaper_slideshow::state_path(), target);
            self.slideshow.replace(Some(slideshow));
        }
    }

    pub fn workarea_source(&self) -> Option<Rc<dyn WorkareaSource>> {
        self.workarea.borrow().clone()
    }

    pub fn set_workarea_source(&self, source: Option<Rc<dyn WorkareaSource>>) {
        self.workarea.replace(source);
    }

    // -------------------------------------------------------------- windows

    /// A view without layer-shell setup (Python `DesktopView(app, ...)`).
    pub fn make_view(&self, monitor: &gdk::Monitor, origin: (i64, i64), is_grid: bool) -> Rc<DesktopView> {
        let me = self.me.borrow().upgrade().expect("desktops alive");
        DesktopView::new(&me, monitor, origin, is_grid)
    }

    /// `monitor_grids[conn] = view` (and `monitor_desktops`).
    pub fn register_grid(&self, key: &str, view: &Rc<DesktopView>) {
        let mut grids = self.grids.borrow_mut();
        match grids.iter_mut().find(|(k, _)| k == key) {
            Some(slot) => slot.1 = view.clone(),
            None => grids.push((key.to_owned(), view.clone())),
        }
    }

    pub fn monitor_desktop(&self, key: &str) -> Option<Rc<DesktopView>> {
        self.grids.borrow().iter().find(|(k, _)| k == key).map(|(_, v)| v.clone())
    }

    /// Live grid views (`get_windows()` DesktopViews with is_grid).
    pub fn grid_views(&self) -> Vec<Rc<DesktopView>> {
        self.views.borrow().iter().filter(|v| v.is_grid.get() && !v.closed.get()).cloned().collect()
    }

    /// `_make_grid_window`: the combined wallpaper + icon layer surface.
    pub fn make_grid_window(&self, monitor: &gdk::Monitor, index: u32) -> Rc<DesktopView> {
        let conn = connector_key(monitor, index);
        if let Some(existing) = self.monitor_desktop(&conn) {
            return existing;
        }
        let g = monitor.geometry();
        let view = self.make_view(monitor, (g.x() as i64, g.y() as i64), true);
        let label = monitor.connector().map(|c| c.to_string()).filter(|c| !c.is_empty()).unwrap_or_else(|| index.to_string());
        let window = &view.window;
        window.set_widget_name(&format!("desktop-grid-win-{label}"));
        let css = gtk::CssProvider::new();
        css.load_from_string(&format!("\n            #{} {{ background-color: transparent; }}\n            #main-overlay {{ background-color: transparent; }}\n        ", window.widget_name()));
        gtk::style_context_add_provider_for_display(&WidgetExt::display(window), &css, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
        view.style_providers.borrow_mut().push(css);
        if self.app.is_registered() {
            window.set_application(Some(&self.app));
        }
        window.init_layer_shell();
        window.set_namespace(Some(&format!("desktop-grid-{label}")));
        window.set_layer(Layer::Background);
        for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
            window.set_anchor(edge, true);
        }
        window.set_monitor(Some(monitor));
        // Also the wallpaper surface: cover reserved panel strips too.
        window.set_exclusive_zone(-1);
        window.set_keyboard_mode(KeyboardMode::OnDemand);
        window.set_focusable(true);
        window.present();
        self.register_grid(&conn, &view);
        view.load_saved_wallpaper();
        view
    }

    /// Issue #109: wallpapers saved for a monitor under another connector
    /// name move to the one it has now (before anything reads them).
    pub fn follow_monitors(&self) {
        let screens: Vec<(String, Option<String>)> = self.monitors().into_iter().filter_map(|(_, monitor)| {
            let connector = monitor.connector()?.to_string();
            let identity = monitor.description()
                .and_then(|description| tessel_core::display_identity::identity_of(&description, &connector).map(str::to_owned));
            Some((connector, identity))
        }).collect();
        if let Err(error) = config::follow_monitors_in_file(&screens) {
            eprintln!("Failed to move wallpapers to the current connectors: {error}");
        }
    }

    pub fn rebuild_desktops(&self) {
        let views = self.views.borrow().clone();
        for view in views {
            if view.is_dragging() {
                view.set_dragging(false);
                view.stop_drag_tick();
                view.hide_all_ghosts();
            }
        }
        self.follow_monitors();
        let views = self.views.borrow().clone();
        for view in views {
            view.destroy();
        }
        self.grids.borrow_mut().clear();
        for (index, (_, monitor)) in self.monitors().into_iter().enumerate() {
            self.make_grid_window(&monitor, index as u32);
        }
        self.workareas_changed();
        // A display connected just now may have an older picture saved.
        if let Some(slideshow) = self.slideshow() {
            slideshow.show_again();
        }
    }

    pub fn raise_grids_over_wallpaper(&self) {
        self.layer_bounces.set(self.layer_bounces.get() + 1);
        for view in self.grid_views() {
            if !view.window.is_layer_window() {
                continue;
            }
            view.window.set_layer(Layer::Bottom);
            // Bounce back on idle so it ends where it started.
            let weak = Rc::downgrade(&view);
            glib::idle_add_local_once(move || {
                if let Some(view) = weak.upgrade() {
                    if !view.closed.get() {
                        view.window.set_layer(Layer::Background);
                    }
                }
            });
        }
    }

    // ------------------------------------------------------------ wallpaper

    pub fn wallpaper_texture(&self, path: &str) -> Result<(gdk::Texture, wallpaper::TextureKey), String> {
        self.textures.borrow_mut().get(path)
    }

    pub fn start_mpvpaper(&self, mon_key: &str, connector: &str, path: &str, mode: &str) -> bool {
        let environment = launch::labwc_launch_environment();
        let result = self.mpv.borrow_mut().start(mon_key, connector, path, mode, &environment);
        match result {
            Ok(()) => {
                // mpvpaper's background surface is stacked over every older
                // one in that layer, and it creates it whenever its EGL and
                // output setup is done: ~150 ms on an idle machine, seconds at
                // a busy sign-in. Raise the grids over it again until well
                // after that, or the video hides the icons and takes their
                // clicks (#118).
                let weak = self.weak();
                glib::idle_add_local_once(move || if let Some(d) = weak.upgrade() { d.raise_grids_over_wallpaper() });
                for ms in VIDEO_RAISE_DELAYS_MS {
                    let weak = self.weak();
                    glib::timeout_add_local_once(std::time::Duration::from_millis(ms), move || if let Some(d) = weak.upgrade() { d.raise_grids_over_wallpaper() });
                }
                true
            }
            Err(wallpaper::StartError::Missing) => {
                view::notify(&tessel_core::tr!("Could not play the video wallpaper"), &tessel_core::tr!("The video wallpaper player (mpvpaper) is not installed."));
                false
            }
            Err(wallpaper::StartError::Spawn(error)) => {
                view::notify(&tessel_core::tr!("Could not play the video wallpaper"), &error);
                false
            }
        }
    }

    pub fn stop_mpvpaper(&self, mon_key: &str) {
        self.mpv.borrow_mut().stop(mon_key);
    }

    pub fn apply_wallpaper_to_keys(&self, keys: &[String], file_path: Option<&str>, mode: &str, color: &gdk::RGBA) {
        let monitors = self.monitors();
        for key in keys {
            let view = self.monitor_desktop(key);
            let monitor = monitors.iter().find(|(k, _)| k == key).map(|(_, m)| m.clone());
            if let (Some(view), Some(monitor)) = (view, monitor) {
                view.set_monitor_wallpaper(&monitor, file_path, Some(mode), color);
            }
        }
        if let Err(error) = config::merge_wallpapers(keys, file_path, mode, &color.to_str()) {
            eprintln!("Failed to save wallpapers: {error}");
        }
    }

    /// Show one picture on every monitor that does not show it yet, keeping
    /// each monitor's placement and colour (the slideshow, Day & Night).
    pub fn show_on_all_monitors(&self, path: &str) {
        use crate::wallpaper_schedule::{monitor_file, monitor_style};
        let saved = config::read_cfg();
        for (key, _) in self.monitors() {
            let entry = saved.get(&key);
            if monitor_file(entry) == Some(path) {
                continue;
            }
            let (mode, color) = monitor_style(entry);
            let rgba = gdk::RGBA::parse(color.as_str()).unwrap_or(gdk::RGBA::BLACK);
            self.apply_wallpaper_to_keys(&[key], Some(path), &mode, &rgba);
        }
    }

    pub fn slideshow(&self) -> Option<Rc<Slideshow>> {
        self.slideshow.borrow().clone()
    }

    /// True while the wallpaper slideshow is on.
    pub fn slideshow_on(&self) -> bool {
        self.slideshow.borrow().as_ref().is_some_and(|s| s.enabled())
    }

    /// The user chose a wallpaper: it stays.
    pub fn end_slideshow(&self) {
        if let Some(slideshow) = self.slideshow() {
            slideshow.end();
        }
    }

    // --------------------------------------------------------------- trash

    /// One watcher for every view: GVFS `trash:///` when it can be watched,
    /// else the home Trash folder (no gvfsd needed).
    pub fn trash_watcher(&self) -> crate::fileops::TrashWatcher {
        self.trash.borrow_mut().get_or_insert_with(|| crate::fileops::TrashWatcher::with_backend(Box::new(trash::DesktopTrash::new()))).clone()
    }

    pub fn trash_watcher_if_any(&self) -> Option<crate::fileops::TrashWatcher> {
        self.trash.borrow().clone()
    }

    pub fn trash_count(&self) -> u32 {
        self.trash_watcher().count().unwrap_or(0)
    }

    // ------------------------------------------------------------- refresh

    /// Folder-monitor events coalesce for 100 ms; the refresh waits while a
    /// drag or rubber band is active.
    pub fn queue_desktop_refresh(&self) {
        if self.refresh_id.borrow().is_some() {
            return;
        }
        let weak = self.weak();
        let id = glib::timeout_add_local(std::time::Duration::from_millis(100), move || match weak.upgrade() {
            Some(d) if d.refresh_desktops() => glib::ControlFlow::Continue,
            _ => glib::ControlFlow::Break,
        });
        self.refresh_id.replace(Some(id));
    }

    pub fn refresh_pending(&self) -> bool {
        self.refresh_id.borrow().is_some()
    }

    /// Returns true to retry later.
    fn refresh_desktops(&self) -> bool {
        let views = self.grid_views();
        if views.iter().any(|v| {
            let s = v.state.borrow();
            s.dragging || s.rubber_drag_active
        }) {
            return true;
        }
        self.refresh_id.replace(None);
        // The primary grid assigns new files a global position: visit it first.
        let primary = self.primary_grid();
        let mut ordered = views;
        ordered.sort_by_key(|v| !primary.as_ref().is_some_and(|p| Rc::ptr_eq(p, v)));
        for view in ordered {
            view.load_icons();
        }
        false
    }

    // ------------------------------------------------------------- geometry

    pub fn desktop_bounds(&self) -> Rect {
        let (mut min_x, mut min_y, mut max_r, mut max_b) = (1_000_000_000i64, 1_000_000_000i64, -1_000_000_000i64, -1_000_000_000i64);
        for (_, monitor) in self.monitors() {
            let (x, y, w, h) = rect_of(&monitor);
            min_x = min_x.min(x);
            min_y = min_y.min(y);
            max_r = max_r.max(x + w);
            max_b = max_b.max(y + h);
        }
        (min_x, min_y, max_r - min_x, max_b - min_y)
    }

    /// The leftmost, then topmost monitor's grid places new files.
    pub fn primary_grid(&self) -> Option<Rc<DesktopView>> {
        let mut best: Option<((i64, i64), Rc<DesktopView>)> = None;
        for (key, monitor) in self.monitors() {
            let Some(grid) = self.monitor_desktop(&key) else { continue };
            let (x, y, _, _) = rect_of(&monitor);
            if best.as_ref().map_or(true, |(t, _)| (x, y) < *t) {
                best = Some(((x, y), grid));
            }
        }
        best.map(|(_, g)| g)
    }

    pub fn icon_regions(&self) -> Vec<Region> {
        let source = self.workarea_source();
        let mut regions: Vec<Region> = self
            .monitors()
            .into_iter()
            .map(|(_, monitor)| {
                let full = rect_of(&monitor);
                let connector = monitor.connector().map(|c| c.to_string());
                let usable = match &source {
                    Some(s) => s.rectangle(connector.as_deref(), full),
                    None => full,
                };
                (full, icon_area(usable))
            })
            .collect();
        regions.sort_by_key(|r| (r.0 .0, r.0 .1));
        regions
    }

    /// The monitors shown now with their stable ids and usable icon areas,
    /// left to right, then top to bottom (the first places new files).
    pub fn screens(&self) -> Vec<Screen> {
        screens_with(self.workarea_source().as_ref())
    }

    /// The screen a desktop window is on.
    pub fn screen_of(&self, monitor: &gdk::Monitor) -> Option<Screen> {
        let key = self.monitors().into_iter().find(|(_, m)| m == monitor).map(|(key, _)| key)?;
        self.screens().into_iter().find(|s| s.connector == key)
    }

    /// The saved per-monitor layout, or the old global one moved onto the
    /// monitors shown now (saved by the next load). Saved on another icon
    /// cell (the size changed while the desktop was not running): moved
    /// onto the cell in use, column for column.
    pub fn icon_store(&self) -> Store {
        let store = config::load_store().unwrap_or_else(|| Store::migrate(&config::load_legacy_positions(), &self.screens()));
        let cell = icon_layout::cell();
        if store.grid() == cell {
            return store;
        }
        icon_store::rescale(&store, &self.screens(), cell)
    }

    /// Save one icon on one monitor, at a point local to that monitor (or
    /// the nearest free cell there when another icon has it).
    pub fn save_icon_on(&self, monitor: &gdk::Monitor, name: &str, point: Point) {
        self.drop_icons(&[(name.to_owned(), monitor.clone(), point)]);
    }

    /// Dropped icons, each on a monitor at a local point: free targets are
    /// kept, taken ones go to the nearest free cell there (#54).
    pub fn drop_icons(&self, moves: &[(String, gdk::Monitor, Point)]) {
        let screens = self.screens();
        let keys = self.monitors();
        let moves: Vec<(String, usize, Point)> = moves
            .iter()
            .filter_map(|(name, monitor, point)| {
                let key = keys.iter().find(|(_, m)| m == monitor).map(|(key, _)| key)?;
                let index = screens.iter().position(|s| s.connector == *key)?;
                Some((name.clone(), index, *point))
            })
            .collect();
        if moves.is_empty() {
            return;
        }
        let mut store = self.icon_store();
        // Only the icons on screen hold cells: a drop on a place that looks
        // empty lands there (#132).
        let shown: HashSet<String> = self.grid_views().iter().flat_map(|view| view.item_names()).collect();
        icon_store::drop_icons_among(&mut store, &screens, &moves, |name| shown.contains(name));
        config::save_store(&store);
    }

    /// New items (a paste or drop) get free cells; known ones keep theirs.
    pub fn place_new_icons(&self, names: &[String]) {
        let mut store = self.icon_store();
        if icon_store::place_new(&mut store, &self.screens(), names) {
            config::save_store(&store);
        }
    }

    /// Reserve the old place under the new name before a rename finishes.
    pub fn reserve_icon(&self, old: &str, new: &str) {
        let mut store = self.icon_store();
        if store.reserve(old, new) {
            config::save_store(&store);
        }
    }

    /// Drop a reservation whose file never appeared.
    pub fn forget_icon(&self, name: &str) {
        let mut store = self.icon_store();
        if store.remove(name) {
            config::save_store(&store);
        }
    }

    /// The grid under a global point. Outputs may overlap: the grid the
    /// drag started on keeps it when it holds the point too.
    pub fn grid_for_point_from(&self, from: &DesktopView, gx: i64, gy: i64) -> Option<Rc<DesktopView>> {
        if let Some(own) = self.grid_views().into_iter().find(|v| std::ptr::eq(Rc::as_ptr(v), from)) {
            if own.owns_global_point(gx, gy) {
                return Some(own);
            }
        }
        self.find_grid_for_point(gx, gy)
    }

    pub fn find_grid_for_point(&self, gx: i64, gy: i64) -> Option<Rc<DesktopView>> {
        for (key, monitor) in self.monitors() {
            let (x, y, w, h) = rect_of(&monitor);
            if x <= gx && gx < x + w && y <= gy && gy < y + h {
                return self.monitor_desktop(&key);
            }
        }
        None
    }

    // ------------------------------------------------------------ workareas

    pub fn workareas_changed(&self) {
        if let Some(id) = self.workarea_refresh.take() {
            id.remove();
        }
        if self.grids.borrow().iter().any(|(_, v)| v.is_dragging()) {
            let weak = self.weak();
            let id = glib::timeout_add_local_once(std::time::Duration::from_millis(100), move || {
                if let Some(d) = weak.upgrade() {
                    d.workarea_refresh.replace(None);
                    d.workareas_changed();
                }
            });
            self.workarea_refresh.replace(Some(id));
            return;
        }
        self.follow_workarea_moves();
        let grids: Vec<_> = self.grids.borrow().iter().map(|(_, v)| v.clone()).collect();
        for view in grids {
            view.load_icons();
        }
    }

    pub fn workarea_refresh_pending(&self) -> bool {
        self.workarea_refresh.borrow().is_some()
    }

    /// Carry icons along when a bar or dock changes edge (known areas only).
    fn follow_workarea_moves(&self) {
        let known = self.workarea_source().map(|s| s.known()).unwrap_or_default();
        let previous = self.icon_workareas.borrow().clone();
        let moves: Vec<(String, Rect, (i64, i64))> = known
            .iter()
            .filter_map(|(name, (geometry, area))| {
                let (pg, pa) = previous.get(name)?;
                (pg == geometry && (pa.0, pa.1) != (area.0, area.1)).then(|| (name.clone(), *geometry, (area.0 - pa.0, area.1 - pa.1)))
            })
            .collect();
        let mut merged = previous;
        merged.extend(known);
        self.icon_workareas.replace(merged);
        if moves.is_empty() || self.grids.borrow().is_empty() {
            return;
        }
        // Per monitor: the icons of the output whose bar moved. By name, or
        // by geometry when only one output has it (outputs may overlap).
        let screens = self.screens();
        let mut store = self.icon_store();
        let matched = store.resolve(&screens);
        let mut changed = false;
        for (name, geometry, delta) in &moves {
            let by_geometry: Vec<usize> = (0..screens.len()).filter(|&i| screens[i].geometry == *geometry).collect();
            let index = screens.iter().position(|s| s.connector == *name && s.geometry == *geometry).or_else(|| (by_geometry.len() == 1).then(|| by_geometry[0]));
            if let Some(k) = index.and_then(|i| matched[i]) {
                let id = store.monitors[k].0.clone();
                store.shift(&id, *delta);
                changed = true;
            }
        }
        if changed {
            config::save_store(&store);
        }
    }

    // ------------------------------------------------------------- monitors

    pub fn snapshot_monitors(&self) -> Vec<Rect> {
        self.monitors().iter().map(|(_, m)| rect_of(m)).collect()
    }

    pub fn watch_monitors(&self) {
        let Some(display) = gdk::Display::default() else { return };
        let list = display.monitors();
        let weak = self.weak();
        let handler = list.connect_items_changed(move |_, _, _, _| if let Some(d) = weak.upgrade() { d.monitors_changed() });
        self.monitor_list.replace(Some((list, handler)));
        self.watch_monitor_geometry();
    }

    fn watch_monitor_geometry(&self) {
        for (monitor, handler) in self.geometry_handlers.take() {
            monitor.disconnect(handler);
        }
        let Some(list) = self.monitor_list.borrow().as_ref().map(|(l, _)| l.clone()) else { return };
        let mut handlers = Vec::new();
        for index in 0..list.n_items() {
            let Some(monitor) = list.item(index).and_downcast::<gdk::Monitor>() else { continue };
            let weak = self.weak();
            let handler = monitor.connect_notify_local(Some("geometry"), move |_, _| if let Some(d) = weak.upgrade() { d.monitors_changed() });
            handlers.push((monitor, handler));
        }
        self.geometry_handlers.replace(handlers);
    }

    pub fn geometry_watch_count(&self) -> usize {
        self.geometry_handlers.borrow().len()
    }

    pub fn monitor_check_pending(&self) -> bool {
        self.monitor_check.borrow().is_some()
    }

    pub fn unwatch_monitors(&self) {
        if let Some(id) = self.monitor_check.take() {
            id.remove();
        }
        for (monitor, handler) in self.geometry_handlers.take() {
            monitor.disconnect(handler);
        }
        if let Some((list, handler)) = self.monitor_list.take() {
            list.disconnect(handler);
        }
    }

    /// One output change emits several signals; compare once they settle (250 ms).
    pub fn monitors_changed(&self) {
        if self.monitor_check.borrow().is_some() {
            return;
        }
        let weak = self.weak();
        let id = glib::timeout_add_local_once(std::time::Duration::from_millis(250), move || {
            if let Some(d) = weak.upgrade() {
                d.monitor_check.replace(None);
                d.check_monitor_changes();
            }
        });
        self.monitor_check.replace(Some(id));
    }

    fn check_monitor_changes(&self) {
        self.watch_monitor_geometry();
        self.follow_monitors();
        let snapshot = self.snapshot_monitors();
        if snapshot != *self.monitor_snapshot.borrow() {
            self.monitor_snapshot.replace(snapshot);
            let weak = self.weak();
            glib::idle_add_local_once(move || {
                let Some(d) = weak.upgrade() else { return };
                let hook = d.rebuild_hook.borrow().clone();
                match hook {
                    Some(hook) => hook(),
                    None => d.rebuild_desktops(),
                }
            });
        }
    }

    // -------------------------------------------------------- view toggles

    pub fn set_hide_icons_all(&self, state: bool) {
        for view in self.grid_views() {
            view.state.borrow_mut().hide_icons_enabled = state;
            view.act_hide_icons.set_state(&state.to_variant());
            // Visibility only: forget invisible selections as well.
            view.clear_selection();
            if state {
                for item in view.items.borrow().iter() {
                    item.widget.set_visible(false);
                }
            } else {
                // A hidden desktop skips reloads: rebuild it on reveal.
                view.load_icons();
            }
        }
    }

    /// Show or hide the Trash icon on every monitor (not saved). Hide Icons
    /// still hides it: a hidden desktop shows it when the icons come back.
    pub fn set_show_trash_all(&self, state: bool) {
        for view in self.grid_views() {
            view.state.borrow_mut().show_trash = state;
            view.act_show_trash.set_state(&state.to_variant());
            if !state {
                let mut s = view.state.borrow_mut();
                s.selected_names.remove(trash::TRASH_KEY);
                s.selection_order.retain(|n| n != trash::TRASH_KEY);
            }
            view.load_icons();
        }
    }

    /// Show Trash on every monitor, and the saved choice.
    pub fn set_trash_shown(&self, show: bool) -> Result<(), String> {
        self.set_show_trash_all(show);
        config::set_show_trash(show).map_err(|e| e.to_string())
    }

    /// Follow Show Trash and Icon Size when another program (Global Settings) saves it in
    /// `wallpapers.json`. Changes settle for 150 ms; our own writes change nothing.
    pub fn watch_view_prefs(&self) {
        if self.prefs_monitor.borrow().is_some() {
            return;
        }
        let path = config::config_file();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let Ok(monitor) = gio::File::for_path(&path).monitor_file(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE) else { return };
        let weak = self.weak();
        let handler = monitor.connect_changed(move |_, _, _, event| {
            use gio::FileMonitorEvent as E;
            if !matches!(event, E::ChangesDoneHint | E::Created | E::Deleted | E::Renamed | E::MovedIn | E::MovedOut) {
                return;
            }
            let Some(d) = weak.upgrade() else { return };
            if d.prefs_check.borrow().is_some() {
                return;
            }
            let later = d.weak();
            let id = glib::timeout_add_local_once(std::time::Duration::from_millis(150), move || {
                if let Some(d) = later.upgrade() {
                    d.prefs_check.replace(None);
                    d.view_prefs_changed();
                }
            });
            d.prefs_check.replace(Some(id));
        });
        self.prefs_monitor.replace(Some((monitor, handler)));
    }

    /// Apply a Show Trash or Icon Size saved by someone else.
    pub fn view_prefs_changed(&self) {
        let show = config::load_show_trash();
        if self.grid_views().iter().any(|view| view.show_trash() != show) {
            self.set_show_trash_all(show);
        }
        let size = config::load_icon_size();
        if size != self.icon_size.get() {
            self.set_icon_size_all(size);
        }
    }

    pub fn unwatch_view_prefs(&self) {
        if let Some(id) = self.prefs_check.take() {
            id.remove();
        }
        if let Some((monitor, handler)) = self.prefs_monitor.take() {
            monitor.disconnect(handler);
            monitor.cancel();
        }
    }

    // ----------------------------------------------------------- thumbnails

    /// Whether files show their thumbnails: Files' Show Previews.
    pub fn show_previews(&self) -> bool {
        self.show_previews.get()
    }

    /// Follow Show Previews when Files saves it (it replaces its whole file).
    fn watch_previews(&self) {
        if self.previews_monitor.borrow().is_some() {
            return;
        }
        self.previews_changed();
        let Ok(monitor) = gio::File::for_path(thumbnails::previews_file()).monitor_file(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE) else { return };
        let weak = self.weak();
        let handler = monitor.connect_changed(move |_, _, _, event| {
            use gio::FileMonitorEvent as E;
            if matches!(event, E::ChangesDoneHint | E::Created | E::Deleted | E::Renamed | E::MovedIn | E::MovedOut) {
                if let Some(d) = weak.upgrade() {
                    d.previews_changed();
                }
            }
        });
        self.previews_monitor.replace(Some((monitor, handler)));
    }

    fn previews_changed(&self) {
        let show = thumbnails::load_show_previews();
        if self.show_previews.replace(show) == show {
            return;
        }
        if !show {
            self.thumbnails.clear();
        }
        for view in self.grid_views() {
            view.update_thumbnails();
        }
    }

    // ------------------------------------------------------------ icon size

    pub fn icon_size(&self) -> IconSize {
        self.icon_size.get()
    }

    /// The cell, icon and label sizes of `size` from now on (nothing redrawn).
    fn use_icon_size(&self, size: IconSize) {
        self.icon_size.set(size);
        icon_layout::set_cell(size.cell());
    }

    /// Icon Size on every monitor: the icons keep their columns and rows
    /// on the new grid (those that no longer fit move to free cells), and
    /// the layout is saved. Not the saved choice (see `set_icon_size`).
    pub fn set_icon_size_all(&self, size: IconSize) {
        if size != self.icon_size.get() {
            // Load on the old cell, move onto the new one, save.
            let store = self.icon_store();
            self.use_icon_size(size);
            let screens = self.screens();
            if !screens.is_empty() {
                config::save_store(&icon_store::rescale(&store, &screens, size.cell()));
            }
        }
        for view in self.grid_views() {
            view.act_icon_size.set_state(&size.key().to_variant());
            view.apply_icon_size(size);
            view.load_icons();
        }
    }

    /// The menu's Icon Size and the `desktop-icon-size` request: every
    /// monitor, and the saved choice.
    pub fn set_icon_size(&self, size: IconSize) -> Result<(), String> {
        self.set_icon_size_all(size);
        config::set_icon_size(size).map_err(|e| e.to_string())
    }

    /// The `desktop-icons` request: every monitor, and the saved choice.
    pub fn set_icons_shown(&self, show: bool) -> Result<(), String> {
        if self.grid_views().iter().any(|view| view.hide_icons_enabled() == show) {
            self.set_hide_icons_all(!show);
        }
        config::set_icons_shown(show).map_err(|e| e.to_string())
    }

    pub fn set_show_hidden_all(&self, state: bool) {
        for view in self.grid_views() {
            view.state.borrow_mut().show_hidden = state;
            view.act_show_hidden.set_state(&state.to_variant());
            view.load_icons();
        }
    }

    // ---------------------------------------------------------------- sort

    fn list_desktop_files(&self, show_hidden: bool) -> Vec<String> {
        let folder = gio::File::for_path(config::desktop_dir());
        let Ok(enumerator) = folder.enumerate_children("standard::name,standard::type", gio::FileQueryInfoFlags::NONE, gio::Cancellable::NONE) else { return vec![] };
        let mut files = Vec::new();
        while let Ok(Some(info)) = enumerator.next_file(gio::Cancellable::NONE) {
            let name = info.name().to_string_lossy().into_owned();
            if !show_hidden && name.starts_with('.') {
                continue;
            }
            files.push(name);
        }
        let _ = enumerator.close(gio::Cancellable::NONE);
        files
    }

    pub fn display_name_for(name: &str) -> String {
        let path = config::desktop_dir().join(name);
        if name.ends_with(".desktop") && path.is_file() {
            if let Some(display) = view::desktop_key(&path.to_string_lossy(), "Name").filter(|n| !n.is_empty()) {
                return display;
            }
        }
        crate::fileops::splitext(name).0.to_owned()
    }

    pub fn type_key_for(name: &str) -> (String, String) {
        let path = config::desktop_dir().join(name);
        let lower = name.to_lowercase();
        if path.is_dir() {
            return ("0_folder".into(), lower);
        }
        if name.ends_with(".desktop") && path.is_file() {
            let kind = view::desktop_key(&path.to_string_lossy(), "Type").filter(|t| !t.is_empty()).unwrap_or_else(|| "desktop".into());
            let group = match kind.as_str() {
                "Application" => "1_application",
                "Link" => "2_link",
                "Directory" => "3_directory",
                "Service" => "4_service",
                "desktop" => "9_desktop_unknown",
                _ => "9_other",
            };
            return (group.into(), lower);
        }
        let ext = crate::fileops::splitext(name).1.to_lowercase();
        let group = match ext.as_str() {
            ".txt" | ".md" | ".rtf" => "5_text",
            ".png" | ".jpg" | ".jpeg" | ".webp" => "6_image",
            ".pdf" => "7_pdf",
            ".mp4" | ".mkv" | ".avi" => "8_video",
            _ => "9_other",
        };
        (group.into(), lower)
    }

    fn write_positions_vertical_fill(&self, sorted: &[String]) {
        let screens = self.screens();
        if screens.is_empty() {
            return;
        }
        // A shown Trash icon keeps a place: the first.
        let trash_shown = self.primary_grid().is_some_and(|p| trash::visible(p.hide_icons_enabled(), p.show_trash()));
        let sorted: Vec<String> = trash_shown.then(|| trash::TRASH_KEY.to_owned()).into_iter().chain(sorted.iter().cloned()).collect();
        let sorted = &sorted[..];
        config::save_store(&icon_store::fill(sorted, &screens));
        for view in self.grid_views() {
            view.load_icons();
        }
    }

    fn sort_show_hidden(&self) -> bool {
        self.primary_grid().map(|p| p.show_hidden()).unwrap_or(false)
    }

    pub fn sort_all_by_name(&self) {
        let mut files = self.list_desktop_files(self.sort_show_hidden());
        files.sort_by_cached_key(|n| Self::display_name_for(n).to_lowercase());
        self.write_positions_vertical_fill(&files);
    }

    pub fn sort_all_by_type(&self) {
        let mut files = self.list_desktop_files(self.sort_show_hidden());
        files.sort_by_cached_key(|n| Self::type_key_for(n));
        self.write_positions_vertical_fill(&files);
    }

    // ------------------------------------------------------------ shutdown

    pub fn shutdown(&self) {
        if let Some(id) = self.refresh_id.take() {
            id.remove();
        }
        let views = self.views.borrow().clone();
        for view in views {
            view.destroy();
        }
        self.grids.borrow_mut().clear();
        if let Some(id) = self.workarea_refresh.take() {
            id.remove();
        }
        if let Some(source) = self.workarea.take() {
            source.close();
        }
        self.unwatch_monitors();
        self.unwatch_view_prefs();
        self.icon_watch.take();
        if let Some((monitor, handler)) = self.previews_monitor.take() {
            monitor.disconnect(handler);
            monitor.cancel();
        }
        self.thumbnails.clear();
        if let Some(trash) = self.trash.take() {
            trash.close();
        }
        if let Some(window) = self.wallpaper_window.take() {
            window.window.destroy();
        }
        if let Some(slideshow) = self.slideshow.take() {
            slideshow.stop();
        }
    }
}

/// The slideshow's pictures go through the route of every other wallpaper,
/// with the texture decoded on the worker.
struct SlideshowTarget(Weak<DesktopsInner>);

impl wallpaper_slideshow::Target for SlideshowTarget {
    fn show(&self, path: &str, texture: Option<&gdk::Texture>) {
        let Some(desktops) = self.0.upgrade() else { return };
        if let Some(texture) = texture {
            desktops.textures.borrow_mut().insert(path, texture);
        }
        desktops.show_on_all_monitors(path);
    }

    fn screen(&self) -> Option<(i32, i32)> {
        let desktops = self.0.upgrade()?;
        let (_, monitor) = desktops.monitors().into_iter().next()?;
        let size = monitor.geometry();
        Some((size.width(), size.height()))
    }
}
