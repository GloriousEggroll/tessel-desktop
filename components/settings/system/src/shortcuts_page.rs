//! shortcuts_page.py: browse, search and rebind, plus the Super+/ cheat sheet.
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;

use gs_base::widgets::{label, label_with, status_text, Page, CSS};
use gs_base::SettingsPage;
use gtk::prelude::*;
use gtk::{gdk, glib, pango};
use tessel_core::tr;
use tessel_gtk::utils::{add_css, headerbar, key_controller, PRIORITY_APPLICATION};

use crate::app_shortcuts::{self, AppShortcut, AppShortcutStore};
use crate::app_shortcuts_ui::AppShortcutsGroup;
use crate::autostart_page::{AppChoice, AppChooser, AppSource};
use crate::labwc_settings::Action;
use crate::shortcuts_model::{conflicts, display_key, display_key_with, key_from_event, launch_command, move_to_output, normalize, reset_blocker,
                             ResetSummary, Shortcut, ShortcutStore, Shortcuts, GROUPS, MONITOR_DIRECTIONS};

pub const SOURCE_NOTES: &[(&str, &str)] = &[("default", "Default"), ("tiling", "Tiling")];


pub fn describe(shortcut: &Shortcut) -> String { shortcut.translated() }

fn translate(text: &str) -> String { tessel_core::i18n::translate(text) }

pub fn keycaps(key: &str) -> gtk::Box {
    let container = gtk::Box::builder().spacing(4).valign(gtk::Align::Center).build();
    let shown = display_key_with(key, &translate);
    for part in shown.split(" + ") {
        let cap = gtk::Label::new(Some(part));
        cap.add_css_class("keycap");
        container.append(&cap);
    }
    container.update_property(&[gtk::accessible::Property::Label(&shown)]);
    container
}

/// `apply(shortcut, key)` of the rebind dialog.
pub type Apply = Rc<dyn Fn(&Shortcut, &str)>;

/// Whether a key may be used, and the line and CSS class that explain it.
pub type KeyCheck = Rc<dyn Fn(&str) -> app_shortcuts::Checked>;

/// Capture a new key combination and explain any conflict before saving.
pub struct RebindDialog {
    pub window: gtk::Window,
    pub shortcut: Shortcut,
    pub shortcuts: Vec<Shortcut>,
    apply: Apply,
    check: KeyCheck,
    /// Any single key is wanted, also a modifier key alone (applications' shortcuts).
    single_keys: bool,
    /// The keys held down, and the modifier key pressed while no other was.
    down: RefCell<HashSet<u32>>,
    alone: RefCell<Option<(u32, String)>>,
    pub key: RefCell<String>,
    pub preview: gtk::Box,
    pub entry: gtk::Entry,
    pub message: gtk::Label,
    pub save: gtk::Button,
    /// "Default: …" for suite shortcuts.
    pub default: Option<gtk::Label>,
}

impl RebindDialog {
    pub fn new(parent: Option<&gtk::Window>, shortcut: &Shortcut, shortcuts: &[Shortcut], apply: Apply) -> Rc<RebindDialog> {
        Self::with_apps(parent, shortcut, shortcuts, &[], apply)
    }

    /// [`RebindDialog::new`] that also says when an application uses the key.
    pub fn with_apps(parent: Option<&gtk::Window>, shortcut: &Shortcut, shortcuts: &[Shortcut], apps: &[AppShortcut], apply: Apply)
                     -> Rc<RebindDialog> {
        let (all, own, apps) = (shortcuts.to_vec(), shortcut.clone(), apps.to_vec());
        let check: KeyCheck = Rc::new(move |key| check_key(&all, &own, key, &apps));
        Self::build(parent, shortcut, shortcuts, apply, check, false)
    }

    /// For an application's shortcut: every single key can be recorded, also a
    /// modifier key alone (when it is released), and `check` decides.
    pub fn for_application(parent: Option<&gtk::Window>, shortcut: &Shortcut, apply: Apply, check: KeyCheck) -> Rc<RebindDialog> {
        Self::build(parent, shortcut, &[], apply, check, true)
    }

    fn build(parent: Option<&gtk::Window>, shortcut: &Shortcut, shortcuts: &[Shortcut], apply: Apply, check: KeyCheck, single_keys: bool)
             -> Rc<RebindDialog> {
        let window = gtk::Window::builder().title(tr!("Change Shortcut")).modal(true).build();
        window.set_transient_for(parent);
        window.add_css_class("system-page");
        window.set_default_size(440, -1);
        let content = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(12)
            .margin_top(18).margin_bottom(18).margin_start(18).margin_end(18).build();
        window.set_child(Some(&content));
        content.append(&label(&tr!("Press the new shortcut for “{value1}”.", value1 = describe(shortcut)), Some("group-title")));
        content.append(&label(&tr!("Press Escape to cancel or Backspace to clear."), Some("detail")));
        let default = (!shortcut.default_key.is_empty()).then(|| {
            let line = label(&tr!("Default: {value1}", value1 = display_key_with(&shortcut.default_key, &translate)), Some("detail"));
            content.append(&line);
            line
        });
        let preview = gtk::Box::builder().halign(gtk::Align::Center).margin_top(6).margin_bottom(6).build();
        content.append(&preview);
        let entry = gtk::Entry::builder().placeholder_text(tr!("Or type it, for example W-S-e")).build();
        entry.update_property(&[gtk::accessible::Property::Label(&tr!("Shortcut"))]);
        content.append(&entry);
        let message = label("", Some("detail"));
        content.append(&message);
        let buttons = gtk::Box::builder().spacing(8).halign(gtk::Align::End).build();
        let cancel = gtk::Button::with_label(&tr!("Cancel"));
        let save = gtk::Button::builder().label(tr!("Set Shortcut")).sensitive(false).build();
        save.add_css_class("suggested-action");
        buttons.append(&cancel);
        buttons.append(&save);
        content.append(&buttons);
        let this = Rc::new(RebindDialog { window, shortcut: shortcut.clone(), shortcuts: shortcuts.to_vec(), apply, check, single_keys,
                                          down: Default::default(), alone: Default::default(), key: RefCell::new(String::new()),
                                          preview, entry, message, save, default });
        let weak = Rc::downgrade(&this);
        this.entry.connect_changed(move |entry| if let Some(t) = weak.upgrade() { t.set(crate::compat::strip(&entry.text()), true) });
        let w = this.window.clone();
        cancel.connect_clicked(move |_| w.close());
        let weak = Rc::downgrade(&this);
        this.save.connect_clicked(move |_| if let Some(t) = weak.upgrade() { t.apply_key() });
        let weak = Rc::downgrade(&this);
        this.entry.connect_activate(move |_| if let Some(t) = weak.upgrade() { t.apply_key() });
        let weak = Rc::downgrade(&this);
        let keys = key_controller(&this.window, true, move |_, keyval, keycode, state| {
            weak.upgrade().map(|t| t.key_pressed(keyval, keycode, state)).unwrap_or(glib::Propagation::Proceed)
        });
        if single_keys {
            let weak = Rc::downgrade(&this);
            keys.connect_key_released(move |_, _, keycode, _| if let Some(t) = weak.upgrade() { t.key_released(keycode) });
            let weak = Rc::downgrade(&this);
            this.window.connect_is_active_notify(move |_| if let Some(t) = weak.upgrade() {
                t.down.borrow_mut().clear();
                t.alone.borrow_mut().take();
            });
            // Typed keys go to the recording, not into the entry, until the entry is chosen.
            content.set_focusable(true);
            gtk::prelude::GtkWindowExt::set_focus(&this.window, Some(&content));
        }
        this.window.connect_map(|w| inhibit(w, true));
        this.window.connect_unmap(|w| inhibit(w, false));
        this.set(&shortcut.key, false);
        let keep = RefCell::new(Some(this.clone()));
        this.window.connect_destroy(move |_| { keep.borrow_mut().take(); });
        this
    }

