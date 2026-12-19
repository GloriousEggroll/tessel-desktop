//! Keys that applications use while another window has the focus: the approval
//! window (`tessel-global-shortcuts`, started by the portal) and the
//! "Application shortcuts" group of the Keyboard Shortcuts page.
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::io::Read;
use std::rc::{Rc, Weak};
use std::time::Duration;

use gs_base::widgets::{label, label_with, status_text, CSS};
use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use tessel_core::tr;
use tessel_gtk::utils::{add_css, headerbar, image, key_controller, remove_children, remove_css, PRIORITY_APPLICATION};

use crate::app_shortcuts::{app_identity, check_app_key, clean, default_pass, key_to_trigger, lone_modifier, same_key, shown_name,
                           trigger_to_key, unescape, AppShortcut, AppShortcutStore, Checked};
use crate::shortcuts_model::{display_key_with, Shortcut, ShortcutStore, Shortcuts};
use crate::shortcuts_page::{keycaps, Apply, KeyCheck, RebindDialog};

const FALLBACK_ICON: &str = "application-x-executable";

/// One shortcut: what it is for, its key, change and clear buttons, and whether the focused window also gets it.
pub struct KeyRow {
    pub root: gtk::ListBoxRow,
    keys: gtk::Box,
    pub change: gtk::Button,
    pub clear: gtk::Button,
    pass_line: gtk::Box,
    pub pass: gtk::Switch,
    pub message: gtk::Label,
    /// Shown in place of a key.
    unset: String,
}

impl KeyRow {
    fn new(name: &str, unset: &str, clear_tip: &str) -> KeyRow {
        let root = gtk::ListBoxRow::builder().activatable(false).focusable(false).build();
        root.add_css_class("gs-row");
        let content = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(4).margin_top(5).margin_bottom(5).build();
        let line = gtk::Box::builder().spacing(8).build();
        let title = label(name, Some("row-title"));
        title.set_hexpand(true);
        line.append(&title);
        let keys = gtk::Box::builder().valign(gtk::Align::Center).build();
        line.append(&keys);
        let button = |icon: &str, tip: &str| {
            let button = gtk::Button::builder().icon_name(icon).tooltip_text(tip).valign(gtk::Align::Center).build();
            button.add_css_class("flat");
            button.update_property(&[gtk::accessible::Property::Label(&format!("{tip} · {name}"))]);
            line.append(&button);
            button
        };
        let change = button("document-edit-symbolic", &tr!("Change Key"));
        let clear = button("edit-clear-symbolic", clear_tip);
        content.append(&line);
        let pass_line = gtk::Box::builder().spacing(8).build();
        let text = label(&tr!("The window in use also gets this key"), Some("detail"));
        text.set_hexpand(true);
        pass_line.append(&text);
        let pass = gtk::Switch::builder().valign(gtk::Align::Center).build();
        pass.update_property(&[gtk::accessible::Property::Label(&format!("{} · {name}", text.text()))]);
        pass_line.append(&pass);
        content.append(&pass_line);
        let message = label("", Some("detail"));
        message.set_visible(false);
        content.append(&message);
        root.set_child(Some(&content));
        KeyRow { root, keys, change, clear, pass_line, pass, message, unset: unset.to_owned() }
    }

    fn show(&self, key: &str, pass: bool) {
        remove_children(&self.keys);
        if key.is_empty() {
            self.keys.append(&label_with(&self.unset, Some("detail"), false));
        } else {
            self.keys.append(&keycaps(key));
        }
        self.clear.set_sensitive(!key.is_empty());
        self.pass_line.set_visible(!key.is_empty());
        // A modifier key always reaches the window too: its own shortcuts need it.
        // Nothing to choose then, so the line only says it.
        self.pass.set_visible(!lone_modifier(key));
        self.pass.set_sensitive(!lone_modifier(key));
        self.pass.set_active(pass || lone_modifier(key));
    }

