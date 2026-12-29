//! The Start menu (`app_menu_style` "start"): the application menu's other
//! layout. Search on top; the Favorites (the menu's own list, not the
//! dock's pins: the star on a tile adds to it) as a grid and
//! every application in an alphabetical list with letter headings, both in
//! one scrolled page; the user's name and the session buttons in a bottom
//! row. Typing replaces the page with the ranked results.
//!
//! Only the layout and what fills it are here. The surface, dismissal, search
//! field, tiles (stars, right-click menu, drag onto the dock), launching and
//! blur are `app_menu`'s, the same for both styles.

use gtk::prelude::*;
use gtk::{gdk, glib, pango};
use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

use super::logic::{available_width, count_text, favorite_apps, grid_cells, letter_sections, scaled, start_list_height, start_menu_width, start_move, StartMove, MENU_TILE_SPACING};
use super::popup::{accessible_name, children, menu_icon_image, named_image, pack};
use super::{desktop_id, menu_text_scale, side_chrome, AppEntry, AppMenu, Layout, MenuHost, MenuState, MenuWidgets, SESSION_ACTIONS};
use tessel_core::tr;

/// Icon sizes at the default text size: the pinned grid's and the list's.
const PINNED_ICON_SIZE: i32 = 40;
const LIST_ICON_SIZE: i32 = 28;

/// The Start menu's parts besides the ones both styles have.
#[derive(Clone)]
pub struct StartWidgets {
    /// The Favorites grid and its heading (hidden while searching). Named
    /// `pinned` from before Favorites were their own list (issue #104).
    pub pinned_section: gtk::Box,
    pub pinned: gtk::FlowBox,
    /// Shown instead of the grid while there are no Favorites.
    pub pinned_empty: gtk::Label,
    /// The user's name in the bottom row.
    pub user: gtk::Label,
    /// The list's icon size.
    pub list_icon_size: i32,
}

/// Sizes only: the colours are the application menu's.
const CSS: &str = "
.tessel-dock-start-menu flowboxchild { padding: 10px 4px 8px; }
.tessel-dock-start-menu .tessel-dock-app-name { font-size: 10.5pt; font-weight: 500; }
.tessel-dock-start-menu .tessel-dock-start-list flowboxchild { padding: 5px 8px; border-radius: 8px; }
.tessel-dock-start-menu .tessel-dock-start-list flowboxchild.tessel-dock-start-letter { padding: 10px 8px 3px; }
.tessel-dock-start-menu .tessel-dock-start-list flowboxchild.tessel-dock-start-letter:hover { background: transparent; }
.tessel-dock-start-menu .tessel-dock-start-letter label { font-size: 10pt; font-weight: 700; opacity: 0.75; }
.tessel-dock-start-menu .tessel-dock-start-user { font-size: 10.5pt; font-weight: 600; }
.tessel-dock-app-menu.tessel-dock-start-menu button.tessel-dock-app-menu-session-button { padding: 8px; min-width: 20px; min-height: 20px; }
";

thread_local! {
    static STYLED: RefCell<HashSet<usize>> = RefCell::new(HashSet::new());
}

/// Once per display, above css/dock.css like the pin star's style.
fn install_style(display: &gdk::Display) {
    if STYLED.with(|set| !set.borrow_mut().insert(display.as_ptr() as usize)) {
        return;
    }
    let provider = gtk::CssProvider::new();
    provider.load_from_string(CSS);
    gtk::style_context_add_provider_for_display(display, &provider, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 3);
}

/// The user's full name, or the login name of an account without one.
pub fn user_name() -> String {
    let real = glib::real_name().to_string_lossy().trim().to_owned();
    // GLib answers "Unknown" for an empty name field.
    if real.is_empty() || real == "Unknown" { glib::user_name().to_string_lossy().into_owned() } else { real }
}

fn heading(text: &str) -> gtk::Label {
    let label = gtk::Label::builder().label(text).xalign(0.0).hexpand(true).build();
    label.add_css_class("tessel-dock-app-section");
    label
}

fn tile_box(columns: i32, spacing: i32) -> gtk::FlowBox {
    let tiles = gtk::FlowBox::new();
    tiles.set_min_children_per_line(columns as u32);
    tiles.set_max_children_per_line(columns as u32);
    tiles.set_column_spacing(spacing as u32);
    tiles.set_row_spacing(spacing as u32);
    tiles.set_selection_mode(gtk::SelectionMode::Single);
    tiles.set_activate_on_single_click(true);
    tiles.set_valign(gtk::Align::Start);
    tiles
}

