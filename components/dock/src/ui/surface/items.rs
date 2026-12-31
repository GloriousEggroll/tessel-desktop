//! DockSurface items: `render`, `item_button`/`update_item_button`, the
//! magnifier, window click rules, focused title, context menus
//! (`popup_menu`, item/background/trash menus), trash count.

use gtk::prelude::*;
use gtk::gio;
use gtk4_layer_shell::Edge;
use std::rc::Rc;

use super::{DockSurface, Item, ItemButton, SIDES};
use crate::core::model::{utility_id, utility_partition, UtilityOptions, WindowRecord, UTILITY_IDS};
use crate::ui::host::{accessible_description, accessible_name, click, pack, remove};
use crate::ui::app_menu::popup::MenuItem;
use crate::ui::magnifier::Magnifier;
use crate::wl::Window;
use tessel_core::tr;

/// One context-menu row: title and action (`None` = insensitive).
pub type Entry = crate::ui::app_menu::popup::MenuRow;

/// A workspace's menu row: "Workspace 2" for a plain number, else its name.
pub fn workspace_title(name: &str) -> String {
    if !name.is_empty() && name.chars().all(|c| c.is_ascii_digit()) {
        tr!("Workspace {value1}", value1 = name)
    } else {
        name.to_owned()
    }
}

/// How much Icon pop enlarges the hovered icon.
pub const POP_SCALE: f64 = 1.15;

/// The magnification of an icon whose centre is `distance` from the pointer
/// along the dock: `spread` "wide" (2.5 icons, the original), "narrow" (1.25
/// icons) or "single" (only the icon whose button, `half` long each way, is
/// under the pointer).
pub fn magnified_scale(distance: f64, icon_size: f64, half: f64, hover_scale: f64, spread: &str) -> f64 {
    let closeness = match spread {
        "single" => if distance <= half { 1.0 } else { 0.0 },
        _ => {
            let radius = icon_size * if spread == "narrow" { 1.25 } else { 2.5 };
            ((distance / radius).min(1.0) * std::f64::consts::PI / 2.0).cos()
        }
    };
    1.0 + (hover_scale - 1.0) * closeness
}

fn reorder(container: &gtk::Box, widget: &impl IsA<gtk::Widget>, index: usize) {
    let widget = widget.upcast_ref::<gtk::Widget>();
    let others: Vec<gtk::Widget> =
        crate::ui::app_menu::popup::children(container).into_iter().filter(|c| c != widget).collect();
    container.reorder_child_after(widget, if index > 0 { others.get(index - 1) } else { None });
}

fn role_of(id: &str) -> Option<&'static str> { UTILITY_IDS.iter().find(|(_, ident)| *ident == id).map(|(role, _)| *role) }

fn same_app(a: &Option<crate::core::app_catalog::AppEntry>, b: &Option<crate::core::app_catalog::AppEntry>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => a == b && match (&a.icon, &b.icon) {
            (None, None) => true,
            (Some(x), Some(y)) => x.equal(Some(y)),
            _ => false,
        },
        _ => false,
    }
}

impl DockSurface {
    /// `names_focused_window()`: title display, or a top bar paired with a
    /// separate app dock (it has no application icons, like a macOS menu bar).
    pub fn names_focused_window(&self) -> bool {
        self.config.application_display == "title" || (self.bar_mode && !self.is_app_dock && self.config.uses_separate_app_dock())
    }

    /// `utility_handlers()`: desktop defaults, cached until the catalog refreshes.
    fn utility_handlers(&self) -> (Vec<String>, Vec<String>) {
        let Some(app) = self.app() else { return (Vec::new(), Vec::new()) };
        let generation = app.catalog_generation();
        if let Some((known, handlers)) = self.utility_handlers.borrow().as_ref() {
            if *known == generation {
                return handlers.clone();
            }
        }
        let catalog = app.catalog();
        let aliases = |info: Option<gio::AppInfo>| -> Vec<String> {
            let Some(desktop_id) = info.and_then(|info| info.id()).map(|id| id.to_string()).filter(|id| !id.is_empty()) else {
                return Vec::new();
            };
            let catalog = catalog.borrow();
            let entry = catalog.get(&desktop_id).or_else(|| catalog.resolve(&desktop_id, None)).cloned();
            let mut values = vec![desktop_id];
            if let Some(entry) = entry {
                values.push(entry.id.clone());
                values.push(entry.startup_wm_class.clone());
            }
            values.into_iter().filter(|v| !v.is_empty()).collect()
        };
        let files = aliases(gio::AppInfo::default_for_type("inode/directory", false));
        let mut trash = aliases(gio::AppInfo::default_for_uri_scheme("trash"));
        if trash.is_empty() {
            trash = files.clone();
        }
        let handlers = (files, trash);
        self.utility_handlers.replace(Some((generation, handlers.clone())));
        handlers
    }

    pub fn find_item(&self, item_id: &str) -> Option<Item> {
        self.utility_items.borrow().get(item_id).cloned().or_else(|| self.render_items.borrow().get(item_id).cloned())
    }

    pub(super) fn item_anchor(&self, item_id: &str) -> Option<gtk::Button> {
        match role_of(item_id) {
            Some(role) => self.utility_buttons.borrow().get(role).map(|b| b.button.clone()),
            None => self.buttons.borrow().get(item_id).map(|b| b.button.clone()),
        }
    }

