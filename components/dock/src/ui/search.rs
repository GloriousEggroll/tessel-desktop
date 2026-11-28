//! The panel's Search (the `search` group), modelled on the Windows 11
//! taskbar search: the Search box in the bar is typed into, and a flyout
//! above it lists what was found. It is not the application menu.
//!
//! # Public API
//! - [`SearchPanel::new(host)`] → `Rc<SearchPanel>`, one per dock clone;
//!   `toggle(anchor, pill)`, `close()`, `is_open()`, `window()`, `widgets()`.
//! - [`find_files`] / [`matches`] (pure): the file search.
//! - [`parse_settings`]: the `tessel-settings --find` answer.
//! - [`RecentStore`], [`age_text`]: the recent searches.
//!
//! Surfaces, all OVERLAY: `tessel-dock-search-box` (keyboard EXCLUSIVE; a box
//! exactly over the bar's Search button, because the bar itself never takes
//! the keyboard), `tessel-dock-search` (the flyout, no keyboard; class
//! `<popup_class>-applications`, so it is coloured like the application
//! menu) and one `tessel-dock-menu-dismiss` per monitor. On a vertical or
//! compact bar, where the button is only a magnifier, there is no box: the
//! flyout has the field and the keyboard.
//!
//! Nothing typed: "Recent searches", the results opened before (or the most
//! used applications when there are none yet). Typing: filters (All,
//! Applications, Files, Settings, Folders), the best match, then the other
//! results by kind, with the selected one in a card beside the list.
//! Applications come from the catalog at once; settings (asked of
//! `tessel-settings --find`) and files (a bounded walk of the user's folders
//! on a worker thread) arrive a moment later and never block typing.

use gtk::prelude::*;
use gtk::{gdk, gio, glib, pango};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};

use super::app_menu::popup::{self, accessible_name, children, key_name, keys, menu_icon_image, named_image, pack, position_popup, surface};
use super::app_menu::{MenuHost, PopupAnchor};
use crate::core::app_catalog::{AppEntry, LaunchContext};
use tessel_core::pyjson::casefold;
use tessel_core::tr;

/// The flyout's size on a screen with room for it (Windows: 920 × 890 at 1080p).
pub const PANEL_SIZE: (i32, i32) = (920, 890);
/// Between the flyout and the Search box.
const FLYOUT_GAP: i32 = 14;
/// Results of one kind when a filter shows only that kind.
const FILTERED_LIMIT: usize = 12;
/// Recent searches kept.
pub const RECENT_LIMIT: usize = 8;
/// Directory entries one file search may look at, and how deep it goes.
const WALK_BUDGET: usize = 40_000;
const WALK_DEPTH: usize = 5;

/// A Global Settings entry found by `tessel-settings --find`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettingHit {
    pub section: String,
    pub key: String,
    pub title: String,
    pub section_title: String,
    pub detail: String,
    pub icon: String,
}

#[derive(Clone)]
enum Hit {
    App(AppEntry),
    Setting(SettingHit),
    File(PathBuf),
}

/// Whether every word of the (casefolded) query is in the casefolded name.
pub fn matches(name: &str, words: &[String]) -> bool {
    let name = casefold(name);
    !words.is_empty() && words.iter().all(|word| name.contains(word.as_str()))
}

fn words(query: &str) -> Vec<String> {
    casefold(query).split_whitespace().map(str::to_owned).collect()
}

/// Files and folders under `roots` whose name has every word of `query`,
/// best first: a name that starts with the query, then a shorter name, then
/// by name. Hidden entries are skipped, symlinked folders are not followed,
/// and the walk stops after [`WALK_BUDGET`] entries or [`WALK_DEPTH`] levels.
pub fn find_files(roots: &[PathBuf], query: &str, limit: usize) -> Vec<PathBuf> {
    let words = words(query);
    if words.is_empty() {
        return Vec::new();
    }
    let whole = words.join(" ");
    let mut found: Vec<(bool, usize, String, PathBuf)> = Vec::new();
    let mut seen: std::collections::HashSet<PathBuf> = std::collections::HashSet::new();
    let mut budget = WALK_BUDGET;
    let mut queue: std::collections::VecDeque<(PathBuf, usize)> = roots.iter().map(|root| (root.clone(), 0)).collect();
    // Breadth first, so the user's own top folders are searched before the
    // budget can run out deep inside one of them.
    while let Some((folder, depth)) = queue.pop_front() {
        if !seen.insert(folder.clone()) {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(&folder) else { continue };
        for entry in entries.flatten() {
            if budget == 0 {
                break;
            }
            budget -= 1;
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            let Ok(kind) = entry.file_type() else { continue };
            if matches(&name, &words) {
                let folded = casefold(&name);
                found.push((!folded.starts_with(&whole), name.chars().count(), folded, entry.path()));
            }
            if kind.is_dir() && depth + 1 < WALK_DEPTH {
                queue.push_back((entry.path(), depth + 1));
            }
        }
    }
    found.sort();
    found.dedup_by(|a, b| a.3 == b.3);
    found.into_iter().take(limit).map(|hit| hit.3).collect()
}

/// The answer of `tessel-settings --find`: a JSON array; anything else is no hits.
pub fn parse_settings(text: &str) -> Vec<SettingHit> {
    let Ok(serde_json::Value::Array(items)) = serde_json::from_str::<serde_json::Value>(text.trim()) else { return Vec::new() };
    items.iter().filter_map(|item| {
        let field = |name: &str| item.get(name).and_then(|v| v.as_str()).unwrap_or_default().to_owned();
        let hit = SettingHit { section: field("section"), key: field("key"), title: field("title"),
            section_title: field("section_title"), detail: field("detail"), icon: field("icon") };
        (!hit.section.is_empty() && !hit.title.is_empty()).then_some(hit)
    }).collect()
}

/// Where files are looked for: the user's own folders, then the home folder.
fn file_roots() -> Vec<PathBuf> {
    use glib::UserDirectory::*;
    let mut roots: Vec<PathBuf> = [Desktop, Documents, Downloads, Pictures, Music, Videos].into_iter()
        .filter_map(glib::user_special_dir).collect();
    roots.push(tessel_core::paths::home());
    roots.dedup();
    roots
}

fn file_icon(path: &Path) -> gio::Icon {
    if path.is_dir() {
        return gio::ThemedIcon::new("folder").upcast();
    }
    let (kind, _) = gio::content_type_guess(Some(path), None::<&[u8]>);
    gio::content_type_get_icon(&kind)
}

fn folder_text(path: &Path) -> String {
    let parent = path.parent().unwrap_or(path);
    match parent.strip_prefix(tessel_core::paths::home()) {
        Ok(inside) if inside.as_os_str().is_empty() => "~".into(),
        Ok(inside) => format!("~/{}", inside.display()),
        Err(_) => parent.display().to_string(),
    }
}

/// One remembered search result (`search-recent.json`), newest first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecentItem {
    /// "app" | "setting" | "file".
    pub kind: String,
    /// Desktop id, `section/key`, or the file's path.
    pub id: String,
    pub title: String,
    /// A setting's page title; empty otherwise.
    pub detail: String,
    /// A setting's icon name; empty otherwise.
    pub icon: String,
    /// Seconds since the epoch.
    pub time: i64,
}

