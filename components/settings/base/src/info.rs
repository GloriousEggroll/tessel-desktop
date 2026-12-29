//! The small "(i)" button beside a group title (issue #127): a popover that
//! says in a sentence or two what a feature does and how to use it, lists
//! its keyboard shortcuts as they are set now, and links to Keyboard
//! Shortcuts.
//!
//! The shortcuts come from a [`ShortcutSource`] that the settings window
//! installs ([`set_shortcut_source`]; gs-system's `shortcut_info::install`
//! reads the same rc.xml and tiling keys as the Keyboard Shortcuts page). It
//! is asked every time the popover opens, so a key changed a moment ago shows.
//!
//! ```ignore
//! heading.append(&info_button("Workspaces", "Each workspace has its own windows.", &["Switch to the next workspace"]));
//! ```
use std::cell::RefCell;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{glib, pango};
use tessel_core::tr;

use crate::tags;

/// The section [`open_shortcuts`] shows.
pub const SHORTCUTS_SECTION: &str = "shortcuts";
/// The window action that shows a section by key (Global Settings' window has it).
pub const SHOW_SECTION_ACTION: &str = "win.show-section";

/// Whether one key of a shortcut works now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyState {
    On,
    /// A window tiling key while tiling is off: it works once tiling is on.
    WithTiling,
    /// Off while window tiling is on: a tiling shortcut uses this key then.
    OffWhileTiling,
    /// Listed, but turned off.
    Off,
}

impl KeyState {
    /// The note shown beside the key ("" when it works).
    pub fn note(self) -> String {
        match self {
            KeyState::On => String::new(),
            KeyState::WithTiling => tr!("When tiling is on"),
            KeyState::OffWhileTiling => tr!("Off while tiling is on"),
            KeyState::Off => tr!("Off"),
        }
    }
}

/// One key of a shortcut: `key` as it is shown ("Ctrl + Print Screen").
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InfoKey {
    pub key: String,
    pub state: KeyState,
}

/// One shortcut the popover lists: what it does (translated) and its keys
/// now; no keys means none is set.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InfoShortcut {
    /// The id it was asked for (the English description on Keyboard Shortcuts).
    pub id: String,
    pub label: String,
    pub keys: Vec<InfoKey>,
}

/// The shortcuts for some ids, in their order, or why they could not be read.
pub type ShortcutSource = Rc<dyn Fn(&[&str]) -> Result<Vec<InfoShortcut>, String>>;

thread_local! {
    static SOURCE: RefCell<Option<ShortcutSource>> = const { RefCell::new(None) };
    static STYLED: RefCell<Vec<gtk::gdk::Display>> = const { RefCell::new(Vec::new()) };
}

/// Where info popovers read shortcuts from (the last call wins).
pub fn set_shortcut_source(source: ShortcutSource) {
    SOURCE.with(|s| *s.borrow_mut() = Some(source));
}

pub fn has_shortcut_source() -> bool { SOURCE.with(|s| s.borrow().is_some()) }

/// The shortcuts for `ids` now; None without a source.
pub fn current_shortcuts(ids: &[&str]) -> Option<Result<Vec<InfoShortcut>, String>> {
    let source = SOURCE.with(|s| s.borrow().clone())?;
    Some(source(ids))
}

const CSS: &str = "
popover.gs-info-popover > contents { padding: 12px 14px; }
.gs-info-popover .gs-info-title { font-weight: 700; }
.gs-info-popover .gs-info-note { color: alpha(@theme_fg_color, .7); font-size: 9pt; }
.gs-info-popover button.gs-info-link { border: none; background: none; box-shadow: none; padding: 2px 0; min-height: 0; }
.gs-info-popover button.gs-info-link:focus:not(:focus-visible) { outline: none; }
.gs-info-popover .keycap { font-family: monospace; font-size: 9pt; padding: 1px 6px; border-radius: 6px;
    border: 1px solid alpha(@theme_fg_color, .22); background-color: alpha(@theme_fg_color, .06); }
menubutton.gs-info-button > button, .tessel-dock-settings menubutton.gs-info-button > button:not(.titlebutton) {
    min-width: 24px; min-height: 24px; padding: 2px; border: none; border-radius: 999px; background: none;
    box-shadow: none; color: alpha(@theme_fg_color, .75); }
menubutton.gs-info-button > button:hover, .tessel-dock-settings menubutton.gs-info-button > button:hover {
    background-color: alpha(@theme_fg_color, .08); color: @theme_fg_color; }
