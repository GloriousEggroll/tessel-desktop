//! Desktop Behavior "Workspace rules": an app's windows open on a chosen
//! workspace (i3/sway `assign`), optionally switching to it.
//! `$XDG_CONFIG_HOME/tessel/workspace-rules.json` is the source of truth;
//! rc.xml gets a managed `<windowRules>` block of `SendToDesktop` rules that
//! tessel-wc runs when a window first maps, regenerated from it ([`sync_rc`]).
//! The identifier is the Wayland app_id or, for X11 programs, the WM_CLASS
//! class; tessel-wc compares it (and the title glob) case-insensitively.
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};

use gtk::prelude::*;
use serde_json::{json, Map, Value};
use tessel_core::tr;
use tessel_displays::compat::fsx::{self, Replace};
use tessel_displays::labwc::{html_escape, labwc_config_path, reconfigure_labwc, BlockWrite};
use tessel_dock::core::app_catalog::AppCatalog;
use tessel_tiling::client::{ClientError, Reply};

use crate::snap_layouts::Reconfigure;
use crate::util::Runner;
use crate::window_positions::{app_label, glob_escape, same_app, socket_source, write_marked_block_with, AppLabel, AppLookup,
                              Markers, WindowSource, OWN_APP_ID};

pub const RULES_BEGIN: &str = "<!-- tessel workspace rules begin -->";
pub const RULES_END: &str = "<!-- tessel workspace rules end -->";
pub const RULES_MARKERS: Markers = (RULES_BEGIN, RULES_END);
/// Entries shown at most in the app list (open windows come on top of these).
const LIST_LIMIT: usize = 12;

// ------------------------------------------------------------------- model

/// One rule: windows of `app_id` (whose title contains `title`, when set)
/// open on workspace `workspace` (1-based).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceRule {
    pub app_id: String,
    /// The app's name when it was saved (shown when no desktop entry is found).
    pub name: String,
    /// Text the window title must contain when the window opens; "" for any.
    pub title: String,
    pub workspace: i64,
    /// Switch to that workspace when such a window opens.
    pub follow: bool,
}

impl WorkspaceRule {
    /// A saved entry; None when it lacks an app or a valid workspace.
    pub fn from_value(value: &Value) -> Option<Self> {
        let object = value.as_object()?;
        let app_id = object.get("app_id")?.as_str()?.trim().to_owned();
        let workspace = object.get("workspace")?.as_i64()?;
        if app_id.is_empty() || workspace < 1 {
            return None;
        }
        Some(Self {
            name: object.get("name").and_then(Value::as_str).filter(|n| !n.is_empty()).unwrap_or(&app_id).to_owned(),
            title: object.get("title").and_then(Value::as_str).unwrap_or_default().trim().to_owned(),
            follow: object.get("follow").and_then(Value::as_bool).unwrap_or(false),
            app_id, workspace,
        })
    }

    pub fn to_value(&self) -> Value {
        json!({"app_id": self.app_id, "name": self.name, "title": self.title, "workspace": self.workspace, "follow": self.follow})
    }

    /// Same app and same title text: one rule each.
    pub fn same_target(&self, app_id: &str, title: &str) -> bool {
        same_app(&self.app_id, app_id) && self.title.trim().to_lowercase() == title.trim().to_lowercase()
    }

    /// The `<windowRule>` for this entry, indented for the block.
    pub fn rule(&self) -> String {
        let title = if self.title.is_empty() {
            String::new()
        } else {
            format!(" title=\"*{}*\"", html_escape(&glob_escape(&self.title)))
        };
        format!("  <windowRule identifier=\"{}\"{title}>\n    \
                 <action name=\"SendToDesktop\" to=\"{}\" follow=\"{}\"/>\n  \
                 </windowRule>",
                html_escape(&glob_escape(&self.app_id)), self.workspace, if self.follow { "yes" } else { "no" })
    }
}

/// `workspace-rules.json`: unknown top-level keys are kept (in `data`,
/// without `rules`); invalid entries and later duplicates are left out.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WorkspaceRules {
    pub data: Map<String, Value>,
    pub rules: Vec<WorkspaceRule>,
}

impl WorkspaceRules {
    pub fn parse(text: &str) -> Self {
        let mut data = match serde_json::from_str::<Value>(text) {
            Ok(Value::Object(data)) => data,
            _ => Map::new(),
        };
        let mut rules: Vec<WorkspaceRule> = Vec::new();
        let saved = data.shift_remove("rules");
        for rule in saved.as_ref().and_then(Value::as_array).into_iter().flatten().filter_map(WorkspaceRule::from_value) {
            if !rules.iter().any(|r| r.same_target(&rule.app_id, &rule.title)) {
                rules.push(rule);
            }
        }
        Self { data, rules }
    }