pub(super) fn layout(menu: &AppMenu, host: &Rc<dyn MenuHost>, popup: &gtk::Window) -> Layout {
    install_style(&WidgetExt::display(popup));
    let content = gtk::Box::new(gtk::Orientation::Vertical, 14);
    for class in ["tessel-dock-popup", "tessel-dock-app-menu", "tessel-dock-start-menu"] {
        content.add_css_class(class);
    }
    let metrics = host.menu_metrics();
    let scale = menu_text_scale(&content);
    let (width, columns) = start_menu_width(available_width(&metrics), side_chrome(&content), scale);

    let search = gtk::SearchEntry::builder().placeholder_text(tr!("Search all applications")).build();
    pack(&content, &search, false);

    let page = gtk::Box::new(gtk::Orientation::Vertical, 6);
    let pinned_section = gtk::Box::new(gtk::Orientation::Vertical, 6);
    pinned_section.append(&heading(&tr!("Favorites")));
    let pinned = tile_box(columns, MENU_TILE_SPACING);
    pinned.set_homogeneous(true);
    accessible_name(&pinned, &tr!("Favorites"));
    pinned_section.append(&pinned);
    let pinned_empty = gtk::Label::builder().label(tr!("Click the star on an application to add it here.")).xalign(0.0).wrap(true).build();
    pinned_empty.add_css_class("tessel-dock-subtitle");
    pinned_empty.set_margin_start(8);
    pinned_empty.set_margin_bottom(8);
    pinned_section.append(&pinned_empty);
    page.append(&pinned_section);
    let header = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    let section = heading(&tr!("All"));
    header.append(&section);
    let count = gtk::Label::new(None);
    count.add_css_class("tessel-dock-subtitle");
    count.set_margin_end(8);
    header.append(&count);
    page.append(&header);
    let listing = tile_box(1, 0);
    listing.set_homogeneous(false);
    listing.add_css_class("tessel-dock-start-list");
    accessible_name(&listing, &tr!("All Applications"));
    page.append(&listing);

    let scroll = gtk::ScrolledWindow::new();
    scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    scroll.set_child(Some(&page));
    let results = gtk::Stack::new();
    results.set_vexpand(true);
    results.add_named(&scroll, Some("applications"));
    results.add_named(&super::no_results(), Some("empty"));
    pack(&content, &results, true);

    // The bottom row: who is signed in, then the dock's settings and the session.
    let footer = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    footer.add_css_class("tessel-dock-app-menu-session");
    let avatar = named_image("avatar-default-symbolic", 20);
    avatar.set_margin_start(8);
    footer.append(&avatar);
    let user = gtk::Label::builder().label(host.user_name()).xalign(0.0).hexpand(true).build();
    user.set_ellipsize(pango::EllipsizeMode::End);
    user.add_css_class("tessel-dock-start-user");
    footer.append(&user);
    let settings = footer_button("emblem-system-symbolic", &tr!("Dock settings"), "");
    let weak_host = Rc::downgrade(host);
    settings.connect_clicked(move |_| if let Some(host) = weak_host.upgrade() { host.show_settings() });
    footer.append(&settings);
    let session = gtk::Box::new(gtk::Orientation::Horizontal, 2);
    session.set_visible(host.session_buttons());
    if host.session_buttons() {
        for (action, title, icon, detail) in SESSION_ACTIONS {
            let button = footer_button(icon, &tr!(title), &tr!(detail));
            session.append(&button);
            menu.connect_session_button(host, &button, action);
        }
    }
    footer.append(&session);
    pack(&content, &footer, false);

    let fit = {
        let (content, results) = (content.clone(), results.clone());
        move || {
            results.set_size_request(width, -1);
            let natural = |widget: &gtk::Widget| widget.measure(gtk::Orientation::Vertical, -1).1;
            let rest = natural(content.upcast_ref()) - natural(results.upcast_ref());
            results.set_size_request(width, start_list_height(&metrics, rest, scale));
        }
    };
    let widgets = MenuWidgets {
        popup: popup.clone(), content, header, count, settings, search, categories: gtk::ListBox::new(), session, section, listing,
        scroll, results, frequent: gtk::Box::new(gtk::Orientation::Vertical, 0), frequent_list: gtk::Box::new(gtk::Orientation::Horizontal, 0),
        columns, icon_size: scaled(PINNED_ICON_SIZE, scale),
        start: Some(StartWidgets { pinned_section, pinned, pinned_empty, user, list_icon_size: scaled(LIST_ICON_SIZE, scale) }),
    };
    // The search field is on top whatever edge the dock is on.
    Layout { widgets, category_rows: Vec::new(), search_at_bottom: false, fit: Box::new(fit) }
}

/// An icon button of a menu's bottom row; its tooltip is the title and,
/// when given, the detail line under it.
pub(super) fn footer_button(icon: &str, title: &str, detail: &str) -> gtk::Button {
    let button = gtk::Button::new();
    button.set_child(Some(&named_image(icon, 18)));
    button.add_css_class("tessel-dock-app-menu-session-button");
    button.add_css_class("tessel-dock-app-menu-footer-button");
    let tooltip = if detail.is_empty() { title.to_owned() } else { format!("{title}\n{detail}") };
    button.set_tooltip_text(Some(&tooltip));
    accessible_name(&button, title);
    button
}

