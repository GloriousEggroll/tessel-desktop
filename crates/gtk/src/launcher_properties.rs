//! The Properties dialog of a launcher (a `.desktop` file), shared by the
//! desktop's icon menu and the application menu, and its Change Icon dialog.
//!
//! - [`show`] opens (or raises) the dialog for [`Options`]: the launcher's
//!   icon and name on top; Name, Comment, Command (URL for links), Start in,
//!   Run in terminal and Icon to edit; type, location, desktop ID or
//!   modified time to read. Save writes through `tessel_core::desktop_entry`
//!   (desktop launchers in place, application entries as the user's copy);
//!   Restore Defaults (application entries with a user copy over a system
//!   entry) asks inside the dialog, then deletes the copy.
//! - [`show_icon_chooser`]: a searchable grid of the icon theme's
//!   application icons (or all icons), filled in batches from a background
//!   listing so the dialog stays responsive, plus Browse… for an image file.
//!
//! Both return handles whose widgets tests drive directly.

use crate::utils::{css_once, PRIORITY_APPLICATION};
use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use tessel_core::desktop_entry::{self, AppEntryLocation, Fields, Launcher};
use tessel_core::tr;

pub const WINDOW_CLASS: &str = "tessel-launcher-properties";
/// Names added to the icon grid per main-loop turn.
pub const ICON_BATCH: usize = 400;
const HEADER_ICON: i32 = 64;
const GRID_ICON: i32 = 48;

const CSS: &str = r#"
@define-color launcher_surface mix(@theme_base_color, @theme_bg_color, 0.18);
@define-color launcher_muted alpha(@theme_fg_color, 0.62);
@define-color launcher_line alpha(@theme_fg_color, 0.10);
window.tessel-launcher-properties { background-color: @theme_bg_color; color: @theme_fg_color; }
.tessel-launcher-properties .launcher-card {
    background-color: @launcher_surface; border: 1px solid @launcher_line;
    border-radius: 8px; padding: 14px;
}
.tessel-launcher-properties .launcher-name { font-size: 14pt; font-weight: 600; }
.tessel-launcher-properties .launcher-key { color: @launcher_muted; }
.tessel-launcher-properties .launcher-detail { color: @launcher_muted; font-size: 9pt; }
.tessel-launcher-properties .launcher-error { color: @error_color; }
.tessel-launcher-properties .launcher-confirm {
    background-color: alpha(@theme_selected_bg_color, 0.12); border-radius: 8px; padding: 6px 8px;
}
.tessel-launcher-properties separator { background-color: @launcher_line; min-height: 1px; }
.tessel-launcher-properties gridview { background: transparent; }
.tessel-launcher-properties gridview > child { border-radius: 8px; padding: 6px; }
.tessel-launcher-properties gridview > child:selected {
    background-color: alpha(@theme_selected_bg_color, 0.22); color: @theme_fg_color;
}
.tessel-launcher-properties .launcher-icon-label { font-size: 8pt; }
"#;

fn install_css(widget: &impl IsA<gtk::Widget>) {
    css_once(&widget.display(), "launcher-properties", CSS, PRIORITY_APPLICATION + 6);
}

/// Show `icon` (a theme name or an absolute image path) in `image`.
pub fn set_launcher_icon(image: &gtk::Image, icon: &str, size: i32) {
    image.set_pixel_size(size);
    if icon.starts_with('/') {
        if Path::new(icon).is_file() {
            image.set_from_file(Some(icon));
            return;
        }
    } else if !icon.is_empty() {
        image.set_icon_name(Some(icon));
        return;
    }
    image.set_icon_name(Some("application-x-executable"));
}

/// The language names GLib uses to pick localized keys (`Name[de]`).
pub fn current_locales() -> Vec<String> {
    let names: Vec<String> = glib::language_names().iter().map(|n| n.to_string()).collect();
    desktop_entry::locale_keys(&names)
}

/// Where an application menu entry's user copy goes (`$XDG_DATA_HOME`,
/// `$XDG_DATA_DIRS` as GLib reads them).
pub fn app_location(filename: &Path, desktop_id: &str) -> AppEntryLocation {
    let data_dirs: Vec<PathBuf> = glib::system_data_dirs();
    AppEntryLocation::new(filename, desktop_id, &glib::user_data_dir(), &data_dirs)
}

/// What the edited launcher is.
#[derive(Clone, Debug)]
pub enum Source {
    /// A launcher on the desktop: edited in place.
    Desktop,
    /// An application menu entry: saved as the user's copy.
    AppMenu { desktop_id: String, location: AppEntryLocation },
}

pub type SavedCallback = Rc<dyn Fn(&Path)>;