    /// A missing or unreadable file is no rules.
    pub fn load(path: &Path) -> Self {
        std::fs::read_to_string(path).map(|text| Self::parse(&text)).unwrap_or_default()
    }

    pub fn get(&self, app_id: &str, title: &str) -> Option<&WorkspaceRule> {
        self.rules.iter().find(|r| r.same_target(app_id, title))
    }

    /// Save `rule`, replacing the rule for the same app and title in its place.
    pub fn set(&mut self, rule: WorkspaceRule) {
        match self.rules.iter_mut().find(|r| r.same_target(&rule.app_id, &rule.title)) {
            Some(existing) => *existing = rule,
            None => self.rules.push(rule),
        }
    }

    /// False when there was no such rule.
    pub fn remove(&mut self, app_id: &str, title: &str) -> bool {
        let before = self.rules.len();
        self.rules.retain(|r| !r.same_target(app_id, title));
        self.rules.len() != before
    }

    pub fn to_json(&self) -> String {
        let mut data = Map::new();
        if !self.data.contains_key("version") {
            data.insert("version".into(), json!(1));
        }
        data.extend(self.data.clone());
        data.insert("rules".into(), Value::Array(self.rules.iter().map(WorkspaceRule::to_value).collect()));
        let mut text = serde_json::to_string_pretty(&Value::Object(data)).unwrap_or_default();
        text.push('\n');
        text
    }

    /// Atomic, 0600.
    pub fn save(&self, path: &Path) -> Result<(), String> {
        fsx::atomic_write_with(path, self.to_json().as_bytes(), 0o600, ".workspace-rules.json.", &fsx::os_replace)
    }
}

/// `$XDG_CONFIG_HOME/tessel/workspace-rules.json`.
pub fn config_path() -> PathBuf { tessel_core::paths::config_home().join("tessel").join("workspace-rules.json") }

// ------------------------------------------------------------------ rc.xml

/// The managed block for these rules; None when there are none. tessel-wc
/// runs every matching rule in order, so a rule with a title comes after the
/// app's rule without one and wins for the windows it matches.
pub fn block_text(rules: &[WorkspaceRule]) -> Option<String> {
    let valid = rules.iter().filter(|r| !r.app_id.is_empty() && r.workspace >= 1);
    let (general, titled): (Vec<&WorkspaceRule>, Vec<&WorkspaceRule>) = valid.partition(|r| r.title.is_empty());
    let lines: Vec<String> = general.into_iter().chain(titled).map(WorkspaceRule::rule).collect();
    if lines.is_empty() {
        return None;
    }
    let mut block = vec![RULES_BEGIN.to_owned(), "<windowRules>".to_owned()];
    block.extend(lines);
    block.push("</windowRules>".into());
    block.push(RULES_END.into());
    Some(block.join("\n"))
}

/// The managed block in rc.xml text, markers included.
pub fn current_block(text: &str) -> Option<&str> { crate::window_positions::current_marked_block(text, RULES_MARKERS) }

/// rc.xml text with the managed block replaced, added or (None) removed.
pub fn with_block(text: &str, block: Option<&str>) -> Result<String, String> {
    crate::window_positions::with_marked_block(text, RULES_MARKERS, block)
}

/// Atomically make rc.xml's workspace rules block say `block` (None removes it).
pub fn write_block_with(path: &Path, block: Option<&str>, replace: Replace) -> Result<BlockWrite, String> {
    write_marked_block_with(path, RULES_MARKERS, block, replace)
}

/// Regenerate rc.xml's block from `rules`; only when that changed the file,
/// have tessel-wc read it again.
pub fn sync_rc_with(rc: &Path, rules: &WorkspaceRules, replace: Replace,
                    reconfigure: &dyn Fn() -> (bool, Option<String>)) -> Result<BlockWrite, String> {
    let written = write_block_with(rc, block_text(&rules.rules).as_deref(), replace)?;
    if written == BlockWrite::Written {
        if let (false, error) = reconfigure() {
            return Err(format!("tessel-wc did not reload rc.xml: {}", error.unwrap_or_default()));
        }
    }
    Ok(written)
}

/// The saved JSON written to the running session's rc.xml.
pub fn sync_rc() -> Result<BlockWrite, String> {
    sync_rc_with(&labwc_config_path(), &WorkspaceRules::load(&config_path()), &fsx::os_replace, &reconfigure_labwc)
}

/// Whether rc.xml's block already says what `rules` says.
pub fn rc_in_sync(rc: &Path, rules: &WorkspaceRules) -> bool {
    let text = std::fs::read_to_string(rc).unwrap_or_default();
    current_block(&text) == block_text(&rules.rules).as_deref()
}