/// The results opened from Search, newest first, at most [`RECENT_LIMIT`].
#[derive(Clone, Debug)]
pub struct RecentStore(pub PathBuf);

impl RecentStore {
    pub fn load(&self) -> Vec<RecentItem> {
        let Ok(text) = std::fs::read_to_string(&self.0) else { return Vec::new() };
        let Ok(serde_json::Value::Array(items)) = serde_json::from_str::<serde_json::Value>(&text) else { return Vec::new() };
        items.iter().filter_map(|item| {
            let field = |name: &str| item.get(name).and_then(|v| v.as_str()).unwrap_or_default().to_owned();
            let recent = RecentItem { kind: field("kind"), id: field("id"), title: field("title"), detail: field("detail"),
                icon: field("icon"), time: item.get("time").and_then(|v| v.as_i64()).unwrap_or(0) };
            (["app", "setting", "file"].contains(&recent.kind.as_str()) && !recent.id.is_empty()).then_some(recent)
        }).take(RECENT_LIMIT).collect()
    }

    fn save(&self, items: &[RecentItem]) {
        let value: Vec<serde_json::Value> = items.iter().map(|item| serde_json::json!({"kind": item.kind, "id": item.id,
            "title": item.title, "detail": item.detail, "icon": item.icon, "time": item.time})).collect();
        if let Some(parent) = self.0.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let temporary = self.0.with_extension("json.tmp");
        if std::fs::write(&temporary, serde_json::Value::Array(value).to_string()).is_ok() {
            let _ = std::fs::rename(&temporary, &self.0);
        }
    }

    /// Put `item` first; an older entry for the same result is dropped.
    pub fn record(&self, item: RecentItem) {
        let mut items = self.load();
        items.retain(|other| !(other.kind == item.kind && other.id == item.id));
        items.insert(0, item);
        items.truncate(RECENT_LIMIT);
        self.save(&items);
    }

    pub fn remove(&self, kind: &str, id: &str) {
        let mut items = self.load();
        items.retain(|other| !(other.kind == kind && other.id == id));
        self.save(&items);
    }
}

/// "Just now", "Today", "Yesterday" or the date, for a time `now - then` ago.
pub fn age_text(then: i64, now: i64) -> String {
    let age = now - then;
    if age < 300 {
        return tr!("Just now");
    }
    let day = |seconds: i64| glib::DateTime::from_unix_local(seconds).ok().map(|d| (d.year(), d.day_of_year()));
    if day(then) == day(now) {
        return tr!("Today");
    }
    if day(then) == day(now - 86_400) {
        return tr!("Yesterday");
    }
    glib::DateTime::from_unix_local(then).ok().and_then(|d| d.format("%x").ok()).map(|s| s.to_string()).unwrap_or_default()
}

/// Where settings, files and the recent searches come from. The default is
/// the real thing; tests give a program, folders and a file of their own.
#[derive(Clone, Debug)]
pub struct Sources {
    /// Answers `--find QUERY` and opens `--section S [--key K]`.
    pub settings_program: PathBuf,
    pub roots: Vec<PathBuf>,
    pub recent: RecentStore,
}

impl Default for Sources {
    fn default() -> Self {
        Self { settings_program: tessel_core::paths::program("tessel-settings"), roots: file_roots(),
               recent: RecentStore(tessel_core::paths::component_state_dir("dock").join("search-recent.json")) }
    }
}

/// The Search box of the bar, in monitor coordinates: `(x, y, width, height)`.
pub type BoxRect = (i32, i32, i32, i32);

/// The result filters above the list, as Windows has them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Filter { All, Apps, Files, Settings, Folders }

/// Widget handles of an open flyout.
#[derive(Clone)]
pub struct SearchWidgets {
    /// The results flyout.
    pub popup: gtk::Window,
    /// The box typed into, over the bar's Search button (`None`: the field is in the flyout).
    pub field: Option<gtk::Window>,
    pub entry: gtk::Editable,
    /// "recent" | "results" | "empty".
    pub pages: gtk::Stack,
    pub recent_title: gtk::Label,
    pub recent: gtk::ListBox,
    pub list: gtk::ListBox,
    pub filters: Vec<(Filter, gtk::ToggleButton)>,
    pub back: gtk::Button,
    pub detail_title: gtk::Label,
    pub detail_kind: gtk::Label,
    pub open: gtk::Button,
    pub open_location: gtk::Button,
}

struct State {
    widgets: SearchWidgets,
    panel: Weak<SearchPanel>,
    head: gtk::Stack,
    detail_icon: gtk::Box,
    detail_text: gtk::Label,
    details: gtk::Box,
    detail_folder: gtk::Label,
    detail_modified: gtk::Label,
    hits: RefCell<Vec<Hit>>,
    apps: RefCell<Vec<AppEntry>>,
    settings: RefCell<Vec<SettingHit>>,
    files: RefCell<Vec<PathBuf>>,
    filter: Cell<Filter>,
    /// The next rendering selects the best match again (a filter was chosen).
    reselect: Cell<bool>,
    /// Counts queries, so a late answer to an older one is dropped.
    generation: Cell<u64>,
    query: RefCell<String>,
}

/// The Search flyout of one dock clone.
pub struct SearchPanel {
    sources: RefCell<Option<Sources>>,
    host: Weak<dyn MenuHost>,
    state: RefCell<Option<Rc<State>>>,
    backdrops: RefCell<Vec<gtk::Window>>,
    this: Weak<SearchPanel>,
}

const HIT_INDEX: &str = "tessel-dock-search-hit";

fn hit_index(row: &gtk::ListBoxRow) -> Option<usize> {
    // SAFETY: the key only ever stores a usize.
    unsafe { row.data::<usize>(HIT_INDEX).map(|p| *p.as_ref()) }
}

fn now_seconds() -> i64 { glib::DateTime::now_utc().map(|d| d.to_unix()).unwrap_or(0) }