    pub fn present(&self) { self.window.present() }

    fn key_pressed(&self, keyval: gdk::Key, keycode: u32, state: gdk::ModifierType) -> glib::Propagation {
        if self.single_keys {
            self.track_modifier(keyval, keycode);
            if self.moves_focus(keyval, state) {
                return glib::Propagation::Proceed;
            }
        }
        let plain = !state.intersects(gdk::ModifierType::from_bits_truncate(0x1c00_1fff));
        if keyval == gdk::Key::Escape && plain {
            self.window.close();
            return glib::Propagation::Stop;
        }
        let held = gdk::ModifierType::SUPER_MASK | gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::ALT_MASK;
        if self.entry_focused() && !state.intersects(held) && edits_text(keyval) {
            return glib::Propagation::Proceed;
        }
        if keyval == gdk::Key::BackSpace && plain {
            self.set("", false);
            return glib::Propagation::Stop;
        }
        let mut key = key_from_event(keyval, state, Some(&WidgetExt::display(&self.window)), Some(keycode));
        if self.single_keys {
            key = app_shortcuts::usable_key(&key).unwrap_or(key);
        }
        if !key.is_empty() {
            self.set(&key, false);
        }
        glib::Propagation::Stop
    }

    /// Remember a modifier key pressed while no other key is held.
    fn track_modifier(&self, keyval: gdk::Key, keycode: u32) {
        let mut down = self.down.borrow_mut();
        if !down.insert(keycode) {
            return; // key repeat
        }
        // The key's own name: Shift+Alt gives Meta.
        let name = WidgetExt::display(&self.window).translate_key(keycode, gdk::ModifierType::empty(), 0).map_or(keyval, |(base, ..)| base)
            .name().map(|n| n.to_string()).unwrap_or_default();
        *self.alone.borrow_mut() = (down.len() == 1 && app_shortcuts::is_modifier(&name)).then_some((keycode, name));
    }

    fn key_released(&self, keycode: u32) {
        self.down.borrow_mut().remove(&keycode);
        let alone = self.alone.borrow_mut().take_if(|(code, _)| *code == keycode);
        if let Some((_, name)) = alone {
            self.set(&name, false);
        }
    }

    /// Tab, and Enter and Space on a button, keep working without a pointer (they can be typed into the entry).
    fn moves_focus(&self, keyval: gdk::Key, state: gdk::ModifierType) -> bool {
        use gdk::{Key, ModifierType};
        if state.intersects(ModifierType::SUPER_MASK | ModifierType::CONTROL_MASK | ModifierType::ALT_MASK) {
            return false;
        }
        let button = GtkWindowExt::focus(&self.window).is_some_and(|w| w.is::<gtk::Button>());
        [Key::Tab, Key::ISO_Left_Tab].contains(&keyval) || (button && [Key::Return, Key::KP_Enter, Key::space].contains(&keyval))
    }

    /// The focus sits on the entry's inner text widget, never on the entry itself.
    fn entry_focused(&self) -> bool {
        GtkWindowExt::focus(&self.window).is_some_and(|w| &w == self.entry.upcast_ref::<gtk::Widget>() || w.is_ancestor(&self.entry))
    }

    /// `_set(key, from_entry)`.
    pub fn set(&self, key: &str, from_entry: bool) {
        *self.key.borrow_mut() = key.to_owned();
        if let Some(child) = self.preview.first_child() {
            self.preview.remove(&child);
        }
        if !key.is_empty() {
            self.preview.append(&keycaps(key));
        }
        if !from_entry {
            // Emits 'changed', which re-runs set(text.strip(), from_entry=True) first.
            self.entry.set_text(key);
        }
        let (allowed, text, css) = self.check(key);
        status_text(&self.message, &text, css);
        self.save.set_sensitive(allowed);
    }

    pub fn check(&self, key: &str) -> (bool, String, Option<&'static str>) { (self.check)(key) }

    pub fn apply_key(&self) {
        let key = self.key.borrow().clone();
        if self.check(&key).0 {
            (self.apply)(&self.shortcut, &key);
            self.window.close();
        }
    }
}

/// Whether `key` may be given to `shortcut`, and the line that explains it. A
/// key one of `apps` uses is only noted: the desktop's shortcut gets it.
pub fn check_key(shortcuts: &[Shortcut], shortcut: &Shortcut, key: &str, apps: &[AppShortcut]) -> (bool, String, Option<&'static str>) {
    let (allowed, text, css) = check_desktop_key(shortcuts, shortcut, key);
    let used = apps.iter().find(|app| allowed && app_shortcuts::same_key(&app.key(), key));
    let Some(app) = used else { return (allowed, text, css) };
    let note = tr!("“{value1}” uses this key for “{value2}” and would no longer get it.",
                   value1 = app_shortcuts::app_identity(&app.app).0, value2 = app.name());
    (true, if css.is_some() { format!("{text} {note}") } else { note }, Some("warning"))
}

fn check_desktop_key(shortcuts: &[Shortcut], shortcut: &Shortcut, key: &str) -> (bool, String, Option<&'static str>) {
    if key.is_empty() {
        return (false, tr!("Press a key combination."), None);
    }
    if key.contains(['<', '>', '&', '"', '\'']) || (key.ends_with('-') && !key.ends_with("--")) {
        return (false, tr!("This is not a valid shortcut."), Some("error"));
    }
    if normalize(key) == normalize(&shortcut.key) {
        return (false, tr!("This is the current shortcut."), None);
    }
    let found = conflicts(shortcuts, key, Some(shortcut));
    if let Some(blocking) = found.iter().find(|i| (i.active || i.shadowed) && i.source != "default") {
        return (false, tr!("Already used by “{value1}”.", value1 = describe(blocking)), Some("error"));
    }
    if let Some(default) = found.iter().find(|i| i.source == "default") {
        return (true, tr!("Replaces the default shortcut “{value1}”.", value1 = describe(default)), Some("warning"));
    }
    if let Some(first) = found.first() {
        return (true, tr!("Conflicts with “{value1}” when tiling is turned on.", value1 = describe(first)), Some("warning"));
    }
    (true, tr!("This shortcut is available."), None)
}

/// Every application in the menus, for a shortcut to open.
pub fn shortcut_apps() -> Vec<AppChoice> {
    let mut apps: Vec<AppChoice> = gtk::gio::AppInfo::all().into_iter().filter(|info| info.should_show())
        .filter_map(|info| Some(AppChoice { id: info.id()?.to_string(), name: info.display_name().to_string(), icon: info.icon(), path: Default::default() }))
        .collect();
    apps.sort_by_key(|a| crate::compat::casefold(&a.name));
    apps
}

/// What the add dialog makes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NewShortcut {
    /// A named command (typed or an application's).
    Command { name: String, command: String },
    /// tessel-wc actions (Move window to another monitor), described by the list.
    Actions(Vec<Action>),
}