    fn explain(&self, text: &str, css: Option<&str>) {
        status_text(&self.message, text, css);
        self.message.set_visible(!text.is_empty());
    }
}

/// Record a key for an application's shortcut. `check` judges the new key; `done` gets it.
fn record_key(parent: Option<&gtk::Window>, name: &str, current: &str, check: impl Fn(&str) -> Checked + 'static,
              done: impl Fn(&str) + 'static) -> Rc<RebindDialog> {
    let shortcut = Shortcut { key: current.to_owned(), name: name.to_owned(), ..Default::default() };
    let own = current.to_owned();
    let check: KeyCheck = Rc::new(move |key| {
        if key.is_empty() {
            return (false, tr!("Press a key or a key combination."), None);
        }
        if same_key(key, &own) {
            return (false, tr!("This is the current shortcut."), None);
        }
        let (allowed, text, css) = check(key);
        (allowed, if allowed && text.is_empty() { tr!("This shortcut is available.") } else { text }, css)
    });
    let apply: Apply = Rc::new(move |_, key| done(&crate::app_shortcuts::usable_key(key).unwrap_or_default()));
    let dialog = RebindDialog::for_application(parent, &shortcut, apply, check);
    tessel_gtk::theme::attach(&dialog.window, None);
    dialog.present();
    dialog
}

// ---- approval window -------------------------------------------------------

/// One shortcut an application asks for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Request {
    pub id: String,
    pub suggested: String,
    pub description: String,
}

/// At most this many shortcuts in one request, and bytes on standard input.
const MOST: usize = 1000;
const MOST_BYTES: u64 = 1 << 20;

/// Standard input of `--approve`: `shortcut_id TAB suggested TAB description` lines.
pub fn parse_requests(data: &str) -> Vec<Request> {
    let mut result: Vec<Request> = Vec::new();
    for line in data.split('\n') {
        let fields: Vec<String> = line.split('\t').map(unescape).collect();
        let Ok([id, suggested, description]) = <[String; 3]>::try_from(fields) else { continue };
        if id.is_empty() {
            continue;
        }
        let item = Request { id, suggested, description };
        match result.iter_mut().find(|i| i.id == item.id) {
            Some(slot) => *slot = item,
            None => result.push(item),
        }
    }
    result
}

/// A requested shortcut in the window.
pub struct ApprovalRow {
    pub request: Request,
    pub view: KeyRow,
    pub key: RefCell<String>,
    /// The switch as the user set it; a new key gets its own default until then.
    chosen_pass: Cell<Option<bool>>,
    /// The key in use until now, when the application suggests another one.
    replaced: String,
    /// The earlier answer, if there is one.
    stored: Option<AppShortcut>,
}

impl ApprovalRow {
    fn new(request: &Request, stored: Option<&AppShortcut>) -> ApprovalRow {
        let suggested = trigger_to_key(&request.suggested);
        // What the user chose stays, unless the application now suggests another usable key.
        let (key, pass, replaced) = match (stored, suggested) {
            (Some(old), Some(new)) if old.suggested != request.suggested => {
                let before = old.key();
                (new.clone(), None, if same_key(&before, &new) { String::new() } else { before })
            }
            (Some(old), _) => (old.key(), (!old.key().is_empty()).then_some(old.pass), String::new()),
            (None, suggested) => (suggested.unwrap_or_default(), None, String::new()),
        };
        let view = KeyRow::new(&shown_name(&request.description, &request.id), &tr!("No key set"), &tr!("Clear"));
        ApprovalRow { request: request.clone(), view, key: RefCell::new(key), chosen_pass: Cell::new(pass), replaced,
                      stored: stored.cloned() }
    }

    fn name(&self) -> String { shown_name(&self.request.description, &self.request.id) }

    pub fn passes(&self) -> bool {
        let key = self.key.borrow();
        lone_modifier(&key) || self.chosen_pass.get().unwrap_or_else(|| default_pass(&key))
    }