fn icon_tile(image: &gtk::Image) -> gtk::Box {
    let tile = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    tile.add_css_class("tessel-dock-search-tile");
    tile.set_valign(gtk::Align::Center);
    tile.set_halign(gtk::Align::Start);
    // A 28 px icon in a 40 px tile.
    for margin in [gtk::Image::set_margin_start, gtk::Image::set_margin_end, gtk::Image::set_margin_top, gtk::Image::set_margin_bottom] {
        margin(image, 6);
    }
    tile.append(image);
    tile
}

impl SearchPanel {
    pub fn new(host: Weak<dyn MenuHost>) -> Rc<Self> {
        Rc::new_cyclic(|this| SearchPanel { sources: RefCell::new(None), host, state: RefCell::new(None),
                                             backdrops: RefCell::new(Vec::new()), this: this.clone() })
    }

    pub fn is_open(&self) -> bool { self.state.borrow().is_some() }

    /// Replace where settings, files and recent searches come from (tests).
    pub fn set_sources(&self, sources: Sources) { self.sources.replace(Some(sources)); }

    fn sources(&self) -> Sources {
        self.sources.borrow_mut().get_or_insert_with(Sources::default).clone()
    }

    pub fn backdrops(&self) -> Vec<gtk::Window> { self.backdrops.borrow().clone() }

    pub fn window(&self) -> Option<gtk::Window> { self.state.borrow().as_ref().map(|s| s.widgets.popup.clone()) }

    pub fn widgets(&self) -> Option<SearchWidgets> { self.state.borrow().as_ref().map(|s| s.widgets.clone()) }

    pub fn close(&self) {
        let state = self.state.borrow_mut().take();
        let backdrops = std::mem::take(&mut *self.backdrops.borrow_mut());
        if let Some(state) = &state {
            state.generation.set(state.generation.get() + 1);
            popup::close_blur(&state.widgets.popup);
            state.widgets.popup.destroy();
            if let Some(field) = &state.widgets.field {
                field.destroy();
            }
        }
        for backdrop in backdrops {
            backdrop.destroy();
        }
        if state.is_some() {
            if let Some(host) = self.host.upgrade() {
                host.leave("menu");
            }
        }
    }

    /// Open, or close when open. With `pill` (the bar's Search box, in monitor
    /// coordinates) a box to type in is put exactly over it and the flyout
    /// starts at its leading edge, as on Windows; without it (a vertical or
    /// compact bar shows only the magnifier) the flyout has the field itself
    /// and is placed at `anchor`.
    pub fn toggle(&self, anchor: &gtk::Widget, pill: Option<BoxRect>) {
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
        let geometry = monitor.geometry();
        let popup = surface(application.as_ref(), &monitor, "tessel-dock-search", Layer::Overlay, pill.is_none());
        popup.add_css_class(&format!("{}-applications", host.popup_class()));
        // Transparent surfaces on every output catch the click that dismisses.
        for each in popup::monitors(&monitor.display()) {
            let backdrop = surface(application.as_ref(), &each, "tessel-dock-menu-dismiss", Layer::Overlay, false);
            backdrop.set_resizable(true);
            backdrop.set_child(Some(&popup::transparent_area()));
            for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
                backdrop.set_anchor(edge, true);
            }
            let gesture = gtk::GestureClick::new();
            gesture.set_button(0);
            let panel = self.this.clone();
            gesture.connect_released(move |gesture, _n, _x, _y| {
                if let Some(panel) = panel.upgrade() {
                    panel.close();
                    gesture.set_state(gtk::EventSequenceState::Claimed);
                }
            });
            backdrop.add_controller(gesture);
            self.backdrops.borrow_mut().push(backdrop.clone());
            backdrop.set_visible(true);
        }

        // What is typed into: the box over the bar's Search button, or a field in the flyout.
        let (field, entry, entry_widget): (Option<gtk::Window>, gtk::Editable, gtk::Widget) = match pill {
            Some((x, y, width, height)) => {
                let field = surface(application.as_ref(), &monitor, "tessel-dock-search-box", Layer::Overlay, true);
                field.set_keyboard_mode(KeyboardMode::Exclusive);
                field.set_anchor(Edge::Left, true);
                field.set_anchor(Edge::Top, true);
                field.set_margin(Edge::Left, x);
                field.set_margin(Edge::Top, y);
                let line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
                line.add_css_class("tessel-dock-search-box");
                line.set_size_request(width, height);
                let icon = gtk::Image::from_icon_name("system-search-symbolic");
                icon.set_pixel_size(16);
                line.append(&icon);
                let text = gtk::Text::new();
                text.set_placeholder_text(Some(&tr!("Search")));
                text.set_hexpand(true);
                accessible_name(&text, &tr!("Search"));
                line.append(&text);
                field.set_child(Some(&line));
                (Some(field), text.clone().upcast(), text.upcast())
            }
            None => {
                popup.set_keyboard_mode(KeyboardMode::Exclusive);
                let entry = gtk::SearchEntry::builder().placeholder_text(tr!("Search for apps, settings and files")).build();
                accessible_name(&entry, &tr!("Search"));
                (None, entry.clone().upcast(), entry.upcast())
            }
        };

        let content = gtk::Box::new(gtk::Orientation::Vertical, 14);
        content.add_css_class("tessel-dock-popup");
        content.add_css_class("tessel-dock-app-menu");
        content.add_css_class("tessel-dock-search-panel");
        // As tall as the room between the bar and the far edge allows.
        let room = match pill {
            Some((_x, y, _w, height)) if host.edge() == "top" => geometry.height() - (y + height) - 2 * FLYOUT_GAP,
            Some((_x, y, _w, _h)) => y - 2 * FLYOUT_GAP,
            None => geometry.height() - 140,
        };
        let size = (PANEL_SIZE.0.min(geometry.width() - 24).max(360), PANEL_SIZE.1.min(room).max(280));
        content.set_size_request(size.0, size.1);
        if field.is_none() {
            pack(&content, &entry_widget, false);
        }