/// `added(shortcut, key)` of the add dialog.
pub type Added = Rc<dyn Fn(&NewShortcut, &str)>;

/// The monitors a "Move window to another monitor" shortcut can go to:
/// `(direction, connector, label)`, the four directions first, then each
/// connected monitor by its connector name.
pub fn monitor_targets(display: Option<&gdk::Display>) -> Vec<(String, String, String)> {
    let mut targets: Vec<(String, String, String)> = MONITOR_DIRECTIONS.iter()
        .map(|(direction, text)| (direction.to_string(), String::new(), translate(text))).collect();
    let Some(display) = display else { return targets };
    let monitors = display.monitors();
    for index in 0..monitors.n_items() {
        let Some(monitor) = monitors.item(index).and_downcast::<gdk::Monitor>() else { continue };
        let Some(connector) = monitor.connector().map(|c| c.to_string()).filter(|c| !c.is_empty()) else { continue };
        let model = monitor.model().map(|m| m.to_string()).unwrap_or_default();
        let shown = if model.is_empty() { connector.clone() } else { format!("{connector} · {model}") };
        targets.push((String::new(), connector, tr!("Move window to monitor {value1}", value1 = shown)));
    }
    targets
}

/// Name, command (typed or an application's) and key of a new shortcut, or a
/// window action ("Move window to another monitor") and its key.
pub struct AddShortcutDialog {
    pub window: gtk::Window,
    /// What the shortcut does: 0 runs a command, 1 moves the window to another monitor.
    pub kind: gtk::DropDown,
    /// The command's name, command and application fields.
    pub command_part: gtk::Box,
    /// The monitor choice of "Move window to another monitor".
    pub monitor_part: gtk::Box,
    pub monitor: gtk::DropDown,
    /// `(direction, connector, label)` of each `monitor` row.
    pub targets: Vec<(String, String, String)>,
    pub name: gtk::Entry,
    pub command: gtk::Entry,
    pub choose: gtk::Button,
    pub set_key: gtk::Button,
    pub preview: gtk::Box,
    pub key: RefCell<String>,
    pub message: gtk::Label,
    pub save: gtk::Button,
    pub shortcuts: Vec<Shortcut>,
    /// Keys that applications use.
    pub apps: RefCell<Vec<AppShortcut>>,
    applications: AppSource,
    pub chooser: RefCell<Option<Rc<AppChooser>>>,
    pub rebind: RefCell<Option<Rc<RebindDialog>>>,
    added: Added,
}

