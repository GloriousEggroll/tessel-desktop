//! The panel's Search flyout, opened by the Search button (the `search`
//! group): one field that finds applications, Global Settings entries and
//! files, with the selected result shown beside the list. It is not the
//! application menu: no categories, no grid, no pins.
//!
//! # Public API
//! - [`SearchPanel::new(host)`] → `Rc<SearchPanel>`, one per dock clone;
//!   `toggle(anchor)`, `close()`, `is_open()`, `window()`, `widgets()`.
//! - [`find_files`] / [`matches`] (pure): the file search.
//! - [`parse_settings`]: the `tessel-settings --find` answer.
//!
//! Surfaces: `tessel-dock-search` (OVERLAY, keyboard EXCLUSIVE while open,
//! class `<popup_class>-applications`, so it is styled like the application
//! menu) and one `tessel-dock-menu-dismiss` per monitor.
//!
//! Before anything is typed it lists the most used applications and recent
//! files. Applications come from the catalog at once; settings (asked of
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

/// The flyout's size on a screen with room for it.
pub const PANEL_SIZE: (i32, i32) = (720, 520);
const APP_LIMIT: usize = 6;
const SETTING_LIMIT: usize = 5;
const FILE_LIMIT: usize = 6;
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

/// Widget handles of an open flyout.
#[derive(Clone)]
pub struct SearchWidgets {
    pub popup: gtk::Window,
    pub entry: gtk::SearchEntry,
    pub list: gtk::ListBox,
    pub results: gtk::Stack,
    pub detail_title: gtk::Label,
    pub detail_kind: gtk::Label,
    pub open: gtk::Button,
}

struct State {
    widgets: SearchWidgets,
    panel: Weak<SearchPanel>,
    detail_icon: gtk::Box,
    detail_text: gtk::Label,
    hits: RefCell<Vec<Hit>>,
    apps: RefCell<Vec<AppEntry>>,
    settings: RefCell<Vec<SettingHit>>,
    files: RefCell<Vec<PathBuf>>,
    /// Counts queries, so a late answer to an older one is dropped.
    generation: Cell<u64>,
    query: RefCell<String>,
}

/// Where settings and files are looked for. The default is the real thing;
/// tests give a program and folders of their own.
#[derive(Clone, Debug)]
pub struct Sources {
    /// Answers `--find QUERY` and opens `--section S [--key K]`.
    pub settings_program: PathBuf,
    pub roots: Vec<PathBuf>,
    /// List recently used files before anything is typed.
    pub recent: bool,
}

impl Default for Sources {
    fn default() -> Self {
        Self { settings_program: tessel_core::paths::program("tessel-settings"), roots: file_roots(), recent: true }
    }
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

impl SearchPanel {
    pub fn new(host: Weak<dyn MenuHost>) -> Rc<Self> {
        Rc::new_cyclic(|this| SearchPanel { sources: RefCell::new(None), host, state: RefCell::new(None), backdrops: RefCell::new(Vec::new()), this: this.clone() })
    }

    pub fn is_open(&self) -> bool { self.state.borrow().is_some() }

    /// Replace where settings and files come from (tests).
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