/// A row of the list: the icon beside the name and, in search results, the description.
fn list_face(entry: &AppEntry, monitor: &gdk::Monitor, icon_size: i32, description: bool) -> gtk::Box {
    let face = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    face.append(&menu_icon_image(entry.icon.as_ref(), icon_size, monitor));
    let words = gtk::Box::builder().orientation(gtk::Orientation::Vertical).valign(gtk::Align::Center).hexpand(true).build();
    // Clear of the star at the row's end.
    words.set_margin_end(36);
    let line = |text: &str, class: &str| {
        let label = gtk::Label::builder().label(text).xalign(0.0).build();
        label.set_ellipsize(pango::EllipsizeMode::End);
        label.add_css_class(class);
        label
    };
    words.append(&line(&entry.name, "tessel-dock-app-name"));
    if description && !entry.description.is_empty() {
        words.append(&line(&entry.description, "tessel-dock-app-description"));
    }
    face.append(&words);
    face
}

impl MenuState {
    /// Fill the Start menu: Favorites and all applications, or the results of `query`.
    pub(super) fn populate_start(self: &Rc<Self>, start: &StartWidgets, menu: &Rc<AppMenu>, host: &Rc<dyn MenuHost>, query: &str) {
        let w = &self.widgets;
        for tiles in self.tile_boxes() {
            for child in children(&tiles) {
                tiles.remove(&child);
            }
        }
        let (catalog, favorites, monitor) = (host.catalog(), host.favorites(), host.monitor());
        let pinned = favorite_apps(&catalog.borrow(), &favorites);
        *self.shown_lists.borrow_mut() = (host.pins(), favorites);
        let is_pinned = |entry: &AppEntry| pinned.iter().any(|other| other.id == entry.id);
        let searching = !query.is_empty();
        let first = |tile: &gtk::FlowBoxChild| {
            self.first_result.borrow_mut().get_or_insert_with(|| tile.clone());
        };
        start.pinned_section.set_visible(!searching);
        start.pinned.set_visible(!pinned.is_empty());
        start.pinned_empty.set_visible(pinned.is_empty());
        if !searching {
            for cell in grid_cells(&pinned, w.columns as usize) {
                let tile = gtk::FlowBoxChild::new();
                match cell {
                    Some(entry) => {
                        let face = Self::entry_content(&entry, &monitor, w.icon_size, false);
                        self.fill_tile(menu, &tile, &entry, &face, true, gtk::Align::Start);
                        first(&tile);
                    }
                    None => {
                        tile.set_sensitive(false);
                        tile.set_focusable(false);
                        tile.add_css_class("tessel-dock-empty-cell");
                    }
                }
                start.pinned.append(&tile);
            }
        }
        let entries = if searching { catalog.borrow().search(query) } else { catalog.borrow().apps_in_category(None) };
        w.section.set_text(&if searching { tr!("Search results") } else { tr!("All") });
        w.count.set_text(&count_text(entries.len()));
        let empty = entries.is_empty();
        // Results stay in their ranked order, without headings.
        let sections = if searching { vec![(String::new(), entries)] } else { letter_sections(&entries) };
        for (letter, entries) in sections {
            if !letter.is_empty() {
                let row = gtk::FlowBoxChild::new();
                row.set_focusable(false);
                row.set_can_target(false);
                row.add_css_class("tessel-dock-start-letter");
                row.set_child(Some(&gtk::Label::builder().label(&letter).xalign(0.0).build()));
                w.listing.append(&row);
            }
            for entry in entries {
                let row = gtk::FlowBoxChild::new();
                let face = list_face(&entry, &monitor, start.list_icon_size, searching);
                self.fill_tile(menu, &row, &entry, &face, is_pinned(&entry), gtk::Align::Center);
                first(&row);
                w.listing.append(&row);
            }
        }
        w.results.set_visible_child_name(if empty { "empty" } else { "applications" });
    }

    /// An arrow key on a tile of the Start menu.
    pub(super) fn move_in_start(&self, start: &StartWidgets, tile: &gtk::Widget, direction: (i32, i32)) {
        let (pinned, list) = (children(&start.pinned), children(&self.widgets.listing));
        let apps = |cells: &[gtk::Widget]| -> Vec<bool> { cells.iter().map(|cell| desktop_id(cell).is_some()).collect() };
        let index = tile.downcast_ref::<gtk::FlowBoxChild>().map_or(0, |child| child.index().max(0) as usize);
        // The grid fills from the right in right-to-left languages.
        let sideways = if tile.direction() == gtk::TextDirection::Rtl { -direction.1 } else { direction.1 };
        let target = match start_move(tile.is_ancestor(&start.pinned), index, self.widgets.columns as usize, &apps(&pinned), &apps(&list), (direction.0, sideways)) {
            StartMove::Search => {
                self.widgets.search.grab_focus();
                return;
            }
            StartMove::Pinned(target) => pinned.get(target),
            StartMove::List(target) => list.get(target),
            StartMove::Stay => None,
        };
        if let Some(target) = target.and_then(|cell| cell.downcast_ref::<gtk::FlowBoxChild>()) {
            self.focus_tile(target);
        }
    }
}