impl AddShortcutDialog {
    pub fn new(parent: Option<&gtk::Window>, shortcuts: &[Shortcut], applications: AppSource, added: Added) -> Rc<AddShortcutDialog> {
        let window = gtk::Window::builder().title(tr!("Add Shortcut")).modal(true).build();
        window.set_transient_for(parent);
        window.add_css_class("system-page");
        window.set_default_size(460, -1);
        let content = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(10)
            .margin_top(18).margin_bottom(18).margin_start(18).margin_end(18).build();
        window.set_child(Some(&content));
        content.append(&label(&tr!("Action"), Some("group-title")));
        let kind = gtk::DropDown::from_strings(&[&tr!("Run a command or open an application"), &tr!("Move window to another monitor")]);
        kind.update_property(&[gtk::accessible::Property::Label(&tr!("Action"))]);
        content.append(&kind);
        let command_part = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(10).build();
        let name = gtk::Entry::builder().hexpand(true).build();
        let command = gtk::Entry::builder().hexpand(true).placeholder_text(tr!("For example: firefox --private-window")).build();
        let choose = gtk::Button::with_label(&tr!("Choose an application…"));
        choose.set_halign(gtk::Align::Start);
        for (text, entry) in [(tr!("Name"), &name), (tr!("Command"), &command)] {
            command_part.append(&label(&text, Some("group-title")));
            entry.update_property(&[gtk::accessible::Property::Label(&text)]);
            command_part.append(entry);
        }
        command_part.append(&choose);
        command_part.append(&label(&tr!("The command runs without a terminal or shell. Choose an application, or enter a program and its arguments."),
                                   Some("detail")));
        content.append(&command_part);
        let monitor_part = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(10).visible(false).build();
        monitor_part.append(&label(&tr!("Monitor"), Some("group-title")));
        let targets = monitor_targets(Some(&WidgetExt::display(&window)));
        let labels: Vec<&str> = targets.iter().map(|(_, _, text)| text.as_str()).collect();
        let monitor = gtk::DropDown::from_strings(&labels);
        monitor.update_property(&[gtk::accessible::Property::Label(&tr!("Monitor"))]);
        monitor_part.append(&monitor);
        monitor_part.append(&label(&tr!("The focused window keeps its state: fullscreen and maximized windows stay that way on the other monitor."),
                                   Some("detail")));
        content.append(&monitor_part);
        content.append(&label(&tr!("Shortcut"), Some("group-title")));
        let line = gtk::Box::builder().spacing(10).build();
        let preview = gtk::Box::builder().hexpand(true).valign(gtk::Align::Center).build();
        let set_key = gtk::Button::with_label(&tr!("Set Shortcut"));
        line.append(&preview);
        line.append(&set_key);
        content.append(&line);
        let message = label("", Some("detail"));
        content.append(&message);
        let buttons = gtk::Box::builder().spacing(8).halign(gtk::Align::End).build();
        let cancel = gtk::Button::with_label(&tr!("Cancel"));
        let save = gtk::Button::with_label(&tr!("Add"));
        save.add_css_class("suggested-action");
        buttons.append(&cancel);
        buttons.append(&save);
        content.append(&buttons);
        let this = Rc::new(AddShortcutDialog { window, kind, command_part, monitor_part, monitor, targets, name, command, choose, set_key, preview,
                                               key: RefCell::new(String::new()), message, save, shortcuts: shortcuts.to_vec(), apps: Default::default(), applications,
                                               chooser: RefCell::new(None), rebind: RefCell::new(None), added });
        let weak = Rc::downgrade(&this);
        this.kind.connect_selected_notify(move |_| if let Some(t) = weak.upgrade() { t.kind_changed() });
        let weak = Rc::downgrade(&this);
        this.monitor.connect_selected_notify(move |_| if let Some(t) = weak.upgrade() { t.refresh_key() });
        let weak = Rc::downgrade(&this);
        this.choose.connect_clicked(move |_| if let Some(t) = weak.upgrade() { t.open_chooser() });
        let weak = Rc::downgrade(&this);
        this.set_key.connect_clicked(move |_| if let Some(t) = weak.upgrade() { t.open_rebind() });
        let weak = Rc::downgrade(&this);
        this.save.connect_clicked(move |_| if let Some(t) = weak.upgrade() { t.submit(); });
        let w = this.window.clone();
        cancel.connect_clicked(move |_| w.close());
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

    pub fn present(&self) { self.window.present() }

    /// "Move window to another monitor" is chosen.
    pub fn moves_window(&self) -> bool { self.kind.selected() == 1 }

    /// The MoveToOutput action of the chosen monitor.
    pub fn monitor_action(&self) -> Action {
        let (direction, output, _) = self.targets.get(self.monitor.selected() as usize).cloned().unwrap_or_default();
        move_to_output(if direction.is_empty() && output.is_empty() { "right" } else { &direction }, &output)
    }

    fn kind_changed(&self) {
        let moves = self.moves_window();
        self.command_part.set_visible(!moves);
        self.monitor_part.set_visible(moves);
        self.refresh_key();
    }

    /// Check the chosen key again for what the shortcut now does.
    fn refresh_key(&self) {
        let key = self.key.borrow().clone();
        if !key.is_empty() {
            self.set(&key);
        } else {
            status_text(&self.message, "", None);
        }
    }

    /// The shortcut being made, as the key dialog and the conflict check see it
    /// (without a key yet, so any key is new to it).
    pub fn draft(&self) -> Shortcut {
        if self.moves_window() {
            let action = self.monitor_action();
            let (group, description, values) = crate::shortcuts_model::describe(&action.name, &action.attributes, &[]);
            return Shortcut { group, description, values, source: "custom".into(), active: true, start: -1, ..Default::default() };
        }
        let name = crate::compat::strip(&self.name.text()).to_owned();
        Shortcut { group: "Custom".into(), source: "custom".into(), name: if name.is_empty() { tr!("Custom") } else { name }, active: true,
                   start: -1, ..Default::default() }
    }

    pub fn open_chooser(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        let chooser = AppChooser::new(Some(&self.window), (self.applications)(), move |app| {
            if let Some(t) = weak.upgrade() { t.use_app(&app) }
        });
        chooser.add_button.set_label(&tr!("Choose"));
        chooser.present();
        *self.chooser.borrow_mut() = Some(chooser);
    }

    /// Fill in an application: its launch command, and its name when none is set.
    pub fn use_app(&self, app: &AppChoice) {
        self.command.set_text(&launch_command(&app.id));
        if crate::compat::strip(&self.name.text()).is_empty() {
            self.name.set_text(&app.name);
        }
        status_text(&self.message, "", None);
    }

    pub fn open_rebind(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        let apply: Apply = Rc::new(move |_, key| if let Some(t) = weak.upgrade() { t.set(key) });
        let dialog = RebindDialog::with_apps(Some(&self.window), &self.draft(), &self.shortcuts, &self.apps.borrow(), apply);
        dialog.present();
        *self.rebind.borrow_mut() = Some(dialog);
    }

    /// Show `key` and whether it can be used.
    pub fn set(&self, key: &str) {
        *self.key.borrow_mut() = key.to_owned();
        if let Some(child) = self.preview.first_child() {
            self.preview.remove(&child);
        }
        if !key.is_empty() {
            self.preview.append(&keycaps(key));
        }
        let (_, text, css) = check_key(&self.shortcuts, &self.draft(), key, &self.apps.borrow());
        status_text(&self.message, &text, css);
    }

    /// Check everything; add the shortcut and close, or say what is missing.
    pub fn submit(&self) -> bool {
        let name = crate::compat::strip(&self.name.text()).to_owned();
        let command = crate::compat::strip(&self.command.text()).to_owned();
        let key = self.key.borrow().clone();
        if self.moves_window() {
            let (allowed, text, _) = check_key(&self.shortcuts, &self.draft(), &key, &self.apps.borrow());
            if !allowed {
                status_text(&self.message, &text, Some("error"));
                return false;
            }
            (self.added)(&NewShortcut::Actions(vec![self.monitor_action()]), &key);
            self.window.close();
            return true;
        }
        let problem = if name.is_empty() {
            Some(tr!("Enter a name."))
        } else if command.is_empty() {
            Some(tr!("Enter a command."))
        } else {
            let (allowed, text, _) = check_key(&self.shortcuts, &self.draft(), &key, &self.apps.borrow());
            (!allowed).then_some(text)
        };
        if let Some(problem) = problem {
            status_text(&self.message, &problem, Some("error"));
            return false;
        }
        (self.added)(&NewShortcut::Command { name, command }, &key);
        self.window.close();
        true
    }
}

/// Keys the entry needs for typing; everything else (Print, F9, …) is captured.
fn edits_text(keyval: gdk::Key) -> bool {
    use gdk::Key;
    keyval.to_unicode().is_some_and(|c| !c.is_control())
        || [Key::BackSpace, Key::Delete, Key::KP_Delete, Key::Left, Key::Right, Key::KP_Left, Key::KP_Right, Key::Home, Key::End,
            Key::KP_Home, Key::KP_End, Key::Tab, Key::ISO_Left_Tab, Key::Return, Key::KP_Enter].contains(&keyval)
}

/// Let compositor-bound combinations reach the dialog while it is open.
fn inhibit(window: &gtk::Window, active: bool) {
    if let Some(toplevel) = window.surface().and_downcast::<gdk::Toplevel>() {
        if active {
            toplevel.inhibit_system_shortcuts(None::<&gdk::Event>);
        } else {
            toplevel.restore_system_shortcuts();
        }
    }
}

/// Grouped, searchable shortcut rows shared by the page and the cheat sheet.
pub struct ShortcutList {
    pub parent: gtk::Box,
    edit: Option<Rc<dyn Fn(&Shortcut)>>,
    reset: Option<Rc<dyn Fn(&Shortcut)>>,
    remove: Option<Rc<dyn Fn(&Shortcut)>>,
    include_inactive: bool,
    /// `(row, shortcut, terms)`.
    pub rows: RefCell<Vec<(gtk::ListBoxRow, Shortcut, String)>>,
    pub groups: RefCell<Vec<(&'static str, gtk::Label, gtk::ListBox)>>,
    /// The reset buttons of changed suite shortcuts.
    pub resets: RefCell<Vec<(gtk::Button, Shortcut)>>,
    /// The remove buttons of shortcuts added on the page.
    pub removes: RefCell<Vec<(gtk::Button, Shortcut)>>,
}

impl ShortcutList {
    pub fn new(parent: &gtk::Box, edit: Option<Rc<dyn Fn(&Shortcut)>>, include_inactive: bool) -> ShortcutList {
        ShortcutList { parent: parent.clone(), edit, reset: None, remove: None, include_inactive, rows: Default::default(),
                       groups: Default::default(), resets: Default::default(), removes: Default::default() }
    }

