//! Keyboard shortcuts: the built-in defaults, the user's changes (the
//! `shortcuts` preference: only the actions the user changed, an empty list
//! meaning "no shortcut") and the editor in Files Settings.

use crate::bridge::{self, Prefs};
use crate::keys::latin_keyval;
use gtk::glib::translate::IntoGlib;
use gtk::prelude::*;
use gtk::{gdk, glib};
use serde_json::{Map, Value};
use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::{Rc, Weak};
use tessel_core::tr;
use tessel_files_widgets::dialogs;

/// One window action the user can bind.
pub struct Shortcut {
    pub action: &'static str,
    pub title: &'static str,
    pub defaults: &'static [&'static str],
}

const fn s(action: &'static str, title: &'static str, defaults: &'static [&'static str]) -> Shortcut {
    Shortcut { action, title, defaults }
}

/// Sections in display order; every action is a `win.` action of the Files window.
pub const SECTIONS: &[(&str, &[Shortcut])] = &[
    ("Tabs and Windows", &[
        s("new-tab", "New tab", &["<Primary>t"]),
        s("new-window", "New window", &["<Primary>n"]),
        s("close-tab", "Close tab", &["<Primary>w"]),
        s("reopen-tab", "Reopen closed tab", &["<Primary><Shift>t"]),
        s("split", "Split view", &["F3"]),
        s("focus-other", "Switch to the other pane", &["<Primary>Tab"]),
        s("preferences", "Files settings", &[]),
    ]),
    ("Navigation", &[
        s("back", "Back", &["<Alt>Left"]),
        s("forward", "Forward", &["<Alt>Right"]),
        s("up", "Parent folder", &["<Alt>Up"]),
        s("home", "Home folder", &["<Alt>Home"]),
        s("refresh", "Reload", &["F5"]),
        s("location", "Edit location", &["<Primary>l"]),
        s("go-anywhere", "Go anywhere", &["<Primary>k"]),
        s("search", "Search", &["<Primary>f"]),
        s("filter", "Filter this folder", &["<Primary>i"]),
        s("bookmark", "Bookmark this folder", &["<Primary>d"]),
        s("connect", "Connect to server", &[]),
    ]),
    ("Files and Folders", &[
        s("open", "Open", &[]),
        s("open-new-tab", "Open in new tab", &[]),
        s("open-new-window", "Open in new window", &[]),
        s("open-with", "Open with", &[]),
        s("open-terminal", "Open in terminal", &[]),
        s("quick-look", "Quick preview", &[]),
        s("new-folder", "New folder", &["<Primary><Shift>n"]),
        s("new-file", "New text file", &[]),
        s("templates", "New from template", &[]),
        s("rename", "Rename", &["F2"]),
        s("duplicate", "Duplicate", &[]),
        s("copy-to", "Copy to", &[]),
        s("move-to", "Move to", &[]),
        s("link", "Make link", &[]),
        s("compress", "Compress", &[]),
        s("extract", "Extract", &[]),
        s("trash", "Move to trash", &["Delete"]),
        s("delete", "Delete permanently", &["<Shift>Delete"]),
        s("restore", "Restore from trash", &[]),
        s("empty-trash", "Empty trash", &[]),
        s("properties", "Properties", &["<Alt>Return"]),
        s("print", "Print", &["<Primary>p"]),
    ]),
    ("Clipboard and Selection", &[
        s("copy", "Copy", &["<Primary>c"]),
        s("cut", "Cut", &["<Primary>x"]),
        s("paste", "Paste", &["<Primary>v"]),
        s("undo", "Undo", &["<Primary>z"]),
        s("select-all", "Select all", &["<Primary>a"]),
        s("invert-selection", "Invert selection", &["<Primary><Shift>a"]),
    ]),
    ("View", &[
        s("icons", "Icons view", &["<Primary>1"]),
        s("compact", "Compact view", &["<Primary>2"]),
        s("details", "Details view", &["<Primary>3"]),
        s("columns", "Columns view", &["<Primary>4"]),
        s("zoom-in", "Zoom in", &["<Primary>plus", "<Primary>equal"]),
        s("zoom-out", "Zoom out", &["<Primary>minus"]),
        s("hidden", "Show hidden files", &["<Primary>h", "<Alt>period"]),
        s("previews", "Show previews", &[]),
        s("sidebar", "Places pane", &["F9"]),
        s("information", "Preview and information pane", &["F11"]),
        s("sort-name", "Sort by name", &[]),
        s("sort-size", "Sort by size", &[]),
        s("sort-type", "Sort by type", &[]),
        s("sort-modified", "Sort by modified", &[]),
        s("descending", "Reverse order", &[]),
        s("folder-first", "Folders first", &[]),
    ]),
];