// --------------------------------------------------------------- workspaces

/// The workspaces of an rc.xml (one name each, "" when unnamed); one
/// unnamed workspace when it cannot be read.
pub fn rc_workspaces(rc: &Path) -> Vec<String> {
    let mut data = std::fs::read(rc).ok();
    if data.is_none() {
        let dirs = std::env::var("XDG_CONFIG_DIRS").ok().filter(|v| !v.is_empty()).unwrap_or_else(|| "/etc/xdg".into());
        data = dirs.split(':').find_map(|base| std::fs::read(Path::new(base).join("tessel-wc/rc.xml")).ok());
    }
    data.and_then(|data| gs_system::workspace_config::read_names(&data).ok()).unwrap_or_else(|| vec![String::new()])
}

/// How a workspace is named on the page.
pub fn workspace_label(number: i64, name: &str) -> String {
    let plain = name.is_empty() || name == number.to_string() || name == format!("Workspace {number}");
    if plain {
        tr!("Workspace {number}", number = number)
    } else {
        tr!("Workspace {number}: {name}", number = number, name = name)
    }
}

pub type WorkspaceList = Rc<dyn Fn() -> Vec<String>>;

// --------------------------------------------------------------------- apps

/// An app the user can pick: an open window's app or an installed app.
#[derive(Clone, Debug, Default)]
pub struct AppChoice {
    /// What tessel-wc matches: the app_id (WM_CLASS class for X11 programs).
    pub app_id: String,
    pub name: String,
    pub icon: Option<gio::Icon>,
    /// A window of it is open now; its title.
    pub open: bool,
    pub title: String,
}

/// The identifier an installed app's windows carry: its StartupWMClass, else
/// its desktop file name without `.desktop` (as Wayland apps set app_id).
pub fn installed_identifier(desktop_id: &str, startup_wm_class: &str) -> String {
    let class = startup_wm_class.trim();
    if !class.is_empty() {
        return class.to_owned();
    }
    desktop_id.strip_suffix(".desktop").unwrap_or(desktop_id).to_owned()
}

/// Installed apps shown in menus, alphabetical, one per identifier.
pub fn installed_choices(catalog: &AppCatalog) -> Vec<AppChoice> {
    let mut choices: Vec<AppChoice> = Vec::new();
    for entry in catalog.menu_apps() {
        let app_id = installed_identifier(&entry.id, &entry.startup_wm_class);
        if app_id.is_empty() || choices.iter().any(|c| same_app(&c.app_id, &app_id)) {
            continue;
        }
        let name = if entry.name.is_empty() { app_id.clone() } else { entry.name.clone() };
        choices.push(AppChoice { app_id, name, icon: entry.icon.clone(), open: false, title: String::new() });
    }
    choices
}

pub type InstalledList = Rc<dyn Fn() -> Vec<AppChoice>>;

/// Open windows' apps from a `windows` reply (any tessel-wc version), one per
/// app, without dialogs and `own` (app_ids).
pub fn parse_open_apps(reply: &Reply, own: &[String]) -> Vec<(String, String)> {
    let mut apps: Vec<(String, String)> = Vec::new();
    for window in reply.get("windows").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default() {
        let Some(object) = window.as_object() else { continue };
        if object.get("type_normal").and_then(Value::as_bool) == Some(false) {
            continue;
        }
        let app_id = object.get("app_id").and_then(Value::as_str).unwrap_or_default().trim().to_owned();
        if app_id.is_empty() || own.iter().any(|o| same_app(o, &app_id)) || apps.iter().any(|(a, _)| same_app(a, &app_id)) {
            continue;
        }
        apps.push((app_id, object.get("title").and_then(Value::as_str).unwrap_or_default().to_owned()));
    }
    apps
}

/// Ask the compositor (blocks up to the client's 1.5 s timeout).
pub fn read_open_apps(source: &dyn Fn() -> Result<Reply, ClientError>, own: &[String]) -> Result<Vec<(String, String)>, String> {
    source().map(|reply| parse_open_apps(&reply, own)).map_err(|error| error.message().to_owned())
}

/// `needle` in an app's name or identifier, ignoring case; "" matches all.
pub fn choice_matches(choice: &AppChoice, needle: &str) -> bool {
    let needle = needle.trim().to_lowercase();
    needle.is_empty() || choice.name.to_lowercase().contains(&needle) || choice.app_id.to_lowercase().contains(&needle)
}

// --------------------------------------------------------------------- GTK