    /// Show a remove button on shortcuts added on the page.
    pub fn with_remove(mut self, remove: Rc<dyn Fn(&Shortcut)>) -> ShortcutList {
        self.remove = Some(remove);
        self
    }

    /// Show a reset button on shortcuts whose key differs from the shipped one.
    pub fn with_reset(mut self, reset: Rc<dyn Fn(&Shortcut)>) -> ShortcutList {
        self.reset = Some(reset);
        self
    }

    pub fn render(&self, shortcuts: &[Shortcut]) {
        tessel_gtk::utils::remove_children(&self.parent);
        self.rows.borrow_mut().clear();
        self.groups.borrow_mut().clear();
        self.resets.borrow_mut().clear();
        self.removes.borrow_mut().clear();
        for group in GROUPS {
            let items: Vec<&Shortcut> = shortcuts.iter().filter(|i| i.group == *group && (self.include_inactive || i.active)).collect();
            if items.is_empty() {
                continue;
            }
            let heading = label(&tr!(*group), Some("group-title"));
            let card = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).build();
            card.add_css_class("card");
            self.parent.append(&heading);
            self.parent.append(&card);
            for item in items {
                card.append(&self.row(item));
            }
            self.groups.borrow_mut().push((group, heading, card));
        }
    }

    fn row(&self, item: &Shortcut) -> gtk::ListBoxRow {
        let row = gtk::ListBoxRow::builder().activatable(false).build();
        row.add_css_class("gs-row");
        let text = describe(item);
        // Every "Move window to …" row is also found as the action's own name.
        let action = if item.action == "MoveToOutput" { format!("{} Move window to another monitor", tr!("Move window to another monitor")) }
                     else { String::new() };
        let terms = crate::compat::casefold(&[text.as_str(), &item.description, &display_key_with(&item.key, &translate), &display_key(&item.key),
                                             &item.key, &tr!(&item.group), &action].join(" "));
        let line = gtk::Box::builder().spacing(10).margin_top(5).margin_bottom(5).build();
        let title = gtk::Label::builder().label(&text).xalign(0.0).hexpand(true).wrap(true).build();
        title.set_wrap_mode(pango::WrapMode::WordChar);
        if !item.active {
            title.add_css_class("detail");
        }
        line.append(&title);
        let note = if item.source == "tiling" && !item.active {
            tr!("When tiling is on")
        } else if item.shadowed {
            tr!("Off while tiling is on")
        } else if item.description == "Disabled" {
            String::new()
        } else if let (Some((_, note)), true) = (SOURCE_NOTES.iter().find(|(s, _)| *s == item.source), self.edit.is_some()) {
            tr!(*note)
        } else {
            String::new()
        };
        if !note.is_empty() {
            line.append(&label_with(&note, Some("detail"), false));
        }
        line.append(&keycaps(&item.key));
        if let Some(reset) = self.reset.as_ref().filter(|_| item.changed()) {
            let tip = tr!("Reset to {value1}", value1 = display_key_with(&item.default_key, &translate));
            let button = gtk::Button::builder().icon_name("edit-undo-symbolic").tooltip_text(&tip).build();
            button.add_css_class("flat");
            button.update_property(&[gtk::accessible::Property::Label(&format!("{tip} · {text}"))]);
            let (reset, shortcut) = (reset.clone(), item.clone());
            button.connect_clicked(move |_| reset(&shortcut));
            line.append(&button);
            self.resets.borrow_mut().push((button, item.clone()));
        }
        if let Some(edit) = &self.edit {
            let button = gtk::Button::builder().icon_name("document-edit-symbolic").tooltip_text(tr!("Change Shortcut"))
                .sensitive(item.editable()).build();
            button.add_css_class("flat");
            button.update_property(&[gtk::accessible::Property::Label(&format!("{} · {text}", tr!("Change Shortcut")))]);
            if !item.editable() {
                button.set_tooltip_text(Some(&tr!("Default and tiling shortcuts cannot be changed here.")));
            }
            let (edit, item) = (edit.clone(), item.clone());
            button.connect_clicked(move |_| edit(&item));
            line.append(&button);
        }
        if let Some(remove) = self.remove.as_ref().filter(|_| item.custom() && item.editable()) {
            let tip = tr!("Remove Shortcut");
            let button = gtk::Button::builder().icon_name("user-trash-symbolic").tooltip_text(&tip).build();
            button.add_css_class("flat");
            button.update_property(&[gtk::accessible::Property::Label(&format!("{tip} · {text}"))]);
            let (remove, shortcut) = (remove.clone(), item.clone());
            button.connect_clicked(move |_| remove(&shortcut));
            line.append(&button);
            self.removes.borrow_mut().push((button, item.clone()));
        }
        row.set_child(Some(&line));
        self.rows.borrow_mut().push((row.clone(), item.clone(), terms));
        row
    }

    pub fn filter(&self, query: &str) -> usize {
        let query = crate::compat::casefold(query);
        let words = crate::compat::split_whitespace(&query);
        let mut visible = 0;
        for (row, _, terms) in self.rows.borrow().iter() {
            let show = words.iter().all(|w| terms.contains(w));
            row.set_visible(show);
            visible += show as usize;
        }
        for (_, heading, card) in self.groups.borrow().iter() {
            // The row's own flag: `is_visible()` is also false while the card itself is hidden,
            // so a group hidden by one search would never come back (issue #48).
            let shown = self.rows.borrow().iter().any(|(row, _, _)| row.get_visible() && row.parent().as_ref() == Some(card.upcast_ref()));
            heading.set_visible(shown);
            card.set_visible(shown);
        }
        visible
    }