        // The top line: "Recent searches", or Back and the filters.
        let head = gtk::Stack::new();
        let recent_title = gtk::Label::builder().label(tr!("Recent searches")).xalign(0.0).build();
        recent_title.add_css_class("tessel-dock-title");
        head.add_named(&recent_title, Some("recent"));
        let filter_line = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let back = gtk::Button::from_icon_name("go-previous-symbolic");
        back.add_css_class("flat");
        back.add_css_class("tessel-dock-search-back");
        back.set_tooltip_text(Some(&tr!("Back")));
        accessible_name(&back, &tr!("Back"));
        filter_line.append(&back);
        let mut filters: Vec<(Filter, gtk::ToggleButton)> = Vec::new();
        for (filter, title) in [(Filter::All, tr!("All")), (Filter::Apps, tr!("Applications")), (Filter::Files, tr!("Files")),
                                (Filter::Settings, tr!("Settings")), (Filter::Folders, tr!("Folders"))] {
            let chip = gtk::ToggleButton::with_label(&title);
            chip.add_css_class("tessel-dock-search-chip");
            if let Some((_, first)) = filters.first() {
                chip.set_group(Some(first));
            }
            filter_line.append(&chip);
            filters.push((filter, chip));
        }
        filters[0].1.set_active(true);
        head.add_named(&filter_line, Some("filters"));
        pack(&content, &head, false);

        let pages = gtk::Stack::new();
        // Recent searches.
        let recent_scroll = gtk::ScrolledWindow::new();
        recent_scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        let recent = gtk::ListBox::new();
        recent.add_css_class("tessel-dock-search-results");
        // Nothing can be selected until Up or Down is pressed (GTK would select
        // the first row when the flyout appears): Enter must not reopen a
        // recent search unasked.
        recent.set_selection_mode(gtk::SelectionMode::None);
        recent.set_activate_on_single_click(true);
        accessible_name(&recent, &tr!("Recent searches"));
        recent_scroll.set_child(Some(&recent));
        pages.add_named(&recent_scroll, Some("recent"));
        // Results: the list, and the selected result in a card beside it.
        let body = gtk::Box::new(gtk::Orientation::Horizontal, 14);
        body.set_homogeneous(false);
        let scroll = gtk::ScrolledWindow::new();
        scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        scroll.set_size_request(size.0 * 42 / 100, -1);
        let list = gtk::ListBox::new();
        list.add_css_class("tessel-dock-search-results");
        list.set_selection_mode(gtk::SelectionMode::Browse);
        list.set_activate_on_single_click(true);
        accessible_name(&list, &tr!("Search results"));
        scroll.set_child(Some(&list));
        body.append(&scroll);
        let card = gtk::Box::new(gtk::Orientation::Vertical, 10);
        card.add_css_class("tessel-dock-search-card");
        card.set_hexpand(true);
        let detail_title = gtk::Label::builder().xalign(0.0).build();
        detail_title.add_css_class("tessel-dock-search-card-title");
        detail_title.set_wrap(true);
        detail_title.set_wrap_mode(pango::WrapMode::WordChar);
        detail_title.set_lines(2);
        detail_title.set_ellipsize(pango::EllipsizeMode::End);
        let detail_kind = gtk::Label::builder().xalign(0.0).build();
        detail_kind.add_css_class("tessel-dock-subtitle");
        let detail_icon = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        detail_icon.add_css_class("tessel-dock-search-preview");
        detail_icon.set_halign(gtk::Align::Fill);
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let open = gtk::Button::with_label(&tr!("Open"));
        open.add_css_class("tessel-dock-search-action");
        let open_location = gtk::Button::with_label(&tr!("Open file location"));
        open_location.add_css_class("tessel-dock-search-action");
        buttons.append(&open);
        buttons.append(&open_location);
        let detail_text = gtk::Label::builder().xalign(0.0).build();
        detail_text.add_css_class("tessel-dock-subtitle");
        detail_text.set_wrap(true);
        detail_text.set_wrap_mode(pango::WrapMode::WordChar);
        detail_text.set_lines(5);
        detail_text.set_ellipsize(pango::EllipsizeMode::End);
        let details = gtk::Box::new(gtk::Orientation::Vertical, 8);
        let details_title = gtk::Label::builder().label(tr!("Details")).xalign(0.0).build();
        details_title.add_css_class("tessel-dock-app-section");
        details.append(&details_title);
        let detail_row = |title: &str| -> gtk::Label {
            let line = gtk::Box::new(gtk::Orientation::Horizontal, 12);
            let name = gtk::Label::builder().label(title).xalign(0.0).yalign(0.0).build();
            name.add_css_class("tessel-dock-subtitle");
            name.set_size_request(120, -1);
            let value = gtk::Label::builder().xalign(0.0).hexpand(true).build();
            value.set_wrap(true);
            value.set_wrap_mode(pango::WrapMode::WordChar);
            value.set_selectable(false);
            line.append(&name);
            line.append(&value);
            details.append(&line);
            value
        };
        let detail_folder = detail_row(&tr!("Folder"));
        let detail_modified = detail_row(&tr!("Last modified"));
        for widget in [detail_title.upcast_ref::<gtk::Widget>(), detail_kind.upcast_ref(), detail_icon.upcast_ref(),
                       buttons.upcast_ref(), detail_text.upcast_ref(), details.upcast_ref()] {
            card.append(widget);
        }
        body.append(&card);
        pages.add_named(&body, Some("results"));
        let empty = gtk::Box::new(gtk::Orientation::Vertical, 10);
        empty.set_halign(gtk::Align::Center);
        empty.set_valign(gtk::Align::Center);
        pack(&empty, &named_image("system-search-symbolic", 32), false);
        pack(&empty, &gtk::Label::new(Some(&tr!("No results found"))), false);
        let hint = gtk::Label::new(Some(&tr!("Try a different search.")));
        hint.add_css_class("tessel-dock-subtitle");
        pack(&empty, &hint, false);
        pages.add_named(&empty, Some("empty"));
        pack(&content, &pages, true);

        let state = Rc::new(State {
            widgets: SearchWidgets { popup: popup.clone(), field: field.clone(), entry: entry.clone(), pages, recent_title,
                recent: recent.clone(), list: list.clone(), filters: filters.clone(), back: back.clone(), detail_title, detail_kind,
                open: open.clone(), open_location: open_location.clone() },
            panel: self.this.clone(), head, detail_icon, detail_text, details, detail_folder, detail_modified,
            hits: RefCell::default(), apps: RefCell::default(), settings: RefCell::default(), files: RefCell::default(),
            filter: Cell::new(Filter::All), reselect: Cell::new(false), generation: Cell::new(0), query: RefCell::default(),
        });
        *self.state.borrow_mut() = Some(state.clone());
        host.set_popup_blur(&popup, true);