    /// Not allowed: what the user decided before stays, only what is new is turned off.
    fn answer(&self, app: &str, allow: bool) -> AppShortcut {
        let (trigger, pass) = match (allow, &self.stored) {
            (true, _) => (key_to_trigger(&self.key.borrow()), self.passes()),
            (false, Some(old)) => (old.trigger.clone(), old.pass),
            (false, None) => (String::new(), self.passes()),
        };
        AppShortcut { app: app.to_owned(), id: self.request.id.clone(), trigger, pass, suggested: self.request.suggested.clone(),
                      description: self.request.description.clone() }
    }
}

/// Exit status of `tessel-global-shortcuts`.
pub const ANSWERED: i32 = 0;
pub const CLOSED: i32 = 1;
pub const FAILED: i32 = 2;

/// "… wants to use these keys while other windows are in use."
pub struct ApprovalWindow {
    pub window: gtk::Window,
    pub app: String,
    pub rows: Vec<ApprovalRow>,
    pub allow: gtk::Button,
    pub deny: gtk::Button,
    pub status: gtk::Label,
    pub heading: gtk::Label,
    /// The rebind dialog last opened (tests).
    pub dialog: RefCell<Option<Rc<RebindDialog>>>,
    store: AppShortcutStore,
    desktop: Vec<Shortcut>,
    /// Other shortcuts in the store: only noted when they use the same key.
    others: Vec<AppShortcut>,
    result: Cell<i32>,
    finished: RefCell<Option<Box<dyn FnOnce(i32)>>>,
}