    /// The shortcuts of the currently visible rows (tests).
    pub fn visible(&self) -> Vec<Shortcut> {
        self.rows.borrow().iter().filter(|(r, _, _)| r.is_visible()).map(|(_, s, _)| s.clone()).collect()
    }
}

pub struct ShortcutsPage {
    pub page: Page,
    pub store: Rc<dyn Shortcuts>,
    pub shortcuts: RefCell<Vec<Shortcut>>,
    pub search: gtk::SearchEntry,
    pub add: gtk::Button,
    pub reset_all: gtk::Button,
    pub status: gtk::Label,
    pub empty: gtk::Label,
    pub container: gtk::Box,
    pub list: RefCell<Option<ShortcutList>>,
    /// "Application shortcuts": keys used while another window has the focus.
    pub apps: Rc<AppShortcutsGroup>,
    /// The applications the add dialog offers (tests replace it).
    pub applications: RefCell<AppSource>,
    pub add_dialog: RefCell<Option<Rc<AddShortcutDialog>>>,
}

impl ShortcutsPage {
    pub fn new(store: Option<Rc<dyn Shortcuts>>) -> Rc<ShortcutsPage> { Self::with_app_store(store, AppShortcutStore::default()) }

    pub fn with_app_store(store: Option<Rc<dyn Shortcuts>>, app_store: AppShortcutStore) -> Rc<ShortcutsPage> {
        let page = Page::new("shortcuts-page", &tr!("Keyboard Shortcuts"),
                             &tr!("Every shortcut available on this desktop. Each one can be changed to any key combination; press Super + / to see this list at any time."),
                             Some("preferences-desktop-keyboard-shortcuts-symbolic"));
        let search = gtk::SearchEntry::builder().placeholder_text(tr!("Search shortcuts")).build();
        search.update_property(&[gtk::accessible::Property::Label(&tr!("Search shortcuts"))]);
        search.set_hexpand(true);
        let bar = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        bar.append(&search);
        let add = gtk::Button::builder().label(tr!("Add Shortcut…")).build();
        bar.append(&add);
        let reset_all = gtk::Button::builder().label(tr!("Reset All Shortcuts…")).sensitive(false).build();
        bar.append(&reset_all);
        page.content.append(&bar);
        let status = label("", Some("detail"));
        page.content.append(&status);
        let empty = label(&tr!("No shortcuts found"), Some("detail"));
        empty.set_visible(false);
        page.content.append(&empty);
        let apps = AppShortcutsGroup::new(app_store, &status, page.closed_flag());
        page.content.append(&apps.root);
        let container = gtk::Box::new(gtk::Orientation::Vertical, 10);
        page.content.append(&container);
        let this = Rc::new(ShortcutsPage { page, store: store.unwrap_or_else(|| Rc::new(ShortcutStore::new(None, None))),
                                           shortcuts: Default::default(), search, add, reset_all, status, empty, container, list: RefCell::new(None), apps,
                                           applications: RefCell::new(Rc::new(shortcut_apps)), add_dialog: RefCell::new(None) });
        let weak = Rc::downgrade(&this);
        let edit: Rc<dyn Fn(&Shortcut)> = Rc::new(move |shortcut| if let Some(t) = weak.upgrade() { t.edit(shortcut) });
        let weak = Rc::downgrade(&this);
        let reset: Rc<dyn Fn(&Shortcut)> = Rc::new(move |shortcut| if let Some(t) = weak.upgrade() { t.reset(shortcut) });
        let weak = Rc::downgrade(&this);
        let remove: Rc<dyn Fn(&Shortcut)> = Rc::new(move |shortcut| if let Some(t) = weak.upgrade() { t.confirm_remove(shortcut) });
        *this.list.borrow_mut() = Some(ShortcutList::new(&this.container, Some(edit), true).with_reset(reset).with_remove(remove));
        let weak = Rc::downgrade(&this);
        this.add.connect_clicked(move |_| if let Some(t) = weak.upgrade() { t.open_add(); });
        let weak = Rc::downgrade(&this);
        this.reset_all.connect_clicked(move |_| if let Some(t) = weak.upgrade() { t.confirm_reset_all() });
        let weak = Rc::downgrade(&this);
        this.search.connect_search_changed(move |_| if let Some(t) = weak.upgrade() { t.filter() });
        let weak = Rc::downgrade(&this);
        this.apps.connect_changed(move || if let Some(t) = weak.upgrade() { t.filter() });
        this.reload();
        this
    }

    pub fn reload(&self) {
        let shortcuts = match self.store.load() {
            Ok(items) => items,
            Err(error) => {
                status_text(&self.status, &tr!("Shortcuts could not be read: {value1}", value1 = error.to_string()), Some("error"));
                Vec::new()
            }
        };
        if let Some(list) = self.list.borrow().as_ref() {
            list.render(&shortcuts);
        }
        self.reset_all.set_sensitive(shortcuts.iter().any(Shortcut::changed));
        *self.apps.desktop.borrow_mut() = shortcuts.clone();
        *self.shortcuts.borrow_mut() = shortcuts;
        self.apps.reload();
        self.filter();
    }

    fn filter(&self) {
        let visible = self.list.borrow().as_ref().map(|l| l.filter(&self.search.text())).unwrap_or(0)
            + self.apps.filter(&self.search.text());
        self.empty.set_visible(visible == 0);
    }

    pub fn edit(self: &Rc<Self>, shortcut: &Shortcut) {
        let weak = Rc::downgrade(self);
        let apply: Apply = Rc::new(move |shortcut, key| if let Some(t) = weak.upgrade() { t.rebind(shortcut, key) });
        let root = self.page.widget.root().and_downcast::<gtk::Window>();
        RebindDialog::with_apps(root.as_ref(), shortcut, &self.shortcuts.borrow(), &self.apps.entries.borrow(), apply).present();
    }

    /// The `apply` callback for a RebindDialog (tests build their own dialog).
    pub fn apply_callback(self: &Rc<Self>) -> Apply {
        let weak = Rc::downgrade(self);
        Rc::new(move |shortcut, key| if let Some(t) = weak.upgrade() { t.rebind(shortcut, key) })
    }

    pub fn rebind(&self, shortcut: &Shortcut, key: &str) {
        let (closed, status, shown) = (self.page.closed_flag(), self.status.clone(), display_key_with(key, &translate));
        let done: crate::labwc_settings::Done = Box::new(move |okay, _| {
            if closed.get() {
                return;
            }
            if okay {
                status_text(&status, &tr!("Shortcut changed to {value1}.", value1 = shown), None);
            } else {
                status_text(&status, &tr!("Saved, but the desktop could not reload its configuration."), Some("warning"));
            }
        });
        if let Err(error) = self.store.rebind(shortcut, key, Some(done)) {
            status_text(&self.status, &tr!("The shortcut could not be changed: {value1}", value1 = error.to_string()), Some("error"));
        }
        self.reload();
    }

