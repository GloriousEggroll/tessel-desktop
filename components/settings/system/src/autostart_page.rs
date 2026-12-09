//! Startup Apps: the applications that start when the user logs in (XDG
//! autostart entries, started by systemd's generator in a Tessel session).
//! The files are read and written by `autostart` on a worker thread; the page
//! only ever changes the user's autostart directory.
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::{Rc, Weak};

use gs_base::style::choose;
use gs_base::widgets::{label, Page};
use gs_base::SettingsPage;
use gtk::prelude::*;
use gtk::{gdk, gio, glib, pango};
use tessel_core::tr;
use tessel_gtk::utils::key_controller;

use crate::autostart::{self, Action, Context, Entry, Exists, Group, Made, Origin, Scan, Skip, Status};

/// An installed application the chooser offers.
#[derive(Clone, Debug)]
pub struct AppChoice {
    /// Desktop file id (`org.example.App.desktop`).
    pub id: String,
    pub name: String,
    pub icon: Option<gio::Icon>,
    /// Its launcher file.
    pub path: PathBuf,
}

pub type AppSource = Rc<dyn Fn() -> Vec<AppChoice>>;

extern "C" {
    fn g_desktop_app_info_get_type() -> glib::ffi::GType;
    fn g_desktop_app_info_get_filename(info: *mut gtk::gio::ffi::GAppInfo) -> *const std::ffi::c_char;
    fn g_desktop_app_info_get_boolean(info: *mut gtk::gio::ffi::GAppInfo, key: *const std::ffi::c_char) -> glib::ffi::gboolean;
}

/// The launcher file and `Terminal=` of a GDesktopAppInfo (no binding in the gio crate).
fn desktop_file(info: &gio::AppInfo) -> Option<(PathBuf, bool)> {
    use glib::translate::ToGlibPtr;
    let raw: *mut gtk::gio::ffi::GAppInfo = info.to_glib_none().0;
    // SAFETY: raw is a live GAppInfo; the type check guards the casts.
    unsafe {
        if glib::gobject_ffi::g_type_check_instance_is_a(raw as *mut _, g_desktop_app_info_get_type()) == 0 {
            return None;
        }
        let name = g_desktop_app_info_get_filename(raw);
        if name.is_null() {
            return None;
        }
        let path = PathBuf::from(std::ffi::CStr::from_ptr(name).to_string_lossy().into_owned());
        let terminal = g_desktop_app_info_get_boolean(raw, c"Terminal".as_ptr()) != 0;
        Some((path, terminal))
    }
}

/// Applications from the menu that can start at login: shown in menus, with
/// a command, not run in a terminal (the generator would start them without one).
pub fn installed_apps() -> Vec<AppChoice> {
    let mut apps: Vec<AppChoice> = gio::AppInfo::all().into_iter().filter(|info| info.should_show() && info.commandline().is_some())
        .filter_map(|info| {
            let (path, terminal) = desktop_file(&info)?;
            let id = info.id()?.to_string();
            (!terminal).then(|| AppChoice { id, name: info.display_name().to_string(), icon: info.icon(), path })
        })
        .collect();
    apps.sort_by_key(|a| crate::compat::casefold(&a.name));
    apps
}

/// Where the files are read and written; the default is a worker thread.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Runner {
    #[default]
    Thread,
    Inline,
}

/// Test seams; each None is the real one.
#[derive(Clone, Default)]
pub struct AutostartOptions {
    /// `$XDG_CONFIG_HOME/autostart`.
    pub user_dir: Option<PathBuf>,
    /// Every `$XDG_CONFIG_DIRS/autostart`.
    pub system_dirs: Option<Vec<PathBuf>>,
    /// `Tessel`, `wlroots`.
    pub desktops: Option<Vec<String>>,
    pub languages: Option<Vec<String>>,
    pub home: Option<PathBuf>,
    pub exists: Option<Exists>,
    pub applications: Option<AppSource>,
    pub runner: Option<Runner>,
}

impl AutostartOptions {
    fn context(&self) -> Context {
        let mut ctx = Context::session();
        if let Some(dir) = &self.user_dir { ctx.user = dir.clone(); }
        if let Some(dirs) = &self.system_dirs { ctx.system = dirs.clone(); }
        if let Some(desktops) = &self.desktops { ctx.desktops = desktops.clone(); }
        if let Some(languages) = &self.languages { ctx.languages = languages.clone(); }
        if let Some(home) = &self.home { ctx.home = Some(home.clone()); }
        if let Some(exists) = &self.exists { ctx.exists = exists.clone(); }
        ctx
    }
}