menubutton.gs-info-button > button:checked, .tessel-dock-settings menubutton.gs-info-button > button:checked {
    background-color: alpha(@theme_fg_color, .14); color: @theme_fg_color; }
.tessel-dock-settings menubutton.gs-info-button image, menubutton.gs-info-button image { color: inherit; }
";

fn style(widget: &impl IsA<gtk::Widget>) {
    let display = WidgetExt::display(widget);
    let known = STYLED.with(|s| s.borrow().iter().any(|d| *d == display));
    if !known {
        // Above the pages' own button styles (the dock page restyles every button).
        tessel_gtk::utils::add_css(CSS, Some(&display), gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 20);
        STYLED.with(|s| s.borrow_mut().push(display));
    }
}

/// Keycaps for a shown key ("Ctrl + Print Screen").
pub fn keycaps(shown: &str) -> gtk::Box {
    let container = gtk::Box::builder().spacing(3).valign(gtk::Align::Center).halign(gtk::Align::End).build();
    container.add_css_class("gs-info-keys");
    for part in shown.split(" + ") {
        let cap = gtk::Label::new(Some(part));
        cap.add_css_class("keycap");
        container.append(&cap);
    }
    container.update_property(&[gtk::accessible::Property::Label(shown)]);
    container
}

/// Show Keyboard Shortcuts: through the window's `win.show-section` action, or
/// by starting Global Settings there when the widget is in another window.
pub fn open_shortcuts(widget: &impl IsA<gtk::Widget>) {
    let section = SHORTCUTS_SECTION.to_variant();
    if widget.activate_action(SHOW_SECTION_ACTION, Some(&section)).is_err() {
        let program = tessel_core::paths::program("tessel-settings").to_string_lossy().into_owned();
        crate::widgets::spawn(&[program, "--section".into(), SHORTCUTS_SECTION.into()], None,
                              Some(gtk::gio::SubprocessFlags::NONE));
    }
}

fn wrapped(text: &str, css: &str, width: i32) -> gtk::Label {
    let label = gtk::Label::builder().label(text).xalign(0.0).wrap(true).max_width_chars(width).build();
    label.set_wrap_mode(pango::WrapMode::WordChar);
    label.add_css_class(css);
    label
}

/// The list of `shortcuts`: what each does, with its keys and their notes.
pub fn shortcut_list(shortcuts: &[InfoShortcut]) -> gtk::Grid {
    let grid = gtk::Grid::builder().column_spacing(12).row_spacing(6).build();
    grid.add_css_class("gs-info-shortcuts");
    let mut row = 0;
    for shortcut in shortcuts {
        let name = wrapped(&shortcut.label, "gs-info-action", 26);
        name.set_hexpand(true);
        name.set_valign(gtk::Align::Start);
        let keys = gtk::Box::new(gtk::Orientation::Vertical, 3);
        keys.set_halign(gtk::Align::End);
        if shortcut.keys.is_empty() {
            keys.append(&wrapped(&tr!("No key set"), "gs-info-note", 18));
        }
        for key in &shortcut.keys {
            let line = gtk::Box::new(gtk::Orientation::Vertical, 1);
            line.set_halign(gtk::Align::End);
            line.append(&keycaps(&key.key));
            let note = key.state.note();
            if !note.is_empty() {
                let label = wrapped(&note, "gs-info-note", 18);
                label.set_xalign(1.0);
                line.append(&label);
            }
            keys.append(&line);
        }
        grid.attach(&name, 0, row, 1, 1);
        grid.attach(&keys, 1, row, 1, 1);
        row += 1;
    }
    grid
}

/// The popover content: title, description, the shortcuts now, the link.
fn content(popover: &gtk::Popover, title: &str, description: &str, ids: &[String]) -> gtk::Box {
    let root = gtk::Box::new(gtk::Orientation::Vertical, 10);
    root.set_width_request(340);
    root.append(&wrapped(title, "gs-info-title", 44));
    root.append(&wrapped(description, "gs-info-description", 44));
    if !ids.is_empty() {
        let refs: Vec<&str> = ids.iter().map(String::as_str).collect();
        match current_shortcuts(&refs) {
            None => {}
            Some(Err(error)) => {
                root.append(&wrapped(&tr!("Could not read the keyboard shortcuts: {error}", error = error), "error", 44));
            }
            Some(Ok(shortcuts)) => {
                let list = shortcut_list(&shortcuts);
                if shortcuts.len() > 6 {
                    let scroll = gtk::ScrolledWindow::builder().child(&list).propagate_natural_height(true)
                        .max_content_height(300).hscrollbar_policy(gtk::PolicyType::Never).build();
                    root.append(&scroll);
                } else {
                    root.append(&list);
                }
            }
        }
    }
    let link = gtk::LinkButton::builder().label(tr!("Change shortcuts…")).uri("settings:shortcuts").halign(gtk::Align::Start).build();
    link.add_css_class("gs-info-link");
    let weak = popover.downgrade();
    link.connect_activate_link(move |link| {
        let target: gtk::Widget = weak.upgrade().and_then(|p| p.parent()).unwrap_or_else(|| link.clone().upcast());
        if let Some(popover) = weak.upgrade() {
            popover.popdown();
        }
        // After the click: showing another page takes this one away.
        glib::idle_add_local_once(move || open_shortcuts(&target));
        glib::Propagation::Stop
    });
    root.append(&link);
    root
}