    /// Open the dialog that adds a shortcut of the user's own.
    pub fn open_add(self: &Rc<Self>) -> Rc<AddShortcutDialog> {
        let weak = Rc::downgrade(self);
        let added: Added = Rc::new(move |shortcut, key| if let Some(t) = weak.upgrade() {
            match shortcut {
                NewShortcut::Command { name, command } => t.add_custom(name, command, key),
                NewShortcut::Actions(actions) => t.add_actions(actions, key),
            }
        });
        let root = self.page.widget.root().and_downcast::<gtk::Window>();
        let dialog = AddShortcutDialog::new(root.as_ref(), &self.shortcuts.borrow(), self.applications.borrow().clone(), added);
        *dialog.apps.borrow_mut() = self.apps.entries.borrow().clone();
        dialog.present();
        *self.add_dialog.borrow_mut() = Some(dialog.clone());
        dialog
    }

    pub fn add_custom(&self, name: &str, command: &str, key: &str) {
        let (closed, status, shown) = (self.page.closed_flag(), self.status.clone(), name.to_owned());
        let done: crate::labwc_settings::Done = Box::new(move |okay, _| {
            if closed.get() {
                return;
            }
            if okay {
                status_text(&status, &tr!("Shortcut “{value1}” added.", value1 = shown), None);
            } else {
                status_text(&status, &tr!("Saved, but the desktop could not reload its configuration."), Some("warning"));
            }
        });
        if let Err(error) = self.store.add(name, command, key, Some(done)) {
            status_text(&self.status, &tr!("The shortcut could not be added: {value1}", value1 = error.to_string()), Some("error"));
        }
        self.reload();
    }

    /// Add a shortcut of the user's own that runs tessel-wc actions.
    pub fn add_actions(&self, actions: &[Action], key: &str) {
        let shown = actions.first().map(|a| crate::shortcuts_model::describe(&a.name, &a.attributes, &[]))
            .map(|(group, description, values)| describe(&Shortcut { group, description, values, ..Default::default() })).unwrap_or_default();
        let (closed, status) = (self.page.closed_flag(), self.status.clone());
        let done: crate::labwc_settings::Done = Box::new(move |okay, _| {
            if closed.get() {
                return;
            }
            if okay {
                status_text(&status, &tr!("Shortcut “{value1}” added.", value1 = shown), None);
            } else {
                status_text(&status, &tr!("Saved, but the desktop could not reload its configuration."), Some("warning"));
            }
        });
        if let Err(error) = self.store.add_actions(actions, key, Some(done)) {
            status_text(&self.status, &tr!("The shortcut could not be added: {value1}", value1 = error.to_string()), Some("error"));
        }
        self.reload();
    }

    /// Ask, then remove a shortcut added on the page.
    pub fn confirm_remove(self: &Rc<Self>, shortcut: &Shortcut) {
        let weak = Rc::downgrade(self);
        let shortcut = shortcut.clone();
        gs_base::style::choose(&self.page.widget, &tr!("Remove the shortcut “{value1}”?", value1 = describe(&shortcut)),
                               &tr!("The key combination becomes free. Nothing is uninstalled."),
                               &[tr!("Cancel"), tr!("Remove")], move |answer| {
                                   if answer == Some(1) {
                                       if let Some(t) = weak.upgrade() { t.remove(&shortcut) }
                                   }
                               }, 0, Some(0));
    }

    pub fn remove(&self, shortcut: &Shortcut) {
        let (closed, status, shown) = (self.page.closed_flag(), self.status.clone(), describe(shortcut));
        let done: crate::labwc_settings::Done = Box::new(move |okay, _| {
            if closed.get() {
                return;
            }
            if okay {
                status_text(&status, &tr!("Shortcut “{value1}” removed.", value1 = shown), None);
            } else {
                status_text(&status, &tr!("Saved, but the desktop could not reload its configuration."), Some("warning"));
            }
        });
        if let Err(error) = self.store.remove(shortcut, Some(done)) {
            status_text(&self.status, &tr!("The shortcut could not be removed: {value1}", value1 = error.to_string()), Some("error"));
        }
        self.reload();
    }

    /// Put the shipped key of one suite shortcut back.
    pub fn reset(&self, shortcut: &Shortcut) {
        if let Some(blocker) = reset_blocker(&self.shortcuts.borrow(), shortcut) {
            self.blocked(&blocker.clone());
            return;
        }
        let (closed, status, shown) = (self.page.closed_flag(), self.status.clone(), display_key_with(&shortcut.default_key, &translate));
        let done: crate::labwc_settings::Done = Box::new(move |okay, _| {
            if closed.get() {
                return;
            }
            if okay {
                status_text(&status, &tr!("Shortcut changed to {value1}.", value1 = shown), None);
            } else {
                status_text(&status, &tr!("Saved, but the desktop could not reload its configuration."), Some("warning"));
            }
        });
        match self.store.reset(shortcut, Some(done)) {
            Ok(Some(blocker)) => self.blocked(&blocker),
            Ok(None) => {}
            Err(error) => {
                status_text(&self.status, &tr!("The shortcut could not be changed: {value1}", value1 = error.to_string()), Some("error"))
            }
        }
        self.reload();
    }

    fn blocked(&self, blocker: &Shortcut) {
        status_text(&self.status, &tr!("The default key is used by “{value1}”. Change that shortcut first, or reset all shortcuts.",
                                       value1 = describe(blocker)), Some("error"));
    }

    /// Ask before putting every changed suite shortcut back.
    pub fn confirm_reset_all(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        gs_base::style::choose(&self.page.widget, &tr!("Reset all shortcuts?"),
                               &tr!("Desktop shortcuts you changed get their original keys back. Shortcuts you added yourself are kept."),
                               &[tr!("Cancel"), tr!("Reset")], move |answer| {
                                   if answer == Some(1) {
                                       if let Some(t) = weak.upgrade() { t.reset_all() }
                                   }
                               }, 0, Some(0));
    }

    pub fn reset_all(&self) {
        let (closed, status) = (self.page.closed_flag(), self.status.clone());
        let done: crate::shortcuts_model::ResetDone = Box::new(move |okay, summary| {
            if !closed.get() {
                let (text, css) = reset_summary(okay, summary);
                if !text.is_empty() {
                    status_text(&status, &text, css);
                }
            }
        });
        if let Err(error) = self.store.reset_all(Some(done)) {
            status_text(&self.status, &tr!("The shortcuts could not be reset: {value1}", value1 = error.to_string()), Some("error"));
        }
        self.reload();
    }
}

/// Status text after Reset All.
pub fn reset_summary(okay: bool, summary: ResetSummary) -> (String, Option<&'static str>) {
    if !okay {
        return (tr!("Saved, but the desktop could not reload its configuration."), Some("warning"));
    }
    let mut parts = Vec::new();
    if summary.reset > 0 || summary.kept == 0 {
        parts.push(if summary.reset == 1 {
            tr!("{value1} shortcut was reset.", value1 = summary.reset)
        } else {
            tr!("{value1} shortcuts were reset.", value1 = summary.reset)
        });
    }
    if summary.kept > 0 {
        parts.push(if summary.kept == 1 {
            tr!("{value1} shortcut was kept because one of your own shortcuts uses its key.", value1 = summary.kept)
        } else {
            tr!("{value1} shortcuts were kept because your own shortcuts use their keys.", value1 = summary.kept)
        });
    }
    (parts.join(" "), (summary.kept > 0).then_some("warning"))
}

struct SheetInner {
    window: gtk::ApplicationWindow,
    search: gtk::SearchEntry,
    lists: Vec<(gtk::Box, ShortcutList)>,
    provider: gtk::CssProvider,
    style_close: RefCell<Option<Box<dyn Fn()>>>,
    closed: Cell<bool>,
}

/// Compact read-only overview opened with Super+/ (`tessel-settings --shortcuts`).
#[derive(Clone)]
pub struct CheatSheet(Rc<SheetInner>);

impl CheatSheet {
    pub fn new(app: &gtk::Application) -> Self { Self::with_store(app, None) }