/// Test seams; each None is the real one.
#[derive(Clone, Default)]
pub struct RuleOptions {
    pub config: Option<PathBuf>,
    pub rc: Option<Rc<dyn Fn() -> PathBuf>>,
    pub reconfigure: Option<Reconfigure>,
    pub windows: Option<WindowSource>,
    pub installed: Option<InstalledList>,
    pub apps: Option<AppLookup>,
    /// Workspace names, one per workspace (default: read from rc.xml).
    pub workspaces: Option<WorkspaceList>,
    /// Where the compositor is asked; the default is a worker thread.
    pub runner: Option<Runner>,
}

/// One saved rule's row.
#[derive(Clone)]
pub struct RuleRow {
    pub app_id: String,
    pub title: String,
    pub widget: gtk::Box,
    pub name: gtk::Label,
    pub detail: gtk::Label,
    pub note: gtk::Label,
    pub edit: gtk::Button,
    pub remove: gtk::Button,
}

/// The "Workspace rules" card of Desktop Behavior.
pub struct WorkspaceRulesGroup {
    pub widget: gtk::Box,
    pub rows: gtk::Box,
    pub empty: gtk::Label,
    pub add: gtk::Button,
    pub editor: gtk::Box,
    pub search: gtk::SearchEntry,
    pub app_list: gtk::Box,
    pub chosen: gtk::Label,
    pub title: gtk::Entry,
    pub workspace: gtk::DropDown,
    pub follow: gtk::CheckButton,
    pub save: gtk::Button,
    pub cancel: gtk::Button,
    pub status: gtk::Label,
    pub error: gtk::Label,
    config: PathBuf,
    rc: Rc<dyn Fn() -> PathBuf>,
    reconfigure: Reconfigure,
    source: WindowSource,
    installed: InstalledList,
    apps: AppLookup,
    workspace_list: WorkspaceList,
    runner: Runner,
    own: Vec<String>,
    data: RefCell<WorkspaceRules>,
    names: RefCell<Vec<String>>,
    /// Open windows' apps from the last answer (None before it); its error.
    open_apps: RefCell<Option<Result<Vec<(String, String)>, String>>>,
    installed_cache: RefCell<Option<Vec<AppChoice>>>,
    choices: RefCell<Vec<(AppChoice, gtk::Button)>>,
    selected: RefCell<Option<AppChoice>>,
    /// The rule being edited (app_id, title); None when adding.
    editing: RefCell<Option<(String, String)>>,
    row_list: RefCell<Vec<RuleRow>>,
    loading: Cell<bool>,
    requests: Cell<u64>,
    me: Weak<Self>,
}

fn muted(text: &str) -> gtk::Label {
    gtk::Label::builder().label(text).xalign(0.0).wrap(true).max_width_chars(60).css_classes(["settings-muted"]).build()
}

fn app_image(icon: Option<&gio::Icon>, size: i32) -> gtk::Image {
    let image = match icon {
        Some(icon) => gtk::Image::from_gicon(icon),
        None => gtk::Image::from_icon_name("application-x-executable"),
    };
    image.set_pixel_size(size);
    image.set_valign(gtk::Align::Center);
    image
}

/// Installed apps from one catalog, also used for names and icons.
fn catalog_sources() -> (InstalledList, AppLookup) {
    let catalog: Rc<RefCell<Option<AppCatalog>>> = Rc::default();
    let shared = catalog.clone();
    let installed: InstalledList = Rc::new(move || installed_choices(shared.borrow_mut().get_or_insert_with(AppCatalog::new)));
    let apps: AppLookup = Rc::new(move |app_id| app_label(catalog.borrow_mut().get_or_insert_with(AppCatalog::new), app_id));
    (installed, apps)
}