impl ApprovalWindow {
    /// `finished(exit status)` runs once, when the window closes.
    pub fn new(app: &str, requests: &[Request], desktop: Vec<Shortcut>, store: AppShortcutStore, finished: impl FnOnce(i32) + 'static)
               -> std::io::Result<Rc<ApprovalWindow>> {
        let (stored, others): (Vec<AppShortcut>, Vec<AppShortcut>) = store.load()?.into_iter()
            .partition(|i| i.app == app && requests.iter().any(|r| r.id == i.id));
        let (name, icon) = app_identity(app);
        let title = tr!("Application shortcuts");
        let window = gtk::Window::builder().title(&title).build();
        window.add_css_class("system-page");
        window.set_titlebar(Some(&headerbar(&title)));
        let display = WidgetExt::display(&window);
        let close_style = gs_base::style::install(&window);
        let provider = add_css(CSS, Some(&display), PRIORITY_APPLICATION);
        let (width, height) = smallest_monitor(&display);
        window.set_default_size(540.min(width - 24), -1);

        let content = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(10)
            .margin_top(16).margin_bottom(16).margin_start(16).margin_end(16).build();
        // The keyboard starts on no button, so Enter or Space meant for a game answers nothing.
        content.set_focusable(true);
        window.set_child(Some(&content));
        let header = gtk::Box::builder().spacing(12).build();
        let picture = image(FALLBACK_ICON, 48);
        if let Some(icon) = icon {
            picture.set_from_gicon(&icon);
            picture.set_pixel_size(48);
        }
        header.append(&picture);
        let texts = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(2).hexpand(true).valign(gtk::Align::Center).build();
        let heading = label(&tr!("{value1} wants to use these keys while other windows are in use", value1 = name), Some("group-title"));
        texts.append(&heading);
        texts.append(&label(&clean(app, 200), Some("detail")));
        header.append(&texts);
        content.append(&header);
        let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).build();
        list.add_css_class("card");
        let rows: Vec<ApprovalRow> = requests.iter()
            .map(|request| ApprovalRow::new(request, stored.iter().find(|i| i.id == request.id))).collect();
        for row in &rows {
            list.append(&row.view.root);
        }
        let scroll = gtk::ScrolledWindow::builder().child(&list).vexpand(true).propagate_natural_height(true)
            .min_content_height(60).max_content_height((height - 300).clamp(60, 460)).build();
        scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        content.append(&scroll);
        let status = label("", Some("detail"));
        status.set_visible(false);
        content.append(&status);
        content.append(&label(&tr!("You can change this later in Settings › Keyboard Shortcuts."), Some("detail")));
        let buttons = gtk::Box::builder().spacing(8).halign(gtk::Align::End).build();
        let deny = gtk::Button::with_label(&tr!("Don’t Allow"));
        let allow = gtk::Button::with_label(&tr!("Allow"));
        allow.add_css_class("suggested-action");
        buttons.append(&deny);
        buttons.append(&allow);
        content.append(&buttons);

        let this = Rc::new(ApprovalWindow { window, app: app.to_owned(), rows, allow, deny, status, heading, dialog: RefCell::new(None), store,
                                            desktop, others, result: Cell::new(CLOSED), finished: RefCell::new(Some(Box::new(finished))) });
        for index in 0..this.rows.len() {
            let row = &this.rows[index];
            let weak = Rc::downgrade(&this);
            row.view.change.connect_clicked(move |_| if let Some(t) = weak.upgrade() { t.record(index) });
            let weak = Rc::downgrade(&this);
            row.view.clear.connect_clicked(move |_| if let Some(t) = weak.upgrade() { t.set_key(index, "") });
            row.view.show(&row.key.borrow(), row.passes());
            let weak = Rc::downgrade(&this);
            row.view.pass.connect_active_notify(move |pass| if let Some(t) = weak.upgrade() {
                let row = &t.rows[index];
                if pass.is_sensitive() && pass.is_active() != row.passes() {
                    row.chosen_pass.set(Some(pass.is_active()));
                }
            });
        }
        let weak = Rc::downgrade(&this);
        this.allow.connect_clicked(move |_| if let Some(t) = weak.upgrade() { t.answer(true) });
        let weak = Rc::downgrade(&this);
        this.deny.connect_clicked(move |_| if let Some(t) = weak.upgrade() { t.answer(false) });
        let window = this.window.clone();
        key_controller(&this.window, false, move |_, key, _, _| {
            if key == gdk::Key::Escape {
                window.close();
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        // The window keeps itself until it closes.
        let keep = RefCell::new(Some(this.clone()));
        this.window.connect_close_request(move |_| {
            if let Some(t) = keep.borrow_mut().take() {
                close_style();
                remove_css(&display, &provider);
                if let Some(finished) = t.finished.borrow_mut().take() {
                    finished(t.result.get());
                }
            }
            glib::Propagation::Proceed
        });
        this.refresh();
        GtkWindowExt::set_focus(&this.window, Some(&content));
        Ok(this)
    }

    pub fn present(&self) { self.window.present() }

    fn siblings(&self, index: usize) -> Vec<(String, String)> {
        self.rows.iter().enumerate().filter(|(i, _)| *i != index).map(|(_, row)| (row.name(), row.key.borrow().clone())).collect()
    }

    /// Check every row again: a key may be free, or taken, by what another row now has.
    fn refresh(&self) {
        let mut usable = true;
        for (index, row) in self.rows.iter().enumerate() {
            let (allowed, mut text, css) = check_app_key(&row.key.borrow(), &self.desktop, &self.siblings(index), &self.others);
            usable &= allowed;
            if text.is_empty() && !row.replaced.is_empty() {
                text = tr!("Until now: {value1}", value1 = display_key_with(&row.replaced, &|t| tessel_core::i18n::translate(t)));
            }
            row.view.explain(&text, css);
        }
        self.allow.set_sensitive(usable);
        // The row with the problem may be scrolled away.
        status_text(&self.status, &if usable { String::new() } else { tr!("Some keys cannot be used. Change or clear them to continue.") }, Some("error"));
        self.status.set_visible(!usable);
    }

    /// Give a row a key ("" for none).
    pub fn set_key(&self, index: usize, key: &str) {
        let row = &self.rows[index];
        *row.key.borrow_mut() = key.to_owned();
        row.view.show(key, row.passes());
        self.refresh();
    }

    fn record(self: &Rc<Self>, index: usize) {
        let row = &self.rows[index];
        let (checks, weak) = (Rc::downgrade(self), Rc::downgrade(self));
        let dialog = record_key(Some(&self.window), &row.name(), &row.key.borrow(), move |key| match checks.upgrade() {
            Some(t) => check_app_key(key, &t.desktop, &t.siblings(index), &t.others),
            None => (false, String::new(), None),
        }, move |key| if let Some(t) = weak.upgrade() { t.set_key(index, key) });
        *self.dialog.borrow_mut() = Some(dialog);
    }

    fn answer(&self, allow: bool) {
        let answers: Vec<AppShortcut> = self.rows.iter().map(|row| row.answer(&self.app, allow)).collect();
        match self.store.answer(&answers) {
            Ok(_) => {
                self.result.set(ANSWERED);
                self.window.close();
            }
            Err(error) => {
                self.result.set(FAILED);
                status_text(&self.status, &tr!("The shortcuts could not be saved: {value1}", value1 = error.to_string()), Some("error"));
                self.status.set_visible(true);
            }
        }
    }
}

/// Logical size of the smallest monitor (the compositor picks the one the window opens on).
fn smallest_monitor(display: &gdk::Display) -> (i32, i32) {
    let monitors = display.monitors();
    let sizes: Vec<gdk::Rectangle> = (0..monitors.n_items()).filter_map(|i| monitors.item(i).and_downcast::<gdk::Monitor>())
        .map(|m| m.geometry()).filter(|g| g.width() > 0 && g.height() > 0).collect();
    (sizes.iter().map(|g| g.width()).min().unwrap_or(1280), sizes.iter().map(|g| g.height()).min().unwrap_or(720))
}

/// `tessel-global-shortcuts --approve APP_ID`; returns the exit status.
pub fn run_main(arguments: &[String]) -> i32 {
    let app = match arguments {
        [option, app] if option == "--approve" && !app.is_empty() => app,
        _ => {
            eprintln!("usage: tessel-global-shortcuts --approve APP_ID < shortcuts");
            return FAILED;
        }
    };
    match approve(app) {
        Ok(status) => status,
        Err(error) => {
            eprintln!("tessel-global-shortcuts: {error}");
            FAILED
        }
    }
}

fn approve(app: &str) -> Result<i32, String> {
    let mut data = String::new();
    std::io::stdin().take(MOST_BYTES + 1).read_to_string(&mut data).map_err(|e| format!("standard input: {e}"))?;
    let requests = parse_requests(&data);
    if requests.is_empty() || requests.len() > MOST || data.len() as u64 > MOST_BYTES {
        return Err(format!("expected 1 to {MOST} shortcuts on standard input"));
    }
    tessel_core::i18n::initialize();
    glib::set_prgname(Some("tessel-global-shortcuts"));
    gtk::init().map_err(|_| "no display".to_owned())?;
    let desktop = ShortcutStore::new(None, None).load().unwrap_or_else(|error| {
        eprintln!("tessel-global-shortcuts: desktop shortcuts: {error}");
        Vec::new()
    });
    let (main_loop, status) = (glib::MainLoop::new(None, false), Rc::new(Cell::new(CLOSED)));
    let (quit, result) = (main_loop.clone(), status.clone());
    let window = ApprovalWindow::new(app, &requests, desktop, AppShortcutStore::default(), move |answer| {
        result.set(answer);
        quit.quit();
    }).map_err(|e| format!("the stored shortcuts cannot be read: {e}"))?;
    for signal in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
        let quit = main_loop.clone();
        tessel_core::glib_compat::unix_signal_add_local(signal, move || {
            quit.quit();
            glib::ControlFlow::Break
        });
    }
    window.present();
    main_loop.run();
    Ok(status.get())
}

// ---- Keyboard Shortcuts page -----------------------------------------------

/// "Application shortcuts": what applications may use, changed here at any time.
pub struct AppShortcutsGroup {
    /// Hidden while no application has a shortcut.
    pub root: gtk::Box,
    list: gtk::Box,
    pub store: AppShortcutStore,
    /// What is in the store, as shown.
    pub entries: RefCell<Vec<AppShortcut>>,
    /// The desktop's own shortcuts (the page keeps them current).
    pub desktop: RefCell<Vec<Shortcut>>,
    pub rows: RefCell<Vec<GroupRow>>,
    /// Each application's block and its "Remove" button.
    pub apps: RefCell<Vec<(String, gtk::Box, gtk::Button)>>,
    pub dialog: RefCell<Option<Rc<RebindDialog>>>,
    status: gtk::Label,
    closed: Rc<Cell<bool>>,
    monitor: RefCell<Option<gio::FileMonitor>>,
    changed: RefCell<Option<Rc<dyn Fn()>>>,
    this: Weak<AppShortcutsGroup>,
}

pub struct GroupRow {
    pub app: String,
    pub id: String,
    pub view: KeyRow,
    terms: String,
}

impl AppShortcutsGroup {
    pub fn new(store: AppShortcutStore, status: &gtk::Label, closed: Rc<Cell<bool>>) -> Rc<AppShortcutsGroup> {
        let root = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(10).visible(false).build();
        root.append(&label(&tr!("Application shortcuts"), Some("group-title")));
        root.append(&label(&tr!("Keys that applications use while other windows are in use. Desktop shortcuts with the same key come first."),
                           Some("detail")));
        let list = gtk::Box::new(gtk::Orientation::Vertical, 10);
        root.append(&list);
        let this = Rc::new_cyclic(|weak| AppShortcutsGroup {
            root, list, store, entries: Default::default(), desktop: Default::default(), rows: Default::default(), apps: Default::default(),
            dialog: Default::default(), status: status.clone(), closed, monitor: Default::default(), changed: Default::default(), this: weak.clone(),
        });
        match gio::File::for_path(&this.store.path).monitor_file(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE) {
            Ok(monitor) => {
                let weak = Rc::downgrade(&this);
                monitor.connect_changed(move |_, _, _, _| if let Some(t) = weak.upgrade() { t.reload_soon() });
                *this.monitor.borrow_mut() = Some(monitor);
            }
            Err(error) => eprintln!("tessel-settings: application shortcuts are not watched: {error}"),
        }
        this
    }

    /// Runs after the rows were built anew.
    pub fn connect_changed(&self, callback: impl Fn() + 'static) { *self.changed.borrow_mut() = Some(Rc::new(callback)); }

    /// Not at once: rows may not go away inside their own signals.
    fn reload_soon(&self) {
        let weak = self.this.clone();
        glib::timeout_add_local_once(Duration::from_millis(30), move || if let Some(t) = weak.upgrade().filter(|t| !t.closed.get()) { t.reload() });
    }

    pub fn reload(&self) {
        match self.store.load() {
            Ok(entries) => {
                if entries != *self.entries.borrow() {
                    *self.entries.borrow_mut() = entries;
                    self.render();
                } else {
                    self.explain();
                }
            }
            Err(error) => status_text(&self.status, &tr!("Shortcuts could not be read: {value1}", value1 = error.to_string()), Some("error")),
        }
    }

    fn render(&self) {
        remove_children(&self.list);
        self.rows.borrow_mut().clear();
        self.apps.borrow_mut().clear();
        let entries = self.entries.borrow().clone();
        self.root.set_visible(!entries.is_empty());
        let mut seen = HashSet::new();
        for app in entries.iter().map(|i| &i.app).filter(|app| seen.insert(app.as_str())) {
            let (name, icon) = app_identity(app);
            let block = gtk::Box::new(gtk::Orientation::Vertical, 6);
            let line = gtk::Box::new(gtk::Orientation::Horizontal, 10);
            let picture = image(FALLBACK_ICON, 24);
            if let Some(icon) = icon {
                picture.set_from_gicon(&icon);
                picture.set_pixel_size(24);
            }
            line.append(&picture);
            let texts = gtk::Box::builder().orientation(gtk::Orientation::Vertical).hexpand(true).valign(gtk::Align::Center).build();
            texts.append(&label(&name, Some("row-title")));
            if name != *app {
                texts.append(&label(&clean(app, 200), Some("detail")));
            }
            line.append(&texts);
            let remove = gtk::Button::builder().label(tr!("Remove")).valign(gtk::Align::Center).build();
            remove.update_property(&[gtk::accessible::Property::Label(&format!("{} · {name}", tr!("Remove")))]);
            let (weak, id) = (self.this.clone(), app.clone());
            remove.connect_clicked(move |_| if let Some(t) = weak.upgrade() { t.confirm_remove(&id) });
            line.append(&remove);
            block.append(&line);
            let card = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).build();
            card.add_css_class("card");
            for item in entries.iter().filter(|i| i.app == *app) {
                let row = self.row(item, &name);
                card.append(&row.view.root);
                self.rows.borrow_mut().push(row);
            }
            block.append(&card);
            self.list.append(&block);
            self.apps.borrow_mut().push((app.clone(), block, remove));
        }
        self.explain();
        let changed = self.changed.borrow().clone();
        if let Some(changed) = changed {
            changed();
        }
    }

    fn row(&self, item: &AppShortcut, app_name: &str) -> GroupRow {
        let key = item.key();
        let view = KeyRow::new(&item.name(), &tr!("Off"), &tr!("Turn Off"));
        view.show(&key, item.pass);
        let (weak, entry) = (self.this.clone(), item.clone());
        view.change.connect_clicked(move |_| if let Some(t) = weak.upgrade() { t.record(&entry) });
        let (weak, app, id) = (self.this.clone(), item.app.clone(), item.id.clone());
        view.clear.connect_clicked(move |_| if let Some(t) = weak.upgrade() { t.save(&app, &id, |i| i.trigger.clear()) });
        let (weak, app, id) = (self.this.clone(), item.app.clone(), item.id.clone());
        view.pass.connect_active_notify(move |pass| if let Some(t) = weak.upgrade() {
            let active = pass.is_active();
            t.save(&app, &id, |i| i.pass = active);
            // Already shown: the row stays, and with it the keyboard focus.
            if let Some(item) = t.entries.borrow_mut().iter_mut().find(|i| i.app == app && i.id == id) {
                item.pass = active;
            }
        });
        let shown = display_key_with(&key, &|t| tessel_core::i18n::translate(t));
        let terms = crate::compat::casefold(&[app_name, &item.app, &item.name(), &shown, &key, &tr!("Application shortcuts")].join(" "));
        GroupRow { app: item.app.clone(), id: item.id.clone(), view, terms }
    }

    /// Whether `key` may be given to a shortcut, as things are now.
    fn check(&self, app: &str, id: &str, key: &str) -> Checked {
        let entries = self.entries.borrow();
        let (own, others): (Vec<AppShortcut>, Vec<AppShortcut>) = entries.iter().cloned().partition(|i| i.app == app);
        let siblings: Vec<(String, String)> = own.iter().filter(|i| i.id != id).map(|i| (i.name(), i.key())).collect();
        check_app_key(key, &self.desktop.borrow(), &siblings, &others)
    }

    /// Say under each row who else uses its key.
    fn explain(&self) {
        for row in self.rows.borrow().iter() {
            let key = self.entries.borrow().iter().find(|i| i.app == row.app && i.id == row.id).map(AppShortcut::key).unwrap_or_default();
            let (_, text, css) = self.check(&row.app, &row.id, &key);
            row.view.explain(&text, css);
        }
    }

    fn parent(&self) -> Option<gtk::Window> { self.root.root().and_downcast::<gtk::Window>() }

    fn record(&self, item: &AppShortcut) {
        let (app, id) = (item.app.clone(), item.id.clone());
        let (checks, weak) = (self.this.clone(), self.this.clone());
        let (check_app, check_id) = (app.clone(), id.clone());
        let dialog = record_key(self.parent().as_ref(), &item.name(), &item.key(), move |key| match checks.upgrade() {
            Some(t) => t.check(&check_app, &check_id, key),
            None => (false, String::new(), None),
        }, move |key| if let Some(t) = weak.upgrade() {
            t.save(&app, &id, |i| {
                i.trigger = key_to_trigger(key);
                i.pass = default_pass(key);
            });
        });
        *self.dialog.borrow_mut() = Some(dialog);
    }

    /// Change one shortcut in the store, as it is there now.
    fn save(&self, app: &str, id: &str, edit: impl FnOnce(&mut AppShortcut)) {
        match self.store.change(app, id, edit) {
            Ok(_) => status_text(&self.status, "", None),
            Err(error) => self.failed(&error),
        }
        self.reload_soon();
    }

    fn failed(&self, error: &std::io::Error) {
        status_text(&self.status, &tr!("The shortcuts could not be saved: {value1}", value1 = error.to_string()), Some("error"));
        // Show again what is stored.
        self.entries.borrow_mut().clear();
    }

    pub fn confirm_remove(&self, app: &str) {
        let (weak, app) = (self.this.clone(), app.to_owned());
        gs_base::style::choose(&self.root, &tr!("Remove the shortcuts of “{value1}”?", value1 = app_identity(&app).0),
                               &tr!("The application has to ask again before it can use keys while other windows are in use."),
                               &[tr!("Cancel"), tr!("Remove")], move |answer| if answer == Some(1) {
                                   if let Some(t) = weak.upgrade() {
                                       if let Err(error) = t.store.remove_app(&app) {
                                           t.failed(&error);
                                       }
                                       t.reload_soon();
                                   }
                               }, 0, Some(0));
    }

    /// Show the rows that match a search; returns how many.
    pub fn filter(&self, query: &str) -> usize {
        let query = crate::compat::casefold(query);
        let words = crate::compat::split_whitespace(&query);
        let mut visible = HashSet::new();
        let mut count = 0;
        for row in self.rows.borrow().iter() {
            let show = words.iter().all(|w| row.terms.contains(w));
            row.view.root.set_visible(show);
            if show {
                visible.insert(row.app.clone());
                count += 1;
            }
        }
        for (app, block, _) in self.apps.borrow().iter() {
            block.set_visible(visible.contains(app));
        }
        self.root.set_visible(count > 0);
        count
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_are_read_line_by_line() {
        let items = parse_requests("ptt\tF9\tPush to\\ttalk\nbad line\n\tF1\tx\nmute\t\t\nptt\tF10\tAgain\n");
        assert_eq!(items, [Request { id: "ptt".into(), suggested: "F10".into(), description: "Again".into() },
                           Request { id: "mute".into(), ..Default::default() }]);
        assert!(parse_requests("").is_empty() && parse_requests("\n\n").is_empty());
    }

    #[test]
    fn wrong_arguments_are_an_error() {
        for arguments in [&[][..], &["--approve"], &["--approve", ""], &["--approve", "a", "b"], &["--help"]] {
            let arguments: Vec<String> = arguments.iter().map(|a| a.to_string()).collect();
            assert_eq!(run_main(&arguments), FAILED);
        }
    }
}