    pub fn with_store(app: &gtk::Application, store: Option<Rc<dyn Shortcuts>>) -> Self {
        let window = gtk::ApplicationWindow::builder().application(app).title(tr!("Keyboard Shortcuts")).build();
        window.add_css_class("system-page");
        window.add_css_class("shortcut-sheet");
        window.set_default_size(980, 720);
        // The same headerbar, palette and page styles as the Settings window.
        window.set_titlebar(Some(&headerbar(&tr!("Keyboard Shortcuts"))));
        let style_close = gs_base::style::install(&window);
        let provider = add_css(&format!("{CSS}.shortcut-sheet {{ background: @theme_bg_color; }}"), Some(&WidgetExt::display(&window)),
                               PRIORITY_APPLICATION);
        let outer = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(12)
            .margin_top(16).margin_bottom(16).margin_start(24).margin_end(24).build();
        window.set_child(Some(&outer));
        let search = gtk::SearchEntry::builder().placeholder_text(tr!("Search shortcuts")).hexpand(true).build();
        search.update_property(&[gtk::accessible::Property::Label(&tr!("Search shortcuts"))]);
        outer.append(&search);
        let scroll = gtk::ScrolledWindow::builder().vexpand(true).build();
        scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        let flow = gtk::FlowBox::builder().selection_mode(gtk::SelectionMode::None).homogeneous(false).max_children_per_line(2)
            .min_children_per_line(1).column_spacing(18).row_spacing(10).valign(gtk::Align::Start).build();
        scroll.set_child(Some(&flow));
        outer.append(&scroll);
        outer.append(&label(&tr!("Press Escape to close. Change shortcuts in Settings › Keyboard Shortcuts."), Some("gs-footer")));
        let store = store.unwrap_or_else(|| Rc::new(ShortcutStore::new(None, None)));
        let shortcuts = match store.load() {
            Ok(items) => items,
            Err(error) => {
                outer.append(&label(&error.to_string(), Some("error")));
                Vec::new()
            }
        };
        let mut lists = Vec::new();
        for group in GROUPS {
            let items: Vec<Shortcut> = shortcuts.iter().filter(|i| i.group == *group && i.active).cloned().collect();
            if items.is_empty() {
                continue;
            }
            let column = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(6).valign(gtk::Align::Start).build();
            column.set_size_request(440, -1);
            let list = ShortcutList::new(&column, None, false);
            list.render(&items);
            flow.append(&column);
            lists.push((column, list));
        }
        let sheet = CheatSheet(Rc::new(SheetInner { window, search, lists, provider, style_close: RefCell::new(Some(Box::new(style_close))),
                                                    closed: Cell::new(false) }));
        let weak = Rc::downgrade(&sheet.0);
        sheet.0.search.connect_search_changed(move |_| if let Some(inner) = weak.upgrade() { CheatSheet(inner).filter() });
        let weak = Rc::downgrade(&sheet.0);
        key_controller(&sheet.0.window, true, move |_, key, _, _| {
            let Some(inner) = weak.upgrade() else { return glib::Propagation::Proceed };
            if key == gdk::Key::Escape {
                if !inner.search.text().is_empty() {
                    inner.search.set_text("");
                } else {
                    inner.window.close();
                }
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        // The window keeps the sheet alive until it closes.
        let keep = RefCell::new(Some(sheet.clone()));
        sheet.0.window.connect_close_request(move |_| {
            if let Some(sheet) = keep.borrow_mut().take() {
                sheet.cleanup();
            }
            glib::Propagation::Proceed
        });
        let search = sheet.0.search.clone();
        glib::idle_add_local_once(move || { search.grab_focus(); });
        sheet
    }

    fn filter(&self) {
        let query = self.0.search.text();
        for (column, list) in &self.0.lists {
            if let Some(parent) = column.parent() {
                parent.set_visible(list.filter(&query) > 0);
            }
        }
    }

    fn cleanup(&self) {
        if !self.0.closed.replace(true) {
            gtk::style_context_remove_provider_for_display(&WidgetExt::display(&self.0.window), &self.0.provider);
            if let Some(close) = self.0.style_close.borrow_mut().take() {
                close();
            }
        }
    }

    pub fn present(&self) { self.0.window.present() }

    pub fn close(&self) { self.0.window.close() }

    pub fn closed(&self) -> bool { self.0.closed.get() }

    pub fn window(&self) -> gtk::Window { self.0.window.clone().upcast() }

    pub fn search(&self) -> &gtk::SearchEntry { &self.0.search }

    /// `sheet.lists`: each group column and its list.
    pub fn lists(&self) -> Vec<gtk::Box> { self.0.lists.iter().map(|(c, _)| c.clone()).collect() }
}

pub fn build_page_with(store: Option<Rc<dyn Shortcuts>>) -> SettingsPage { build_page_with_apps(store, AppShortcutStore::default()) }

pub fn build_page_with_apps(store: Option<Rc<dyn Shortcuts>>, app_store: AppShortcutStore) -> SettingsPage {
    let controller = ShortcutsPage::with_app_store(store, app_store);
    let (close, activate) = (Rc::downgrade(&controller), Rc::downgrade(&controller));
    let page = SettingsPage::new(controller.page.widget.clone())
        .with_close(move || if let Some(c) = close.upgrade() { c.page.close() })
        .with_activate(move || if let Some(c) = activate.upgrade() { c.reload() });
    page.add_target("shortcuts-search", &controller.search);
    page.add_target("shortcuts-list", &controller.container);
    page.add_target("shortcuts-reset", &controller.reset_all);
    page.add_target("shortcuts-custom", &controller.add);
    page.add_target("shortcuts-apps", &controller.apps.root);
    // Python: getattr(controller, 'search') for "shortcuts-overview".
    page.add_target("search", &controller.search);
    page.set_controller(controller);
    page
}