    /// `render(items)`.
    pub fn render(self: &Rc<Self>, items: Rc<Vec<Item>>) {
        // Maximization can change without changing app titles or grouping.
        self.refresh_window_state();
        self.wake(1.0);
        self.source_items.replace(items.clone());
        let enabled = self.config.is_group_visible("files") && !self.config.utility_items.is_empty();
        let (file_managers, trash_managers) = self.utility_handlers();
        let options = UtilityOptions {
            file_managers, trash_managers, enabled,
            trash_titles: ["Trash", "Wastebin", "Rubbish Bin", "Recycle Bin"].iter().map(|s| s.to_string()).chain([tr!("Trash")]).collect(),
            names: Some(vec![("home".into(), tr!("Home folder")), ("settings".into(), tr!("Global Settings")), ("trash".into(), tr!("Trash"))]),
            roles: self.config.utility_items.clone(),
        };
        let (items, utilities) = utility_partition(&items, &options);
        self.utility_enabled.set(Some(enabled));
        self.utility_items.replace(utilities.iter().map(|(_, item)| (item.id.clone(), item.clone())).collect());
        self.render_items.replace(items.iter().map(|item| (item.id.clone(), item.clone())).collect());
        let title_mode = self.names_focused_window();
        let app = self.app();
        let source = self.source_items();
        let mut title_windows: Vec<Window> = Vec::new();
        for window in source.iter().flat_map(|item| item.windows.iter()) {
            match title_windows.iter_mut().find(|w| w.id == window.id) {
                Some(existing) => *existing = window.clone(),
                None => title_windows.push(window.clone()),
            }
        }
        let (title_window, restore_id) = match &app {
            Some(app) => {
                let state = app.focused_title();
                let mut state = state.borrow_mut();
                let resolved = if title_mode { state.resolve(&title_windows).cloned() } else { None };
                if !title_mode && !self.is_app_dock {
                    state.clear();
                }
                (resolved, state.restore_id.clone())
            }
            None => (None, None),
        };
        let signature = format!("{:?}", (
            title_mode, self.custom_group_zones(), enabled, &restore_id,
            items.iter().chain(utilities.iter().map(|(_, i)| i)).map(|i| (
                &i.id, i.pinned, &i.name, &i.fallback_icon, i.focused(),
                i.windows.iter().map(|w| (&w.id, &w.title, w.activated, w.minimized)).collect::<Vec<_>>(),
            )).collect::<Vec<_>>(),
        ));
        if self.signature.borrow().as_deref() == Some(signature.as_str()) {
            return;
        }
        self.signature.replace(Some(signature));
        if self.widgets.get().is_none() {
            self.build_groups();
        }
        self.arrange_application_groups();
        let preview = self.preview();
        for (role, item) in &utilities {
            let button = self.utility_buttons.borrow().get(role).cloned();
            if let Some(button) = button {
                self.update_item_button(&button, item);
            }
            if preview.preview_id().as_deref() == Some(item.id.as_str()) {
                preview.update(item);
            }
        }
        let ids: Vec<&String> = items.iter().map(|item| &item.id).collect();
        let stale: Vec<String> = self.buttons.borrow().keys().filter(|id| !ids.contains(id)).cloned().collect();
        for ident in stale {
            if preview.preview_id().as_deref() == Some(ident.as_str()) {
                self.close_preview();
            }
            if let Some(button) = self.buttons.borrow_mut().shift_remove(&ident) {
                remove(&button.button);
            }
        }
        let groups = self.widgets.get().expect("groups");
        groups.focused_title.set_visible(title_mode);
        if title_mode {
            let current = title_window.as_ref().and_then(|tw| {
                source.iter().find_map(|item| item.windows.iter().find(|w| w.id == tw.id).map(|w| (item.clone(), w.clone())))
            });
            self.title_window_id.replace(current.as_ref().map(|(_, w)| w.id.clone()));
            let title = match &current {
                Some((item, window)) => if window.title.is_empty() { item.name.clone() } else { window.title.clone() },
                None => tr!("Desktop"),
            };
            // Keep multi-line application captions within the dock's bounds.
            groups.focused_title.set_text(&title.split_whitespace().collect::<Vec<_>>().join(" "));
            groups.focused_title.set_tooltip_text(Some(&title));
            let accessible = if current.is_some() { tr!("Focused window: {title}", title = title.as_str()) } else { tr!("Desktop") };
            accessible_name(&groups.focused_title, &accessible);
            groups.focused_title_button.set_sensitive(current.is_some());
            let action = match &current {
                Some((_, window)) if window.minimized || restore_id.as_deref() == Some(window.id.as_str()) => {
                    tr!("Restore {title}", title = title.as_str())
                }
                Some(_) => tr!("Minimize {title}", title = title.as_str()),
                None => tr!("Desktop"),
            };
            groups.focused_title_button.set_tooltip_text(Some(&action));
            accessible_name(&groups.focused_title_button, &action);
        }
        let mut positions = [0usize, 0usize];
        for item in &items {
            let container = if item.pinned { &groups.pinned_box } else { &groups.running_box };
            let existing = self.buttons.borrow().get(&item.id).cloned();
            let button = match existing {
                Some(button) => {
                    if let Some(parent) = button.button.parent().filter(|p| p != container.upcast_ref::<gtk::Widget>()) {
                        if let Some(parent) = parent.downcast_ref::<gtk::Box>() {
                            parent.remove(&button.button);
                        }
                    }
                    button
                }
                None => {
                    let button = self.new_item_button(item, None);
                    self.buttons.borrow_mut().insert(item.id.clone(), button.clone());
                    button
                }
            };
            if button.button.parent().is_none() {
                pack(container, &button.button, false, false, 0);
            }
            let slot = if item.pinned { 0 } else { 1 };
            reorder(container, &button.button, positions[slot]);
            positions[slot] += 1;
            self.update_item_button(&button, item);
            button.button.set_visible(true);
            if preview.preview_id().as_deref() == Some(item.id.as_str()) {
                preview.update(item);
            }
        }
        {
            let mut available = self.group_available.borrow_mut();
            available.insert("pinned".into(), positions[0] > 0);
            available.insert("running".into(), positions[1] > 0);
        }
        self.refresh_groups();
        self.queue_panel_layout();
        self.set_trash_count(app.as_ref().and_then(|app| app.trash_count()));
    }