pub struct Options {
    /// The file shown (for application entries: the one the menu uses).
    pub path: PathBuf,
    pub source: Source,
    pub application: Option<gtk::Application>,
    /// Called after a save with the written file.
    pub on_saved: Option<SavedCallback>,
    /// Called after Restore Defaults deleted the user copy.
    pub on_restored: Option<Rc<dyn Fn()>>,
}

pub struct PropertiesWidgets {
    pub window: gtk::Window,
    pub header_icon: gtk::Image,
    pub name: gtk::Entry,
    pub kind: gtk::Label,
    pub comment: gtk::Entry,
    pub command_label: gtk::Label,
    pub command: gtk::Entry,
    pub path: gtk::Entry,
    pub terminal: gtk::Switch,
    pub icon_value: gtk::Label,
    pub change_icon: gtk::Button,
    pub location: gtk::Label,
    pub desktop_id: Option<gtk::Label>,
    pub modified: Option<gtk::Label>,
    pub error: gtk::Label,
    pub cancel: gtk::Button,
    pub save: gtk::Button,
    pub restore: Option<gtk::Button>,
    /// Footer pages: "buttons", and "confirm" (the Restore Defaults question).
    pub footer: gtk::Stack,
    pub confirm_restore: gtk::Button,
    pub confirm_cancel: gtk::Button,
}

pub struct PropertiesInner {
    pub widgets: PropertiesWidgets,
    path: PathBuf,
    source: Source,
    launcher: Launcher,
    icon: RefCell<String>,
    on_saved: Option<SavedCallback>,
    on_restored: Option<Rc<dyn Fn()>>,
    chooser: RefCell<Option<IconChooser>>,
    this: Weak<PropertiesInner>,
}

/// An open Properties dialog.
#[derive(Clone)]
pub struct PropertiesDialog(pub Rc<PropertiesInner>);

thread_local! {
    /// The open dialogs, kept alive until their window closes.
    static OPEN: RefCell<Vec<(PathBuf, Rc<PropertiesInner>)>> = const { RefCell::new(Vec::new()) };
}

fn key_label(text: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(text));
    label.set_xalign(1.0);
    label.set_valign(gtk::Align::Center);
    label.add_css_class("launcher-key");
    label
}

fn info_label(text: &str) -> gtk::Label {
    // One line each (long paths shorten in the middle, the tooltip has them
    // whole): no height-for-width, so the window never measures too short.
    let label = gtk::Label::new(Some(text));
    label.set_xalign(0.0);
    label.set_selectable(true);
    label.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
    label.set_width_chars(28);
    label.set_max_width_chars(56);
    label.set_tooltip_text(Some(text).filter(|t| !t.is_empty()));
    label.set_hexpand(true);
    label
}

fn kind_text(kind: &str) -> String {
    match kind {
        "Application" => tr!("Application"),
        "Link" => tr!("Link"),
        "Directory" => tr!("Folder"),
        other => other.to_owned(),
    }
}

fn modified_text(path: &Path) -> Option<String> {
    let modified = std::fs::symlink_metadata(path).and_then(|m| m.modified()).ok()?;
    let seconds = modified.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs() as i64;
    glib::DateTime::from_unix_local(seconds).ok()?.format("%c").ok().map(|s| s.to_string())
}

fn entry(text: &str) -> gtk::Entry {
    let entry = gtk::Entry::new();
    entry.set_text(text);
    entry.set_hexpand(true);
    entry
}

/// Open the Properties dialog of `options.path`, or raise the one already
/// open for that file.
pub fn show(options: Options) -> Result<PropertiesDialog, String> {
    let existing = OPEN.with(|open| open.borrow().iter().find(|(path, _)| *path == options.path).map(|(_, inner)| inner.clone()));
    if let Some(inner) = existing {
        inner.widgets.window.present();
        return Ok(PropertiesDialog(inner));
    }
    let launcher = Launcher::load(&options.path, &current_locales())
        .map_err(|error| tr!("Could not read {name}: {error}", name = options.path.display().to_string(), error = error.to_string()))?;
    let widgets = build(&options, &launcher);
    let inner = Rc::new_cyclic(|this| PropertiesInner {
        icon: RefCell::new(launcher.fields.icon.clone()),
        widgets,
        path: options.path.clone(),
        source: options.source.clone(),
        launcher,
        on_saved: options.on_saved.clone(),
        on_restored: options.on_restored.clone(),
        chooser: RefCell::new(None),
        this: this.clone(),
    });
    let dialog = PropertiesDialog(inner.clone());
    dialog.connect();
    OPEN.with(|open| open.borrow_mut().push((options.path.clone(), inner.clone())));
    inner.widgets.window.present();
    Ok(dialog)
}