/// One feature an info button explains: `key` names it in code and tests;
/// `title` and `description` are English (translated when shown); `ids` are
/// its shortcuts as Keyboard Shortcuts describes them (none: the description
/// says how to use it).
#[derive(Clone, Copy, Debug)]
pub struct Feature {
    pub key: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    pub ids: &'static [&'static str],
}

/// Every feature with an info button, and the page it is on.
pub const FEATURES: &[(&str, Feature)] = &[
    ("capture", Feature { key: "capture", title: "Screenshots and screen recording",
        description: "Use the keys below to take a screenshot of the screen, of an area you select, of a window or of the workspace, and to start or stop recording the screen.",
        ids: &["Take a screenshot", "Capture an area", "Capture a window", "Capture the workspace", "Start or stop screen recording"] }),
    ("behavior", Feature { key: "workspaces", title: "Workspaces",
        description: "Each workspace has its own windows. Switch between them with the keys below or, by default, a three- or four-finger swipe left or right on a touchpad. Workspaces 2 and up have keys like those of workspace 1.",
        ids: &["Switch to the next workspace", "Switch to the previous workspace", "Switch to workspace 1", "Move window to workspace 1"] }),
    ("behavior", Feature { key: "tiling", title: "Window Tiling",
        description: "Tiling places windows side by side so that together they fill the screen. Its keys work only while tiling is on, and some of them take over keys that do something else while it is off.",
        ids: &["Toggle this window between tiled and floating", "Focus window left", "Focus window right", "Swap window left",
               "Swap window right", "Start or dissolve a window group", "Park window (keep the application running)",
               "Restore the most recently parked window", "Show or hide scratchpad windows", "Tiling settings"] }),
    ("behavior", Feature { key: "snap", title: "Snap layouts",
        description: "Drag a window to a screen edge, or hold Shift while dragging, to snap it into an area of the layout. The keys below snap the focused window, or open the layout editor on the screen under the pointer.",
        ids: &["Snap window to the left", "Snap window to the right", "Snap window to the top", "Snap window to the bottom",
               "Open the snap layout editor"] }),
    ("behavior", Feature { key: "switcher", title: "Window Switcher",
        description: "Keep the modifier key held and press the key again to go through the open windows; let go to switch. Activities shows every open window at once: open it with its key, the Activities button of the dock, a three- or four-finger swipe up, or a hot corner set up below.",
        ids: &["Switch windows", "Switch to the previous window", "Show all open windows (Activities)"] }),
    ("behavior", Feature { key: "app-menu", title: "Application menu",
        description: "Press the key below to open the application menu, or click the menu button in the panel. Start typing to search all applications.",
        ids: &["Open the application menu"] }),
    ("lock", Feature { key: "lock", title: "Lock screen",
        description: "Lock the screen with the key below, or with Lock Screen in the application menu while its session buttons are shown.",
        ids: &["Lock screen"] }),
    ("accessibility", Feature { key: "find-pointer", title: "Find the pointer",
        description: "Turn on one or both: press and release Ctrl on its own to show rings around the pointer, or shake the mouse to show the pointer bigger for a moment.",
        ids: &[] }),
    ("input", Feature { key: "mouse-buttons", title: "Extra mouse buttons",
        description: "To add a button, press “Press a button…” next to Another button, then the mouse button. Each button can make a middle click, press a keyboard shortcut, start a command or an application, or do a desktop action.",
        ids: &[] }),
    ("input", Feature { key: "gestures", title: "Swipe & pinch gestures",
        description: "Swipe with three or four fingers, or pinch with four, anywhere on the touchpad. By default, swipes left and right switch workspaces, up opens Activities and down shows the desktop.",
        ids: &[] }),
];