/// One listed entry.
pub struct Row {
    pub id: String,
    pub group: Group,
    pub root: gtk::Box,
    pub name: gtk::Label,
    pub command: gtk::Label,
    pub note: gtk::Label,
    pub switch: gtk::Switch,
    pub edit: Option<gtk::Button>,
    pub remove: Option<gtk::Button>,
}

fn entry_icon(icon: Option<&str>) -> gtk::Image {
    let image = match icon {
        Some(path) if path.starts_with('/') => gtk::Image::from_gicon(&gio::FileIcon::new(&gio::File::for_path(path))),
        Some(name) => gtk::Image::from_gicon(&gio::ThemedIcon::with_default_fallbacks(name)),
        None => gtk::Image::from_icon_name("application-x-executable"),
    };
    image.set_pixel_size(32);
    image.set_valign(gtk::Align::Center);
    image
}

/// The row's state note: why it will not start, or what Remove does.
pub fn note_text(entry: &Entry) -> String {
    let program = |p: &str| if p.is_empty() { tr!("(empty)") } else { p.to_owned() };
    match &entry.status {
        Status::Skip(Skip::Unreadable(_) | Skip::Invalid) => tr!("This file cannot be read, so it does not start. You can remove it."),
        Status::Skip(Skip::ProgramMissing(p) | Skip::TryExecMissing(p)) if entry.enabled() =>
            tr!("Will not start: “{program}” is not installed.", program = program(p)),
        Status::Skip(Skip::BadCommand) if entry.enabled() => tr!("Will not start: the command cannot be read."),
        Status::Skip(Skip::NoCommand) if entry.enabled() => tr!("Will not start: no command is set."),
        _ if entry.origin == Origin::Override && entry.group() == Group::Yours =>
            tr!("Replaces the version installed on the system. Remove brings that version back."),
        _ => String::new(),
    }
}

/// A searchable list of installed applications.
pub struct AppChooser {
    pub window: gtk::Window,
    pub search: gtk::SearchEntry,
    pub list: gtk::ListBox,
    pub add_button: gtk::Button,
    apps: Vec<(AppChoice, String)>,
    chosen: Box<dyn Fn(AppChoice)>,
}