fn build(options: &Options, launcher: &Launcher) -> PropertiesWidgets {
    let fields = &launcher.fields;
    let window = gtk::Window::new();
    // (A running application only: GTK refuses windows before its startup.)
    if let Some(application) = options.application.as_ref().filter(|a| a.is_registered()) {
        window.set_application(Some(application));
    }
    window.add_css_class(WINDOW_CLASS);
    window.add_css_class("dialog");
    let title = if fields.name.is_empty() { tr!("Properties") } else { tr!("{name} Properties", name = fields.name.as_str()) };
    window.set_title(Some(&title));
    window.set_titlebar(Some(&crate::utils::headerbar(&title)));
    window.set_default_size(520, -1);
    install_css(&window);

    let content = gtk::Box::new(gtk::Orientation::Vertical, 14);
    content.set_margin_top(16);
    content.set_margin_bottom(16);
    content.set_margin_start(18);
    content.set_margin_end(18);

    // Header: big icon and the name (editable, as in Windows).
    let header = gtk::Box::new(gtk::Orientation::Horizontal, 14);
    let header_icon = gtk::Image::new();
    set_launcher_icon(&header_icon, &fields.icon, HEADER_ICON);
    header_icon.set_valign(gtk::Align::Center);
    header.append(&header_icon);
    let name = entry(&fields.name);
    name.add_css_class("launcher-name");
    name.set_valign(gtk::Align::Center);
    name.set_placeholder_text(Some(&tr!("Name")));
    name.update_property(&[gtk::accessible::Property::Label(&tr!("Name"))]);
    header.append(&name);
    content.append(&header);

    let card = gtk::Grid::new();
    card.add_css_class("launcher-card");
    card.set_row_spacing(10);
    card.set_column_spacing(14);
    let mut row = 0;
    let mut add = |label: &gtk::Label, widget: &gtk::Widget| {
        card.attach(label, 0, row, 1, 1);
        card.attach(widget, 1, row, 1, 1);
        row += 1;
    };
    let kind = info_label(&kind_text(&launcher.kind));
    kind.set_selectable(false);
    add(&key_label(&tr!("Type:")), kind.upcast_ref());
    let comment = entry(&fields.comment);
    add(&key_label(&tr!("Description:")), comment.upcast_ref());
    let command_label = key_label(&if launcher.is_link() { tr!("URL:") } else { tr!("Command:") });
    let command = entry(&fields.command);
    add(&command_label, command.upcast_ref());
    let path = entry(&fields.path);
    path.set_placeholder_text(Some(&tr!("Home folder")));
    let path_label = key_label(&tr!("Start in:"));
    add(&path_label, path.upcast_ref());
    let terminal = gtk::Switch::new();
    terminal.set_active(fields.terminal);
    terminal.set_halign(gtk::Align::Start);
    let terminal_label = key_label(&tr!("Run in terminal:"));
    add(&terminal_label, terminal.upcast_ref());
    for widget in [path_label.upcast_ref::<gtk::Widget>(), path.upcast_ref(), terminal_label.upcast_ref(), terminal.upcast_ref()] {
        widget.set_visible(!launcher.is_link());
    }
    let icon_row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    let icon_value = gtk::Label::new(Some(&fields.icon));
    icon_value.set_xalign(0.0);
    icon_value.set_hexpand(true);
    icon_value.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
    icon_value.set_selectable(true);
    icon_row.append(&icon_value);
    let change_icon = gtk::Button::with_label(&tr!("Change Icon…"));
    icon_row.append(&change_icon);
    add(&key_label(&tr!("Icon:")), icon_row.upcast_ref());
    content.append(&card);

    let details = gtk::Grid::new();
    details.set_row_spacing(6);
    details.set_column_spacing(14);
    let mut row = 0;
    let mut detail = |key: &str, value: &str| -> gtk::Label {
        let label = info_label(value);
        label.add_css_class("launcher-detail");
        let key = key_label(key);
        key.add_css_class("launcher-detail");
        details.attach(&key, 0, row, 1, 1);
        details.attach(&label, 1, row, 1, 1);
        row += 1;
        label
    };
    let location = detail(&tr!("Location:"), &options.path.to_string_lossy());
    let (mut desktop_id, mut modified) = (None, None);
    match &options.source {
        Source::AppMenu { desktop_id: id, location: entry_location } => {
            desktop_id = Some(detail(&tr!("Desktop ID:"), id));
            if entry_location.system_file.is_some() && !entry_location.has_override() {
                detail("", &tr!("Changes are saved to your own copy of this launcher."));
            }
        }
        Source::Desktop => modified = modified_text(&options.path).map(|text| detail(&tr!("Modified:"), &text)),
    }
    content.append(&details);

    let error = gtk::Label::new(None);
    error.add_css_class("launcher-error");
    error.set_xalign(0.0);
    error.set_wrap(true);
    error.set_width_chars(40);
    error.set_max_width_chars(60);
    error.set_visible(false);
    content.append(&error);

    let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    buttons.set_valign(gtk::Align::End);
    let restore = match &options.source {
        Source::AppMenu { location, .. } if location.has_override() => {
            let button = gtk::Button::with_label(&tr!("Restore Defaults"));
            buttons.append(&button);
            Some(button)
        }
        _ => None,
    };
    let spacer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    spacer.set_hexpand(true);
    buttons.append(&spacer);
    let cancel = gtk::Button::with_label(&tr!("Cancel"));
    let save = gtk::Button::with_label(&tr!("Save"));
    save.add_css_class("suggested-action");
    save.set_sensitive(false);
    buttons.append(&cancel);
    buttons.append(&save);

    // Restore Defaults asks in place of the buttons (no extra window, and
    // the dialog keeps its size: both pages share the footer's height).
    let confirm = gtk::Box::new(gtk::Orientation::Vertical, 6);
    confirm.add_css_class("launcher-confirm");
    let question = gtk::Label::new(Some(&tr!("Restore the original launcher? Your changes to it will be removed.")));
    question.set_xalign(0.0);
    confirm.append(&question);
    let confirm_buttons = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    confirm_buttons.set_halign(gtk::Align::End);
    let confirm_cancel = gtk::Button::with_label(&tr!("Keep Changes"));
    let confirm_restore = gtk::Button::with_label(&tr!("Restore"));
    confirm_restore.add_css_class("destructive-action");
    confirm_buttons.append(&confirm_cancel);
    confirm_buttons.append(&confirm_restore);
    confirm.append(&confirm_buttons);
    let footer = gtk::Stack::new();
    footer.set_vhomogeneous(true);
    footer.set_hhomogeneous(true);
    footer.set_transition_type(gtk::StackTransitionType::Crossfade);
    footer.add_named(&buttons, Some("buttons"));
    if restore.is_some() {
        footer.add_named(&confirm, Some("confirm"));
    }
    footer.set_visible_child_name("buttons");
    content.append(&footer);
    window.set_child(Some(&content));
    window.set_default_widget(Some(&save));

    PropertiesWidgets {
        window, header_icon, name, kind, comment, command_label, command, path, terminal, icon_value, change_icon,
        location, desktop_id, modified, error, cancel, save, restore, footer, confirm_restore, confirm_cancel,
    }
}