/// The feature called `key` in [`FEATURES`].
pub fn feature(key: &str) -> Option<Feature> { FEATURES.iter().map(|(_, f)| *f).find(|f| f.key == key) }

/// [`info_button`] for the feature `key` of [`FEATURES`], translated.
pub fn feature_button(key: &str) -> gtk::MenuButton {
    let feature = feature(key).unwrap_or_else(|| panic!("no info feature {key}"));
    let button = info_button(&tr!(feature.title), &tr!(feature.description), feature.ids);
    tags::set_str(&button, "info-feature", key);
    button
}

/// Put the feature `key`'s button beside `label` ([`beside`]); returns it.
pub fn add_feature(label: &impl IsA<gtk::Widget>, key: &str) -> gtk::MenuButton {
    let button = feature_button(key);
    beside(label, &button);
    button
}

/// The "(i)" button for a feature called `title` (translated): `description`
/// (translated, a sentence or two) and the shortcuts `ids` (English
/// descriptions as Keyboard Shortcuts has them, e.g. "Capture an area", or
/// with their value, "Switch to workspace 1"). The popover is built anew each
/// time it opens.
pub fn info_button(title: &str, description: &str, ids: &[&str]) -> gtk::MenuButton {
    let button = gtk::MenuButton::builder().icon_name("help-about-symbolic").valign(gtk::Align::Center)
        .tooltip_text(tr!("About this feature")).build();
    button.set_has_frame(false);
    button.add_css_class("flat");
    button.add_css_class("gs-info-button");
    button.update_property(&[gtk::accessible::Property::Label(&tr!("About {value1}", value1 = title))]);
    let popover = gtk::Popover::new();
    popover.add_css_class("gs-info-popover");
    button.set_popover(Some(&popover));
    let (title, description) = (title.to_owned(), description.to_owned());
    let ids: Vec<String> = ids.iter().map(|id| id.to_string()).collect();
    // The style goes on the display the button is shown on, once.
    button.connect_realize(|button| style(button));
    button.set_create_popup_func(move |button| {
        let Some(popover) = button.popover() else { return };
        popover.set_child(Some(&content(&popover, &title, &description, &ids)));
    });
    button
}

/// Put `button` right after the title `label`: in its heading row when the
/// label is in a horizontal box, else in a new row in the label's place.
pub fn beside(label: &impl IsA<gtk::Widget>, button: &impl IsA<gtk::Widget>) {
    let label = label.as_ref();
    let parent = label.parent();
    if let Some(row) = parent.as_ref().and_then(|p| p.downcast_ref::<gtk::Box>())
        .filter(|b| b.orientation() == gtk::Orientation::Horizontal) {
        row.insert_child_after(button, Some(label));
        return;
    }
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    row.add_css_class("gs-info-heading");
    if let Some(parent) = parent.as_ref().and_then(|p| p.downcast_ref::<gtk::Box>()) {
        parent.insert_child_after(&row, Some(label));
        parent.remove(label);
    }
    // The label keeps its own top margin; the button follows it.
    button.as_ref().set_margin_top(label.margin_top());
    row.append(label);
    row.append(button);
}

/// The first label under `root` (depth first) whose text is `text`: a title
/// another crate built, to put an info button beside.
pub fn find_label(root: &impl IsA<gtk::Widget>, text: &str) -> Option<gtk::Label> {
    let root = root.as_ref();
    if let Some(label) = root.downcast_ref::<gtk::Label>() {
        if label.text() == text {
            return Some(label.clone());
        }
    }
    let mut child = root.first_child();
    while let Some(widget) = child {
        if let Some(found) = find_label(&widget, text) {
            return Some(found);
        }
        child = widget.next_sibling();
    }
    None
}

/// Every info button under `root`, in widget order (tests).
pub fn info_buttons(root: &impl IsA<gtk::Widget>) -> Vec<gtk::MenuButton> {
    let mut found = Vec::new();
    let mut stack = vec![root.as_ref().clone()];
    while let Some(widget) = stack.pop() {
        if let Some(button) = widget.downcast_ref::<gtk::MenuButton>().filter(|b| b.has_css_class("gs-info-button")) {
            found.push(button.clone());
        }
        let mut children = Vec::new();
        let mut child = widget.first_child();
        while let Some(next) = child {
            child = next.next_sibling();
            children.push(next);
        }
        stack.extend(children.into_iter().rev());
    }
    found
}