        let weak = Rc::downgrade(&state);
        entry.connect_changed(move |_| {
            if let Some(state) = weak.upgrade() {
                state.search();
            }
        });
        let weak = Rc::downgrade(&state);
        let activate = move || {
            if let Some(state) = weak.upgrade() {
                state.open_selected();
            }
        };
        if let Some(text) = entry_widget.downcast_ref::<gtk::Text>() {
            text.connect_activate(move |_| activate());
        } else if let Some(search) = entry_widget.downcast_ref::<gtk::SearchEntry>() {
            search.connect_activate(move |_| activate());
        }
        let weak = Rc::downgrade(&state);
        keys(&entry_widget, move |_widget, key| weak.upgrade().is_some_and(|state| state.entry_key(key)));
        let weak = Rc::downgrade(&state);
        back.connect_clicked(move |_| {
            if let Some(state) = weak.upgrade() {
                state.widgets.entry.set_text("");
            }
        });
        for (filter, chip) in &filters {
            let (weak, filter) = (Rc::downgrade(&state), *filter);
            chip.connect_toggled(move |chip| {
                if let (true, Some(state)) = (chip.is_active(), weak.upgrade()) {
                    state.filter.set(filter);
                    state.reselect.set(true);
                    state.render();
                }
            });
        }
        for each in [&list, &recent] {
            let weak = Rc::downgrade(&state);
            each.connect_row_selected(move |list, row| {
                if let Some(state) = weak.upgrade() {
                    if list == &state.widgets.list {
                        state.show_detail(row.and_then(hit_index));
                    }
                }
            });
            let weak = Rc::downgrade(&state);
            each.connect_row_activated(move |_list, row| {
                if let (Some(state), Some(index)) = (weak.upgrade(), hit_index(row)) {
                    state.open(index);
                }
            });
        }
        let weak = Rc::downgrade(&state);
        open.connect_clicked(move |_| {
            if let Some(state) = weak.upgrade() {
                state.open_selected();
            }
        });
        let weak = Rc::downgrade(&state);
        open_location.connect_clicked(move |_| {
            if let Some(state) = weak.upgrade() {
                state.open_location();
            }
        });
        popup.set_child(Some(&content));
        // The surface that has the keyboard closes everything when it loses it.
        let focused = field.clone().unwrap_or_else(|| popup.clone());
        let panel = self.this.clone();
        keys(&focused, move |_widget, key| {
            if key != gdk::Key::Escape {
                return false;
            }
            if let Some(panel) = panel.upgrade() {
                panel.close();
            }
            true
        });
        let panel = self.this.clone();
        focused.connect_is_active_notify(move |window| {
            let (panel, window) = (panel.clone(), window.clone());
            glib::idle_add_local_once(move || {
                if let Some(panel) = panel.upgrade() {
                    let ours = panel.widgets().is_some_and(|w| w.field.as_ref().unwrap_or(&w.popup) == &window);
                    if ours && !window.is_active() {
                        panel.close();
                    }
                }
            });
        });
        for window in [Some(popup.clone()), field.clone()].into_iter().flatten() {
            let panel = self.this.clone();
            window.connect_close_request(move |_| {
                if let Some(panel) = panel.upgrade() {
                    panel.close();
                }
                glib::Propagation::Stop
            });
        }
        state.search();
        content.set_visible(true);
        match pill {
            Some((x, y, _width, height)) => {
                // Above (or below) the bar, starting where the box starts.
                let left = x.min(geometry.width() - size.0 - 8).max(8);
                popup.set_anchor(Edge::Left, true);
                popup.set_margin(Edge::Left, left);
                if host.edge() == "top" {
                    popup.set_anchor(Edge::Top, true);
                    popup.set_margin(Edge::Top, y + height + FLYOUT_GAP);
                } else {
                    popup.set_anchor(Edge::Bottom, true);
                    popup.set_margin(Edge::Bottom, geometry.height() - y + FLYOUT_GAP);
                }
            }
            None => position_popup(&*host, &popup, &PopupAnchor::Widget(anchor.clone())),
        }
        popup.set_visible(true);
        if let Some(field) = &field {
            field.set_visible(true);
        }
        entry_widget.grab_focus();
    }
}

impl State {
    fn host(&self) -> Option<Rc<dyn MenuHost>> {
        self.panel.upgrade()?.host.upgrade()
    }