impl PropertiesDialog {
    pub fn widgets(&self) -> &PropertiesWidgets {
        &self.0.widgets
    }

    /// Whether the Restore Defaults question is showing.
    pub fn confirming(&self) -> bool {
        self.0.widgets.footer.visible_child_name().as_deref() == Some("confirm")
    }

    pub fn path(&self) -> &Path {
        &self.0.path
    }

    pub fn launcher(&self) -> &Launcher {
        &self.0.launcher
    }

    /// The fields as currently edited.
    pub fn fields(&self) -> Fields {
        let w = &self.0.widgets;
        Fields {
            name: w.name.text().to_string(),
            comment: w.comment.text().to_string(),
            command: w.command.text().to_string(),
            path: w.path.text().to_string(),
            terminal: w.terminal.is_active(),
            icon: self.0.icon.borrow().clone(),
        }
    }

    /// The icon chosen for the launcher (shown in the header at once).
    pub fn set_icon(&self, icon: &str) {
        self.0.icon.replace(icon.to_owned());
        set_launcher_icon(&self.0.widgets.header_icon, icon, HEADER_ICON);
        self.0.widgets.icon_value.set_text(icon);
        self.update();
    }

    fn update(&self) {
        let can = self.0.launcher.can_save(&self.fields());
        self.0.widgets.save.set_sensitive(can);
    }

    fn show_error(&self, text: Option<&str>) {
        let label = &self.0.widgets.error;
        label.set_text(text.unwrap_or(""));
        label.set_visible(text.is_some());
    }