    /// `item_button(item, icon)`.
    pub(super) fn new_item_button(self: &Rc<Self>, item: &Item, icon: Option<&str>) -> Rc<ItemButton> {
        let button = gtk::Button::new();
        let item_box = gtk::Box::new(if self.horizontal { gtk::Orientation::Vertical } else { gtk::Orientation::Horizontal }, 3);
        let overlay = gtk::Overlay::new();
        let gicon: Option<gio::Icon> = match icon {
            Some(name) => Some(gio::ThemedIcon::new(name).upcast()),
            None => item.icon(),
        };
        let app_image = crate::ui::app_menu::popup::icon_image(gicon.as_ref(), self.item_icon_size());
        overlay.set_child(Some(&app_image));
        let magnifier = Magnifier::new(&overlay, &self.config.edge);
        let badge = gtk::Label::new(None);
        badge.set_halign(gtk::Align::End);
        badge.set_valign(gtk::Align::Start);
        badge.add_css_class("tessel-dock-count");
        overlay.add_overlay(&badge);
        badge.set_can_target(false);
        pack(&item_box, &magnifier, false, false, 0);
        let indicator = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        indicator.set_halign(gtk::Align::Center);
        indicator.set_valign(gtk::Align::Center);
        indicator.set_size_request(if self.horizontal { 6 } else { 3 }, if self.horizontal { 3 } else { 6 });
        pack(&item_box, &indicator, false, false, 0);
        button.set_child(Some(&item_box));
        let entry = Rc::new(ItemButton {
            button: button.clone(), icon_override: std::cell::RefCell::new(icon.map(str::to_owned)), app_image, item_box,
            magnifier, count_badge: badge, indicator, dock_item: std::cell::RefCell::new(None),
        });
        self.update_item_button(&entry, item);
        if self.config.hover_style == "pop" && !self.magnify {
            let pointer = gtk::EventControllerMotion::new();
            let (dock, weak) = (self.this.clone(), Rc::downgrade(&entry));
            pointer.connect_enter(move |_, _, _| if let (Some(dock), Some(entry)) = (dock.upgrade(), weak.upgrade()) { dock.pop_icon(&entry, true) });
            let (dock, weak) = (self.this.clone(), Rc::downgrade(&entry));
            pointer.connect_leave(move |_| if let (Some(dock), Some(entry)) = (dock.upgrade(), weak.upgrade()) { dock.pop_icon(&entry, false) });
            button.add_controller(pointer);
        }
        let (dock, weak) = (self.this.clone(), Rc::downgrade(&entry));
        button.connect_clicked(move |_| {
            let (Some(dock), Some(entry)) = (dock.upgrade(), weak.upgrade()) else { return };
            let item = entry.dock_item.borrow().clone();
            if let Some(item) = item {
                dock.activate_item(&item);
            }
        });
        let (dock, weak) = (self.this.clone(), Rc::downgrade(&entry));
        click(&button, 3, false, true, move |widget, event| {
            let (Some(dock), Some(entry)) = (dock.upgrade(), weak.upgrade()) else { return false };
            let item = entry.dock_item.borrow().clone();
            item.is_some_and(|item| dock.item_menu(widget, event.button, &item))
        });
        // Application icons only: Home, Settings and Trash have their own meaning.
        if icon.is_none() && self.config.middle_click != "none" {
            let (dock, weak) = (self.this.clone(), Rc::downgrade(&entry));
            click(&button, 2, true, true, move |_widget, _event| {
                let (Some(dock), Some(entry)) = (dock.upgrade(), weak.upgrade()) else { return false };
                let item = entry.dock_item.borrow().clone();
                item.is_some_and(|item| dock.middle_click(&item))
            });
        }
        let hover = gtk::EventControllerMotion::new();
        let (dock, weak) = (self.this.clone(), Rc::downgrade(&entry));
        hover.connect_enter(move |_, _, _| {
            let (Some(dock), Some(entry)) = (dock.upgrade(), weak.upgrade()) else { return };
            let item = entry.dock_item.borrow().clone();
            if let Some(item) = item {
                dock.preview().queue(&item);
            }
        });
        let dock = self.this.clone();
        hover.connect_leave(move |_| if let Some(dock) = dock.upgrade() { dock.preview().cancel_timer() });
        button.add_controller(hover);
        if icon.is_none() {
            let weak = Rc::downgrade(&entry);
            let (begin, end) = (self.this.clone(), self.this.clone());
            crate::ui::app_menu::drag::install_button_drag_source(&button,
                move |_| weak.upgrade().and_then(|e| e.dock_item.borrow().as_ref().map(|i| i.desktop_id())).unwrap_or_default(),
                move || if let Some(dock) = begin.upgrade() {
                    let preview = dock.preview();
                    preview.cancel_timer();
                    preview.close();
                    dock.enter("drag");
                },
                move || if let Some(dock) = end.upgrade() { dock.leave("drag") });
        }
        entry
    }