impl AppChooser {
    pub fn new(parent: Option<&gtk::Window>, apps: Vec<AppChoice>, chosen: impl Fn(AppChoice) + 'static) -> Rc<AppChooser> {
        let window = gtk::Window::builder().title(tr!("Choose an Application")).modal(true).build();
        window.set_transient_for(parent);
        window.set_default_size(460, 560);
        let content = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(10)
            .margin_top(14).margin_bottom(14).margin_start(14).margin_end(14).build();
        window.set_child(Some(&content));
        let search = gtk::SearchEntry::builder().placeholder_text(tr!("Search applications")).build();
        search.update_property(&[gtk::accessible::Property::Label(&tr!("Search applications"))]);
        content.append(&search);
        let scroll = gtk::ScrolledWindow::builder().vexpand(true).build();
        scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::Single).build();
        scroll.set_child(Some(&list));
        content.append(&scroll);
        if apps.is_empty() {
            content.append(&label(&tr!("No applications found."), Some("detail")));
        }
        let buttons = gtk::Box::builder().spacing(8).halign(gtk::Align::End).build();
        let cancel = gtk::Button::with_label(&tr!("Cancel"));
        let add_button = gtk::Button::with_label(&tr!("Add"));
        add_button.add_css_class("suggested-action");
        buttons.append(&cancel);
        buttons.append(&add_button);
        content.append(&buttons);
        for (index, app) in apps.iter().enumerate() {
            let row = gtk::ListBoxRow::new();
            gs_base::tags::set_str(&row, "index", &index.to_string());
            let line = gtk::Box::builder().spacing(10).margin_top(6).margin_bottom(6).margin_start(6).margin_end(6).build();
            let image = match &app.icon {
                Some(icon) => gtk::Image::from_gicon(icon),
                None => gtk::Image::from_icon_name("application-x-executable"),
            };
            image.set_pixel_size(24);
            line.append(&image);
            line.append(&gtk::Label::builder().label(&app.name).xalign(0.0).ellipsize(pango::EllipsizeMode::End).build());
            row.set_child(Some(&line));
            list.append(&row);
        }
        let apps = apps.into_iter().map(|a| {
            let terms = crate::compat::casefold(&format!("{} {}", a.name, a.id.trim_end_matches(".desktop")));
            (a, terms)
        }).collect();
        let this = Rc::new(AppChooser { window, search, list, add_button, apps, chosen: Box::new(chosen) });
        let weak = Rc::downgrade(&this);
        this.list.set_filter_func(move |row| weak.upgrade().map(|t| t.filter(row)).unwrap_or(true));
        let list = this.list.clone();
        this.search.connect_search_changed(move |_| list.invalidate_filter());
        let weak = Rc::downgrade(&this);
        this.search.connect_activate(move |_| if let Some(t) = weak.upgrade() { t.choose(t.first_visible()) });
        let weak = Rc::downgrade(&this);
        this.list.connect_row_activated(move |_, row| if let Some(t) = weak.upgrade() { t.choose(Some(row.clone())) });
        let w = this.window.clone();
        cancel.connect_clicked(move |_| w.close());
        let weak = Rc::downgrade(&this);
        this.add_button.connect_clicked(move |_| if let Some(t) = weak.upgrade() { t.choose(t.list.selected_row()) });
        let w = this.window.clone();
        key_controller(&this.window, false, move |_, key, _, _| {
            if key == gdk::Key::Escape {
                w.close();
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        let keep = RefCell::new(Some(this.clone()));
        this.window.connect_destroy(move |_| { keep.borrow_mut().take(); });
        this
    }

    fn index(row: &gtk::ListBoxRow) -> usize { gs_base::tags::get_str(row, "index").and_then(|s| s.parse().ok()).unwrap_or(0) }

    fn filter(&self, row: &gtk::ListBoxRow) -> bool {
        let query = crate::compat::casefold(&self.search.text());
        let terms = &self.apps[Self::index(row)].1;
        crate::compat::split_whitespace(&query).iter().all(|w| terms.contains(w))
    }

    pub fn first_visible(&self) -> Option<gtk::ListBoxRow> {
        let mut row = self.list.first_child();
        while let Some(item) = row {
            if item.is_child_visible() {
                return item.downcast().ok();
            }
            row = item.next_sibling();
        }
        None
    }

    /// The row of an application id (tests).
    pub fn row_of(&self, id: &str) -> Option<gtk::ListBoxRow> {
        let index = self.apps.iter().position(|(a, _)| a.id == id)?;
        self.list.row_at_index(index as i32)
    }

    pub fn choose(&self, row: Option<gtk::ListBoxRow>) {
        if let Some(row) = row {
            let app = self.apps[Self::index(&row)].0.clone();
            (self.chosen)(app);
            self.window.close();
        }
    }

    pub fn present(&self) { self.window.present() }
}

/// Name and command line of a custom startup command; checked before it closes.
pub struct CommandDialog {
    pub window: gtk::Window,
    pub name: gtk::Entry,
    pub command: gtk::Entry,
    pub error: gtk::Label,
    pub save: gtk::Button,
    ctx: Context,
    done: Box<dyn Fn(String, Vec<String>)>,
}

impl CommandDialog {
    pub fn new(parent: Option<&gtk::Window>, ctx: Context, editing: Option<(&str, &str)>,
               done: impl Fn(String, Vec<String>) + 'static) -> Rc<CommandDialog> {
        let title = if editing.is_some() { tr!("Edit Startup Command") } else { tr!("Add Startup Command") };
        let window = gtk::Window::builder().title(title).modal(true).resizable(false).build();
        window.set_transient_for(parent);
        window.set_default_size(480, -1);
        let content = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(8)
            .margin_top(16).margin_bottom(16).margin_start(16).margin_end(16).build();
        window.set_child(Some(&content));
        let name = gtk::Entry::builder().hexpand(true).activates_default(true).build();
        let command = gtk::Entry::builder().hexpand(true).activates_default(true)
            .placeholder_text(tr!("For example: syncthing serve --no-browser")).build();
        for (text, entry) in [(tr!("Name"), &name), (tr!("Command"), &command)] {
            content.append(&label(&text, Some("row-title")));
            entry.update_property(&[gtk::accessible::Property::Label(&text)]);
            content.append(entry);
        }
        content.append(&label(&tr!("The command runs without a terminal. Use the full path of a program that is not installed system-wide."), Some("detail")));
        let error = label("", Some("error"));
        error.set_visible(false);
        content.append(&error);
        let buttons = gtk::Box::builder().spacing(8).halign(gtk::Align::End).margin_top(8).build();
        let cancel = gtk::Button::with_label(&tr!("Cancel"));
        let save = gtk::Button::with_label(&if editing.is_some() { tr!("Save") } else { tr!("Add") });
        save.add_css_class("suggested-action");
        buttons.append(&cancel);
        buttons.append(&save);
        content.append(&buttons);
        window.set_default_widget(Some(&save));
        if let Some((current_name, current_command)) = editing {
            name.set_text(current_name);
            command.set_text(current_command);
        }
        let this = Rc::new(CommandDialog { window, name, command, error, save, ctx, done: Box::new(done) });
        let w = this.window.clone();
        cancel.connect_clicked(move |_| w.close());
        let weak = Rc::downgrade(&this);
        this.save.connect_clicked(move |_| if let Some(t) = weak.upgrade() { t.submit(); });
        let w = this.window.clone();
        key_controller(&this.window, false, move |_, key, _, _| {
            if key == gdk::Key::Escape {
                w.close();
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        let keep = RefCell::new(Some(this.clone()));
        this.window.connect_destroy(move |_| { keep.borrow_mut().take(); });
        this
    }

    /// Check the fields; close and hand them on, or show the problem and stay open.
    pub fn submit(&self) -> bool {
        match autostart::parse_command(&self.name.text(), &self.command.text(), &self.ctx) {
            Ok(argv) => {
                self.error.set_visible(false);
                (self.done)(self.name.text().trim().to_owned(), argv);
                self.window.close();
                true
            }
            Err(error) => {
                self.error.set_text(&error.message());
                self.error.set_visible(true);
                match error {
                    autostart::CommandError::EmptyName => self.name.grab_focus(),
                    _ => self.command.grab_focus(),
                };
                false
            }
        }
    }

    pub fn present(&self) { self.window.present() }
}

pub struct AutostartPage {
    pub page: Page,
    pub add: gtk::MenuButton,
    pub add_application: gtk::Button,
    pub add_command: gtk::Button,
    /// Cards of the two groups (search targets).
    pub yours: gtk::Box,
    pub system: gtk::Box,
    pub yours_empty: gtk::Label,
    pub system_empty: gtk::Label,
    /// When you sign in: "Don't restore" (0) or "Restore apps from last session" (1).
    pub restore: gtk::DropDown,
    /// Its card (search target).
    pub restore_card: gtk::Box,
    pub error: gtk::Label,
    pub rows: RefCell<Vec<Row>>,
    pub chooser: RefCell<Option<Rc<AppChooser>>>,
    pub dialog: RefCell<Option<Rc<CommandDialog>>>,
    /// The row last scrolled to (after adding).
    pub revealed: RefCell<Option<String>>,
    scan: RefCell<Scan>,
    ctx: Context,
    applications: AppSource,
    runner: Runner,
    busy: Cell<bool>,
    loaded: Cell<bool>,
    updating: Cell<bool>,
    restore_loading: Cell<bool>,
    me: Weak<Self>,
}

impl AutostartPage {
    pub fn new(options: AutostartOptions) -> Rc<AutostartPage> {
        let page = Page::new("autostart-page", &tr!("Startup Apps"), &tr!("Choose the applications that start when you sign in."),
                             Some("system-run-symbolic"));
        // The apps of the last session (issue #50); off by default.
        let restore_card = page.group(Some(&tr!("When you sign in")), None, None);
        let restore = gs_base::widgets::dropdown(&[tr!("Don't restore"), tr!("Restore apps from last session")], 0);
        Page::row(&restore_card, &tr!("Apps from the last session"), Some(restore.upcast_ref()),
                  Some(&tr!("Reopen the apps that were open when you last logged out, restarted or shut down.")));
        // Group title with the Add… button beside it.
        let heading = gtk::Box::builder().spacing(12).build();
        let title = label(&tr!("Your startup apps"), Some("group-title"));
        title.set_hexpand(true);
        heading.append(&title);
        let menu = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(2).build();
        let add_application = gtk::Button::builder().label(tr!("Choose an application…")).build();
        let add_command = gtk::Button::builder().label(tr!("Enter a command…")).build();
        for button in [&add_application, &add_command] {
            button.add_css_class("flat");
            if let Some(child) = button.child().and_downcast::<gtk::Label>() {
                child.set_xalign(0.0);
            }
            menu.append(button);
        }
        let popover = gtk::Popover::builder().child(&menu).build();
        let add = gtk::MenuButton::builder().label(tr!("Add…")).popover(&popover).valign(gtk::Align::End).build();
        add.add_css_class("pill");
        heading.append(&add);
        page.content.append(&heading);
        let yours = gtk::Box::new(gtk::Orientation::Vertical, 0);
        yours.add_css_class("card");
        page.content.append(&yours);
        let yours_empty = label(&tr!("You have not added any startup apps."), Some("detail"));
        yours_empty.add_css_class("gs-row");
        let system = page.group(Some(&tr!("Started by the system or other programs")),
                                Some(&tr!("Installed programs that start when you sign in. Turning one off affects only you.")), None);
        let system_empty = label(&tr!("No other programs start when you sign in."), Some("detail"));
        system_empty.add_css_class("gs-row");
        let error = label("", Some("error"));
        error.set_visible(false);
        page.content.append(&error);
        page.content.append(&label(&tr!("Changes apply the next time you sign in."), Some("detail")));
        let this = Rc::new_cyclic(|me| AutostartPage {
            page, add, add_application, add_command, yours, system, yours_empty, system_empty, restore, restore_card, error,
            rows: Default::default(), chooser: Default::default(), dialog: Default::default(), revealed: Default::default(),
            scan: Default::default(), ctx: options.context(),
            applications: options.applications.clone().unwrap_or_else(|| Rc::new(installed_apps)),
            runner: options.runner.unwrap_or_default(),
            busy: Cell::new(false), loaded: Cell::new(false), updating: Cell::new(false), restore_loading: Cell::new(false), me: me.clone(),
        });
        let weak = Rc::downgrade(&this);
        this.add_application.connect_clicked(move |_| if let Some(t) = weak.upgrade() { t.add.popdown(); t.open_chooser(); });
        let weak = Rc::downgrade(&this);
        this.add_command.connect_clicked(move |_| if let Some(t) = weak.upgrade() { t.add.popdown(); t.open_command(None); });
        this.load_restore();
        let weak = Rc::downgrade(&this);
        this.restore.connect_selected_notify(move |_| if let Some(t) = weak.upgrade() { t.restore_changed() });
        this.set_busy(true);
        this.refresh();
        this
    }

    fn run<T: Send + 'static>(&self, work: impl FnOnce() -> T + Send + 'static, done: impl FnOnce(Option<T>) + 'static) {
        match self.runner {
            Runner::Inline => {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)).ok();
                done(result)
            }
            Runner::Thread => self.page.run(move || Ok(work()), move |result| done(result.ok())),
        }
    }

    pub fn is_busy(&self) -> bool { self.busy.get() }

    /// Whether the files have been read at least once.
    pub fn is_loaded(&self) -> bool { self.loaded.get() }

    pub fn entries(&self) -> Scan { self.scan.borrow().clone() }

    fn set_busy(&self, busy: bool) {
        self.busy.set(busy);
        self.add.set_sensitive(!busy);
        for row in self.rows.borrow().iter() {
            row.root.set_sensitive(!busy);
        }
    }

    fn show_error(&self, message: Option<String>) {
        self.error.set_text(message.as_deref().unwrap_or(""));
        self.error.set_visible(message.is_some());
    }

    /// Show the saved choice for the apps of the last session.
    fn load_restore(&self) {
        let on = autostart::restore_apps(&self.ctx.restore_file());
        self.restore_loading.set(true);
        self.restore.set_selected(on as u32);
        self.restore_loading.set(false);
    }

    fn restore_changed(&self) {
        if self.restore_loading.get() {
            return;
        }
        let on = self.restore.selected() == 1;
        if let Err(error) = autostart::set_restore_apps(&self.ctx.restore_file(), on) {
            self.show_error(Some(error));
            self.load_restore();
        }
    }

    /// Read the files again (page activation); not while a change is written.
    pub fn refresh(&self) {
        self.load_restore();
        if self.busy.get() && self.loaded.get() {
            return;
        }
        self.set_busy(true);
        let (ctx, weak) = (self.ctx.clone(), self.me.clone());
        self.run(move || autostart::scan(&ctx), move |scan| {
            let Some(this) = weak.upgrade() else { return };
            this.loaded.set(true);
            this.set_busy(false);
            match scan {
                Some(scan) => {
                    this.show_error((!scan.errors.is_empty()).then(|| scan.errors.join("\n")));
                    this.render(scan);
                }
                None => this.show_error(Some(tr!("The startup apps could not be read."))),
            }
        });
    }

    /// Do one change off the main thread, then show the files as they are.
    pub fn perform(&self, action: Action, reveal: bool) {
        if self.busy.get() {
            return;
        }
        self.set_busy(true);
        self.show_error(None);
        let (ctx, weak) = (self.ctx.clone(), self.me.clone());
        self.run(move || {
            let result = autostart::apply(&ctx, &action);
            (result, autostart::scan(&ctx))
        }, move |result| {
            let Some(this) = weak.upgrade() else { return };
            this.set_busy(false);
            let Some((result, scan)) = result else {
                this.show_error(Some(tr!("The change could not be saved.")));
                this.refresh();
                return;
            };
            this.render(scan);
            match result {
                Ok(id) => if reveal { this.reveal(&id) },
                Err(error) => this.show_error(Some(tr!("Could not change the startup apps: {error}", error = error))),
            }
        });
    }

    fn row(&self, entry: &Entry, group: Group) -> Row {
        let root = gtk::Box::new(gtk::Orientation::Horizontal, 14);
        root.add_css_class("gs-row");
        root.append(&entry_icon(entry.icon.as_deref()));
        let text = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(2).hexpand(true).valign(gtk::Align::Center).build();
        let name = label(&entry.name, Some("row-title"));
        text.append(&name);
        let command = gtk::Label::builder().label(&entry.command).xalign(0.0).ellipsize(pango::EllipsizeMode::Middle)
            .tooltip_text(&entry.command).visible(!entry.command.is_empty()).build();
        command.add_css_class("detail");
        text.append(&command);
        let note_value = note_text(entry);
        let note = label(&note_value, Some("detail"));
        note.set_visible(!note_value.is_empty());
        if matches!(entry.status, Status::Skip(_)) && !note_value.is_empty() {
            note.add_css_class("warning");
        }
        text.append(&note);
        root.append(&text);
        let mut edit = None;
        let mut remove = None;
        if group == Group::Yours {
            if entry.made == Made::Command {
                let button = gtk::Button::builder().label(tr!("Edit…")).valign(gtk::Align::Center).build();
                button.update_property(&[gtk::accessible::Property::Label(&format!("{} – {}", tr!("Edit…"), entry.name))]);
                let (weak, id) = (self.me.clone(), entry.id.clone());
                button.connect_clicked(move |_| if let Some(t) = weak.upgrade() { t.edit(&id) });
                root.append(&button);
                edit = Some(button);
            }
            let button = gtk::Button::builder().label(tr!("Remove")).valign(gtk::Align::Center).build();
            button.update_property(&[gtk::accessible::Property::Label(&format!("{} – {}", tr!("Remove"), entry.name))]);
            let (weak, id) = (self.me.clone(), entry.id.clone());
            button.connect_clicked(move |_| if let Some(t) = weak.upgrade() { t.confirm_remove(&id) });
            root.append(&button);
            remove = Some(button);
        }
        let switch = gtk::Switch::builder().valign(gtk::Align::Center).active(entry.enabled()).sensitive(entry.switchable()).build();
        switch.update_property(&[gtk::accessible::Property::Label(&entry.name)]);
        let (weak, id) = (self.me.clone(), entry.id.clone());
        switch.connect_active_notify(move |switch| {
            let Some(this) = weak.upgrade() else { return };
            if !this.updating.get() {
                this.perform(Action::SetEnabled { id: id.clone(), on: switch.is_active() }, false);
            }
        });
        root.append(&switch);
        Row { id: entry.id.clone(), group, root, name, command, note, switch, edit, remove }
    }

    fn render(&self, scan: Scan) {
        self.updating.set(true);
        for card in [&self.yours, &self.system] {
            while let Some(child) = card.first_child() {
                card.remove(&child);
            }
        }
        let mut rows = Vec::new();
        for (group, card, empty) in [(Group::Yours, &self.yours, &self.yours_empty), (Group::System, &self.system, &self.system_empty)] {
            let entries = scan.group(group);
            if entries.is_empty() {
                card.append(empty);
            }
            for entry in entries {
                let row = self.row(entry, group);
                card.append(&row.root);
                rows.push(row);
            }
        }
        *self.rows.borrow_mut() = rows;
        *self.scan.borrow_mut() = scan;
        self.updating.set(false);
    }

    pub fn row_of(&self, id: &str) -> Option<gtk::Box> { self.rows.borrow().iter().find(|r| r.id == id).map(|r| r.root.clone()) }

    /// Scroll the page to an entry's row and focus its switch.
    pub fn reveal(&self, id: &str) {
        *self.revealed.borrow_mut() = Some(id.to_owned());
        let Some(row) = self.rows.borrow().iter().find(|r| r.id == id).map(|r| (r.root.clone(), r.switch.clone())) else { return };
        let scroller = self.page.widget.clone();
        let content = self.page.content.clone();
        glib::idle_add_local_once(move || {
            if let Some(point) = row.0.compute_point(&content, &gtk::graphene::Point::new(0.0, 0.0)) {
                let adjustment = scroller.vadjustment();
                let target = (point.y() as f64 - 24.0).clamp(adjustment.lower(), (adjustment.upper() - adjustment.page_size()).max(0.0));
                adjustment.set_value(target);
            }
            row.1.grab_focus();
        });
    }

    fn parent_window(&self) -> Option<gtk::Window> { self.page.widget.root().and_downcast::<gtk::Window>() }

    pub fn open_chooser(&self) {
        let weak = self.me.clone();
        let chooser = AppChooser::new(self.parent_window().as_ref(), (self.applications)(), move |app| {
            if let Some(this) = weak.upgrade() {
                this.perform(Action::AddApplication { id: app.id, name: app.name, source: app.path }, true);
            }
        });
        chooser.present();
        *self.chooser.borrow_mut() = Some(chooser);
    }

    pub fn open_command(&self, editing: Option<&str>) {
        let entry = editing.and_then(|id| self.scan.borrow().get(id).cloned());
        let current = entry.as_ref().map(|e| (e.name.clone(), e.command.clone()));
        let (weak, id) = (self.me.clone(), entry.as_ref().map(|e| e.id.clone()));
        let dialog = CommandDialog::new(self.parent_window().as_ref(), self.ctx.clone(),
                                        current.as_ref().map(|(n, c)| (n.as_str(), c.as_str())), move |name, argv| {
            let Some(this) = weak.upgrade() else { return };
            match &id {
                Some(id) => this.perform(Action::EditCommand { id: id.clone(), name, argv }, true),
                None => this.perform(Action::AddCommand { name, argv }, true),
            }
        });
        dialog.present();
        *self.dialog.borrow_mut() = Some(dialog);
    }

    fn edit(&self, id: &str) { self.open_command(Some(id)) }

    /// Ask, then delete the user's file.
    pub fn confirm_remove(&self, id: &str) {
        let Some(entry) = self.scan.borrow().get(id).cloned() else { return };
        let detail = if entry.origin == Origin::Override {
            tr!("The version installed on the system will start again.")
        } else {
            tr!("It will no longer start when you sign in. Nothing is uninstalled.")
        };
        let weak = self.me.clone();
        let id = id.to_owned();
        choose(&self.page.widget, &tr!("Remove “{name}” from your startup apps?", name = entry.name.as_str()), &detail,
               &[tr!("Cancel"), tr!("Remove")], move |answer| {
            if answer == Some(1) {
                if let Some(this) = weak.upgrade() {
                    this.perform(Action::Remove { id }, false);
                }
            }
        }, 0, Some(0));
    }

    pub fn close(&self) {
        for window in [self.chooser.borrow_mut().take().map(|c| c.window.clone()), self.dialog.borrow_mut().take().map(|d| d.window.clone())]
            .into_iter().flatten() {
            window.close();
        }
        self.page.close();
    }
}

pub fn build_page_with(options: AutostartOptions) -> SettingsPage {
    let controller = AutostartPage::new(options);
    let (close, activate) = (Rc::downgrade(&controller), Rc::downgrade(&controller));
    let page = SettingsPage::new(controller.page.widget.clone())
        .with_close(move || if let Some(c) = close.upgrade() { c.close() })
        .with_activate(move || if let Some(c) = activate.upgrade() { c.refresh() });
    page.add_target("autostart-apps", &controller.yours);
    page.add_target("autostart-add", &controller.add);
    page.add_target("autostart-system", &controller.system);
    page.add_target("autostart-restore", &controller.restore_card);
    page.set_controller(controller);
    page
}