    /// A new query: applications at once, settings and files when they arrive.
    fn search(self: &Rc<Self>) {
        let (Some(host), Some(panel)) = (self.host(), self.panel.upgrade()) else { return };
        let sources = panel.sources();
        let query = tessel_core::pyjson::py_strip(&self.widgets.entry.text()).to_owned();
        if *self.query.borrow() == query && self.generation.get() > 0 {
            return;
        }
        let generation = self.generation.get() + 1;
        self.generation.set(generation);
        self.query.replace(query.clone());
        self.settings.borrow_mut().clear();
        self.files.borrow_mut().clear();
        let catalog = host.catalog();
        if query.is_empty() {
            self.apps.borrow_mut().clear();
            self.render();
            return;
        }
        self.apps.replace(catalog.borrow().search(&query).into_iter().take(FILTERED_LIMIT).collect());
        self.render();
        // Settings: Global Settings' own index, asked of its program.
        let weak = Rc::downgrade(self);
        let program = sources.settings_program.clone();
        let asked = query.clone();
        glib::spawn_future_local(async move {
            let arguments = [program.as_os_str(), std::ffi::OsStr::new("--find"), std::ffi::OsStr::new(&asked)];
            let flags = gio::SubprocessFlags::STDOUT_PIPE | gio::SubprocessFlags::STDERR_SILENCE;
            let Ok(process) = gio::Subprocess::newv(&arguments, flags) else { return };
            let Ok((output, _)) = process.communicate_utf8_future(None).await else { return };
            let Some(state) = weak.upgrade() else { return };
            if state.generation.get() == generation {
                let hits = parse_settings(output.as_deref().unwrap_or_default());
                if !hits.is_empty() {
                    state.settings.replace(hits);
                    state.render();
                }
            }
        });
        // Files and folders: walked on a worker thread.
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let found = gio::spawn_blocking(move || find_files(&sources.roots, &query, 4 * FILTERED_LIMIT)).await.unwrap_or_default();
            let Some(state) = weak.upgrade() else { return };
            if state.generation.get() == generation && !found.is_empty() {
                state.files.replace(found);
                state.render();
            }
        });
    }

    fn header(&self, list: &gtk::ListBox, title: &str) {
        let row = gtk::ListBoxRow::new();
        row.set_selectable(false);
        row.set_activatable(false);
        row.set_focusable(false);
        let label = gtk::Label::builder().label(title).xalign(0.0).build();
        label.add_css_class("tessel-dock-app-section");
        row.set_child(Some(&label));
        list.append(&row);
    }

    /// One result row; `trailing` (recent searches: when, and Remove) goes at its end.
    fn row(&self, list: &gtk::ListBox, index: usize, icon: &gtk::Image, title: &str, detail: &str, trailing: &[gtk::Widget]) {
        let row = gtk::ListBoxRow::new();
        // SAFETY: the key only ever stores a usize.
        unsafe { row.set_data(HIT_INDEX, index) };
        accessible_name(&row, title);
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 14);
        line.append(&icon_tile(icon));
        let texts = gtk::Box::new(gtk::Orientation::Vertical, 1);
        texts.set_valign(gtk::Align::Center);
        texts.set_hexpand(true);
        let name = gtk::Label::builder().label(title).xalign(0.0).build();
        name.add_css_class("tessel-dock-app-name");
        name.set_ellipsize(pango::EllipsizeMode::End);
        texts.append(&name);
        if !detail.is_empty() {
            let more = gtk::Label::builder().label(detail).xalign(0.0).build();
            more.add_css_class("tessel-dock-subtitle");
            more.set_ellipsize(pango::EllipsizeMode::Middle);
            texts.append(&more);
        }
        line.append(&texts);
        for widget in trailing {
            line.append(widget);
        }
        row.set_child(Some(&line));
        list.append(&row);
    }

    fn hit_row_content(&self, hit: &Hit, monitor: &gdk::Monitor) -> (gtk::Image, String, String) {
        match hit {
            Hit::App(app) => (menu_icon_image(app.icon.as_ref(), 28, monitor), app.name.clone(), tr!("Application")),
            Hit::Setting(setting) => {
                let icon = if setting.icon.is_empty() { "preferences-system" } else { setting.icon.as_str() };
                (named_image(icon, 28), setting.title.clone(), setting.section_title.clone())
            }
            Hit::File(file) => (popup::icon_image(Some(&file_icon(file)), 28),
                                file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(), folder_text(file)),
        }
    }

    /// The recent searches (or, with none yet, the most used applications).
    fn render_recent(self: &Rc<Self>) {
        let (Some(host), Some(panel)) = (self.host(), self.panel.upgrade()) else { return };
        let w = &self.widgets;
        for child in children(&w.recent) {
            w.recent.remove(&child);
        }
        let monitor = host.monitor();
        let catalog = host.catalog();
        let store = panel.sources().recent;
        let now = now_seconds();
        let mut hits: Vec<Hit> = Vec::new();
        for item in store.load() {
            let hit = match item.kind.as_str() {
                "app" => match catalog.borrow().get(&item.id) { Some(app) => Hit::App(app.clone()), None => continue },
                "setting" => {
                    let (section, key) = item.id.split_once('/').unwrap_or((item.id.as_str(), "__section__"));
                    Hit::Setting(SettingHit { section: section.into(), key: key.into(), title: item.title.clone(),
                        section_title: item.detail.clone(), detail: String::new(), icon: item.icon.clone() })
                }
                _ => { let path = PathBuf::from(&item.id); if path.exists() { Hit::File(path) } else { continue } }
            };
            let (icon, title, detail) = self.hit_row_content(&hit, &monitor);
            let when = gtk::Label::new(Some(&age_text(item.time, now)));
            when.add_css_class("tessel-dock-subtitle");
            let remove = gtk::Button::from_icon_name("window-close-symbolic");
            remove.add_css_class("flat");
            remove.add_css_class("tessel-dock-search-remove");
            remove.set_valign(gtk::Align::Center);
            remove.set_tooltip_text(Some(&tr!("Remove")));
            accessible_name(&remove, &format!("{}: {title}", tr!("Remove")));
            let (weak, store, kind, id) = (Rc::downgrade(self), store.clone(), item.kind.clone(), item.id.clone());
            remove.connect_clicked(move |_| {
                store.remove(&kind, &id);
                if let Some(state) = weak.upgrade() {
                    state.render();
                }
            });
            self.row(&w.recent, hits.len(), &icon, &title, &detail, &[when.upcast(), remove.upcast()]);
            hits.push(hit);
        }
        let remembered = !hits.is_empty();
        if !remembered {
            let mut apps = host.launch_history().map(|history| history.borrow().frequent(&catalog.borrow(), RECENT_LIMIT)).unwrap_or_default();
            if apps.is_empty() {
                apps = catalog.borrow().menu_apps().into_iter().take(RECENT_LIMIT).collect();
            }
            for app in apps {
                let hit = Hit::App(app);
                let (icon, title, detail) = self.hit_row_content(&hit, &monitor);
                self.row(&w.recent, hits.len(), &icon, &title, &detail, &[]);
                hits.push(hit);
            }
        }
        w.recent_title.set_text(&if remembered { tr!("Recent searches") } else { tr!("Top apps") });
        self.hits.replace(hits);
        self.head.set_visible_child_name("recent");
        w.pages.set_visible_child_name("recent");
        w.recent.set_selection_mode(gtk::SelectionMode::None);
    }

    /// Rebuild the list from what is known now, keeping the selected result.
    fn render(self: &Rc<Self>) {
        let Some(host) = self.host() else { return };
        if self.query.borrow().is_empty() {
            self.render_recent();
            return;
        }
        let w = &self.widgets;
        let kept = w.list.selected_row().and_then(|row| hit_index(&row)).and_then(|index| self.hits.borrow().get(index).map(hit_key))
            .filter(|_| !self.reselect.take());
        for child in children(&w.list) {
            w.list.remove(&child);
        }
        let monitor = host.monitor();
        let filter = self.filter.get();
        let wanted = |kind: Filter| filter == Filter::All || filter == kind;
        let limit = |all: usize| if filter == Filter::All { all } else { FILTERED_LIMIT };
        let apps: Vec<Hit> = if wanted(Filter::Apps) { self.apps.borrow().iter().take(limit(5)).cloned().map(Hit::App).collect() } else { Vec::new() };
        let settings: Vec<Hit> = if wanted(Filter::Settings) {
            self.settings.borrow().iter().take(limit(4)).cloned().map(Hit::Setting).collect()
        } else { Vec::new() };
        let (folders, files): (Vec<PathBuf>, Vec<PathBuf>) = self.files.borrow().iter().cloned().partition(|path| path.is_dir());
        let files: Vec<Hit> = if wanted(Filter::Files) { files.into_iter().take(limit(5)).map(Hit::File).collect() } else { Vec::new() };
        let folders: Vec<Hit> = if wanted(Filter::Folders) { folders.into_iter().take(limit(3)).map(Hit::File).collect() } else { Vec::new() };
        let mut groups = vec![(tr!("Applications"), apps), (tr!("Settings"), settings), (tr!("Files"), files), (tr!("Folders"), folders)];
        // The best match leads on its own; the rest follow under their kinds.
        let best = groups.iter_mut().find(|(_, hits)| !hits.is_empty()).map(|(_, hits)| hits.remove(0));
        let mut hits: Vec<Hit> = Vec::new();
        if let Some(best) = best {
            self.header(&w.list, &tr!("Best match"));
            let (icon, title, detail) = self.hit_row_content(&best, &monitor);
            self.row(&w.list, 0, &icon, &title, &detail, &[]);
            hits.push(best);
        }
        for (title, group) in groups {
            if group.is_empty() {
                continue;
            }
            self.header(&w.list, &title);
            for hit in group {
                let (icon, name, detail) = self.hit_row_content(&hit, &monitor);
                self.row(&w.list, hits.len(), &icon, &name, &detail, &[]);
                hits.push(hit);
            }
        }
        let selected = kept.and_then(|key| hits.iter().position(|hit| hit_key(hit) == key)).unwrap_or(0);
        let none = hits.is_empty();
        self.hits.replace(hits);
        self.head.set_visible_child_name("filters");
        w.pages.set_visible_child_name(if none { "empty" } else { "results" });
        match self.hit_row(&w.list, selected) {
            Some(row) => w.list.select_row(Some(&row)),
            None => self.show_detail(None),
        }
    }

    /// The list that is showing: recent searches, or results.
    fn shown_list(&self) -> gtk::ListBox {
        if self.query.borrow().is_empty() { self.widgets.recent.clone() } else { self.widgets.list.clone() }
    }

    fn hit_row(&self, list: &gtk::ListBox, index: usize) -> Option<gtk::ListBoxRow> {
        children(list).into_iter().filter_map(|child| child.downcast::<gtk::ListBoxRow>().ok()).find(|row| hit_index(row) == Some(index))
    }

    fn show_detail(&self, index: Option<usize>) {
        let w = &self.widgets;
        for child in children(&self.detail_icon) {
            self.detail_icon.remove(&child);
        }
        let hit = index.and_then(|index| self.hits.borrow().get(index).cloned());
        let Some(hit) = hit else {
            w.detail_title.set_text("");
            w.detail_kind.set_text("");
            self.detail_text.set_text("");
            w.open.set_visible(false);
            w.open_location.set_visible(false);
            self.details.set_visible(false);
            return;
        };
        let (icon, title, kind, text) = match &hit {
            Hit::App(app) => (popup::icon_image(app.icon.as_ref(), 96), app.name.clone(), tr!("Application"), app.description.clone()),
            Hit::Setting(setting) => (named_image(if setting.icon.is_empty() { "preferences-system" } else { setting.icon.as_str() }, 96),
                                      setting.title.clone(), format!("{} · {}", tr!("Settings"), setting.section_title), setting.detail.clone()),
            Hit::File(file) => (popup::icon_image(Some(&file_icon(file)), 96),
                                file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
                                if file.is_dir() { tr!("Folder") } else { gio::content_type_get_description(&gio::content_type_guess(Some(file), None::<&[u8]>).0).to_string() },
                                String::new()),
        };
        icon.set_hexpand(true);
        icon.set_halign(gtk::Align::Center);
        self.detail_icon.append(&icon);
        w.detail_title.set_text(&title);
        w.detail_kind.set_text(&kind);
        self.detail_text.set_text(&text);
        self.detail_text.set_visible(!text.is_empty());
        w.open.set_visible(true);
        let file = match &hit { Hit::File(file) => Some(file.clone()), _ => None };
        w.open_location.set_visible(file.is_some());
        self.details.set_visible(file.is_some());
        if let Some(file) = file {
            self.detail_folder.set_text(&folder_text(&file));
            let modified = std::fs::metadata(&file).and_then(|m| m.modified()).ok()
                .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                .and_then(|since| glib::DateTime::from_unix_local(since.as_secs() as i64).ok())
                .and_then(|date| date.format("%x %H:%M").ok()).map(|text| text.to_string()).unwrap_or_default();
            self.detail_modified.set_text(&modified);
        }
    }

    /// Up and Down in the field move through the results.
    fn entry_key(&self, key: gdk::Key) -> bool {
        let step: i64 = match key_name(key).as_str() {
            "Down" | "KP_Down" => 1,
            "Up" | "KP_Up" => -1,
            _ => return false,
        };
        let count = self.hits.borrow().len() as i64;
        if count == 0 {
            return true;
        }
        let list = self.shown_list();
        let current = list.selected_row().and_then(|row| hit_index(&row)).map(|index| index as i64).unwrap_or(-1);
        let next = (current + step).clamp(0, count - 1) as usize;
        if let Some(row) = self.hit_row(&list, next) {
            if list.selection_mode() == gtk::SelectionMode::None {
                list.set_selection_mode(gtk::SelectionMode::Single);
            }
            list.select_row(Some(&row));
            // Keep the selection in view without taking the keyboard from the field.
            if let Some(scroll) = list.ancestor(gtk::ScrolledWindow::static_type()).and_downcast::<gtk::ScrolledWindow>() {
                if let Some(bounds) = row.compute_bounds(&list) {
                    let adjustment = scroll.vadjustment();
                    let (top, bottom) = (bounds.y() as f64, (bounds.y() + bounds.height()) as f64);
                    if top < adjustment.value() {
                        adjustment.set_value((top - 34.0).max(adjustment.lower()));
                    } else if bottom > adjustment.value() + adjustment.page_size() {
                        adjustment.set_value(bottom - adjustment.page_size());
                    }
                }
            }
        }
        true
    }

    fn selected(&self) -> Option<usize> {
        let typed = !self.query.borrow().is_empty();
        // Enter with nothing selected opens the best match, but never a recent search unasked.
        self.shown_list().selected_row().and_then(|row| hit_index(&row)).or(typed.then_some(0))
    }

    fn open_selected(&self) {
        if let Some(index) = self.selected() {
            self.open(index);
        }
    }

    fn open_location(&self) {
        let Some(Hit::File(file)) = self.selected().and_then(|index| self.hits.borrow().get(index).cloned()) else { return };
        let Some(panel) = self.panel.upgrade() else { return };
        let folder = file.parent().unwrap_or(&file).to_path_buf();
        let display = WidgetExt::display(&self.widgets.popup);
        let _ = gio::AppInfo::launch_default_for_uri(&gio::File::for_path(folder).uri(), Some(&popup::launch_context(&display)));
        panel.close();
    }

    fn open(&self, index: usize) {
        let Some(hit) = self.hits.borrow().get(index).cloned() else { return };
        let (Some(panel), Some(host)) = (self.panel.upgrade(), self.host()) else { return };
        let display = WidgetExt::display(&self.widgets.popup);
        let sources = panel.sources();
        let remember = |kind: &str, id: String, title: &str, detail: &str, icon: &str| {
            sources.recent.record(RecentItem { kind: kind.into(), id, title: title.into(), detail: detail.into(), icon: icon.into(), time: now_seconds() });
        };
        match hit {
            Hit::App(app) => {
                remember("app", app.id.clone(), &app.name, "", "");
                let context: Rc<dyn LaunchContext> = Rc::new(popup::launch_context(&display));
                host.launch(&app.id, context);
            }
            Hit::Setting(setting) => {
                remember("setting", format!("{}/{}", setting.section, setting.key), &setting.title, &setting.section_title, &setting.icon);
                use std::ffi::OsStr;
                let program = sources.settings_program.clone();
                let mut arguments: Vec<&OsStr> = vec![program.as_os_str(), OsStr::new("--section"), OsStr::new(&setting.section)];
                if setting.key != "__section__" {
                    arguments.extend([OsStr::new("--key"), OsStr::new(&setting.key)]);
                }
                // GLib watches the child, so it is reaped when it ends.
                let _ = gio::Subprocess::newv(&arguments, gio::SubprocessFlags::NONE);
            }
            Hit::File(file) => {
                let name = file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                remember("file", file.to_string_lossy().into_owned(), &name, "", "");
                let uri = gio::File::for_path(&file).uri();
                let _ = gio::AppInfo::launch_default_for_uri(&uri, Some(&popup::launch_context(&display)));
            }
        }
        panel.close();
    }
}