    pub(super) fn update_item_button(&self, entry: &ItemButton, item: &Item) {
        let previous = entry.dock_item.replace(Some(item.clone()));
        if previous.as_ref().is_none_or(|p| !same_app(&p.app, &item.app) || p.fallback_icon != item.fallback_icon) {
            let gicon: gio::Icon = match entry.icon_override.borrow().as_deref() {
                Some(name) => gio::ThemedIcon::new(name).upcast(),
                None => item.icon().unwrap_or_else(|| gio::ThemedIcon::new("application-x-executable").upcast()),
            };
            entry.app_image.set_from_gicon(&gicon);
        }
        entry.app_image.set_pixel_size(self.item_icon_size());
        let compact = self.config.application_display == "title";
        self.toggle_class(&entry.button, "tessel-dock-compact-item", compact);
        // A bar with a set height keeps 1 px between icon and indicator, and
        // centres the icon and indicator in its buttons (a fixed icon size).
        let sized = self.sized_bar_height().is_some();
        entry.item_box.set_spacing(if compact || sized { 1 } else { 3 });
        if sized {
            if self.horizontal { entry.item_box.set_valign(gtk::Align::Center) } else { entry.item_box.set_halign(gtk::Align::Center) }
        }
        let align = if compact { gtk::Align::Center } else { gtk::Align::Fill };
        if self.horizontal { entry.button.set_valign(align) } else { entry.button.set_halign(align) }
        if previous.as_ref().is_none_or(|p| p.count() != item.count()) {
            entry.count_badge.set_text(&item.count().to_string());
            // The running badge shows only for more than one window.
            entry.count_badge.set_visible(item.count() > 1);
        }
        self.toggle_class(&entry.button, "focused", item.focused());
        self.toggle_class(&entry.indicator, "tessel-dock-indicator", item.running());
        self.toggle_class(&entry.indicator, "vertical", !self.horizontal && item.running());
        self.toggle_class(&entry.indicator, "focused", item.focused());
        if previous.as_ref().is_none_or(|p| p.name != item.name || p.running() != item.running()) {
            entry.button.set_tooltip_text(Some(&item.name));
        }
        if previous.as_ref().is_none_or(|p| p.name != item.name || p.count() != item.count()) {
            let text = if item.count() > 0 {
                tr!("{application}, {count} windows", application = item.name.as_str(), count = item.count() as i64)
            } else {
                item.name.clone()
            };
            accessible_name(&entry.button, &text);
        }
    }

    pub(super) fn toggle_class(&self, widget: &impl IsA<gtk::Widget>, name: &str, enabled: bool) {
        if widget.has_css_class(name) != enabled {
            if enabled { widget.add_css_class(name) } else { widget.remove_css_class(name) }
        }
    }

    /// `_magnify_at(x, y)`: scale icons by distance from the pointer.
    pub(super) fn magnify_at(&self, point: Option<(f64, f64)>) {
        let icon_size = self.item_icon_size() as f64;
        let buttons: Vec<Rc<ItemButton>> = self.buttons.borrow().values().cloned().collect();
        for button in buttons {
            let magnifier = &button.magnifier;
            if !magnifier.is_mapped() {
                continue;
            }
            let Some((x, y)) = point else {
                magnifier.set_target(1.0);
                continue;
            };
            self.unclip(magnifier);
            let center = gtk::graphene::Point::new(magnifier.width() as f32 / 2.0, magnifier.height() as f32 / 2.0);
            if let Some(p) = magnifier.compute_point(&self.panel, &center) {
                let distance = if self.horizontal { (p.x() as f64 - x).abs() } else { (p.y() as f64 - y).abs() };
                // The button's own half length: "Hovered icon only" means the
                // pointer is over that button.
                let half = if self.horizontal { button.button.width() } else { button.button.height() } as f64 / 2.0;
                magnifier.set_target(magnified_scale(distance, icon_size, half, self.config.hover_scale, &self.config.magnification_spread));
            }
        }
    }

    /// Magnified or popped icons draw past the clipping scroller into the
    /// headroom (or the panel's padding).
    fn unclip(&self, magnifier: &Magnifier) {
        let mut widget = magnifier.parent();
        while let Some(current) = widget.filter(|w| *w != self.panel) {
            if current.overflow() != gtk::Overflow::Visible {
                current.set_overflow(gtk::Overflow::Visible);
            }
            widget = current.parent();
        }
    }

    /// Hover style Icon pop: the hovered application icon grows a little
    /// (when magnification does not already scale it).
    pub(super) fn pop_icon(&self, button: &ItemButton, hovered: bool) {
        if self.magnify || self.config.hover_style != "pop" || !button.magnifier.is_mapped() {
            return;
        }
        self.unclip(&button.magnifier);
        button.magnifier.set_target(if hovered { POP_SCALE } else { 1.0 });
    }

    pub(super) fn sync_input_region(&self) {
        if (!self.magnify && self.shadow_room == 0) || !self.panel.is_mapped() {
            return;
        }
        let Some(surface) = self.window.surface() else { return };
        let Some(bounds) = self.panel.compute_bounds(&self.window) else { return };
        let (offset_x, offset_y) = self.window.surface_transform();
        let mut rectangle = ((bounds.x() as f64 + offset_x) as i32, (bounds.y() as f64 + offset_y) as i32,
                             bounds.width().ceil() as i32, bounds.height().ceil() as i32);
        // The gap towards the screen edge stays the dock's (edge_strip_target).
        for side in SIDES {
            if !self.reaches_edge(side) {
                continue;
            }
            let reach = self.shadow_inset(side);
            match side {
                Edge::Left => { rectangle.0 -= reach; rectangle.2 += reach; }
                Edge::Top => { rectangle.1 -= reach; rectangle.3 += reach; }
                Edge::Right => rectangle.2 += reach,
                _ => rectangle.3 += reach,
            }
        }
        if Some(rectangle) != self.input_bounds.get() {
            self.input_bounds.set(Some(rectangle));
            let region = gtk::cairo::Region::create_rectangle(&gtk::cairo::RectangleInt::new(
                rectangle.0, rectangle.1, rectangle.2, rectangle.3));
            surface.set_input_region(Some(&region));
        }
    }