    fn connect(&self) {
        let w = &self.0.widgets;
        let weak = || Rc::downgrade(&self.0);
        let with = |weak: Weak<PropertiesInner>, f: fn(&PropertiesDialog)| move || if let Some(inner) = weak.upgrade() { f(&PropertiesDialog(inner)) };
        for editable in [&w.name, &w.comment, &w.command, &w.path] {
            let changed = with(weak(), |d| d.update());
            editable.connect_changed(move |_| changed());
        }
        let changed = with(weak(), |d| d.update());
        w.terminal.connect_active_notify(move |_| changed());
        let save = with(weak(), |d| {
            if let Err(error) = d.save() {
                d.show_error(Some(&error));
            }
        });
        w.save.connect_clicked(move |_| save());
        let window = w.window.downgrade();
        w.cancel.connect_clicked(move |_| if let Some(window) = window.upgrade() { window.close() });
        let open = with(weak(), |d| {
            d.open_icon_chooser();
        });
        w.change_icon.connect_clicked(move |_| open());
        if let Some(restore) = &w.restore {
            let ask = with(weak(), |d| d.0.widgets.footer.set_visible_child_name("confirm"));
            restore.connect_clicked(move |_| ask());
        }
        let keep = with(weak(), |d| d.0.widgets.footer.set_visible_child_name("buttons"));
        w.confirm_cancel.connect_clicked(move |_| keep());
        let restore = with(weak(), |d| {
            if let Err(error) = d.restore_defaults() {
                d.show_error(Some(&error));
            }
        });
        w.confirm_restore.connect_clicked(move |_| restore());
        let escape = gtk::EventControllerKey::new();
        let window = w.window.downgrade();
        escape.connect_key_pressed(move |_, key, _, _| {
            if key == gdk::Key::Escape {
                if let Some(window) = window.upgrade() {
                    window.close();
                }
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        w.window.add_controller(escape);
        let this = weak();
        w.window.connect_close_request(move |window| {
            if let Some(inner) = this.upgrade() {
                if let Some(chooser) = inner.chooser.take() {
                    chooser.close();
                }
            }
            OPEN.with(|open| open.borrow_mut().retain(|(_, inner)| &inner.widgets.window != window));
            glib::Propagation::Proceed
        });
    }

    /// Write the edits (Save). Desktop launchers are rewritten in place;
    /// application entries go to the user's copy. Closes the dialog.
    pub fn save(&self) -> Result<PathBuf, String> {
        let edited = self.fields();
        let launcher = &self.0.launcher;
        if !launcher.can_save(&edited) {
            return Err(tr!("Enter a command before saving."));
        }
        let text = launcher.apply(&edited).to_text();
        let written = match &self.0.source {
            Source::Desktop => {
                // Keep the file's trust mark where GIO keeps one (GNOME's
                // metadata::trusted); the mode keeps the executable bit.
                let file = gio::File::for_path(&self.0.path);
                let trusted = file.query_info("metadata::trusted", gio::FileQueryInfoFlags::NONE, gio::Cancellable::NONE)
                    .ok().and_then(|info| info.attribute_string("metadata::trusted").map(|s| s.to_string()));
                let written = desktop_entry::save_desktop_launcher(&self.0.path, &text);
                if let (Ok(_), Some(trusted)) = (&written, trusted) {
                    let _ = file.set_attribute_string("metadata::trusted", &trusted, gio::FileQueryInfoFlags::NONE, gio::Cancellable::NONE);
                }
                written
            }
            Source::AppMenu { location, .. } => desktop_entry::save_app_entry(&self.0.path, &text, location),
        }
        .map_err(|error| tr!("Could not save the launcher: {error}", error = error.to_string()))?;
        if let Some(callback) = &self.0.on_saved {
            callback(&written);
        }
        self.close();
        Ok(written)
    }

    /// Delete the user's copy of an application entry (after the in-dialog
    /// question). Closes the dialog.
    pub fn restore_defaults(&self) -> Result<(), String> {
        let Source::AppMenu { location, .. } = &self.0.source else { return Err(tr!("Nothing to restore.")) };
        location.restore_defaults().map_err(|error| tr!("Could not restore the launcher: {error}", error = error.to_string()))?;
        if let Some(callback) = &self.0.on_restored {
            callback();
        }
        self.close();
        Ok(())
    }

    pub fn close(&self) {
        self.0.widgets.window.close();
    }

    pub fn chooser(&self) -> Option<IconChooser> {
        self.0.chooser.borrow().clone()
    }

    /// Open the Change Icon dialog on the current icon.
    pub fn open_icon_chooser(&self) -> IconChooser {
        if let Some(chooser) = self.chooser() {
            chooser.0.window.present();
            return chooser;
        }
        let weak = self.0.this.clone();
        let chosen: Rc<dyn Fn(String)> = Rc::new(move |icon| {
            if let Some(inner) = weak.upgrade() {
                PropertiesDialog(inner).set_icon(&icon);
            }
        });
        let chooser = show_icon_chooser(Some(&self.0.widgets.window), &self.0.icon.borrow(), chosen);
        let weak = self.0.this.clone();
        chooser.0.window.connect_close_request(move |window| {
            if let Some(inner) = weak.upgrade() {
                let current = inner.chooser.borrow().as_ref().is_some_and(|c| &c.0.window == window);
                if current {
                    inner.chooser.replace(None);
                }
            }
            glib::Propagation::Proceed
        });
        self.0.chooser.replace(Some(chooser.clone()));
        chooser
    }
}

// ------------------------------------------------------------ Change Icon

pub struct ChooserInner {
    pub window: gtk::Window,
    pub search: gtk::SearchEntry,
    pub all_icons: gtk::CheckButton,
    pub grid: gtk::GridView,
    pub store: gtk::StringList,
    pub filtered: gtk::FilterListModel,
    pub selection: gtk::SingleSelection,
    pub preview: gtk::Image,
    pub preview_label: gtk::Label,
    pub browse: gtk::Button,
    pub cancel: gtk::Button,
    pub select: gtk::Button,
    current: RefCell<String>,
    on_chosen: Rc<dyn Fn(String)>,
    /// Batches still to add, and the listing they came from.
    pending: RefCell<VecDeque<String>>,
    loading: Cell<bool>,
    generation: Cell<u32>,
    app_names: RefCell<Option<Rc<Vec<String>>>>,
    /// A selection made by code (the current icon), not by the user.
    quiet: Cell<bool>,
}

/// The Change Icon dialog.
#[derive(Clone)]
pub struct IconChooser(pub Rc<ChooserInner>);

fn icon_search_dirs(theme: &gtk::IconTheme) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let search: Vec<PathBuf> = theme.search_path();
    let mut pixmaps: Vec<PathBuf> = search.iter().filter(|p| p.file_name().is_some_and(|n| n == "pixmaps")).cloned().collect();
    for dir in glib::system_data_dirs() {
        let dir = dir.join("pixmaps");
        if !pixmaps.contains(&dir) {
            pixmaps.push(dir);
        }
    }
    (search, pixmaps)
}

/// Open the Change Icon dialog over `parent`, on `current`; `on_chosen`
/// gets the chosen icon name or image path.
pub fn show_icon_chooser(parent: Option<&gtk::Window>, current: &str, on_chosen: Rc<dyn Fn(String)>) -> IconChooser {
    let window = gtk::Window::new();
    window.add_css_class(WINDOW_CLASS);
    window.add_css_class("dialog");
    window.set_title(Some(&tr!("Change Icon")));
    window.set_titlebar(Some(&crate::utils::headerbar(&tr!("Change Icon"))));
    window.set_modal(true);
    if let Some(parent) = parent {
        window.set_transient_for(Some(parent));
        if let Some(application) = parent.application() {
            window.set_application(Some(&application));
        }
    }
    window.set_default_size(600, 560);
    install_css(&window);
    let content = gtk::Box::new(gtk::Orientation::Vertical, 12);
    content.set_margin_top(14);
    content.set_margin_bottom(14);
    content.set_margin_start(16);
    content.set_margin_end(16);

    let top = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    let preview = gtk::Image::new();
    set_launcher_icon(&preview, current, GRID_ICON);
    top.append(&preview);
    let preview_label = gtk::Label::new(Some(current));
    preview_label.set_xalign(0.0);
    preview_label.set_hexpand(true);
    preview_label.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
    preview_label.set_selectable(true);
    top.append(&preview_label);
    let browse = gtk::Button::with_label(&tr!("Browse…"));
    browse.set_valign(gtk::Align::Center);
    top.append(&browse);
    content.append(&top);

    let search_row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    let search = gtk::SearchEntry::new();
    search.set_placeholder_text(Some(&tr!("Search icons")));
    search.set_hexpand(true);
    search_row.append(&search);
    let all_icons = gtk::CheckButton::with_label(&tr!("Show all icons"));
    search_row.append(&all_icons);
    content.append(&search_row);

    let store = gtk::StringList::new(&[]);
    let expression = gtk::PropertyExpression::new(gtk::StringObject::static_type(), None::<gtk::Expression>, "string");
    let filter = gtk::StringFilter::new(Some(expression));
    filter.set_ignore_case(true);
    filter.set_match_mode(gtk::StringFilterMatchMode::Substring);
    let filtered = gtk::FilterListModel::new(Some(store.clone()), Some(filter.clone()));
    filtered.set_incremental(true);
    let selection = gtk::SingleSelection::new(Some(filtered.clone()));
    selection.set_autoselect(false);
    selection.set_can_unselect(true);
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_setup(|_, item| {
        let Some(item) = item.downcast_ref::<gtk::ListItem>() else { return };
        let cell = gtk::Box::new(gtk::Orientation::Vertical, 4);
        let image = gtk::Image::new();
        image.set_pixel_size(GRID_ICON);
        cell.append(&image);
        let label = gtk::Label::new(None);
        label.add_css_class("launcher-icon-label");
        label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        label.set_max_width_chars(12);
        label.set_width_chars(12);
        cell.append(&label);
        item.set_child(Some(&cell));
    });
    factory.connect_bind(|_, item| {
        let Some(item) = item.downcast_ref::<gtk::ListItem>() else { return };
        let Some(name) = item.item().and_downcast::<gtk::StringObject>().map(|s| s.string().to_string()) else { return };
        let Some(cell) = item.child() else { return };
        if let Some(image) = cell.first_child().and_downcast::<gtk::Image>() {
            image.set_icon_name(Some(&name));
        }
        if let Some(label) = cell.last_child().and_downcast::<gtk::Label>() {
            label.set_text(&name);
        }
        cell.set_tooltip_text(Some(&name));
    });
    let grid = gtk::GridView::new(Some(selection.clone()), Some(factory));
    grid.set_min_columns(4);
    grid.set_max_columns(8);
    grid.set_single_click_activate(false);
    let scroll = gtk::ScrolledWindow::new();
    scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    scroll.set_vexpand(true);
    scroll.set_min_content_height(340);
    scroll.set_child(Some(&grid));
    content.append(&scroll);

    let footer = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    footer.set_halign(gtk::Align::End);
    let cancel = gtk::Button::with_label(&tr!("Cancel"));
    let select = gtk::Button::with_label(&tr!("Select"));
    select.add_css_class("suggested-action");
    footer.append(&cancel);
    footer.append(&select);
    content.append(&footer);
    window.set_child(Some(&content));

    let chooser = IconChooser(Rc::new(ChooserInner {
        window, search, all_icons, grid, store, filtered, selection, preview, preview_label, browse, cancel, select,
        current: RefCell::new(current.to_owned()),
        on_chosen,
        pending: RefCell::new(VecDeque::new()),
        loading: Cell::new(false),
        generation: Cell::new(0),
        app_names: RefCell::new(None),
        quiet: Cell::new(false),
    }));
    chooser.connect(filter);
    chooser.load(false);
    chooser.0.window.present();
    chooser.0.search.grab_focus();
    chooser
}

impl IconChooser {
    /// The icon the dialog would choose now.
    pub fn current(&self) -> String {
        self.0.current.borrow().clone()
    }

    /// Whether every name of the listing is in the grid.
    pub fn is_loaded(&self) -> bool {
        !self.0.loading.get()
    }

    /// Names in the grid (all of them, before the search filter).
    pub fn names(&self) -> u32 {
        self.0.store.n_items()
    }

    pub fn close(&self) {
        self.0.window.close();
    }

    /// Make `icon` (a name or an absolute path) the choice, selecting it in
    /// the grid when listed.
    pub fn choose(&self, icon: &str) {
        self.0.current.replace(icon.to_owned());
        set_launcher_icon(&self.0.preview, icon, GRID_ICON);
        self.0.preview_label.set_text(icon);
        self.select_current();
    }

    /// Select the current icon in the (filtered) grid and scroll to it.
    fn select_current(&self) -> bool {
        let current = self.current();
        let model = &self.0.filtered;
        let found = (0..model.n_items()).find(|&i| model.item(i).and_downcast::<gtk::StringObject>().is_some_and(|s| s.string() == current.as_str()));
        self.0.quiet.set(true);
        match found {
            Some(position) => {
                self.0.selection.set_selected(position);
                self.0.grid.scroll_to(position, gtk::ListScrollFlags::NONE, None);
            }
            None => self.0.selection.set_selected(gtk::INVALID_LIST_POSITION),
        }
        self.0.quiet.set(false);
        found.is_some()
    }

    /// Choose the current icon and close (Select, a double click, Enter).
    pub fn confirm(&self) {
        let icon = self.current();
        if icon.is_empty() {
            return;
        }
        (self.0.on_chosen)(icon);
        self.close();
    }

    fn connect(&self, filter: gtk::StringFilter) {
        let weak = Rc::downgrade(&self.0);
        let me = move || weak.upgrade().map(IconChooser);
        let m = me.clone();
        self.0.search.connect_search_changed(move |search| {
            filter.set_search(Some(search.text().as_str()).filter(|s| !s.is_empty()));
            if let Some(chooser) = m() {
                chooser.select_current();
            }
        });
        let m = me.clone();
        self.0.selection.connect_selected_item_notify(move |selection| {
            let Some(chooser) = m() else { return };
            if chooser.0.quiet.get() {
                return;
            }
            if let Some(name) = selection.selected_item().and_downcast::<gtk::StringObject>() {
                let name = name.string().to_string();
                chooser.0.current.replace(name.clone());
                set_launcher_icon(&chooser.0.preview, &name, GRID_ICON);
                chooser.0.preview_label.set_text(&name);
            }
        });
        let m = me.clone();
        self.0.grid.connect_activate(move |_, position| {
            let Some(chooser) = m() else { return };
            if let Some(name) = chooser.0.filtered.item(position).and_downcast::<gtk::StringObject>() {
                chooser.0.current.replace(name.string().to_string());
                chooser.confirm();
            }
        });
        let m = me.clone();
        self.0.search.connect_activate(move |_| if let Some(chooser) = m() { chooser.confirm() });
        let m = me.clone();
        self.0.select.connect_clicked(move |_| if let Some(chooser) = m() { chooser.confirm() });
        let m = me.clone();
        self.0.cancel.connect_clicked(move |_| if let Some(chooser) = m() { chooser.close() });
        let m = me.clone();
        self.0.all_icons.connect_toggled(move |check| if let Some(chooser) = m() { chooser.load(check.is_active()) });
        let m = me.clone();
        self.0.browse.connect_clicked(move |_| if let Some(chooser) = m() { chooser.browse() });
        let escape = gtk::EventControllerKey::new();
        let m = me;
        escape.connect_key_pressed(move |_, key, _, _| {
            if key == gdk::Key::Escape {
                if let Some(chooser) = m() {
                    chooser.close();
                }
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        self.0.window.add_controller(escape);
    }

    /// Fill the grid: the theme's application icons (listed off the main
    /// thread once), or every name the icon theme knows.
    fn load(&self, all: bool) {
        let generation = self.0.generation.get().wrapping_add(1);
        self.0.generation.set(generation);
        self.0.store.splice(0, self.0.store.n_items(), &[]);
        self.0.pending.borrow_mut().clear();
        self.0.loading.set(true);
        let theme = gtk::IconTheme::for_display(&WidgetExt::display(&self.0.window));
        if all {
            let mut names: Vec<String> = theme.icon_names().iter().map(|n| n.to_string()).collect();
            names.sort();
            names.dedup();
            return self.feed(generation, Rc::new(names));
        }
        if let Some(names) = self.0.app_names.borrow().clone() {
            return self.feed(generation, names);
        }
        let (search, pixmaps) = icon_search_dirs(&theme);
        let theme_name = theme.theme_name().to_string();
        let weak = Rc::downgrade(&self.0);
        glib::spawn_future_local(async move {
            let listed = gio::spawn_blocking(move || tessel_core::launcher_icons::application_icon_names(&search, &theme_name, &pixmaps)).await;
            let Some(inner) = weak.upgrade() else { return };
            let chooser = IconChooser(inner);
            let names = Rc::new(listed.unwrap_or_default());
            chooser.0.app_names.replace(Some(names.clone()));
            if chooser.0.generation.get() == generation {
                chooser.feed(generation, names);
            }
        });
    }

    /// Add `names` in batches of [`ICON_BATCH`], one per main-loop turn.
    fn feed(&self, generation: u32, names: Rc<Vec<String>>) {
        let mut pending: VecDeque<String> = names.iter().cloned().collect();
        let current = self.current();
        if !current.is_empty() && !current.starts_with('/') && !names.iter().any(|n| *n == current) {
            pending.push_front(current);
        }
        self.0.pending.replace(pending);
        let weak = Rc::downgrade(&self.0);
        glib::idle_add_local(move || {
            let Some(inner) = weak.upgrade() else { return glib::ControlFlow::Break };
            if inner.generation.get() != generation {
                return glib::ControlFlow::Break;
            }
            let batch: Vec<String> = {
                let mut pending = inner.pending.borrow_mut();
                let take = pending.len().min(ICON_BATCH);
                pending.drain(..take).collect()
            };
            let refs: Vec<&str> = batch.iter().map(String::as_str).collect();
            inner.store.splice(inner.store.n_items(), 0, &refs);
            let chooser = IconChooser(inner.clone());
            let current = chooser.current();
            if batch.iter().any(|n| *n == current) {
                chooser.select_current();
            }
            if inner.pending.borrow().is_empty() {
                inner.loading.set(false);
                chooser.select_current();
                return glib::ControlFlow::Break;
            }
            glib::ControlFlow::Continue
        });
    }

    /// Browse…: an image file (PNG, SVG, XPM, ICO); its absolute path
    /// becomes the icon.
    fn browse(&self) {
        let filter = gtk::FileFilter::new();
        filter.set_name(Some(&tr!("Images")));
        for mime in ["image/png", "image/svg+xml", "image/x-xpixmap", "image/vnd.microsoft.icon", "image/x-icon"] {
            filter.add_mime_type(mime);
        }
        for suffix in tessel_core::launcher_icons::IMAGE_SUFFIXES {
            filter.add_suffix(suffix);
        }
        let filters = gio::ListStore::new::<gtk::FileFilter>();
        filters.append(&filter);
        let dialog = gtk::FileDialog::builder().title(tr!("Choose an Icon")).modal(true).filters(&filters).default_filter(&filter).build();
        let current = self.current();
        if current.starts_with('/') {
            if let Some(parent) = Path::new(&current).parent() {
                dialog.set_initial_folder(Some(&gio::File::for_path(parent)));
            }
        }
        let weak = Rc::downgrade(&self.0);
        dialog.open(Some(&self.0.window), gio::Cancellable::NONE, move |result| {
            let (Some(inner), Ok(file)) = (weak.upgrade(), result) else { return };
            if let Some(path) = file.path().filter(|p| tessel_core::launcher_icons::is_icon_file(p)) {
                IconChooser(inner).choose(&path.to_string_lossy());
            }
        });
    }
}