impl WorkspaceRulesGroup {
    pub fn new(options: RuleOptions) -> Rc<Self> {
        let widget = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(14).css_classes(["settings-card"]).build();
        let heading = gtk::Box::new(gtk::Orientation::Horizontal, 9);
        heading.add_css_class("settings-section-heading");
        heading.append(&gtk::Label::builder().label(tr!("Workspace rules")).xalign(0.0).css_classes(["settings-section-title"]).build());
        widget.append(&heading);
        widget.append(&muted(&tr!("Open an app's windows on a chosen workspace. Rules apply to windows that open after saving.")));
        let rows = gtk::Box::new(gtk::Orientation::Vertical, 12);
        widget.append(&rows);
        let empty = muted(&tr!("No workspace rules yet."));
        widget.append(&empty);
        let add = gtk::Button::builder().label(tr!("Add a rule…")).halign(gtk::Align::Start).build();
        widget.append(&add);

        let editor = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(10).visible(false).build();
        let search = gtk::SearchEntry::builder().placeholder_text(tr!("Search apps, or type an app ID")).build();
        crate::util::accessible_label(&search, &tr!("App"));
        editor.append(&search);
        let app_list = gtk::Box::new(gtk::Orientation::Vertical, 2);
        editor.append(&app_list);
        let chosen = gtk::Label::builder().label(tr!("No app chosen.")).xalign(0.0).wrap(true).build();
        editor.append(&chosen);
        let title_row = gtk::Box::new(gtk::Orientation::Horizontal, 16);
        title_row.append(&gtk::Label::builder().label(tr!("Title contains (optional)")).xalign(0.0).hexpand(true).build());
        let title = gtk::Entry::builder().width_chars(22).build();
        crate::util::accessible_label(&title, &tr!("Title contains (optional)"));
        title_row.append(&title);
        editor.append(&title_row);
        let workspace_row = gtk::Box::new(gtk::Orientation::Horizontal, 16);
        workspace_row.append(&gtk::Label::builder().label(tr!("Workspace")).xalign(0.0).hexpand(true).build());
        let none: [&str; 0] = [];
        let workspace = gtk::DropDown::from_strings(&none);
        crate::util::accessible_label(&workspace, &tr!("Workspace"));
        workspace_row.append(&workspace);
        editor.append(&workspace_row);
        let follow = gtk::CheckButton::with_label(&tr!("Switch to the workspace when the window opens"));
        editor.append(&follow);
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let save = gtk::Button::builder().label(tr!("Save rule")).sensitive(false).css_classes(["suggested-action"]).build();
        let cancel = gtk::Button::builder().label(tr!("Cancel")).build();
        buttons.append(&save);
        buttons.append(&cancel);
        editor.append(&buttons);
        widget.append(&editor);
        let status = muted("");
        status.set_visible(false);
        widget.append(&status);
        let error = gtk::Label::builder().xalign(0.0).wrap(true).max_width_chars(60).visible(false).css_classes(["error"]).build();
        widget.append(&error);

        let config = options.config.unwrap_or_else(config_path);
        let mut own = vec![OWN_APP_ID.to_owned()];
        if let Some(id) = gio::Application::default().and_then(|a| a.application_id()) {
            own.push(id.to_string());
        }
        let (installed, apps) = match (options.installed, options.apps) {
            (Some(installed), Some(apps)) => (installed, apps),
            (installed, apps) => {
                let (real_installed, real_apps) = catalog_sources();
                (installed.unwrap_or(real_installed), apps.unwrap_or(real_apps))
            }
        };
        let rc = options.rc.unwrap_or_else(|| Rc::new(labwc_config_path));
        let workspace_list = options.workspaces.unwrap_or_else(|| {
            let rc = rc.clone();
            Rc::new(move || rc_workspaces(&rc()))
        });
        let this = Rc::new_cyclic(|me| Self {
            me: me.clone(), widget, rows, empty, add, editor, search, app_list, chosen, title, workspace, follow, save, cancel,
            status, error, data: RefCell::new(WorkspaceRules::load(&config)), config, rc,
            reconfigure: options.reconfigure.unwrap_or_else(|| Rc::new(reconfigure_labwc)),
            source: options.windows.unwrap_or_else(socket_source), installed, apps, workspace_list,
            runner: options.runner.unwrap_or_default(), own, names: RefCell::default(), open_apps: RefCell::default(),
            installed_cache: RefCell::default(), choices: RefCell::default(), selected: RefCell::default(),
            editing: RefCell::default(), row_list: RefCell::default(), loading: Cell::new(false), requests: Cell::new(0),
        });
        let weak = Rc::downgrade(&this);
        this.add.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.open_editor(None);
            }
        });
        let weak = Rc::downgrade(&this);
        this.cancel.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.close_editor();
            }
        });
        let weak = Rc::downgrade(&this);
        this.save.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.save_editor();
            }
        });
        let weak = Rc::downgrade(&this);
        this.search.connect_search_changed(move |_| {
            if let Some(this) = weak.upgrade() {
                this.fill_list();
            }
        });
        this.reload_workspaces();
        this.rebuild_rows();
        this
    }

    pub fn saved(&self) -> WorkspaceRules { self.data.borrow().clone() }
    pub fn rows(&self) -> Vec<RuleRow> { self.row_list.borrow().clone() }
    /// The app list: each offered app and its button.
    pub fn choices(&self) -> Vec<(AppChoice, gtk::Button)> { self.choices.borrow().clone() }
    pub fn selected(&self) -> Option<AppChoice> { self.selected.borrow().clone() }
    pub fn editor_open(&self) -> bool { self.editor.is_visible() }
    pub fn is_loading(&self) -> bool { self.loading.get() }
    /// The workspace dropdown's entries.
    pub fn workspace_labels(&self) -> Vec<String> {
        let model = self.workspace.model();
        let Some(list) = model.and_downcast::<gtk::StringList>() else { return Vec::new() };
        (0..list.n_items()).filter_map(|i| list.string(i).map(|s| s.to_string())).collect()
    }

    /// Read the JSON and the workspaces again (page activation).
    pub fn refresh(&self) {
        *self.data.borrow_mut() = WorkspaceRules::load(&self.config);
        self.reload_workspaces();
        self.rebuild_rows();
        if self.editor_open() {
            self.read_windows();
        }
    }

    fn reload_workspaces(&self) {
        *self.names.borrow_mut() = (self.workspace_list)();
    }

    fn workspace_name(&self, number: i64) -> String {
        let names = self.names.borrow();
        let name = usize::try_from(number - 1).ok().and_then(|i| names.get(i)).cloned().unwrap_or_default();
        workspace_label(number, &name)
    }

    /// Fill the dropdown with every workspace (and `keep`, a saved number that
    /// may be past the last one) and select `select`.
    fn fill_workspaces(&self, keep: i64, select: i64) {
        let count = (self.names.borrow().len() as i64).max(1).max(keep);
        let labels: Vec<String> = (1..=count).map(|n| self.workspace_name(n)).collect();
        let refs: Vec<&str> = labels.iter().map(String::as_str).collect();
        self.workspace.set_model(Some(&gtk::StringList::new(&refs)));
        self.workspace.set_selected((select.clamp(1, count) - 1) as u32);
    }

    /// Show the editor, empty for a new rule or filled with `rule`.
    pub fn open_editor(&self, rule: Option<&WorkspaceRule>) {
        self.show_error(None);
        self.reload_workspaces();
        self.editor.set_visible(true);
        self.add.set_sensitive(false);
        self.search.set_text("");
        match rule {
            Some(rule) => {
                let label = (self.apps)(&rule.app_id);
                let name = if label.name != rule.app_id { label.name } else { rule.name.clone() };
                self.select(AppChoice { app_id: rule.app_id.clone(), name, icon: label.icon, open: false, title: String::new() });
                self.title.set_text(&rule.title);
                self.fill_workspaces(rule.workspace, rule.workspace);
                self.follow.set_active(rule.follow);
                *self.editing.borrow_mut() = Some((rule.app_id.clone(), rule.title.clone()));
            }
            None => {
                *self.selected.borrow_mut() = None;
                self.chosen.set_text(&tr!("No app chosen."));
                self.title.set_text("");
                self.fill_workspaces(1, if self.names.borrow().len() > 1 { 2 } else { 1 });
                self.follow.set_active(false);
                *self.editing.borrow_mut() = None;
            }
        }
        self.sync_save();
        self.fill_list();
        self.read_windows();
    }

    pub fn close_editor(&self) {
        self.editor.set_visible(false);
        self.add.set_sensitive(true);
        *self.editing.borrow_mut() = None;
        *self.selected.borrow_mut() = None;
        crate::util::clear_box(&self.app_list);
        self.choices.borrow_mut().clear();
        self.sync_status();
    }

    /// Ask the compositor for its windows off the GTK thread.
    pub fn read_windows(&self) {
        let request = self.requests.get() + 1;
        self.requests.set(request);
        self.loading.set(true);
        self.sync_status();
        let (source, own, weak) = (self.source.clone(), self.own.clone(), self.me.clone());
        self.runner.run(move || read_open_apps(&*source, &own), move |result| {
            let Some(this) = weak.upgrade() else { return };
            if request != this.requests.get() {
                return; // A newer request is on its way.
            }
            this.loading.set(false);
            let result = result.unwrap_or_else(|| Err(tr!("The compositor did not respond to the tiling request.")));
            *this.open_apps.borrow_mut() = Some(result);
            if this.editor_open() {
                this.fill_list();
            }
            this.sync_status();
        });
    }

    fn installed_apps(&self) -> Vec<AppChoice> {
        self.installed_cache.borrow_mut().get_or_insert_with(|| (self.installed)()).clone()
    }

    /// The offered apps for the search text: open windows' apps first, then
    /// installed apps, then the typed text as an app ID.
    fn offered(&self) -> Vec<AppChoice> {
        let needle = self.search.text().to_string();
        let mut offered: Vec<AppChoice> = Vec::new();
        if let Some(Ok(open)) = self.open_apps.borrow().as_ref() {
            for (app_id, title) in open {
                let label = (self.apps)(app_id);
                let choice = AppChoice { app_id: app_id.clone(), name: label.name, icon: label.icon, open: true, title: title.clone() };
                if choice_matches(&choice, &needle) {
                    offered.push(choice);
                }
            }
        }
        let open_count = offered.len();
        for choice in self.installed_apps() {
            if offered.len() >= open_count + LIST_LIMIT {
                break;
            }
            if choice_matches(&choice, &needle) && !offered.iter().any(|c| same_app(&c.app_id, &choice.app_id)) {
                offered.push(choice);
            }
        }
        let typed = needle.trim();
        if !typed.is_empty() && !offered.iter().any(|c| same_app(&c.app_id, typed)) {
            offered.push(AppChoice { app_id: typed.to_owned(), name: String::new(), icon: None, open: false, title: String::new() });
        }
        offered
    }

    fn fill_list(&self) {
        crate::util::clear_box(&self.app_list);
        let mut choices = Vec::new();
        for choice in self.offered() {
            let button = gtk::Button::builder().css_classes(["flat"]).build();
            let content = gtk::Box::new(gtk::Orientation::Horizontal, 10);
            let text_box = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(1).valign(gtk::Align::Center).build();
            let (main, accessible) = if choice.name.is_empty() {
                content.append(&gtk::Image::from_icon_name("list-add-symbolic"));
                let text = tr!("Use “{app_id}” as the app ID", app_id = &choice.app_id);
                (text.clone(), text)
            } else {
                content.append(&app_image(choice.icon.as_ref(), 24));
                (choice.name.clone(), format!("{} ({})", choice.name, choice.app_id))
            };
            text_box.append(&gtk::Label::builder().label(&main).xalign(0.0).ellipsize(gtk::pango::EllipsizeMode::End).build());
            if !choice.name.is_empty() {
                let detail = if choice.open {
                    tr!("{app_id} · open now", app_id = &choice.app_id)
                } else {
                    choice.app_id.clone()
                };
                text_box.append(&gtk::Label::builder().label(&detail).xalign(0.0).max_width_chars(50)
                    .ellipsize(gtk::pango::EllipsizeMode::End).css_classes(["settings-muted"]).build());
            }
            content.append(&text_box);
            button.set_child(Some(&content));
            crate::util::accessible_label(&button, &accessible);
            let (weak, picked) = (self.me.clone(), choice.clone());
            button.connect_clicked(move |_| {
                if let Some(this) = weak.upgrade() {
                    this.select(picked.clone());
                }
            });
            self.app_list.append(&button);
            choices.push((choice, button));
        }
        self.app_list.set_visible(!choices.is_empty());
        *self.choices.borrow_mut() = choices;
    }

    /// Make `choice` the rule's app.
    pub fn select(&self, choice: AppChoice) {
        let text = if choice.name.is_empty() || choice.name == choice.app_id {
            tr!("App: {app_id}", app_id = &choice.app_id)
        } else {
            tr!("App: {name} ({app_id})", name = &choice.name, app_id = &choice.app_id)
        };
        self.chosen.set_text(&text);
        *self.selected.borrow_mut() = Some(choice);
        self.sync_save();
    }

    fn sync_save(&self) { self.save.set_sensitive(self.selected.borrow().is_some()); }

    /// Save the editor's rule (replacing the edited one); false when nothing was saved.
    pub fn save_editor(&self) -> bool {
        let Some(choice) = self.selected() else { return false };
        let rule = WorkspaceRule {
            name: if choice.name.is_empty() { choice.app_id.clone() } else { choice.name.clone() },
            title: self.title.text().trim().to_owned(),
            workspace: self.workspace.selected() as i64 + 1,
            follow: self.follow.is_active(),
            app_id: choice.app_id,
        };
        let mut data = self.saved();
        let edited = self.editing.borrow().clone()
            .and_then(|(app_id, title)| data.rules.iter().position(|r| r.same_target(&app_id, &title)));
        if let Some(index) = edited {
            // The edited rule keeps its place; another rule for the new app and title goes.
            let old = std::mem::take(&mut data.rules);
            data.rules = old.into_iter().enumerate()
                .filter_map(|(i, r)| if i == index { Some(rule.clone()) } else { (!r.same_target(&rule.app_id, &rule.title)).then_some(r) })
                .collect();
        }
        data.set(rule);
        let ok = self.apply(data);
        if ok {
            self.close_editor();
        }
        ok
    }

    /// Forget a rule.
    pub fn remove(&self, app_id: &str, title: &str) -> bool {
        let mut data = self.saved();
        if !data.remove(app_id, title) {
            return false;
        }
        self.apply(data)
    }

    /// Save the JSON and rc.xml's block; on failure the previous state stays.
    fn apply(&self, data: WorkspaceRules) -> bool {
        let previous = self.saved();
        if let Err(error) = data.save(&self.config) {
            self.show_error(Some(tr!("Could not save the workspace rules: {error}", error = error)));
            return false;
        }
        let rc = (self.rc)();
        let written = match write_block_with(&rc, block_text(&data.rules).as_deref(), &fsx::os_replace) {
            Ok(written) => written,
            Err(error) => {
                let _ = previous.save(&self.config);
                self.show_error(Some(tr!("Could not apply the workspace rules: {error}", error = error)));
                return false;
            }
        };
        *self.data.borrow_mut() = data;
        self.rebuild_rows();
        let mut message = None;
        if written == BlockWrite::Written {
            if let (false, error) = (self.reconfigure)() {
                let error = format!("tessel-wc did not reload rc.xml: {}", error.unwrap_or_default());
                message = Some(tr!("Could not apply the workspace rules: {error}", error = error));
            }
        }
        self.show_error(message);
        true
    }

    fn show_error(&self, message: Option<String>) {
        self.error.set_text(message.as_deref().unwrap_or(""));
        self.error.set_visible(message.is_some());
    }

    fn rebuild_rows(&self) {
        crate::util::clear_box(&self.rows);
        let count = self.names.borrow().len() as i64;
        let mut list = Vec::new();
        for rule in self.data.borrow().rules.iter() {
            let label: AppLabel = (self.apps)(&rule.app_id);
            let name_text = if label.name != rule.app_id { label.name.clone() } else { rule.name.clone() };
            let widget = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(12)
                .css_classes(["tessel-workspace-rule"]).build();
            widget.append(&app_image(label.icon.as_ref(), 32));
            let text_box = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(2).hexpand(true)
                .valign(gtk::Align::Center).build();
            let name = gtk::Label::builder().label(&name_text).xalign(0.0).ellipsize(gtk::pango::EllipsizeMode::End).build();
            let place = self.workspace_name(rule.workspace);
            let mut detail_text = if rule.follow {
                tr!("{workspace}, switches to it", workspace = place)
            } else {
                place
            };
            if !rule.title.is_empty() {
                detail_text = tr!("{rule} · title contains “{title}”", rule = detail_text, title = &rule.title);
            }
            if name_text != rule.app_id {
                detail_text = format!("{detail_text} · {}", rule.app_id);
            }
            let detail = gtk::Label::builder().label(&detail_text).xalign(0.0).wrap(true).css_classes(["settings-muted"]).build();
            let note = muted(&tr!("This workspace does not exist now. The rule is kept for when it is back."));
            note.set_visible(rule.workspace > count);
            text_box.append(&name);
            text_box.append(&detail);
            text_box.append(&note);
            widget.append(&text_box);
            let edit = gtk::Button::builder().label(tr!("Edit")).valign(gtk::Align::Center).build();
            crate::util::accessible_label(&edit, &format!("{} – {}", tr!("Edit"), name_text));
            let remove = gtk::Button::builder().label(tr!("Remove")).valign(gtk::Align::Center).build();
            crate::util::accessible_label(&remove, &format!("{} – {}", tr!("Remove"), name_text));
            widget.append(&edit);
            widget.append(&remove);
            let (weak, edited) = (self.me.clone(), rule.clone());
            edit.connect_clicked(move |_| {
                if let Some(this) = weak.upgrade() {
                    this.open_editor(Some(&edited));
                }
            });
            let (weak, app_id, title) = (self.me.clone(), rule.app_id.clone(), rule.title.clone());
            remove.connect_clicked(move |_| {
                if let Some(this) = weak.upgrade() {
                    this.remove(&app_id, &title);
                }
            });
            self.rows.append(&widget);
            list.push(RuleRow { app_id: rule.app_id.clone(), title: rule.title.clone(), widget, name, detail, note, edit, remove });
        }
        self.empty.set_visible(list.is_empty());
        self.rows.set_visible(!list.is_empty());
        *self.row_list.borrow_mut() = list;
    }

    /// The line under the editor: while the open windows are read, or why they could not be.
    fn sync_status(&self) {
        let message = match (self.editor_open(), self.loading.get(), self.open_apps.borrow().as_ref()) {
            (true, true, _) => Some(tr!("Looking for open windows…")),
            (true, false, Some(Err(error))) => Some(tr!("Could not read the open windows: {error}", error = error)),
            _ => None,
        };
        self.status.set_text(message.as_deref().unwrap_or(""));
        self.status.set_visible(message.is_some());
    }

    /// Whether rc.xml already matches the saved JSON.
    pub fn rc_in_sync(&self) -> bool { rc_in_sync(&(self.rc)(), &self.data.borrow()) }
}