    pub fn activate_item(&self, item: &Item) {
        if item.windows.is_empty() {
            if let Some(expander) = self.application_expander() {
                expander.set_expanded(false);
            }
        }
        if item.windows.is_empty() && role_of(&item.id).is_some() {
            self.launch_utility(&item.id);
        } else if item.windows.is_empty() && item.app.is_some() {
            if let Some(app) = self.app() {
                app.launch(&item.app.as_ref().expect("app").id, Some(self.launch_context()));
            }
        } else if item.windows.len() == 1 {
            self.activate_window(&item.windows[0].id);
        } else {
            self.preview().show(item);
        }
    }

    /// A middle click on an application icon (`config.middle_click`). Only
    /// "Open a new window" does anything for an application without windows.
    pub fn middle_click(&self, item: &Item) -> bool {
        match self.config.middle_click.as_str() {
            "new_window" => {
                let (Some(app), Some(entry)) = (self.app(), &item.app) else { return false };
                self.close_preview();
                app.launch_new_window(&entry.id, Some(self.launch_context()));
            }
            "close_window" => {
                let Some(id) = self.app().and_then(|app| app.last_used_window(&item.windows)) else { return false };
                self.preview().close_window(&id);
            }
            "close_all" if item.running() => self.close_all_windows(&item.id),
            _ => return false,
        }
        true
    }

    pub fn launch_utility(&self, item_id: &str) {
        let Some(app) = self.app() else { return };
        if item_id == utility_id("home") {
            app.desktop_actions().open_home(Some(self.launch_context()), None);
        } else if item_id == utility_id("settings") {
            app.open_global_settings();
        } else if item_id == utility_id("trash") {
            app.desktop_actions().open_trash(Some(self.launch_context()), None);
        }
    }

    pub fn activate_window(&self, window_id: &str) -> bool { self.preview().activate_window(window_id) }

    pub fn toggle_focused_title(&self) {
        let Some(app) = self.app() else { return };
        let Some(backend) = app.backend() else { return };
        let Some(id) = self.title_window_id.borrow().clone() else { return };
        let Some(window) = backend.window(&id) else { return };
        let state = app.focused_title();
        let restore = state.borrow().restore_id.as_deref() == Some(window.id.as_str()) || window.minimized || !window.activated;
        let succeeded = if restore {
            // Activate directly, even before a previous minimize is
            // acknowledged, so rapid double-clicks cannot minimize twice.
            state.borrow_mut().clear();
            backend.activate(&window.id)
        } else {
            state.borrow_mut().remember(&window.id);
            backend.minimize(&window.id)
        };
        if !succeeded {
            state.borrow_mut().clear();
            app.show_error(&tr!("This window is no longer available."));
        }
        for dock in app.docks() {
            let items = dock.source_items();
            dock.render(items);
        }
    }

    pub fn close_all_windows(&self, item_id: &str) { self.preview().close_all_windows(item_id) }

    /// `popup_menu(widget, event, entries)`.
    pub fn popup_menu(&self, widget: &gtk::Widget, entries: Vec<Entry>) {
        self.popup_menu_items(widget, entries.into_iter().map(MenuItem::Row).collect());
    }

    /// [`Self::popup_menu`] with submenus.
    pub fn popup_menu_items(&self, widget: &gtk::Widget, entries: Vec<MenuItem>) {
        // A menu inside the system tray keeps it open; any other closes it.
        if let Some(indicators) = self.indicators() {
            indicators.tray_menu_opening(widget);
        }
        if let Some(expander) = self.application_expander() {
            expander.menu_active(true);
        }
        self.close_preview();
        self.close_app_menu();
        self.enter("menu");
        let menu = crate::ui::app_menu::popup::context_popover_items(widget, &self.popup_class, &self.config.edge, entries);
        self.set_popover_blur(&menu);
        self.context_menu.replace(Some(menu.clone()));
        let weak = self.this.clone();
        menu.connect_closed(move |menu| {
            let Some(dock) = weak.upgrade() else { return };
            if dock.context_menu.borrow().as_ref() == Some(menu) {
                dock.context_menu.replace(None);
                dock.leave("menu");
            }
            if let Some(indicators) = dock.indicators() {
                indicators.tray_menu_closed();
            }
            if let Some(expander) = dock.application_expander() {
                expander.menu_active(false);
            }
            crate::ui::app_menu::popup::unparent_later(menu);
        });
        menu.popup();
    }

    fn common_menu_entries(&self) -> Vec<Entry> {
        let weak = self.app.clone();
        vec![(tr!("Dock settings"), Some(Rc::new(move || if let Some(app) = weak.upgrade() { app.show_settings() })))]
    }

    fn action(&self, f: impl Fn(&DockSurface) + 'static) -> Option<Rc<dyn Fn()>> {
        let weak = self.this.clone();
        Some(Rc::new(move || if let Some(dock) = weak.upgrade() { f(&dock) }))
    }