pub fn all() -> impl Iterator<Item = &'static Shortcut> {
    SECTIONS.iter().flat_map(|(_, shortcuts)| shortcuts.iter())
}

pub fn find(action: &str) -> Option<&'static Shortcut> {
    all().find(|s| s.action == action)
}

/// One spelling per key combination (`<Primary>t` and `<Control>T` are the
/// same), or `None` for text GTK cannot parse.
pub fn normalize(accel: &str) -> Option<String> {
    let (key, modifiers) = gtk::accelerator_parse(accel)?;
    if key == gdk::Key::VoidSymbol || key.into_glib() == 0 {
        return None;
    }
    Some(gtk::accelerator_name(key.to_lower(), modifiers).to_string())
}

/// "Ctrl+T" for display.
pub fn label(accel: &str) -> String {
    gtk::accelerator_parse(accel).map(|(key, modifiers)| gtk::accelerator_get_label(key, modifiers).to_string()).unwrap_or_default()
}

/// The user's changes (the `shortcuts` preference).
pub fn overrides(prefs: &Prefs) -> Map<String, Value> {
    match bridge::pget(prefs, "shortcuts") {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

fn override_list(overrides: &Map<String, Value>, action: &str) -> Option<Vec<String>> {
    match overrides.get(action) {
        Some(Value::Array(list)) => Some(list.iter().filter_map(Value::as_str).filter_map(normalize).collect()),
        _ => None,
    }
}

/// The shortcuts in effect for every action, in table order. A combination
/// the user gave to one action is taken away from any action whose default
/// it was; each combination belongs to one action only.
pub fn effective(overrides: &Map<String, Value>) -> Vec<(&'static Shortcut, Vec<String>)> {
    let claimed: HashSet<String> = all().filter_map(|s| override_list(overrides, s.action)).flatten().collect();
    let mut taken: HashSet<String> = HashSet::new();
    all().map(|shortcut| {
        let accels: Vec<String> = match override_list(overrides, shortcut.action) {
            Some(list) => list,
            None => shortcut.defaults.iter().filter_map(|a| normalize(a)).filter(|a| !claimed.contains(a)).collect(),
        };
        let accels = accels.into_iter().filter(|a| taken.insert(a.clone())).collect();
        (shortcut, accels)
    }).collect()
}

pub fn is_changed(overrides: &Map<String, Value>, action: &str) -> bool {
    overrides.contains_key(action)
}

/// Install the shortcuts in effect on the application (every Files window).
pub fn apply(app: &gtk::Application, prefs: &Prefs) {
    for (shortcut, accels) in effective(&overrides(prefs)) {
        let accels: Vec<&str> = accels.iter().map(String::as_str).collect();
        app.set_accels_for_action(&format!("win.{}", shortcut.action), &accels);
    }
}

/// What a key press means while waiting for a new shortcut.
#[derive(Debug, Clone, PartialEq)]
pub enum Capture {
    /// A modifier on its own: keep waiting.
    Wait,
    Cancel,
    /// Remove the shortcut.
    Clear,
    Invalid(String),
    Accel(String),
}

fn is_modifier(key: gdk::Key) -> bool {
    matches!(key, gdk::Key::Shift_L | gdk::Key::Shift_R | gdk::Key::Control_L | gdk::Key::Control_R | gdk::Key::Alt_L
        | gdk::Key::Alt_R | gdk::Key::Super_L | gdk::Key::Super_R | gdk::Key::Meta_L | gdk::Key::Meta_R | gdk::Key::Hyper_L
        | gdk::Key::Hyper_R | gdk::Key::ISO_Level3_Shift | gdk::Key::ISO_Level5_Shift | gdk::Key::Caps_Lock | gdk::Key::Num_Lock
        | gdk::Key::Scroll_Lock)
}

/// Keys that may be a shortcut without Ctrl, Alt or Super: they never type
/// text or move the selection.
fn standalone(key: gdk::Key) -> bool {
    let value = key.into_glib();
    (gdk::Key::F1.into_glib()..=gdk::Key::F35.into_glib()).contains(&value)
        || matches!(key, gdk::Key::Delete | gdk::Key::KP_Delete | gdk::Key::Insert | gdk::Key::KP_Insert | gdk::Key::Pause
            | gdk::Key::Print | gdk::Key::Menu)
}

/// Read one key press of the shortcut prompt.
pub fn capture(display: Option<&gdk::Display>, keyval: gdk::Key, keycode: u32, state: gdk::ModifierType) -> Capture {
    if is_modifier(keyval) {
        return Capture::Wait;
    }
    let modifiers = state & gtk::accelerator_get_default_mod_mask();
    if modifiers.is_empty() {
        match keyval {
            gdk::Key::Escape => return Capture::Cancel,
            gdk::Key::BackSpace => return Capture::Clear,
            _ => {}
        }
    }
    let strong = modifiers.intersects(gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::ALT_MASK | gdk::ModifierType::SUPER_MASK);
    let key = if strong { latin_keyval(display, keyval, keycode) } else { keyval.to_lower() };
    if !strong && !standalone(key) {
        return Capture::Invalid(tr!("Use Ctrl, Alt or Super with this key, so it still works for typing and moving around."));
    }
    // Tab with Ctrl is fine; ISO_Left_Tab is how Shift+Tab arrives.
    let key = if key == gdk::Key::ISO_Left_Tab { gdk::Key::Tab } else { key };
    if !gtk::accelerator_valid(key, modifiers) {
        return Capture::Invalid(tr!("This key combination cannot be used as a shortcut."));
    }
    Capture::Accel(gtk::accelerator_name(key, modifiers).to_string())
}

/// Store `accels` as `action`'s shortcuts (a default-equal list is stored as
/// "not changed"), then apply.
pub fn set(app: &gtk::Application, prefs: &Prefs, action: &str, accels: &[String]) -> Result<(), String> {
    let mut changes = overrides(prefs);
    let defaults: Vec<String> = find(action).map(|s| s.defaults.iter().filter_map(|a| normalize(a)).collect()).unwrap_or_default();
    let others_claim = |accel: &String| effective(&changes).iter().any(|(s, list)| s.action != action && list.contains(accel));
    if accels == defaults.as_slice() && !defaults.iter().any(others_claim) {
        changes.remove(action);
    } else {
        changes.insert(action.into(), Value::Array(accels.iter().cloned().map(Value::String).collect()));
    }
    bridge::pset(prefs, "shortcuts", Value::Object(changes))?;
    apply(app, prefs);
    Ok(())
}

/// Back to the built-in shortcut of one action, or of all (`None`).
pub fn reset(app: &gtk::Application, prefs: &Prefs, action: Option<&str>) -> Result<(), String> {
    let mut changes = overrides(prefs);
    match action {
        Some(action) => {
            changes.remove(action);
            // Its default keys come back from actions they were given to.
            let defaults: Vec<String> = find(action).map(|s| s.defaults.iter().filter_map(|a| normalize(a)).collect()).unwrap_or_default();
            for (_, list) in changes.iter_mut() {
                if let Value::Array(list) = list {
                    list.retain(|a| a.as_str().and_then(normalize).is_none_or(|a| !defaults.contains(&a)));
                }
            }
        }
        None => changes.clear(),
    }
    bridge::pset(prefs, "shortcuts", Value::Object(changes))?;
    apply(app, prefs);
    Ok(())
}

/// The action other than `action` that has `accel` now.
pub fn owner(prefs: &Prefs, action: &str, accel: &str) -> Option<&'static Shortcut> {
    let accel = normalize(accel)?;
    effective(&overrides(prefs)).into_iter().find(|(s, list)| s.action != action && list.contains(&accel)).map(|(s, _)| s)
}

/// Give `accel` to `action`, taking it away from the action that had it.
pub fn assign(app: &gtk::Application, prefs: &Prefs, action: &str, accel: &str) -> Result<(), String> {
    let accel = normalize(accel).ok_or_else(|| tr!("This key combination cannot be used as a shortcut."))?;
    if let Some(other) = owner(prefs, action, &accel) {
        let keep: Vec<String> = effective(&overrides(prefs)).into_iter().find(|(s, _)| s.action == other.action)
            .map(|(_, list)| list.into_iter().filter(|a| *a != accel).collect()).unwrap_or_default();
        let mut changes = overrides(prefs);
        changes.insert(other.action.into(), Value::Array(keep.into_iter().map(Value::String).collect()));
        bridge::pset(prefs, "shortcuts", Value::Object(changes))?;
    }
    set(app, prefs, action, &[accel])
}

struct Row {
    action: &'static str,
    keys: gtk::Label,
    /// The accelerators shown, space-separated.
    accels: RefCell<String>,
    reset: gtk::Button,
}

/// Files Settings > Keyboard Shortcuts.
pub struct ShortcutEditor {
    pub window: gtk::Window,
    app: gtk::Application,
    prefs: Prefs,
    rows: RefCell<Vec<Row>>,
    reset_all: gtk::Button,
    /// The open "press a shortcut" prompt.
    pub prompt: RefCell<Option<gtk::Window>>,
    prompt_action: RefCell<Option<&'static str>>,
    prompt_error: RefCell<Option<gtk::Label>>,
}

impl ShortcutEditor {
    pub fn open(parent: Option<&gtk::Window>, app: &gtk::Application, prefs: Prefs) -> Rc<Self> {
        let (window, content) = dialogs::dialog_window(parent, &tr!("Keyboard Shortcuts"), 560, 640);
        window.set_application(Some(app));
        let list_box = gtk::Box::new(gtk::Orientation::Vertical, 6);
        let scroller = gtk::ScrolledWindow::builder().child(&list_box).vexpand(true).hscrollbar_policy(gtk::PolicyType::Never).build();
        content.append(&scroller);
        let reset_all = gtk::Button::with_label(&tr!("Reset All"));
        let done = gtk::Button::with_label(&tr!("Done"));
        done.add_css_class("suggested-action");
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        buttons.set_halign(gtk::Align::End);
        buttons.append(&reset_all);
        buttons.append(&done);
        content.append(&buttons);
        let editor = Rc::new(Self {
            window: window.clone(), app: app.clone(), prefs, rows: RefCell::new(Vec::new()), reset_all: reset_all.clone(),
            prompt: RefCell::new(None), prompt_action: RefCell::new(None), prompt_error: RefCell::new(None),
        });
        for (index, (section, shortcuts)) in SECTIONS.iter().enumerate() {
            let heading = gtk::Label::builder().label(tr!(*section)).xalign(0.0).build();
            heading.add_css_class("heading");
            if index > 0 {
                heading.set_margin_top(12);
            }
            list_box.append(&heading);
            for shortcut in shortcuts.iter() {
                list_box.append(&editor.row(shortcut));
            }
        }
        let weak = Rc::downgrade(&editor);
        reset_all.connect_clicked(move |_| {
            if let Some(editor) = weak.upgrade() {
                editor.reset_all();
            }
        });
        let w = window.downgrade();
        done.connect_clicked(move |_| {
            if let Some(window) = w.upgrade() {
                window.close();
            }
        });
        // The editor owns itself while shown.
        let keep = RefCell::new(Some(editor.clone()));
        window.connect_destroy(move |_| {
            keep.borrow_mut().take();
        });
        editor.refresh();
        window.present();
        editor
    }

    fn row(self: &Rc<Self>, shortcut: &'static Shortcut) -> gtk::Box {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        row.append(&gtk::Label::builder().label(tr!(shortcut.title)).xalign(0.0).hexpand(true)
            .ellipsize(gtk::pango::EllipsizeMode::End).build());
        let keys = gtk::Label::new(None);
        keys.add_css_class("dim-label");
        row.append(&keys);
        let change = gtk::Button::with_label(&tr!("Change"));
        change.set_tooltip_text(Some(&tr!("Set a new shortcut for {action}", action = tr!(shortcut.title).as_str())));
        let reset_button = gtk::Button::from_icon_name("edit-undo-symbolic");
        reset_button.set_tooltip_text(Some(&tr!("Use the default shortcut")));
        reset_button.add_css_class("flat");
        row.append(&change);
        row.append(&reset_button);
        let weak = Rc::downgrade(self);
        change.connect_clicked(move |_| {
            if let Some(editor) = weak.upgrade() {
                editor.ask(shortcut.action);
            }
        });
        let weak = Rc::downgrade(self);
        reset_button.connect_clicked(move |_| {
            if let Some(editor) = weak.upgrade() {
                editor.report(reset(&editor.app, &editor.prefs, Some(shortcut.action)));
            }
        });
        self.rows.borrow_mut().push(Row { action: shortcut.action, keys, accels: RefCell::new(String::new()), reset: reset_button });
        row
    }

    /// Show what is in effect now.
    pub fn refresh(&self) {
        let overrides = overrides(&self.prefs);
        let effective = effective(&overrides);
        for row in self.rows.borrow().iter() {
            let accels = effective.iter().find(|(s, _)| s.action == row.action).map(|(_, a)| a.clone()).unwrap_or_default();
            let text = if accels.is_empty() { tr!("None") } else { accels.iter().map(|a| label(a)).collect::<Vec<_>>().join(", ") };
            row.keys.set_label(&text);
            *row.accels.borrow_mut() = accels.join(" ");
            // Kept in place (only faded out) so the Change buttons line up.
            let changed = is_changed(&overrides, row.action);
            row.reset.set_sensitive(changed);
            row.reset.set_opacity(if changed { 1.0 } else { 0.0 });
            row.reset.set_can_target(changed);
        }
        self.reset_all.set_sensitive(!overrides.is_empty());
    }

    /// The shortcut text shown for `action` ("" for none).
    pub fn shown(&self, action: &str) -> Option<String> {
        self.rows.borrow().iter().find(|r| r.action == action).map(|r| r.accels.borrow().clone())
    }

    pub fn reset_button(&self, action: &str) -> Option<gtk::Button> {
        self.rows.borrow().iter().find(|r| r.action == action).map(|r| r.reset.clone())
    }

    pub fn reset_all_button(&self) -> gtk::Button {
        self.reset_all.clone()
    }

    fn reset_all(&self) {
        self.report(reset(&self.app, &self.prefs, None));
    }

    fn report(&self, result: Result<(), String>) {
        if let Err(error) = result {
            dialogs::show_error(Some(&self.window), &error);
        }
        self.refresh();
    }

    /// Open the "press the new shortcut" prompt for `action`.
    pub fn ask(self: &Rc<Self>, action: &'static str) {
        let Some(shortcut) = find(action) else { return };
        let (prompt, content) = dialogs::dialog_window(Some(&self.window), &tr!("Set Shortcut"), 420, -1);
        let message = tr!("Press the new shortcut for {action}.", action = tr!(shortcut.title).as_str());
        content.append(&gtk::Label::builder().label(message).xalign(0.0).wrap(true).build());
        let hint = gtk::Label::builder().label(tr!("Backspace removes the shortcut. Escape cancels.")).xalign(0.0).wrap(true).build();
        hint.add_css_class("dim-label");
        content.append(&hint);
        let error = gtk::Label::builder().xalign(0.0).wrap(true).visible(false).build();
        error.add_css_class("error");
        content.append(&error);
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |controller, keyval, keycode, state| {
            let display = controller.widget().map(|w| w.display());
            if let Some(editor) = weak.upgrade() {
                editor.prompt_key(capture(display.as_ref(), keyval, keycode, state));
            }
            glib::Propagation::Stop
        });
        prompt.add_controller(keys);
        let weak = Rc::downgrade(self);
        prompt.connect_destroy(move |closed| {
            if let Some(editor) = weak.upgrade() {
                let current = editor.prompt.borrow().clone();
                if current.as_ref() == Some(closed) {
                    editor.prompt.borrow_mut().take();
                    editor.prompt_action.borrow_mut().take();
                    editor.prompt_error.borrow_mut().take();
                }
            }
        });
        *self.prompt.borrow_mut() = Some(prompt.clone());
        *self.prompt_action.borrow_mut() = Some(action);
        *self.prompt_error.borrow_mut() = Some(error);
        prompt.present();
    }

    fn close_prompt(&self) {
        let prompt = self.prompt.borrow_mut().take();
        self.prompt_action.borrow_mut().take();
        self.prompt_error.borrow_mut().take();
        if let Some(prompt) = prompt {
            prompt.destroy();
        }
    }

    /// Handle one key press of the open prompt (also the test entry point).
    pub fn prompt_key(self: &Rc<Self>, capture: Capture) {
        let Some(action) = *self.prompt_action.borrow() else { return };
        match capture {
            Capture::Wait => {}
            Capture::Cancel => self.close_prompt(),
            Capture::Clear => {
                self.close_prompt();
                self.report(set(&self.app, &self.prefs, action, &[]));
            }
            Capture::Invalid(message) => {
                if let Some(error) = self.prompt_error.borrow().as_ref() {
                    error.set_label(&message);
                    error.set_visible(true);
                }
            }
            Capture::Accel(accel) => {
                self.close_prompt();
                self.choose(action, accel);
            }
        }
    }

    /// Use `accel` for `action`, asking first when another action has it.
    fn choose(self: &Rc<Self>, action: &'static str, accel: String) {
        let Some(other) = owner(&self.prefs, action, &accel) else {
            self.report(assign(&self.app, &self.prefs, action, &accel));
            return;
        };
        let title = find(action).map(|s| tr!(s.title)).unwrap_or_default();
        let message = tr!("{shortcut} is already used for {other}. Use it for {action} instead?", shortcut = label(&accel).as_str(),
                          other = tr!(other.title).as_str(), action = title.as_str());
        let weak: Weak<Self> = Rc::downgrade(self);
        dialogs::choose(Some(&self.window), &tr!("Replace Shortcut?"), &message, &[tr!("Cancel"), tr!("Replace")], move |answer| {
            if let (Some(editor), Some(1)) = (weak.upgrade(), answer) {
                editor.report(assign(&editor.app, &editor.prefs, action, &accel));
            }
        });
    }
}