/// What identifies a hit across two renderings of the list.
fn hit_key(hit: &Hit) -> String {
    match hit {
        Hit::App(app) => format!("app:{}", app.id),
        Hit::Setting(setting) => format!("setting:{}:{}", setting.section, setting.key),
        Hit::File(file) => format!("file:{}", file.display()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::testutil::TempDir;

    fn names(found: &[PathBuf]) -> Vec<String> {
        found.iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect()
    }

    #[test]
    fn files_match_every_word_and_the_best_names_come_first() {
        let dir = TempDir::new();
        let root = dir.join("home");
        for folder in ["Documents/Taxes/2025", "Pictures", ".cache/taxes"] {
            std::fs::create_dir_all(root.join(folder)).unwrap();
        }
        for file in ["Documents/Taxes/2025/Tax Return 2025.pdf", "Documents/notes about taxes.txt", "Pictures/taxi.png",
                     ".cache/taxes/taxes.tmp", "Documents/.taxes-hidden", "Documents/report.odt"] {
            std::fs::write(root.join(file), b"x").unwrap();
        }
        let found = find_files(&[root.clone()], "tax", 10);
        // Names that start with the query first, shorter before longer; hidden ones never.
        assert_eq!(names(&found), ["Taxes", "taxi.png", "Tax Return 2025.pdf", "notes about taxes.txt"]);
        assert_eq!(names(&find_files(&[root.clone()], "RETURN tax", 10)), ["Tax Return 2025.pdf"]);
        assert_eq!(find_files(&[root.clone()], "tax", 2).len(), 2);
        assert!(find_files(&[root.clone()], "   ", 10).is_empty());
        assert!(find_files(&[root.clone()], "nothing-like-this", 10).is_empty());
        // The same folder given twice, or a root inside another, lists a file once.
        let twice = find_files(&[root.join("Documents"), root.clone()], "report", 10);
        assert_eq!(names(&twice), ["report.odt"]);
    }

    #[test]
    fn the_walk_stops_at_its_depth() {
        let dir = TempDir::new();
        let root = dir.join("deep");
        let mut folder = root.clone();
        for level in 0..8 {
            folder = folder.join(format!("level{level}"));
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join(format!("needle{level}.txt")), b"x").unwrap();
        }
        let found = names(&find_files(&[root], "needle", 20));
        assert!(found.contains(&"needle0.txt".to_owned()) && found.contains(&format!("needle{}.txt", WALK_DEPTH - 2)), "{found:?}");
        assert!(!found.contains(&"needle7.txt".to_owned()), "{found:?}");
    }

    #[test]
    fn settings_answers_are_read_and_bad_ones_ignored() {
        let text = r#"[{"section":"dock","key":"tray_icon_size","title":"System tray icon size","section_title":"Dock/Panel","detail":"d","icon":"view-more"},
                       {"section":"","key":"x","title":"no section"}, {"section":"audio","key":"__section__","title":"Audio"}]"#;
        let hits = parse_settings(text);
        assert_eq!(hits.len(), 2);
        assert_eq!((hits[0].section.as_str(), hits[0].key.as_str(), hits[0].icon.as_str()), ("dock", "tray_icon_size", "view-more"));
        assert_eq!(hits[1].key, "__section__");
        assert!(parse_settings("usage: tessel-settings").is_empty() && parse_settings("{}").is_empty() && parse_settings("").is_empty());
    }

    #[test]
    fn recent_searches_are_newest_first_without_repeats() {
        let dir = TempDir::new();
        let store = RecentStore(dir.join("state/search-recent.json"));
        assert!(store.load().is_empty());
        let item = |kind: &str, id: &str, time: i64| RecentItem { kind: kind.into(), id: id.into(), title: id.to_uppercase(),
            detail: String::new(), icon: String::new(), time };
        store.record(item("app", "a.desktop", 10));
        store.record(item("setting", "dock/tray_icon_size", 20));
        store.record(item("app", "a.desktop", 30));
        let ids: Vec<(String, i64)> = store.load().into_iter().map(|i| (i.id, i.time)).collect();
        assert_eq!(ids, [("a.desktop".to_owned(), 30), ("dock/tray_icon_size".to_owned(), 20)]);
        for n in 0..20 {
            store.record(item("file", &format!("/tmp/f{n}"), 100 + n));
        }
        let all = store.load();
        assert_eq!(all.len(), RECENT_LIMIT);
        assert_eq!(all[0].id, "/tmp/f19");
        store.remove("file", "/tmp/f19");
        assert_eq!(store.load()[0].id, "/tmp/f18");
        std::fs::write(&store.0, "not json").unwrap();
        assert!(store.load().is_empty());
        std::fs::write(&store.0, r#"[{"kind":"nonsense","id":"x"},{"kind":"app","id":""},{"kind":"app","id":"b.desktop","title":"B"}]"#).unwrap();
        assert_eq!(store.load().len(), 1);
    }
}