    pub fn item_menu(&self, button: &gtk::Widget, event_button: u32, item: &Item) -> bool {
        if event_button != 3 {
            return false;
        }
        if role_of(&item.id).is_some() {
            if item.id == utility_id("trash") {
                return self.trash_menu(button, event_button);
            }
            let title = if item.id == utility_id("home") { tr!("Open Home Folder") } else { tr!("Open Global Settings") };
            let key = item.id.clone();
            let mut entries = vec![(title, self.action(move |dock| dock.launch_utility(&key)))];
            if item.running() {
                let key = item.id.clone();
                entries.push((tr!("Close All"), self.action(move |dock| dock.close_all_windows(&key))));
            }
            entries.extend(self.common_menu_entries());
            self.popup_menu(button, entries);
            return true;
        }
        let mut entries: Vec<Entry> = Vec::new();
        let Some(app) = self.app() else { return false };
        if let Some(entry) = &item.app {
            let id = entry.id.clone();
            entries.push((tr!("Launch application"), self.action(move |dock| {
                if let Some(app) = dock.app() {
                    app.launch(&id, Some(dock.launch_context()));
                }
            })));
            let id = entry.id.clone();
            let title = if item.pinned { tr!("Unpin application") } else { tr!("Pin application") };
            entries.push((title, self.action(move |dock| if let Some(app) = dock.app() { app.toggle_pin(&id) })));
            let weak = self.app.clone();
            let report: Rc<dyn Fn(&str)> = Rc::new(move |message| if let Some(app) = weak.upgrade() { app.show_error(message) });
            entries.extend(crate::ui::app_menu::popup::desktop_shortcut_row(&entry.filename, report));
        } else if item.pinned {
            let id = item.desktop_id();
            entries.push((tr!("Remove missing application pin"), self.action(move |dock| {
                if let Some(app) = dock.app() {
                    app.toggle_pin(&id);
                }
            })));
        }
        if item.running() {
            let key = item.id.clone();
            entries.push((tr!("Close All"), self.action(move |dock| dock.close_all_windows(&key))));
        }
        // Rows up to here, then Move to Workspace and Move to Monitor, then the rest.
        let mut workspace_menu: Vec<MenuItem> = self.workspace_menu(item).into_iter().chain(self.monitor_menu(item)).collect();
        let head = entries.len();
        if item.pinned {
            let pins = app.config().pins.clone();
            let desktop_id = item.desktop_id();
            let catalog = app.catalog();
            let pin = pins.iter().find(|pin| **pin == desktop_id || item.app.as_ref().is_some_and(|entry| {
                catalog.borrow().resolve(pin, None).is_some_and(|resolved| resolved == entry)
            })).cloned().unwrap_or(desktop_id);
            let index = pins.iter().position(|p| *p == pin).unwrap_or(0);
            let (earlier, later) = (pin.clone(), pin.clone());
            entries.push((tr!("Move earlier"), if index > 0 {
                self.action(move |dock| if let Some(app) = dock.app() { app.move_pin(&earlier, -1) })
            } else {
                None
            }));
            entries.push((tr!("Move later"), if index + 1 < pins.len() {
                self.action(move |dock| if let Some(app) = dock.app() { app.move_pin(&later, 1) })
            } else {
                None
            }));
        }
        entries.extend(self.common_menu_entries());
        let mut items: Vec<MenuItem> = Vec::new();
        for (index, entry) in entries.into_iter().enumerate() {
            if index == head {
                items.append(&mut workspace_menu);
            }
            items.push(MenuItem::Row(entry));
        }
        items.extend(workspace_menu);
        self.popup_menu_items(button, items);
        true
    }

    /// "Move to Workspace ▸" for a running application: the workspaces of
    /// this dock's monitor, or with several windows one submenu per window.
    /// `None` without the compositor's window control or a second workspace.
    pub fn workspace_menu(&self, item: &Item) -> Option<MenuItem> {
        if !item.running() {
            return None;
        }
        let title = tr!("Move to Workspace");
        Some(match item.windows.as_slice() {
            [window] => MenuItem::Sub(title, self.workspace_rows(&window.id)?),
            windows => MenuItem::Sub(title, windows.iter().map(|window| {
                let name = if window.title.trim().is_empty() { item.name.clone() } else { window.title.clone() };
                self.workspace_rows(&window.id).map(|rows| MenuItem::Sub(name, rows))
            }).collect::<Option<Vec<_>>>()?),
        })
    }

    /// "Move to Monitor ▸" for a running application: the other monitors, or
    /// with several windows one submenu per window (those that can go
    /// somewhere). `None` without the compositor's `send-window-output` or a
    /// second monitor.
    pub fn monitor_menu(&self, item: &Item) -> Option<MenuItem> {
        if !item.running() {
            return None;
        }
        let title = tr!("Move to Monitor");
        Some(match item.windows.as_slice() {
            [window] => MenuItem::Sub(title, self.monitor_rows(&window.id)?),
            windows => {
                let subs: Vec<MenuItem> = windows.iter().filter_map(|window| {
                    let name = if window.title.trim().is_empty() { item.name.clone() } else { window.title.clone() };
                    self.monitor_rows(&window.id).map(|rows| MenuItem::Sub(name, rows))
                }).collect();
                if subs.is_empty() {
                    return None;
                }
                MenuItem::Sub(title, subs)
            }
        })
    }

    /// One row per other monitor, moving `window_id` there (`None`: no
    /// Move to Monitor for it).
    pub(crate) fn monitor_rows(&self, window_id: &str) -> Option<Vec<MenuItem>> {
        let app = self.app()?;
        if !crate::ui::window_move::WindowMover::output_supported(&*app.window_mover()) {
            return None;
        }
        let backend = app.backend()?;
        let current = backend.window(window_id)?.outputs;
        // Only monitors the compositor named (connector names it knows).
        let monitors: Vec<(String, String)> = {
            let outputs = backend.outputs();
            app.monitor_entries().into_iter().filter(|(name, _, _)| outputs.contains_key(name)).map(|(name, label, _)| (name, label)).collect()
        };
        let targets = crate::ui::window_move::monitor_targets(&monitors, &current);
        if targets.is_empty() {
            return None;
        }
        Some(targets.into_iter().map(|(output, title)| {
            let id = window_id.to_owned();
            MenuItem::Row((title, self.action(move |dock| dock.move_window_to_output(&id, &output))))
        }).collect())
    }