    /// Open beside `anchor` (the Search button), or close when open.
    pub fn toggle(&self, anchor: &gtk::Widget) {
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
        let popup = surface(application.as_ref(), &monitor, "tessel-dock-search", Layer::Overlay, true);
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
        popup.set_keyboard_mode(KeyboardMode::Exclusive);

        let content = gtk::Box::new(gtk::Orientation::Vertical, 12);
        content.add_css_class("tessel-dock-popup");
        content.add_css_class("tessel-dock-app-menu");
        content.add_css_class("tessel-dock-search-panel");
        let geometry = monitor.geometry();
        content.set_size_request(PANEL_SIZE.0.min(geometry.width() - 48).max(320), PANEL_SIZE.1.min(geometry.height() - 140).max(240));
        let entry = gtk::SearchEntry::builder().placeholder_text(tr!("Search for apps, settings and files")).build();
        entry.set_search_delay(60);
        accessible_name(&entry, &tr!("Search"));
        pack(&content, &entry, false);

        let body = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        let scroll = gtk::ScrolledWindow::new();
        scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        scroll.set_hexpand(true);
        let list = gtk::ListBox::new();
        list.add_css_class("tessel-dock-search-results");
        list.set_selection_mode(gtk::SelectionMode::Browse);
        list.set_activate_on_single_click(true);
        accessible_name(&list, &tr!("Search results"));
        scroll.set_child(Some(&list));
        let results = gtk::Stack::new();
        results.set_hexpand(true);
        results.add_named(&scroll, Some("results"));
        let empty = gtk::Box::new(gtk::Orientation::Vertical, 10);
        empty.set_halign(gtk::Align::Center);
        empty.set_valign(gtk::Align::Center);
        pack(&empty, &named_image("system-search-symbolic", 32), false);
        pack(&empty, &gtk::Label::new(Some(&tr!("No results found"))), false);
        let hint = gtk::Label::new(Some(&tr!("Try a different search.")));
        hint.add_css_class("tessel-dock-subtitle");
        pack(&empty, &hint, false);
        results.add_named(&empty, Some("empty"));
        body.append(&results);
        body.append(&gtk::Separator::new(gtk::Orientation::Vertical));

        // The selected result: what it is, and the button that opens it.
        let detail = gtk::Box::new(gtk::Orientation::Vertical, 8);
        detail.add_css_class("tessel-dock-search-detail");
        detail.set_size_request(250, -1);
        detail.set_valign(gtk::Align::Center);
        let detail_icon = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        detail_icon.set_halign(gtk::Align::Center);
        let detail_title = gtk::Label::new(None);
        detail_title.add_css_class("tessel-dock-title");
        detail_title.set_wrap(true);
        detail_title.set_wrap_mode(pango::WrapMode::WordChar);
        detail_title.set_justify(gtk::Justification::Center);
        detail_title.set_max_width_chars(24);
        detail_title.set_lines(3);
        detail_title.set_ellipsize(pango::EllipsizeMode::End);
        let detail_kind = gtk::Label::new(None);
        detail_kind.add_css_class("tessel-dock-subtitle");
        let detail_text = gtk::Label::new(None);
        detail_text.add_css_class("tessel-dock-subtitle");
        detail_text.set_wrap(true);
        detail_text.set_wrap_mode(pango::WrapMode::WordChar);
        detail_text.set_justify(gtk::Justification::Center);
        detail_text.set_max_width_chars(28);
        detail_text.set_lines(4);
        detail_text.set_ellipsize(pango::EllipsizeMode::End);
        let open = gtk::Button::with_label(&tr!("Open"));
        open.add_css_class("suggested-action");
        open.set_halign(gtk::Align::Center);
        for widget in [detail_icon.upcast_ref::<gtk::Widget>(), detail_title.upcast_ref(), detail_kind.upcast_ref(),
                       detail_text.upcast_ref(), open.upcast_ref()] {
            detail.append(widget);
        }
        body.append(&detail);
        pack(&content, &body, true);

        let state = Rc::new(State {
            widgets: SearchWidgets { popup: popup.clone(), entry: entry.clone(), list: list.clone(), results,
                detail_title, detail_kind, open: open.clone() },
            panel: self.this.clone(), detail_icon, detail_text,
            hits: RefCell::default(), apps: RefCell::default(), settings: RefCell::default(), files: RefCell::default(),
            generation: Cell::new(0), query: RefCell::default(),
        });
        *self.state.borrow_mut() = Some(state.clone());
        host.set_popup_blur(&popup, true);

        let weak = Rc::downgrade(&state);
        entry.connect_search_changed(move |_| {
            if let Some(state) = weak.upgrade() {
                state.search();
            }
        });
        let weak = Rc::downgrade(&state);
        entry.connect_activate(move |_| {
            if let Some(state) = weak.upgrade() {
                state.open_selected();
            }
        });
        let weak = Rc::downgrade(&state);
        keys(&entry, move |_widget, key| weak.upgrade().is_some_and(|state| state.entry_key(key)));
        let panel = self.this.clone();
        entry.connect_stop_search(move |_| {
            if let Some(panel) = panel.upgrade() {
                panel.close();
            }
        });
        let weak = Rc::downgrade(&state);
        list.connect_row_selected(move |_list, row| {
            if let Some(state) = weak.upgrade() {
                state.show_detail(row.and_then(hit_index));
            }
        });
        let weak = Rc::downgrade(&state);
        list.connect_row_activated(move |_list, row| {
            if let (Some(state), Some(index)) = (weak.upgrade(), hit_index(row)) {
                state.open(index);
            }
        });
        let weak = Rc::downgrade(&state);
        open.connect_clicked(move |_| {
            if let Some(state) = weak.upgrade() {
                state.open_selected();
            }
        });
        popup.set_child(Some(&content));
        let panel = self.this.clone();
        keys(&popup, move |_widget, key| {
            if key != gdk::Key::Escape {
                return false;
            }
            if let Some(panel) = panel.upgrade() {
                panel.close();
            }
            true
        });
        let panel = self.this.clone();
        popup.connect_is_active_notify(move |popup| {
            let (panel, popup) = (panel.clone(), popup.clone());
            glib::idle_add_local_once(move || {
                if let Some(panel) = panel.upgrade() {
                    if panel.window().as_ref() == Some(&popup) && !popup.is_active() {
                        panel.close();
                    }
                }
            });
        });
        let panel = self.this.clone();
        popup.connect_close_request(move |_| {
            if let Some(panel) = panel.upgrade() {
                panel.close();
            }
            glib::Propagation::Stop
        });
        state.search();
        content.set_visible(true);
        position_popup(&*host, &popup, &PopupAnchor::Widget(anchor.clone()));
        popup.set_visible(true);
        entry.grab_focus();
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
        let generation = self.generation.get() + 1;
        self.generation.set(generation);
        self.query.replace(query.clone());
        self.settings.borrow_mut().clear();
        self.files.borrow_mut().clear();
        let catalog = host.catalog();
        if query.is_empty() {
            // Nothing typed yet: the most used applications and recent files.
            let mut apps = host.launch_history().map(|history| history.borrow().frequent(&catalog.borrow(), APP_LIMIT)).unwrap_or_default();
            if apps.is_empty() {
                apps = catalog.borrow().menu_apps().into_iter().take(APP_LIMIT).collect();
            }
            self.apps.replace(apps);
            self.files.replace(if sources.recent { recent_files(FILE_LIMIT) } else { Vec::new() });
            self.render();
            return;
        }
        self.apps.replace(catalog.borrow().search(&query).into_iter().take(APP_LIMIT).collect());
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
                let hits: Vec<SettingHit> = parse_settings(output.as_deref().unwrap_or_default()).into_iter().take(SETTING_LIMIT).collect();
                if !hits.is_empty() {
                    state.settings.replace(hits);
                    state.render();
                }
            }
        });
        // Files: walked on a worker thread.
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let found = gio::spawn_blocking(move || find_files(&sources.roots, &query, FILE_LIMIT)).await.unwrap_or_default();
            let Some(state) = weak.upgrade() else { return };
            if state.generation.get() == generation && !found.is_empty() {
                state.files.replace(found);
                state.render();
            }
        });
    }

    fn header(&self, title: &str) {
        let row = gtk::ListBoxRow::new();
        row.set_selectable(false);
        row.set_activatable(false);
        row.set_focusable(false);
        let label = gtk::Label::builder().label(title).xalign(0.0).build();
        label.add_css_class("tessel-dock-app-section");
        row.set_child(Some(&label));
        self.widgets.list.append(&row);
    }

    fn row(&self, index: usize, icon: &gtk::Image, title: &str, detail: &str) {
        let row = gtk::ListBoxRow::new();
        // SAFETY: the key only ever stores a usize.
        unsafe { row.set_data(HIT_INDEX, index) };
        accessible_name(&row, title);
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        line.append(icon);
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
        row.set_child(Some(&line));
        self.widgets.list.append(&row);
    }

    /// Rebuild the list from what is known now, keeping the selected result.
    fn render(self: &Rc<Self>) {
        let Some(host) = self.host() else { return };
        let w = &self.widgets;
        let kept = w.list.selected_row().and_then(|row| hit_index(&row)).and_then(|index| self.hits.borrow().get(index).map(hit_key));
        for child in children(&w.list) {
            w.list.remove(&child);
        }
        let monitor = host.monitor();
        let typed = !self.query.borrow().is_empty();
        let mut hits: Vec<Hit> = Vec::new();
        let apps = self.apps.borrow().clone();
        if !apps.is_empty() {
            self.header(&if typed { tr!("Applications") } else { tr!("Frequent") });
            for app in apps {
                let detail = if app.generic_name.is_empty() { app.description.clone() } else { app.generic_name.clone() };
                self.row(hits.len(), &menu_icon_image(app.icon.as_ref(), 28, &monitor), &app.name, &detail);
                hits.push(Hit::App(app));
            }
        }
        let settings = self.settings.borrow().clone();
        if !settings.is_empty() {
            self.header(&tr!("Settings"));
            for setting in settings {
                let icon = if setting.icon.is_empty() { "preferences-system" } else { setting.icon.as_str() };
                self.row(hits.len(), &named_image(icon, 28), &setting.title, &setting.section_title);
                hits.push(Hit::Setting(setting));
            }
        }
        let files = self.files.borrow().clone();
        if !files.is_empty() {
            self.header(&if typed { tr!("Files") } else { tr!("Recent files") });
            for file in files {
                let name = file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                self.row(hits.len(), &popup::icon_image(Some(&file_icon(&file)), 28), &name, &folder_text(&file));
                hits.push(Hit::File(file));
            }
        }
        let wanted = kept.and_then(|key| hits.iter().position(|hit| hit_key(hit) == key)).unwrap_or(0);
        let none = hits.is_empty();
        self.hits.replace(hits);
        w.results.set_visible_child_name(if none { "empty" } else { "results" });
        match self.hit_row(wanted) {
            Some(row) => w.list.select_row(Some(&row)),
            None => self.show_detail(None),
        }
    }

    fn hit_row(&self, index: usize) -> Option<gtk::ListBoxRow> {
        children(&self.widgets.list).into_iter().filter_map(|child| child.downcast::<gtk::ListBoxRow>().ok())
            .find(|row| hit_index(row) == Some(index))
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
            return;
        };
        let (icon, title, kind, text) = match &hit {
            Hit::App(app) => (popup::icon_image(app.icon.as_ref(), 72), app.name.clone(), tr!("Application"), app.description.clone()),
            Hit::Setting(setting) => (named_image(if setting.icon.is_empty() { "preferences-system" } else { setting.icon.as_str() }, 72),
                                      setting.title.clone(), format!("{} · {}", tr!("Settings"), setting.section_title), setting.detail.clone()),
            Hit::File(file) => (popup::icon_image(Some(&file_icon(file)), 72),
                                file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(), tr!("Files"), folder_text(file)),
        };
        self.detail_icon.append(&icon);
        w.detail_title.set_text(&title);
        w.detail_kind.set_text(&kind);
        self.detail_text.set_text(&text);
        w.open.set_visible(true);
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
        let current = self.widgets.list.selected_row().and_then(|row| hit_index(&row)).map(|index| index as i64).unwrap_or(-1);
        let next = (current + step).clamp(0, count - 1) as usize;
        if let Some(row) = self.hit_row(next) {
            self.widgets.list.select_row(Some(&row));
            // Keep the selection in view without taking the keyboard from the field.
            if let Some(scroll) = self.widgets.list.ancestor(gtk::ScrolledWindow::static_type()).and_downcast::<gtk::ScrolledWindow>() {
                if let Some(bounds) = row.compute_bounds(&self.widgets.list) {
                    let adjustment = scroll.vadjustment();
                    let (top, bottom) = (bounds.y() as f64, (bounds.y() + bounds.height()) as f64);
                    if top < adjustment.value() {
                        adjustment.set_value((top - 30.0).max(adjustment.lower()));
                    } else if bottom > adjustment.value() + adjustment.page_size() {
                        adjustment.set_value(bottom - adjustment.page_size());
                    }
                }
            }
        }
        true
    }

    fn open_selected(&self) {
        let index = self.widgets.list.selected_row().and_then(|row| hit_index(&row)).unwrap_or(0);
        self.open(index);
    }

    fn open(&self, index: usize) {
        let Some(hit) = self.hits.borrow().get(index).cloned() else { return };
        let (Some(panel), Some(host)) = (self.panel.upgrade(), self.host()) else { return };
        let display = WidgetExt::display(&self.widgets.popup);
        match hit {
            Hit::App(app) => {
                let context: Rc<dyn LaunchContext> = Rc::new(popup::launch_context(&display));
                host.launch(&app.id, context);
            }
            Hit::Setting(setting) => {
                let program = panel.sources().settings_program;
                use std::ffi::OsStr;
                let mut arguments: Vec<&OsStr> = vec![program.as_os_str(), OsStr::new("--section"), OsStr::new(&setting.section)];
                if setting.key != "__section__" {
                    arguments.extend([OsStr::new("--key"), OsStr::new(&setting.key)]);
                }
                // GLib watches the child, so it is reaped when it ends.
                let _ = gio::Subprocess::newv(&arguments, gio::SubprocessFlags::NONE);
            }
            Hit::File(file) => {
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

/// The most recently used local files that still exist.
fn recent_files(limit: usize) -> Vec<PathBuf> {
    let mut items: Vec<(i64, PathBuf)> = gtk::RecentManager::default().items().into_iter().filter_map(|info| {
        let path = gio::File::for_uri(&info.uri()).path()?;
        path.is_file().then(|| (info.modified().to_unix(), path))
    }).collect();
    items.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    items.dedup_by(|a, b| a.1 == b.1);
    items.into_iter().take(limit).map(|item| item.1).collect()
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
}