    /// Moves a window to the monitor of connector `output`.
    pub fn move_window_to_output(&self, window_id: &str, output: &str) {
        let Some(app) = self.app() else { return };
        self.close_preview();
        let actions = <Self as crate::ui::preview::PreviewHost<crate::wl::Window>>::actions(self);
        let weak = self.app.clone();
        crate::ui::window_move::start_request(window_id, crate::ui::window_move::WindowRequest::ToOutput(output.to_owned()),
            actions, app.window_mover(), Box::new(move |result| {
                if let (Err(error), Some(app)) = (result, weak.upgrade()) {
                    app.show_error(&crate::ui::window_move::error_text(&error));
                }
            }));
    }

    /// One row per workspace of this dock's monitor, moving `window_id` there.
    pub(crate) fn workspace_rows(&self, window_id: &str) -> Option<Vec<MenuItem>> {
        let app = self.app()?;
        if !crate::ui::window_move::WindowMover::supported(&*app.window_mover()) {
            return None;
        }
        let workspaces = app.workspace_backend()?.sorted_workspaces(Some(&self.monitor_name));
        if workspaces.len() < 2 {
            return None;
        }
        Some(workspaces.iter().map(|workspace| {
            let (id, name) = (window_id.to_owned(), workspace.name.clone());
            MenuItem::Row((workspace_title(&workspace.name), self.action(move |dock| dock.move_window_to_workspace(&id, &name))))
        }).collect())
    }

    /// Moves a window to the named workspace (and the desktop with it).
    pub fn move_window_to_workspace(&self, window_id: &str, workspace: &str) {
        let Some(app) = self.app() else { return };
        self.close_preview();
        let actions = <Self as crate::ui::preview::PreviewHost<crate::wl::Window>>::actions(self);
        let weak = self.app.clone();
        crate::ui::window_move::start_request(window_id, crate::ui::window_move::WindowRequest::ToWorkspace(workspace.to_owned()),
            actions, app.window_mover(), Box::new(move |result| {
                if let (Err(error), Some(app)) = (result, weak.upgrade()) {
                    app.show_error(&crate::ui::window_move::error_text(&error));
                }
            }));
    }

    /// The item a pointer at (`x`, `y`) on the window belongs to when it is in
    /// the strip between the floating dock and the screen edge (or beyond a
    /// bar's ends, in the corner): the nearest widget accepted by `wanted`,
    /// straight across the gap. `None` on the panel itself and where nothing
    /// is beside the pointer.
    fn edge_strip_target(&self, x: f64, y: f64, wanted: impl Fn(&gtk::Widget) -> bool) -> Option<gtk::Widget> {
        let bounds = self.panel.compute_bounds(&self.window)?;
        let (left, top) = (bounds.x() as f64, bounds.y() as f64);
        let (right, bottom) = (left + bounds.width() as f64, top + bounds.height() as f64);
        if bounds.width() < 2.0 || bounds.height() < 2.0 || (x >= left && x < right && y >= top && y < bottom) {
            return None;
        }
        // Only the sides where the window covers the gap; elsewhere a point
        // beside the panel is shadow room or magnification headroom.
        let beyond = |side: Edge| match side {
            Edge::Left => x < left,
            Edge::Right => x >= right,
            Edge::Top => y < top,
            _ => y >= bottom,
        };
        if SIDES.into_iter().any(|side| beyond(side) && !self.reaches_edge(side)) {
            return None;
        }
        let actionable = |px: f64, py: f64| -> Option<gtk::Widget> {
            let mut widget = self.window.pick(px, py, gtk::PickFlags::DEFAULT)?;
            loop {
                if widget == self.panel || widget == *self.window.upcast_ref::<gtk::Widget>() {
                    return None;
                }
                if wanted(&widget) {
                    return Some(widget);
                }
                widget = widget.parent()?;
            }
        };
        // Straight across the gap, at a few depths: items do not all fill the
        // panel's thickness. In a corner, also along the panel from its end,
        // past the padding before the first item.
        let (px, py) = (x.clamp(left + 1.0, right - 1.0), y.clamp(top + 1.0, bottom - 1.0));
        let (along_x, along_y) = (x < left || x >= right, y < top || y >= bottom);
        let depths = [0.5, 0.3, 0.7];
        let steps: &[f64] = if (self.horizontal && along_x) || (!self.horizontal && along_y) {
            &[0.0, 4.0, 8.0, 12.0, 16.0, 20.0, 24.0]
        } else {
            &[0.0]
        };
        for step in steps {
            for depth in depths {
                let point = if self.horizontal {
                    (if x < left { px + step } else if x >= right { px - step } else { px }, top + (bottom - top) * depth)
                } else {
                    (left + (right - left) * depth, if y < top { py + step } else if y >= bottom { py - step } else { py })
                };
                if let Some(found) = actionable(point.0, point.1) {
                    return Some(found);
                }
            }
        }
        None
    }

    /// A click in the edge strip goes to the item beside it.
    pub(super) fn edge_strip_click(&self, button: u32, x: f64, y: f64) -> bool {
        self.edge_strip_target(x, y, |widget| crate::ui::host::takes_click(widget, button))
            .is_some_and(|target| crate::ui::host::forward_click(&target, button))
    }

    /// A scroll in the edge strip goes to what scrolls beside it (workspaces, volume).
    pub(super) fn edge_strip_scroll(&self, dx: f64, dy: f64) -> bool {
        let Some((x, y)) = self.strip_pointer.get() else { return false };
        self.edge_strip_target(x, y, crate::ui::host::takes_scroll)
            .is_some_and(|target| crate::ui::host::forward_scroll(&target, dx, dy))
    }

    /// Highlight the item a click in the edge strip would go to.
    pub(super) fn edge_strip_hover(&self, pointer: Option<(f64, f64)>) {
        self.strip_pointer.set(pointer);
        let target = pointer.and_then(|(x, y)| self.edge_strip_target(x, y, |widget| crate::ui::host::takes_click(widget, 1)));
        let mut shown = self.strip_hover.borrow_mut();
        if *shown == target {
            return;
        }
        if let Some(old) = shown.take() {
            old.unset_state_flags(gtk::StateFlags::PRELIGHT);
        }
        if let Some(new) = &target {
            new.set_state_flags(gtk::StateFlags::PRELIGHT, false);
        }
        *shown = target;
    }

    pub(super) fn background_menu(&self, button: u32, _x: f64, _y: f64) -> bool {
        if button == 3 {
            self.popup_menu(&self.panel.clone(), self.common_menu_entries());
            return true;
        }
        false
    }

    pub(super) fn background_activate(&self, window: &gtk::Widget, button: u32, x: f64, y: f64) -> bool {
        if button != 1 || !self.bar_mode || self.visible_groups.borrow().as_ref().is_some_and(|v| v.iter().any(|n| n == "app_menu")) {
            return false;
        }
        // Treat every group's content (including insensitive controls) as an
        // occupied area; only the panel's empty gaps activate the hidden menu.
        let Some(target) = window.pick(x, y, gtk::PickFlags::INSENSITIVE) else { return false };
        let groups = self.groups.borrow().clone();
        for (_, (_line, widgets)) in groups.iter() {
            if widgets.iter().any(|widget| target == *widget || target.is_ancestor(widget)) {
                return false;
            }
        }
        self.toggle_app_menu();
        true
    }

    fn trash_menu(&self, button: &gtk::Widget, event_button: u32) -> bool {
        if event_button != 3 {
            return false;
        }
        let Some(app) = self.app() else { return false };
        let mut entries: Vec<Entry> = vec![
            (tr!("Open Trash"), self.action(|dock| {
                if let Some(app) = dock.app() {
                    app.desktop_actions().open_trash(Some(dock.launch_context()), None);
                }
            })),
            (tr!("Empty Trash…"), if app.desktop_actions().busy() {
                None
            } else {
                self.action(|dock| if let Some(app) = dock.app() { app.confirm_empty_trash() })
            }),
        ];
        if self.utility_items.borrow().get(&utility_id("trash")).is_some_and(|item| item.running()) {
            entries.push((tr!("Close All"), self.action(|dock| dock.close_all_windows(&utility_id("trash")))));
        }
        entries.extend(self.common_menu_entries());
        self.popup_menu(button, entries);
        true
    }

    pub fn set_trash_count(&self, count: Option<u32>) {
        let Some(trash) = self.utility_buttons.borrow().get("trash").cloned() else { return };
        // The white symbolic can, as in the Files sidebar, not the full-colour one.
        let icon = if count.is_some_and(|c| c > 0) { "user-trash-full-symbolic" } else { "user-trash-symbolic" };
        if trash.icon_override.borrow().as_deref() != Some(icon) {
            trash.icon_override.replace(Some(icon.to_owned()));
            trash.app_image.set_icon_name(Some(icon));
            trash.app_image.set_pixel_size(self.item_icon_size());
        }
        let tooltip = match count {
            Some(count) => tr!("Trash · {value1} items", value1 = count as i64),
            None => tr!("Trash"),
        };
        if trash.button.tooltip_text().as_deref() != Some(tooltip.as_str()) {
            trash.button.set_tooltip_text(Some(&tooltip));
        }
        accessible_description(&trash.button, &tooltip);
    }
}

impl WindowRecord for Window {
    fn id(&self) -> String { self.id.clone() }
    fn app_id(&self) -> String { self.app_id.clone() }
    fn title(&self) -> String { self.title.clone() }
    fn activated(&self) -> bool { self.activated }
    fn minimized(&self) -> bool { self.minimized }
    fn parent_id(&self) -> String { self.parent_id.clone() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn magnification_spread_reaches_wide_narrow_or_only_the_hovered_icon() {
        let close = |a: f64, b: f64| (a - b).abs() < 1e-9;
        // Under the pointer: full size whatever the spread.
        for spread in ["wide", "narrow", "single"] {
            assert!(close(magnified_scale(0.0, 40.0, 25.0, 1.6, spread), 1.6), "{spread}");
        }
        // The next icon (50 px away) grows with wide and narrow, not single.
        assert!(close(magnified_scale(50.0, 40.0, 25.0, 1.6, "wide"), 1.0 + 0.6 * (0.5f64 * std::f64::consts::PI / 2.0).cos()));
        assert!(magnified_scale(50.0, 40.0, 25.0, 1.6, "narrow") == 1.0, "narrow stops within 1.25 icons");
        assert!(magnified_scale(30.0, 40.0, 25.0, 1.6, "narrow") > 1.0);
        assert_eq!(magnified_scale(26.0, 40.0, 25.0, 1.6, "single"), 1.0);
        assert_eq!(magnified_scale(25.0, 40.0, 25.0, 1.6, "single"), 1.6);
        // Far away nothing grows.
        assert_eq!(magnified_scale(500.0, 40.0, 25.0, 1.6, "wide"), 1.0);
    }

    #[test]
    fn numbered_workspaces_get_a_word_and_named_ones_keep_their_name() {
        assert_eq!(workspace_title("2"), "Workspace 2");
        assert_eq!(workspace_title("Mail"), "Mail");
        assert_eq!(workspace_title(""), "");
    }
}
