//! GTK checks of the system pages (test_system_ui.py, test_input_ui.py and the
//! workspace controls) in the private headless tessel-wc of
//! `components/settings/tests/headless.sh`. Every file the pages write
//! is a scratch copy; every runner, device list, polling backend and account
//! service is a fake. Under plain `cargo test` it skips itself.
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use std::os::unix::fs::PermissionsExt;

use gs_base::{Host, PageHost, Setting, SettingsPage};
use gtk::prelude::*;
use gtk::{gio, glib};

use gs_system::about_page::{AboutPage, AboutValues, RESTART_COMMAND};
use gs_system::autostart_page::{AppChoice, AutostartOptions, AutostartPage, Runner as AutostartRunner};
use gs_system::accessibility_page::{settings, AccessibilityBackend, AccessibilityPage, INTERFACE};
use gs_system::compat::Result as PyResult;
use gs_system::default_apps_page::{App, DefaultApps, DefaultAppsPage, Done, CATEGORIES};
use gs_system::input_config::{update, InputConfig, Updates};
use gs_system::input_devices::{parse_devices, InputDevice};
use gs_system::input_page::InputControls;
use gs_system::keyboard_config::{Catalog, KeyboardConfig, SystemLayout, SystemSetter};
use gs_system::keyboard_page::{KeyboardPage, OskEmbed};
use gs_system::mouse_polling::{Polling, PollingState};
use gs_system::night_light::NightLightStore;
use gs_system::night_light_page::NightLightPage;
use gs_system::app_shortcuts::AppShortcutStore;
use gs_system::app_shortcuts_ui::{parse_requests, ApprovalWindow, ANSWERED, CLOSED};
use gs_system::shortcuts_model::{ShortcutStore, Shortcuts, TilingBinding};
use gs_system::shortcuts_page::{CheatSheet, RebindDialog, ShortcutsPage};
use gs_system::autostart_page::AppChoice as ShortcutApp;
use gs_system::users_backend::{Account, Accounts};
use gs_system::users_page::{PasswordDialog, UsersPage};
use gs_system::workspace_config::WorkspaceConfig;
use gs_system::workspace_settings::WorkspaceControls;

const RC: &str = r#"<?xml version="1.0"?>
<!-- user comment -->
<labwc_config>
  <core><hdr>no</hdr></core>
  <keyboard>
    <default/>
    <repeatRate>30</repeatRate>
    <keybind key="W-d"><action name="ToggleShowDesktop"/></keybind>
    <keybind key="W-l"><action name="Execute"><command>/home/u/.local/bin/tessel-shell-lock</command></action></keybind>
    <keybind key="A-F4"/>
    <!-- Tessel Tiling keyboard begin -->
    <keybind key="W-t"><action name="Tiling" command="float"/></keybind>
    <!-- Tessel Tiling keyboard end -->
  </keyboard>
  <mouse><default/></mouse>
</labwc_config>
"#;

const INPUT: &str = r#"<?xml version="1.0"?>
<!-- Keep the rest of this file byte for byte. -->
<labwc_config>
  <mouse><default/><context name="Root"><mousebind button="Right" action="Press"/></context></mouse>
  <libinput>
    <!-- Device names and unknown options must survive. -->
    <device category="default"><leftHanded>no</leftHanded></device>
    <device category="non-touch" pointerSpeed="0.2"><accelProfile>flat</accelProfile><futureOption>yes</futureOption></device>
    <device category="touchpad"><tap>yes</tap><scrollMethod>twofinger</scrollMethod></device>
  </libinput>
  <hdrOutputs><output name="DP-2"/></hdrOutputs>
</labwc_config>
"#;

const LAPTOP: &str = "Device:                  SNSL002D:00 2C2F:002D Touchpad
Kernel:                  /dev/input/event6
Capabilities:            pointer gesture
Tap-to-click:            disabled
Tap-and-drag:            enabled
Tap button map:          left/right/middle
Tap drag lock:           disabled
Left-handed:             disabled
Nat.scrolling:           disabled
Middle emulation:        disabled
Scroll methods:          *two-finger edge
Scroll button:           n/a
Click methods:           *button-areas clickfinger
Disable-w-typing:        enabled
Accel profiles:          flat *adaptive custom

Device:                  TPPS/2 Elan TrackPoint
Kernel:                  /dev/input/event4
Capabilities:            pointer
Tap-to-click:            n/a
Scroll methods:          *button
Scroll button:           BTN_MIDDLE
Click methods:           none
Accel profiles:          flat *adaptive custom

Device:                  AT Translated Set 2 keyboard
Kernel:                  /dev/input/event3
Capabilities:            keyboard
Tap-to-click:            n/a
";

fn tiling() -> Vec<TilingBinding> {
    vec![("W-t".into(), "Super + T".into(), "Toggle this window between tiled and floating".into(), "float".into()),
         ("W-1".into(), "Super + 1".into(), "Switch to workspace 1".into(), "workspace 1".into())]
}

fn settle(seconds: f64) {
    let end = Instant::now() + Duration::from_secs_f64(seconds);
    let context = glib::MainContext::default();
    while Instant::now() < end {
        while context.pending() {
            context.iteration(false);
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn wait(condition: impl Fn() -> bool, seconds: f64) -> bool {
    let end = Instant::now() + Duration::from_secs_f64(seconds);
    while Instant::now() < end && !condition() {
        settle(0.02);
    }
    condition()
}

/// The first widget of type `T` under `widget`, depth first.
fn find_widget<T: IsA<gtk::Widget>>(widget: &impl IsA<gtk::Widget>) -> Option<T> {
    let node: &gtk::Widget = widget.upcast_ref();
    if let Some(found) = node.downcast_ref::<T>() {
        return Some(found.clone());
    }
    let mut child = node.first_child();
    while let Some(item) = child {
        if let Some(found) = find_widget::<T>(&item) {
            return Some(found);
        }
        child = item.next_sibling();
    }
    None
}

fn texts(widget: &impl IsA<gtk::Widget>) -> Vec<String> {
    let mut found = Vec::new();
    fn walk(node: &gtk::Widget, found: &mut Vec<String>) {
        if let Some(label) = node.downcast_ref::<gtk::Label>() {
            found.push(label.text().to_string());
        }
        let mut child = node.first_child();
        while let Some(item) = child {
            walk(&item, found);
            child = item.next_sibling();
        }
    }
    walk(widget.upcast_ref(), &mut found);
    found
}

fn read(path: &Path) -> String { std::fs::read_to_string(path).unwrap_or_default() }

struct TestHost {
    window: gtk::ApplicationWindow,
    app: gtk::Application,
}

impl PageHost for TestHost {
    fn show_section(&self, _section: &str) {}
    fn application(&self) -> Option<gtk::Application> { Some(self.app.clone()) }
    fn window(&self) -> gtk::Window { self.window.clone().upcast() }
    fn show_page_error(&self, _section: &str, _error: &str, _title: Option<&str>, _icon: &str) {}
}

struct Base {
    root: PathBuf,
    app: gtk::Application,
    window: gtk::ApplicationWindow,
    host: Host,
    pages: RefCell<Vec<SettingsPage>>,
}

impl Base {
    fn new(app: &gtk::Application, name: &str) -> Base {
        let root = PathBuf::from(std::env::var("TMPDIR").unwrap()).join("ui").join(name);
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        // SAFETY: single-threaded test runner.
        unsafe { std::env::set_var("XDG_STATE_HOME", root.join("state")) };
        let window = gtk::ApplicationWindow::builder().application(app).default_width(860).default_height(900).build();
        window.present();
        let host: Host = Rc::new(TestHost { window: window.clone(), app: app.clone() });
        Base { root, app: app.clone(), window, host, pages: RefCell::new(Vec::new()) }
    }

    fn show(&self, page: SettingsPage) -> SettingsPage {
        self.window.set_child(Some(&page.widget));
        settle(0.1);
        page
    }

    fn keep(&self, page: SettingsPage) { self.pages.borrow_mut().push(page) }
}

impl Drop for Base {
    fn drop(&mut self) {
        for page in self.pages.borrow().iter() {
            page.close();
        }
        self.window.destroy();
        settle(0.05);
    }
}

macro_rules! check {
    ($cond:expr) => { if !$cond { return Err(format!("{}:{}: check failed: {}", file!(), line!(), stringify!($cond))); } };
    ($cond:expr, $($arg:tt)+) => { if !$cond { return Err(format!("{}:{}: {}", file!(), line!(), format!($($arg)+))); } };
}

type Case = fn(&gtk::Application) -> Result<(), String>;

// ---- keyboard ------------------------------------------------------------

fn keyboard_layout_edits_and_repeat_are_saved_to_private_files(app: &gtk::Application) -> Result<(), String> {
    let base = Base::new(app, "keyboard");
    let (rc, env) = (base.root.join("rc.xml"), base.root.join("environment"));
    std::fs::write(&rc, RC).unwrap();
    std::fs::write(&env, "XKB_DEFAULT_LAYOUT=us\nOTHER=1\n").unwrap();
    let reloads = Rc::new(RefCell::new(0));
    let r = reloads.clone();
    let config = KeyboardConfig::new(Some(&rc), Some(&env), Some(Rc::new(move |done: Option<gs_system::labwc_settings::Done>| {
        *r.borrow_mut() += 1;
        if let Some(done) = done { done(true, String::new()) }
    })));
    let catalog = Catalog::new(&[("us", "English (US)"), ("de", "German")], &[("de", &[("nodeadkeys", "German (no dead keys)")])],
                               &[("grp", &[("grp:alt_shift_toggle", "Alt+Shift")]), ("compose", &[("compose:ralt", "Right Alt")]),
                                 ("lv3", &[("lv3:caps_switch", "Caps Lock")]), ("esperanto", &[("esperanto:qwerty", "QWERTY")]),
                                 ("caps", &[("caps:swapescape", "Swap Esc and Caps Lock"), ("caps:escape", "Make Caps Lock an additional Esc")]),
                                 ("ctrl", &[("ctrl:nocaps", "Caps Lock as Ctrl"), ("ctrl:swapcaps", "Swap Ctrl and Caps Lock")])]);
    let osk = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let factory = Box::new(move || Ok(OskEmbed { widget: osk.upcast(), search_targets: vec![("keyboard-layout".into(), gtk::Label::new(None).upcast())],
                                                 close: Box::new(|| {}) }));
    let page = base.show(gs_system::keyboard_page::build_page_with(Some(config), Some(catalog), Some(factory)));
    let c = page.controller::<KeyboardPage>().unwrap();
    check!(page.search_targets.borrow().contains_key("layout"));
    check!(page.search_targets.borrow().contains_key("keyboard-repeat-delay"));
    c.add_layout(("de".into(), "nodeadkeys".into()));
    check!(read(&env).contains("XKB_DEFAULT_LAYOUT=us,de"), "{}", read(&env));
    check!(read(&env).contains("XKB_DEFAULT_VARIANT=,nodeadkeys"));
    check!(texts(&c.layout_list).contains(&"German (no dead keys)".to_string()));
    c.move_layout(1, -1);
    check!(read(&env).contains("XKB_DEFAULT_LAYOUT=de,us"));
    c.switch.set_selected(1);
    c.compose.set_selected(1);
    check!(read(&env).contains("XKB_DEFAULT_OPTIONS=grp:alt_shift_toggle,compose:ralt"), "{}", read(&env));
    c.level3.set_selected(1);
    c.esperanto.set_selected(1);
    check!(read(&env).contains("grp:alt_shift_toggle,compose:ralt,lv3:caps_switch,esperanto:qwerty\n"), "{}", read(&env));
    if let Some(folder) = std::env::var_os("GS_TEST_SHOTS") {
        settle(0.5);
        let _ = std::process::Command::new("grim").arg(Path::new(&folder).join("keyboard-page.png")).status();
    }
    c.level3.set_selected(0);
    c.esperanto.set_selected(0);
    check!(read(&env).contains("XKB_DEFAULT_OPTIONS=grp:alt_shift_toggle,compose:ralt\n"), "{}", read(&env));
    // Caps Lock behavior and Ctrl position (#110): one option each, the others stay.
    check!(page.search_targets.borrow().contains_key("keyboard-caps") && page.search_targets.borrow().contains_key("keyboard-ctrl"));
    let names = |d: &gtk::DropDown| (0..d.model().map_or(0, |m| m.n_items()))
        .map(|i| d.model().unwrap().item(i).and_downcast::<gtk::StringObject>().unwrap().string().to_string()).collect::<Vec<_>>();
    check!(names(&c.caps) == ["Default", "Swap Esc and Caps Lock", "Make Caps Lock an additional Esc"], "{:?}", names(&c.caps));
    check!(names(&c.ctrl) == ["Default", "Caps Lock as Ctrl", "Swap Ctrl and Caps Lock"], "{:?}", names(&c.ctrl));
    check!(c.caps.selected() == 0 && c.ctrl.selected() == 0);
    c.caps.set_selected(1);
    check!(read(&env).contains("XKB_DEFAULT_OPTIONS=grp:alt_shift_toggle,compose:ralt,caps:swapescape\n"), "{}", read(&env));
    c.ctrl.set_selected(2);
    check!(read(&env).contains("XKB_DEFAULT_OPTIONS=grp:alt_shift_toggle,compose:ralt,caps:swapescape,ctrl:swapcaps\n"), "{}", read(&env));
    c.caps.set_selected(2);
    check!(read(&env).contains("XKB_DEFAULT_OPTIONS=grp:alt_shift_toggle,compose:ralt,ctrl:swapcaps,caps:escape\n"), "{}", read(&env));
    c.switch.set_selected(0);
    check!(read(&env).contains("XKB_DEFAULT_OPTIONS=compose:ralt,ctrl:swapcaps,caps:escape\n"), "{}", read(&env));
    c.switch.set_selected(1);
    c.caps.set_selected(0);
    c.ctrl.set_selected(0);
    check!(read(&env).contains("XKB_DEFAULT_OPTIONS=compose:ralt,grp:alt_shift_toggle\n"), "{}", read(&env));
    c.delay.set_value(300.0);
    check!(wait(|| read(&rc).contains("<repeatDelay>300</repeatDelay>"), 3.0));
    c.remove_layout(0);
    check!(read(&env).contains("XKB_DEFAULT_LAYOUT=us\n"));
    check!(read(&env).contains("OTHER=1"));
    check!(*reloads.borrow() > 0);
    check!(c.status.text().contains("Saved"));
    base.keep(page);
    Ok(())
}

/// Layout changes also go to the system layout, through a fake setter here
/// (never localed): one request at a time, the latest change last, key
/// repeat never, and a refusal is shown.
fn keyboard_layout_changes_also_set_the_system_layout(app: &gtk::Application) -> Result<(), String> {
    type Pending = Box<dyn FnOnce(std::result::Result<(), String>)>;
    let base = Base::new(app, "keyboard-system");
    let (rc, env) = (base.root.join("rc.xml"), base.root.join("environment"));
    std::fs::write(&rc, RC).unwrap();
    std::fs::write(&env, "XKB_DEFAULT_LAYOUT=us\n").unwrap();
    let sent: Rc<RefCell<Vec<SystemLayout>>> = Rc::default();
    let pending: Rc<RefCell<Option<Pending>>> = Rc::default();
    let (s, p) = (sent.clone(), pending.clone());
    let setter: SystemSetter = Rc::new(move |layout, done| {
        s.borrow_mut().push(layout);
        *p.borrow_mut() = Some(done);
    });
    let config = KeyboardConfig::new(Some(&rc), Some(&env), Some(Rc::new(|done: Option<gs_system::labwc_settings::Done>| {
        if let Some(done) = done { done(true, String::new()) }
    }))).with_system(setter);
    let catalog = Catalog::new(&[("us", "English (US)"), ("de", "German"), ("fr", "French")], &[("de", &[("nodeadkeys", "German (no dead keys)")])],
                               &[("grp", &[("grp:alt_shift_toggle", "Alt+Shift")])]);
    let factory: gs_system::keyboard_page::OskFactory = Box::new(|| Err("none".to_owned()));
    let page = base.show(gs_system::keyboard_page::build_page_with(Some(config), Some(catalog), Some(factory)));
    let c = page.controller::<KeyboardPage>().unwrap();
    let layout = |l: &str, v: &str, o: &str| SystemLayout { layout: l.into(), variant: v.into(), options: o.into() };
    c.add_layout(("de".into(), "nodeadkeys".into()));
    check!(*sent.borrow() == [layout("us,de", ",nodeadkeys", "")], "{:?}", sent.borrow());
    // While that one waits, two more changes: only the latest follows it.
    c.add_layout(("fr".into(), String::new()));
    c.switch.set_selected(1);
    check!(sent.borrow().len() == 1);
    check!(read(&env).contains("XKB_DEFAULT_OPTIONS=grp:alt_shift_toggle"), "{}", read(&env));
    let done = pending.borrow_mut().take().unwrap();
    done(Ok(()));
    check!(*sent.borrow().last().unwrap() == layout("us,de,fr", ",nodeadkeys,", "grp:alt_shift_toggle"), "{:?}", sent.borrow());
    check!(sent.borrow().len() == 2);
    let done = pending.borrow_mut().take().unwrap();
    done(Ok(()));
    check!(c.status.text().contains("Saved"), "{}", c.status.text());
    // Key repeat stays the user's own.
    c.delay.set_value(300.0);
    check!(wait(|| read(&rc).contains("<repeatDelay>300</repeatDelay>"), 3.0));
    check!(sent.borrow().len() == 2);
    // A refusal (a cancelled password prompt) is shown; the user's files keep the change.
    c.remove_layout(2);
    let done = pending.borrow_mut().take().unwrap();
    done(Err("Authentication was cancelled".into()));
    check!(c.status.text().contains("login screen") && c.status.text().contains("cancelled"), "{}", c.status.text());
    check!(read(&env).contains("XKB_DEFAULT_LAYOUT=us,de\n"), "{}", read(&env));
    base.keep(page);
    Ok(())
}

/// A hand-written XKB_DEFAULT_OPTIONS (#110) shows in the Caps Lock and Ctrl
/// dropdowns, an option missing from the catalog too, and opening the page
/// rewrites nothing.
fn keyboard_existing_caps_and_ctrl_options_are_picked_up(app: &gtk::Application) -> Result<(), String> {
    let base = Base::new(app, "keyboard-caps");
    let (rc, env) = (base.root.join("rc.xml"), base.root.join("environment"));
    std::fs::write(&rc, RC).unwrap();
    let written = "XKB_DEFAULT_LAYOUT=us\nXKB_DEFAULT_OPTIONS=terminate:ctrl_alt_bksp,caps:swapescape,ctrl:lctrl_meta\n";
    std::fs::write(&env, written).unwrap();
    let config = KeyboardConfig::new(Some(&rc), Some(&env), Some(Rc::new(|done: Option<gs_system::labwc_settings::Done>| {
        if let Some(done) = done { done(true, String::new()) }
    })));
    let catalog = Catalog::new(&[("us", "English (US)")], &[],
                               &[("caps", &[("caps:escape", "Make Caps Lock an additional Esc"), ("caps:swapescape", "Swap Esc and Caps Lock")]),
                                 ("ctrl", &[("ctrl:nocaps", "Caps Lock as Ctrl")])]);
    let factory: gs_system::keyboard_page::OskFactory = Box::new(|| Err("none".to_owned()));
    let page = base.show(gs_system::keyboard_page::build_page_with(Some(config), Some(catalog), Some(factory)));
    let c = page.controller::<KeyboardPage>().unwrap();
    check!(c.caps.selected() == 2, "caps:swapescape is selected, got {}", c.caps.selected());
    let ctrl = c.ctrl_options.borrow().clone();
    check!(ctrl.last().map(|(v, _)| v.as_str()) == Some("ctrl:lctrl_meta") && c.ctrl.selected() as usize == ctrl.len() - 1, "{ctrl:?}");
    check!(read(&env) == written, "opening the page rewrote {}", read(&env));
    c.caps.set_selected(0);
    check!(read(&env).contains("XKB_DEFAULT_OPTIONS=terminate:ctrl_alt_bksp,ctrl:lctrl_meta\n"), "{}", read(&env));
    c.ctrl.set_selected(1);
    check!(read(&env).contains("XKB_DEFAULT_OPTIONS=terminate:ctrl_alt_bksp,ctrl:nocaps\n"), "{}", read(&env));
    base.keep(page);
    Ok(())
}

fn keyboard_numlock_switch_reflects_and_writes_rc(app: &gtk::Application) -> Result<(), String> {
    let base = Base::new(app, "numlock");
    let (rc, env) = (base.root.join("rc.xml"), base.root.join("environment"));
    let reloads = Rc::new(RefCell::new(0));
    let open = |text: &str| {
        std::fs::write(&rc, text).unwrap();
        let r = reloads.clone();
        let config = KeyboardConfig::new(Some(&rc), Some(&env), Some(Rc::new(move |done: Option<gs_system::labwc_settings::Done>| {
            *r.borrow_mut() += 1;
            if let Some(done) = done { done(true, String::new()) }
        })));
        let factory: gs_system::keyboard_page::OskFactory = Box::new(|| Err("none".to_owned()));
        base.show(gs_system::keyboard_page::build_page_with(Some(config), Some(Catalog::default()), Some(factory)))
    };
    let off = RC.replace("  <keyboard>\n", "  <keyboard>\n    <numlock>off</numlock>\n");
    let page = open(&off);
    let c = page.controller::<KeyboardPage>().unwrap();
    check!(page.search_targets.borrow().contains_key("keyboard-numlock"));
    check!(!c.numlock.is_active(), "off in the file shows off");
    check!(*reloads.borrow() == 0, "opening the page writes nothing");
    c.numlock.set_active(true);
    check!(read(&rc) == off.replace("<numlock>off</numlock>", "<numlock>on</numlock>"), "{}", read(&rc));
    check!(*reloads.borrow() == 1);
    check!(c.status.text().contains("Saved"));
    c.numlock.set_active(false);
    check!(read(&rc) == off, "{}", read(&rc));
    check!(*reloads.borrow() == 2);
    check!(!env.exists(), "Num Lock does not touch the environment file");
    page.close();
    let page = open(RC);
    let c = page.controller::<KeyboardPage>().unwrap();
    check!(c.numlock.is_active(), "missing shows on (session startup adds it)");
    check!(read(&rc) == RC && *reloads.borrow() == 2);
    c.numlock.set_active(false);
    check!(read(&rc).contains("<keyboard>\n    <numlock>off</numlock>\n    <default/>"), "{}", read(&rc));
    check!(*reloads.borrow() == 3);
    base.keep(page);
    Ok(())
}

// ---- shortcuts -------------------------------------------------------------

fn store(rc: &Path) -> Rc<dyn Shortcuts> {
    let mut store = ShortcutStore::new(Some(rc), Some(Rc::new(|done: Option<gs_system::labwc_settings::Done>| {
        if let Some(done) = done { done(true, String::new()) }
    })));
    store.tiling = Some(tiling());
    let folder = rc.parent().unwrap().to_path_buf();
    store.tiling_dirs = Some((folder.join("tiling-state"), folder.join("tiling-config")));
    Rc::new(store)
}

/// Issue #53: every row can be changed, tessel-wc defaults and tiling shortcuts included.
fn shortcuts_every_shortcut_can_be_changed(app: &gtk::Application) -> Result<(), String> {
    let base = Base::new(app, "shortcuts-every");
    let rc = base.root.join("rc.xml");
    std::fs::write(&rc, RC).unwrap();
    let page = base.show(gs_system::shortcuts_page::build_page_with(Some(store(&rc))));
    let c = page.controller::<ShortcutsPage>().unwrap();
    check!(!c.shortcuts.borrow().is_empty() && c.shortcuts.borrow().iter().all(|s| s.editable()),
           "{:?}", c.shortcuts.borrow().iter().filter(|s| !s.editable()).map(|s| s.key.clone()).collect::<Vec<_>>());
    // A tiling shortcut: into the block now and the tiling preferences for later.
    let float = c.shortcuts.borrow().iter().find(|s| s.key == "W-t").cloned().ok_or("no W-t")?;
    let dialog = RebindDialog::new(Some(base.window.upcast_ref()), &float, &c.shortcuts.borrow(), c.apply_callback());
    check!(dialog.check("W-y").0, "{}", dialog.check("W-y").1);
    dialog.set("W-y", false);
    dialog.apply_key();
    settle(0.05);
    check!(read(&rc).contains("<keybind key=\"W-y\"><action name=\"Tiling\" command=\"float\"/>"), "{}", read(&rc));
    check!(read(&base.root.join("tiling-config/config.json")).contains("\"keys\": {\"W-t\": \"W-y\"}"),
           "{}", read(&base.root.join("tiling-config/config.json")));
    check!(c.status.text().contains("Shortcut changed to"), "{}", c.status.text());
    // A tessel-wc default: moved, its old key turned off.
    let maximize = c.shortcuts.borrow().iter().find(|s| s.key == "W-a").cloned().ok_or("no W-a")?;
    check!(maximize.source == "default");
    let dialog = RebindDialog::new(Some(base.window.upcast_ref()), &maximize, &c.shortcuts.borrow(), c.apply_callback());
    dialog.set("W-S-a", false);
    dialog.apply_key();
    settle(0.05);
    let text = read(&rc);
    check!(text.contains("<default/>\n    <!-- Tessel changed defaults begin -->\n    <keybind key=\"W-a\"/>\n    \
                          <keybind key=\"W-S-a\" tesselDefault=\"W-a\"><action name=\"ToggleMaximize\"/></keybind>"), "{text}");
    let moved = c.shortcuts.borrow().iter().find(|s| s.key == "W-S-a").cloned().ok_or("no W-S-a")?;
    check!(moved.changed() && !c.shortcuts.borrow().iter().any(|s| s.key == "W-a"));
    check!(c.reset_all.is_sensitive());
    base.keep(page);
    Ok(())
}

/// Issue #53 in the private tessel-wc: a shortcut moved away from a key that a
/// tessel-wc default also has left that default running there (Super+A still
/// maximized); now the old key does nothing and the new one works, and a
/// tessel-wc default itself can move.
fn shortcut_remaps_take_effect_in_the_private_compositor(app: &gtk::Application) -> Result<(), String> {
    let _keyboard = Keyboard::plug();
    let base = Base::new(app, "remap-wc");
    base.window.set_title(Some("Remap target"));
    let markers = base.root.join("fired");
    std::fs::create_dir_all(&markers).unwrap();
    let compositor = Compositor::private()?;
    check!(wait(|| base.window.is_active(), 3.0), "the window never became active");
    let own = |key: &str| format!("<keybind key=\"{key}\"><action name=\"Execute\"><command>touch {}</command></action></keybind>",
                                  markers.join("own").display());
    let rc = |binds: &str| format!("<?xml version=\"1.0\"?>\n<labwc_config>\n  <keyboard>\n    <default/>\n    {binds}\n  </keyboard>\n</labwc_config>\n");
    let maximized = |want: bool| wait(|| base.window.is_maximized() == want, 1.5);
    let tap = |key: &str| {
        focus_title("Remap target");
        settle(0.1);
        press(&["logo"], key);
        settle(0.4);
    };
    // Shipped: Super+A runs the user's command (it replaces tessel-wc's Maximize there).
    compositor.load(&rc(&own("W-a")));
    tap("a");
    check!(fired(&markers) == ["own"] && !base.window.is_maximized(), "Super+A should run the user's command");
    // What Settings wrote before: only the key changed. Super+A maximizes again (the bug).
    compositor.load(&rc(&own("W-x")));
    tap("a");
    check!(maximized(true), "expected the old behaviour: tessel-wc's default came back on Super+A");
    tap("a");
    check!(maximized(false));
    fired(&markers);
    // Now through Settings: the old key stays dead.
    compositor.load(&rc(&own("W-a")));
    let pid = std::env::var("TESSEL_WC_PID").unwrap().parse::<i32>().unwrap();
    let mut store = ShortcutStore::new(Some(&compositor.rc), Some(Rc::new(move |done: Option<gs_system::labwc_settings::Done>| {
        // SAFETY: plain kill(2) on the private compositor (Compositor::private checked it).
        unsafe { libc::kill(pid, libc::SIGHUP) };
        settle(0.6);
        if let Some(done) = done { done(true, String::new()) }
    })));
    store.tiling = Some(tiling());
    store.tiling_dirs = Some((base.root.join("tiling-state"), base.root.join("tiling-config")));
    let command = store.load().map_err(|e| e.to_string())?.into_iter().find(|s| s.key == "W-a" && s.source == "user").ok_or("no W-a")?;
    store.rebind(&command, "W-x", None).map_err(|e| e.to_string())?;
    tap("a");
    check!(!maximized(true) && fired(&markers).is_empty(), "Super+A still does something:\n{}", read(&compositor.rc));
    tap("x");
    check!(fired(&markers) == ["own"], "Super+X should run the command");
    // A tessel-wc default moved to another key.
    compositor.load(&rc(""));
    let maximize = store.load().map_err(|e| e.to_string())?.into_iter().find(|s| s.key == "W-a").ok_or("no default W-a")?;
    check!(maximize.source == "default", "{maximize:?}");
    tap("a");
    check!(maximized(true), "Super+A should maximize before the change");
    tap("a");
    check!(maximized(false));
    store.rebind(&maximize, "W-y", None).map_err(|e| e.to_string())?;
    tap("a");
    check!(!maximized(true), "Super+A still maximizes:\n{}", read(&compositor.rc));
    tap("y");
    check!(maximized(true), "Super+Y should maximize:\n{}", read(&compositor.rc));
    tap("y");
    check!(maximized(false));
    // Reset: Super+A maximizes again and rc.xml is as before.
    let moved = store.load().map_err(|e| e.to_string())?.into_iter().find(|s| s.key == "W-y").ok_or("no W-y")?;
    check!(store.reset(&moved, None).map_err(|e| e.to_string())?.is_none());
    check!(read(&compositor.rc) == rc(""), "{}", read(&compositor.rc));
    tap("a");
    check!(maximized(true), "Super+A should maximize after the reset");
    drop(compositor);
    Ok(())
}

fn shortcuts_listing_search_conflicts_and_rebinding(app: &gtk::Application) -> Result<(), String> {
    let base = Base::new(app, "shortcuts");
    let rc = base.root.join("rc.xml");
    std::fs::write(&rc, RC).unwrap();
    let page = base.show(gs_system::shortcuts_page::build_page_with(Some(store(&rc))));
    let c = page.controller::<ShortcutsPage>().unwrap();
    check!(texts(&c.container).contains(&"Lock screen".to_string()));
    check!(page.search_targets.borrow().contains_key("search"));
    c.search.set_text("lock");
    settle(0.4);
    let visible: Vec<String> = c.list.borrow().as_ref().unwrap().visible().iter().map(|s| s.key.clone()).collect();
    check!(visible == ["W-l"], "{visible:?}");
    let lock = c.list.borrow().as_ref().unwrap().visible()[0].clone();
    let dialog = RebindDialog::new(Some(base.window.upcast_ref()), &lock, &c.shortcuts.borrow(), c.apply_callback());
    check!(!dialog.check("W-t").0);
    check!(dialog.check("W-t").1.contains("Toggle this window"));
    check!(dialog.check("W-a").0);
    check!(!dialog.check("W-l").0);
    dialog.set("W-C-l", false);
    check!(dialog.save.is_sensitive());
    check!(dialog.entry.text() == "W-C-l");
    dialog.apply_key();
    settle(0.05);
    check!(read(&rc).contains("key=\"W-C-l\""));
    check!(c.shortcuts.borrow().iter().any(|s| s.key == "W-C-l"));
    check!(c.status.text().contains("Shortcut changed to"), "{}", c.status.text());
    base.keep(page);
    Ok(())
}

/// Issue #48: a search with no result hid every group, and later searches (or
/// clearing the box) left the list blank until the page was left.
fn shortcuts_search_recovers_after_no_results(app: &gtk::Application) -> Result<(), String> {
    let base = Base::new(app, "shortcuts-empty");
    let rc = base.root.join("rc.xml");
    std::fs::write(&rc, RC).unwrap();
    let page = base.show(gs_system::shortcuts_page::build_page_with(Some(store(&rc))));
    let c = page.controller::<ShortcutsPage>().unwrap();
    let total = c.list.borrow().as_ref().unwrap().rows.borrow().len();
    // `visible()` counts rows whose whole parent chain is shown, as the user sees them.
    let shown = || c.list.borrow().as_ref().unwrap().visible().iter().map(|s| s.key.clone()).collect::<Vec<_>>();
    let cards = || c.list.borrow().as_ref().unwrap().groups.borrow().iter().filter(|(_, h, card)| h.is_visible() && card.is_visible()).count();
    let groups = c.list.borrow().as_ref().unwrap().groups.borrow().len();
    check!(total > 2 && groups > 1 && shown().len() == total && !c.empty.is_visible());
    for (query, expected) in [("zzzz-no-such-shortcut", vec![]), ("lock", vec!["W-l"]), ("zzzz", vec![]), ("show the desktop", vec!["W-d"]),
                              ("lock", vec!["W-l"])] {
        c.search.set_text(query);
        check!(wait(|| shown() == expected, 2.0), "{query:?}: {:?}", shown());
        check!(c.empty.is_visible() == expected.is_empty(), "{query:?}: empty label {}", c.empty.is_visible());
        check!(cards() == expected.len(), "{query:?}: {} cards shown", cards());
    }
    // Clearing the search, also straight after a query with no result, brings every shortcut back.
    for query in ["zzzz", "lock"] {
        c.search.set_text(query);
        settle(0.3);
        c.search.set_text("");
        check!(wait(|| shown().len() == total, 2.0), "cleared after {query:?}: {} of {total}", shown().len());
        check!(cards() == groups && !c.empty.is_visible(), "cleared after {query:?}: {} of {groups} cards", cards());
    }
    base.keep(page);
    Ok(())
}

fn shortcuts_add_custom_shortcuts_through_the_dialog(app: &gtk::Application) -> Result<(), String> {
    let base = Base::new(app, "shortcuts-custom");
    let rc = base.root.join("rc.xml");
    std::fs::write(&rc, RC).unwrap();
    let page = base.show(gs_system::shortcuts_page::build_page_with(Some(store(&rc))));
    let c = page.controller::<ShortcutsPage>().unwrap();
    check!(page.search_targets.borrow().contains_key("shortcuts-custom"));
    check!(c.add.label().as_deref() == Some("Add Shortcut…"));
    *c.applications.borrow_mut() = Rc::new(|| vec![
        ShortcutApp { id: "org.example.Browser.desktop".into(), name: "Example Browser".into(), icon: None, path: PathBuf::new() },
        ShortcutApp { id: "org.example.Mail.desktop".into(), name: "Example Mail".into(), icon: None, path: PathBuf::new() },
    ]);
    // An application, chosen from the list.
    c.add.emit_clicked();
    settle(0.1);
    let dialog = c.add_dialog.borrow().clone().ok_or("no add dialog")?;
    check!(dialog.window.is_visible() && dialog.window.title().as_deref() == Some("Add Shortcut"));
    check!(!dialog.submit() && dialog.message.text() == "Enter a name.", "{}", dialog.message.text());
    dialog.choose.emit_clicked();
    settle(0.1);
    let chooser = dialog.chooser.borrow().clone().ok_or("no chooser")?;
    check!(chooser.add_button.label().as_deref() == Some("Choose"));
    chooser.choose(chooser.row_of("org.example.Browser.desktop"));
    settle(0.05);
    check!(dialog.name.text() == "Example Browser" && dialog.command.text() == "gtk4-launch org.example.Browser.desktop",
           "{} / {}", dialog.name.text(), dialog.command.text());
    check!(!dialog.submit() && dialog.message.text() == "Press a key combination.", "{}", dialog.message.text());
    // The key, captured by the usual dialog: a key in use is refused there.
    dialog.set_key.emit_clicked();
    settle(0.1);
    let capture = dialog.rebind.borrow().clone().ok_or("no key dialog")?;
    check!(texts(&capture.window).iter().any(|t| t.contains("“Example Browser”")), "{:?}", texts(&capture.window));
    capture.set("W-l", false);
    check!(!capture.save.is_sensitive() && capture.message.text().starts_with("Already used by"), "{}", capture.message.text());
    capture.set("W-b", false);
    check!(capture.save.is_sensitive());
    capture.apply_key();
    settle(0.05);
    check!(*dialog.key.borrow() == "W-b" && dialog.message.text() == "This shortcut is available.", "{}", dialog.message.text());
    check!(texts(&dialog.preview) == ["Super", "B"], "{:?}", texts(&dialog.preview));
    check!(dialog.submit());
    settle(0.1);
    check!(!dialog.window.is_visible());
    let browser_row = "\n    <!-- Tessel custom shortcuts begin -->\n    <keybind key=\"W-b\" tesselName=\"Example Browser\"><action name=\"Execute\" \
                       command=\"gtk4-launch org.example.Browser.desktop\"/></keybind>\n    <!-- Tessel custom shortcuts end -->";
    let expected = RC.replace("<!-- Tessel Tiling keyboard end -->", &format!("<!-- Tessel Tiling keyboard end -->{browser_row}"));
    check!(read(&rc) == expected, "{}", read(&rc));
    check!(c.status.text() == "Shortcut “Example Browser” added.", "{}", c.status.text());
    let shown = texts(&c.container);
    check!(shown.contains(&"Custom".to_string()) && shown.contains(&"Example Browser".to_string()), "{shown:?}");
    let browser = c.shortcuts.borrow().iter().find(|s| s.key == "W-b").cloned().ok_or("not listed")?;
    check!(browser.group == "Custom" && browser.custom() && browser.editable());
    // A typed command, with characters XML needs escaped; a taken key is refused.
    let dialog = c.open_add();
    settle(0.05);
    dialog.name.set_text("Notes & <more> \"now\"");
    dialog.command.set_text("sh -c 'echo \"x\" > \"$HOME/notes\"'");
    dialog.set("W-b");
    check!(dialog.message.text().starts_with("Already used by “Example Browser”"), "{}", dialog.message.text());
    check!(!dialog.submit());
    dialog.set("W-t");
    check!(!dialog.submit() && dialog.message.text().contains("Toggle this window"), "{}", dialog.message.text());
    dialog.set("C-A-n");
    check!(dialog.submit());
    settle(0.05);
    let text = read(&rc);
    check!(text.contains("<keybind key=\"C-A-n\" tesselName='Notes &amp; &lt;more&gt; \"now\"'><action name=\"Execute\" \
                          command=\"sh -c 'echo &quot;x&quot; &gt; &quot;$HOME/notes&quot;'\"/></keybind>\n    <!-- Tessel custom shortcuts end -->"), "{text}");
    let notes = c.shortcuts.borrow().iter().find(|s| s.key == "C-A-n").cloned().ok_or("notes not listed")?;
    check!(notes.name == "Notes & <more> \"now\"" && notes.group == "Custom");
    // Its key changes like any of the user's shortcuts.
    c.rebind(&notes, "W-n");
    settle(0.05);
    check!(read(&rc).contains("<keybind key=\"W-n\" tesselName='Notes"));
    // The cheat sheet lists them too, without buttons.
    let sheet = CheatSheet::with_store(&base.app, Some(store(&rc)));
    sheet.present();
    settle(0.1);
    check!(texts(&sheet.window()).contains(&"Example Browser".to_string()));
    sheet.close();
    // Removed after confirmation; Cancel first keeps it. Both gone: the file as it was.
    let removes = || c.list.borrow().as_ref().unwrap().removes.borrow().clone();
    check!(removes().len() == 2, "{}", removes().len());
    let answers = Rc::new(RefCell::new(vec![0, 1, 1]));
    let titles = Rc::new(RefCell::new(Vec::<String>::new()));
    let (a, t) = (answers.clone(), titles.clone());
    gs_base::style::set_chooser(Some(Rc::new(move |message, _detail, _b, callback, _default, _cancel| {
        t.borrow_mut().push(message.to_owned());
        let answer = a.borrow_mut().remove(0);
        callback(Some(answer));
    })));
    let result = (|| {
        let (button, _) = removes().into_iter().find(|(_, s)| s.key == "W-n").unwrap();
        button.emit_clicked();
        settle(0.05);
        check!(read(&rc).contains("W-n"));
        button.emit_clicked();
        settle(0.05);
        check!(!read(&rc).contains("W-n") && read(&rc) == expected, "{}", read(&rc));
        check!(c.status.text() == "Shortcut “Notes & <more> \"now\"” removed.", "{}", c.status.text());
        let (button, _) = removes().into_iter().find(|(_, s)| s.key == "W-b").unwrap();
        button.emit_clicked();
        settle(0.05);
        check!(read(&rc) == RC, "{}", read(&rc));
        check!(titles.borrow()[0] == "Remove the shortcut “Notes & <more> \"now\"”?", "{:?}", titles.borrow());
        check!(removes().is_empty() && !texts(&c.container).contains(&"Custom".to_string()));
        Ok(())
    })();
    gs_base::style::set_chooser(None);
    base.keep(page);
    result
}

/// "Move window to another monitor" (BaronCAD's request): the shipped keys are
/// listed in the Windows group and found by a search, and the add dialog binds
/// the action to a direction or to a connected monitor.
fn shortcuts_move_window_to_another_monitor(app: &gtk::Application) -> Result<(), String> {
    let base = Base::new(app, "shortcuts-monitor");
    let rc = base.root.join("rc.xml");
    std::fs::write(&rc, RC).unwrap();
    let mut store = ShortcutStore::new(Some(&rc), Some(Rc::new(|done: Option<gs_system::labwc_settings::Done>| {
        if let Some(done) = done { done(true, String::new()) }
    })));
    store.tiling = Some(tiling());
    store.tiling_dirs = Some((base.root.join("tiling-state"), base.root.join("tiling-config")));
    // tessel-wc's defaults as this tree ships them (the installed documentation may be older).
    store.defaults = Some(gs_system::shortcuts_model::default_keybinds_from(
        Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../wc/docs/rc.xml.all"))));
    let store: Rc<dyn Shortcuts> = Rc::new(store);
    let page = base.show(gs_system::shortcuts_page::build_page_with(Some(store.clone())));
    let c = page.controller::<ShortcutsPage>().unwrap();
    let listed = |key: &str| c.shortcuts.borrow().iter().find(|s| s.key == key).cloned();
    for (key, text) in [("W-C-S-Left", "Move window to the monitor on the left"), ("W-C-S-Right", "Move window to the monitor on the right"),
                        ("W-C-S-Up", "Move window to the monitor above"), ("W-C-S-Down", "Move window to the monitor below")] {
        let item = listed(key).ok_or(format!("{key} is not listed"))?;
        check!(item.group == "Windows" && item.source == "default" && item.translated() == text && item.editable() && item.active, "{item:?}");
    }
    let windows_card = |text: &str| c.list.borrow().as_ref().unwrap().groups.borrow().iter()
        .any(|(group, _, card)| *group == "Windows" && texts(card).contains(&text.to_string()));
    check!(windows_card("Move window to the monitor on the left"), "{:?}", texts(&c.container));
    // Found by the page's search.
    let shown = || c.list.borrow().as_ref().unwrap().visible().iter().map(|s| s.key.clone()).collect::<Vec<_>>();
    for query in ["monitor", "move window to another", "Super Ctrl Shift Right"] {
        c.search.set_text(query);
        let expected: &[&str] = if query.contains("Right") { &["W-C-S-Right"] } else { &["W-C-S-Down", "W-C-S-Left", "W-C-S-Right", "W-C-S-Up"] };
        check!(wait(|| { let mut keys = shown(); keys.sort(); keys == expected }, 2.0), "{query:?}: {:?}", shown());
    }
    c.search.set_text("");
    settle(0.2);
    // The add dialog: a direction.
    let dialog = c.open_add();
    settle(0.05);
    check!(dialog.kind.selected() == 0 && dialog.command_part.is_visible() && !dialog.monitor_part.is_visible());
    dialog.kind.set_selected(1);
    settle(0.05);
    check!(!dialog.command_part.is_visible() && dialog.monitor_part.is_visible());
    let labels: Vec<String> = dialog.targets.iter().map(|t| t.2.clone()).collect();
    check!(labels[..6] == ["Move window to the monitor on the left", "Move window to the monitor on the right", "Move window to the monitor above",
                           "Move window to the monitor below", "Move window to the next monitor", "Move window to the previous monitor"], "{labels:?}");
    // Then each connected monitor by its connector (the private compositor's output).
    let headless = dialog.targets.iter().position(|t| t.1 == "HEADLESS-1").ok_or(format!("no HEADLESS-1 in {:?}", dialog.targets))?;
    check!(dialog.targets[headless].2.starts_with("Move window to monitor HEADLESS-1"), "{:?}", dialog.targets[headless]);
    dialog.monitor.set_selected(2);
    dialog.set("W-l");
    check!(dialog.message.text().starts_with("Already used by “Lock screen”"), "{}", dialog.message.text());
    check!(!dialog.submit());
    dialog.set("W-C-S-Left");
    check!(dialog.message.text() == "Replaces the default shortcut “Move window to the monitor on the left”.", "{}", dialog.message.text());
    dialog.set_key.emit_clicked();
    settle(0.1);
    let capture = dialog.rebind.borrow().clone().ok_or("no key dialog")?;
    check!(texts(&capture.window).iter().any(|t| t.contains("“Move window to the monitor above”")), "{:?}", texts(&capture.window));
    capture.set("W-C-S-7", false);
    capture.apply_key();
    settle(0.05);
    check!(dialog.message.text() == "This shortcut is available.", "{}", dialog.message.text());
    check!(dialog.submit());
    settle(0.1);
    let row = "<keybind key=\"W-C-S-7\"><action name=\"MoveToOutput\" direction=\"up\" wrap=\"yes\"/></keybind>";
    check!(read(&rc) == RC.replace("<!-- Tessel Tiling keyboard end -->", &format!("<!-- Tessel Tiling keyboard end -->\n    \
                                   <!-- Tessel custom shortcuts begin -->\n    {row}\n    <!-- Tessel custom shortcuts end -->")), "{}", read(&rc));
    check!(c.status.text() == "Shortcut “Move window to the monitor above” added.", "{}", c.status.text());
    let up = listed("W-C-S-7").ok_or("W-C-S-7 is not listed")?;
    check!(up.group == "Windows" && up.custom() && up.editable() && windows_card("Move window to the monitor above"), "{up:?}");
    check!(c.list.borrow().as_ref().unwrap().removes.borrow().iter().any(|(_, s)| s.key == "W-C-S-7"));
    // A monitor by name.
    let dialog = c.open_add();
    settle(0.05);
    dialog.kind.set_selected(1);
    let headless = dialog.targets.iter().position(|t| t.1 == "HEADLESS-1").ok_or("no HEADLESS-1")?;
    dialog.monitor.set_selected(headless as u32);
    dialog.set("W-C-S-1");
    check!(dialog.submit());
    settle(0.1);
    check!(read(&rc).contains("<keybind key=\"W-C-S-1\"><action name=\"MoveToOutput\" output=\"HEADLESS-1\"/></keybind>"), "{}", read(&rc));
    check!(listed("W-C-S-1").is_some_and(|s| s.translated() == "Move window to monitor HEADLESS-1" && s.group == "Windows"));
    // The next monitor (issue #115): by connector name, wrapping; no key is shipped for it.
    let dialog = c.open_add();
    settle(0.05);
    dialog.kind.set_selected(1);
    let next = dialog.targets.iter().position(|t| t.0 == "next").ok_or("no next monitor")?;
    dialog.monitor.set_selected(next as u32);
    check!(dialog.monitor_action() == gs_system::labwc_settings::Action::new("MoveToOutput", &[("direction", "next")]));
    dialog.set("W-C-S-2");
    check!(dialog.submit());
    settle(0.1);
    check!(read(&rc).contains("<keybind key=\"W-C-S-2\"><action name=\"MoveToOutput\" direction=\"next\"/></keybind>"), "{}", read(&rc));
    check!(listed("W-C-S-2").is_some_and(|s| s.translated() == "Move window to the next monitor" && s.group == "Windows" && s.custom()));
    // The cheat sheet lists them in the Windows column.
    let sheet = CheatSheet::with_store(&base.app, Some(store.clone()));
    sheet.present();
    settle(0.1);
    let sheet_texts = texts(&sheet.window());
    check!(sheet_texts.contains(&"Move window to the monitor above".to_string())
           && sheet_texts.contains(&"Move window to the monitor on the right".to_string()), "{sheet_texts:?}");
    sheet.close();
    base.keep(page);
    Ok(())
}

/// An rc.xml as tessel-configure-session writes it, plus a keybind of the user's own.
fn suite_rc() -> String {
    use tessel_core::session_keys::{keybindings, BLOCK_BEGIN, BLOCK_END};
    let mut lines = vec![format!("{BLOCK_BEGIN}: generated by tessel-configure-session."),
                         "     Keys changed in Global Settings are kept on reinstall. -->".to_owned()];
    for (key, name, attribute, value) in keybindings() {
        lines.push(format!("<keybind key=\"{key}\"><action name=\"{name}\" {attribute}={}/></keybind>",
                           gs_system::labwc_settings::quoteattr(&value)));
    }
    lines.push(BLOCK_END.to_owned());
    format!("<?xml version=\"1.0\"?>\n<labwc_config>\n  <keyboard>\n    <default/>\n    {}\n    \
             <keybind key=\"W-x\"><action name=\"Execute\" command=\"foo\"/></keybind>\n  </keyboard>\n</labwc_config>\n",
            lines.join("\n    "))
}

fn rekey(text: &str, key: &str, new_key: &str) -> String {
    text.replacen(&format!("<keybind key=\"{key}\">"), &format!("<keybind key=\"{new_key}\">"), 1)
}

fn undo_buttons(widget: &impl IsA<gtk::Widget>) -> usize {
    fn walk(node: &gtk::Widget) -> usize {
        let own = node.downcast_ref::<gtk::Button>().is_some_and(|b| b.icon_name().as_deref() == Some("edit-undo-symbolic")) as usize;
        let mut count = own;
        let mut child = node.first_child();
        while let Some(item) = child {
            count += walk(&item);
            child = item.next_sibling();
        }
        count
    }
    walk(widget.upcast_ref())
}

fn shortcuts_reset_one_or_all_to_the_shipped_keys(app: &gtk::Application) -> Result<(), String> {
    let base = Base::new(app, "shortcuts-reset");
    let rc = base.root.join("rc.xml");
    let shipped = suite_rc();
    std::fs::write(&rc, &shipped).unwrap();
    let page = base.show(gs_system::shortcuts_page::build_page_with(Some(store(&rc))));
    let c = page.controller::<ShortcutsPage>().unwrap();
    let resets = || c.list.borrow().as_ref().unwrap().resets.borrow().clone();
    check!(!c.reset_all.is_sensitive(), "nothing differs from the defaults");
    check!(resets().is_empty() && undo_buttons(&c.container) == 0);
    check!(page.search_targets.borrow().contains_key("shortcuts-reset"));
    std::fs::write(&rc, rekey(&rekey(&shipped, "W-Return", "C-A-t"), "W-l", "W-C-S-l")).unwrap();
    c.reload();
    let keys: Vec<String> = resets().iter().map(|(_, s)| s.key.clone()).collect();
    check!(keys.len() == 2 && keys.contains(&"C-A-t".to_string()) && keys.contains(&"W-C-S-l".to_string()), "{keys:?}");
    check!(undo_buttons(&c.container) == 2);
    check!(c.reset_all.is_sensitive());
    let (button, terminal) = resets().into_iter().find(|(_, s)| s.key == "C-A-t").unwrap();
    check!(button.tooltip_text().as_deref() == Some("Reset to Super + Enter"), "{:?}", button.tooltip_text());
    // The dialog names the default; the user's own shortcut has none.
    let dialog = RebindDialog::new(Some(base.window.upcast_ref()), &terminal, &c.shortcuts.borrow(), c.apply_callback());
    check!(dialog.default.as_ref().map(|l| l.text().to_string()).as_deref() == Some("Default: Super + Enter"));
    check!(texts(&dialog.window).contains(&"Default: Super + Enter".to_string()));
    dialog.window.close();
    let own = c.shortcuts.borrow().iter().find(|s| s.key == "W-x").cloned().unwrap();
    let dialog = RebindDialog::new(Some(base.window.upcast_ref()), &own, &c.shortcuts.borrow(), c.apply_callback());
    check!(dialog.default.is_none());
    dialog.window.close();
    // The read-only cheat sheet has no reset buttons.
    let sheet = CheatSheet::with_store(&base.app, Some(store(&rc)));
    sheet.present();
    settle(0.1);
    check!(undo_buttons(&sheet.window()) == 0);
    sheet.close();
    // One row.
    button.emit_clicked();
    settle(0.05);
    check!(read(&rc).contains("<keybind key=\"W-Return\">") && !read(&rc).contains("C-A-t"));
    check!(c.status.text() == "Shortcut changed to Super + Enter.", "{}", c.status.text());
    check!(resets().len() == 1);
    // All, after confirmation; Cancel first leaves the file as it is.
    let answers = Rc::new(RefCell::new(vec![0, 1]));
    let details = Rc::new(RefCell::new(Vec::<String>::new()));
    let (a, d) = (answers.clone(), details.clone());
    gs_base::style::set_chooser(Some(Rc::new(move |_m, detail, _b, callback, _default, _cancel| {
        d.borrow_mut().push(detail.to_owned());
        let answer = a.borrow_mut().remove(0);
        callback(Some(answer));
    })));
    let result = (|| {
        let before = read(&rc);
        c.reset_all.emit_clicked();
        settle(0.05);
        check!(read(&rc) == before);
        c.reset_all.emit_clicked();
        settle(0.05);
        check!(details.borrow().iter().all(|d| d.contains("Shortcuts you added yourself are kept.")));
        check!(read(&rc) == shipped);
        check!(c.status.text() == "1 shortcut was reset.", "{}", c.status.text());
        check!(!c.reset_all.is_sensitive());
        check!(resets().is_empty());
        Ok(())
    })();
    gs_base::style::set_chooser(None);
    base.keep(page);
    result
}

fn cheat_sheet_filters_and_closes(app: &gtk::Application) -> Result<(), String> {
    let base = Base::new(app, "sheet");
    let rc = base.root.join("rc.xml");
    std::fs::write(&rc, RC).unwrap();
    let sheet = CheatSheet::with_store(&base.app, Some(store(&rc)));
    sheet.present();
    settle(0.1);
    check!(!sheet.lists().is_empty());
    check!(sheet.window().title().as_deref() == Some("Keyboard Shortcuts"));
    sheet.search().set_text("zzzz-no-such-shortcut");
    settle(0.4);
    check!(!sheet.lists().iter().any(|c| c.parent().is_some_and(|p| p.is_visible())));
    // A matching search afterwards shows its rows again (issue #48).
    let rows = |column: &gtk::Box| {
        fn walk(node: &gtk::Widget, found: &mut usize) {
            if node.is::<gtk::ListBoxRow>() && node.is_visible() {
                *found += 1;
            }
            let mut child = node.first_child();
            while let Some(item) = child {
                walk(&item, found);
                child = item.next_sibling();
            }
        }
        let mut found = 0;
        walk(column.upcast_ref(), &mut found);
        found
    };
    sheet.search().set_text("lock");
    check!(wait(|| sheet.lists().iter().map(rows).sum::<usize>() == 1, 2.0), "{}", sheet.lists().iter().map(rows).sum::<usize>());
    sheet.search().set_text("");
    check!(wait(|| sheet.lists().iter().map(rows).sum::<usize>() > 2, 2.0), "{}", sheet.lists().iter().map(rows).sum::<usize>());
    sheet.close();
    settle(0.05);
    check!(sheet.closed());
    let plain = CheatSheet::new(&base.app);
    plain.present();
    settle(0.05);
    plain.close();
    settle(0.05);
    check!(plain.closed());
    Ok(())
}

// ---- rebind dialog vs compositor keybinds ----------------------------------

/// The private compositor's rc.xml; the original comes back on drop.
struct Compositor {
    pid: i32,
    rc: PathBuf,
    original: String,
}

impl Compositor {
    /// Only the tessel-wc that headless.sh started with `-C $GS_ROOT/cfg`.
    fn private() -> Result<Compositor, String> {
        let root = std::env::var("GS_ROOT").unwrap_or_default();
        let pid: i32 = std::env::var("TESSEL_WC_PID").ok().and_then(|p| p.parse().ok()).ok_or("no TESSEL_WC_PID")?;
        let cmdline = std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
        let config = format!("{root}/cfg");
        check!(!root.is_empty() && cmdline.split(|b| *b == 0).any(|a| a == config.as_bytes()), "tessel-wc {pid} is not the private compositor");
        let rc = PathBuf::from(&config).join("rc.xml");
        Ok(Compositor { pid, original: read(&rc), rc })
    }

    fn load(&self, text: &str) {
        std::fs::write(&self.rc, text).unwrap();
        // SAFETY: plain kill(2) on the private compositor checked above.
        unsafe { libc::kill(self.pid, libc::SIGHUP) };
        settle(0.6);
    }
}

impl Drop for Compositor {
    fn drop(&mut self) { self.load(&self.original.clone()) }
}

/// wtype: `$GS_WTYPE` (a copy for a host without it), else /usr/bin/wtype.
fn wtype() -> String { std::env::var("GS_WTYPE").ok().filter(|p| !p.is_empty()).unwrap_or_else(|| "/usr/bin/wtype".into()) }

/// Type one combination with a virtual keyboard into the private compositor.
fn press(mods: &[&str], key: &str) {
    let display = std::env::var("WAYLAND_DISPLAY").unwrap();
    let mut args: Vec<&str> = Vec::new();
    for m in mods {
        args.extend(["-M", m]);
    }
    args.extend(["-k", key]);
    for m in mods.iter().rev() {
        args.extend(["-m", m]);
    }
    let mut child = std::process::Command::new(wtype()).args(&args).env("WAYLAND_DISPLAY", display).spawn().expect("wtype");
    while child.try_wait().unwrap().is_none() {
        settle(0.01);
    }
}

/// A virtual keyboard that stays plugged in, so the seat has a keyboard and windows get focus.
struct Keyboard(std::process::Child);

impl Keyboard {
    fn plug() -> Keyboard {
        let display = std::env::var("WAYLAND_DISPLAY").unwrap();
        let child = std::process::Command::new(wtype()).args(["-s", "600000"]).env("WAYLAND_DISPLAY", display).spawn().expect("wtype");
        settle(0.5);
        Keyboard(child)
    }
}

impl Drop for Keyboard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn focus_title(title: &str) {
    let display = std::env::var("WAYLAND_DISPLAY").unwrap();
    let _ = std::process::Command::new("/usr/bin/wlrctl").args(["toplevel", "focus", &format!("title:{title}")])
        .env("WAYLAND_DISPLAY", display).status();
}

fn inhibited(window: &gtk::Window) -> bool {
    window.surface().and_downcast::<gtk::gdk::Toplevel>().is_some_and(|t| t.is_shortcuts_inhibited())
}

/// (wtype modifiers, wtype key, tessel-wc / dialog key, marker)
const COMBOS: &[(&[&str], &str, &str, &str)] = &[
    (&[], "Print", "Print", "print"),
    (&[], "F9", "F9", "f9"),
    (&["ctrl"], "Print", "C-Print", "c-print"),
    (&["shift"], "Print", "S-Print", "s-print"),
    (&["logo"], "e", "W-e", "w-e"),
    (&["alt"], "F4", "A-F4", "a-f4"),
    (&["logo"], "Left", "W-Left", ""),
    (&["alt"], "Tab", "A-Tab", ""),
];

fn bound_rc(markers: &Path) -> String {
    let mut binds = String::new();
    for (_, _, key, marker) in COMBOS {
        if marker.is_empty() {
            continue;
        }
        binds += &format!("<keybind key=\"{key}\"><action name=\"Execute\"><command>touch {}</command></action></keybind>\n",
                          markers.join(marker).display());
    }
    binds += "<keybind key=\"W-Left\"><action name=\"SnapToEdge\" direction=\"left\"/></keybind>\n";
    binds += "<keybind key=\"A-Tab\"><action name=\"NextWindow\"/></keybind>\n";
    format!("<?xml version=\"1.0\"?>\n<labwc_config><keyboard>\n{binds}</keyboard></labwc_config>\n")
}

fn fired(markers: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(markers).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    for name in &names {
        let _ = std::fs::remove_file(markers.join(name));
    }
    names
}

/// Issue #5: while the dialog listens, combinations tessel-wc has bound (Print takes a
/// screenshot) must reach the dialog instead of running. wtype is a virtual keyboard,
/// which tessel-wc matches by keysym only; the inhibitor check is shared with keycodes.
fn rebind_dialog_keeps_compositor_shortcuts_from_firing(app: &gtk::Application) -> Result<(), String> {
    let _keyboard = Keyboard::plug();
    let base = Base::new(app, "rebind-inhibit");
    base.window.set_title(Some("Shortcuts parent"));
    let markers = base.root.join("fired");
    std::fs::create_dir_all(&markers).unwrap();
    let compositor = Compositor::private()?;
    compositor.load(&bound_rc(&markers));
    let rc = base.root.join("rc.xml");
    std::fs::write(&rc, RC).unwrap();
    let page = base.show(gs_system::shortcuts_page::build_page_with(Some(store(&rc))));
    let c = page.controller::<ShortcutsPage>().unwrap();
    check!(wait(|| base.window.is_active(), 3.0), "parent never became active");
    let seen = Rc::new(RefCell::new(Vec::<String>::new()));
    let s = seen.clone();
    tessel_gtk::utils::key_controller(&base.window, true, move |_, keyval, _, _| {
        s.borrow_mut().push(keyval.name().map(|n| n.to_string()).unwrap_or_default());
        glib::Propagation::Proceed
    });
    // Without the dialog every combination belongs to the compositor.
    for (mods, key, name, marker) in COMBOS {
        press(mods, key);
        settle(0.3);
        let got = fired(&markers);
        check!(seen.borrow().is_empty(), "{name} reached the parent: {:?}", seen.borrow());
        check!(marker.is_empty() || got == [marker.to_string()], "{name} did not fire: {got:?}");
        focus_title("Shortcuts parent");
        settle(0.1);
    }
    let lock = c.shortcuts.borrow().iter().find(|s| s.key == "W-l").cloned().unwrap();
    let dialog = RebindDialog::new(Some(base.window.upcast_ref()), &lock, &c.shortcuts.borrow(), c.apply_callback());
    dialog.present();
    wait(|| dialog.window.is_active() && inhibited(&dialog.window), 3.0);
    check!(dialog.window.is_active(), "dialog never became active");
    let capture = |name: &str, entry: bool| -> Result<(), String> {
        let (mods, key, _, _) = COMBOS.iter().find(|c| c.2 == name).unwrap();
        dialog.set("", false);
        if entry {
            dialog.entry.grab_focus();
            settle(0.05);
        }
        press(mods, key);
        wait(|| !dialog.key.borrow().is_empty(), 1.0);
        settle(0.1);
        let got = fired(&markers);
        check!(got.is_empty(), "{name} fired while the dialog listened: {got:?}");
        check!(*dialog.key.borrow() == name, "{name}: dialog got {:?}", dialog.key.borrow());
        Ok(())
    };
    for (_, _, name, _) in COMBOS {
        capture(name, false)?;
    }
    check!(inhibited(&dialog.window));
    // Typing in the entry still works, and bare keys are still captured there.
    dialog.set("", false);
    dialog.entry.grab_focus();
    settle(0.05);
    press(&[], "a");
    press(&[], "minus");
    check!(wait(|| dialog.entry.text() == "a-", 1.0), "typed {:?}", dialog.entry.text());
    for name in ["Print", "F9", "S-Print", "W-e"] {
        capture(name, true)?;
    }
    // Focus moves to another window and back: the inhibitor stays.
    let other = gtk::Window::builder().title("Other window").default_width(200).default_height(100).build();
    other.present();
    check!(wait(|| other.is_active() && !dialog.window.is_active(), 3.0), "other window never took focus");
    press(&["ctrl"], "Print");
    settle(0.3);
    check!(fired(&markers) == ["c-print"], "C-Print in another window should fire");
    focus_title("Change Shortcut");
    check!(wait(|| dialog.window.is_active(), 3.0), "dialog did not get focus back");
    check!(inhibited(&dialog.window));
    capture("W-e", false)?;
    other.destroy();
    settle(0.2);
    check!(wait(|| dialog.window.is_active(), 3.0));
    capture("C-Print", false)?;
    // A combination another shortcut uses: explained, not saved, the dialog keeps listening.
    dialog.set("", false);
    press(&["logo"], "t");
    check!(wait(|| *dialog.key.borrow() == "W-t", 1.0));
    check!(dialog.message.text().starts_with("Already used by"), "{}", dialog.message.text());
    check!(!dialog.save.is_sensitive());
    press(&["logo"], "a");
    check!(wait(|| *dialog.key.borrow() == "W-a", 1.0));
    check!(dialog.save.is_sensitive());
    // Escape closes even from the entry; then the compositor gets the combinations again.
    dialog.entry.grab_focus();
    settle(0.05);
    let window = dialog.window.clone();
    press(&[], "Escape");
    check!(wait(|| !window.is_visible(), 1.0), "Escape did not close the dialog");
    check!(!inhibited(&window));
    check!(wait(|| base.window.is_active(), 3.0));
    press(&["ctrl"], "Print");
    settle(0.3);
    check!(fired(&markers) == ["c-print"], "C-Print should fire after the dialog closed");
    check!(*dialog.key.borrow() == "W-a");
    drop(compositor);
    base.keep(page);
    Ok(())
}

// ---- shortcuts of applications -------------------------------------------------

const PTT: &str = "org.example.Voice\tptt\tF9\t1\tF9\tPush to talk";
const MUTE: &str = "org.example.Voice\tmute\tCTRL+ALT+m\t0\tCTRL+ALT+m\tMute microphone";
const OTHER: &str = "org.example.Recorder\trecord\tF10\t1\tF10\tStart <b>recording</b>";
const APP_HEADER: &str = "# tessel-global-shortcuts 1\n";

fn app_store(base: &Base, lines: &[&str]) -> AppShortcutStore {
    let store = AppShortcutStore::new(&base.root.join("tessel/global-shortcuts"));
    std::fs::create_dir_all(store.path.parent().unwrap()).unwrap();
    std::fs::write(&store.path, format!("{APP_HEADER}{}", lines.iter().map(|l| format!("{l}\n")).collect::<String>())).unwrap();
    store
}

fn lines(store: &AppShortcutStore) -> Vec<String> {
    read(&store.path).strip_prefix(APP_HEADER).unwrap_or("no header").lines().map(str::to_owned).collect()
}

fn shot(name: &str) {
    if let Some(folder) = std::env::var_os("GS_TEST_SHOTS") {
        settle(0.6);
        let _ = std::process::Command::new("grim").arg(Path::new(&folder).join(format!("{name}.png"))).status();
    }
}

fn app_shortcuts_page_edits_removes_and_follows_the_store(app: &gtk::Application) -> Result<(), String> {
    let base = Base::new(app, "app-shortcuts-page");
    let rc = base.root.join("rc.xml");
    std::fs::write(&rc, RC).unwrap();
    let apps = AppShortcutStore::new(&base.root.join("tessel/global-shortcuts"));
    std::fs::create_dir_all(apps.path.parent().unwrap()).unwrap();
    let page = base.show(gs_system::shortcuts_page::build_page_with_apps(Some(store(&rc)), apps.clone()));
    let c = page.controller::<ShortcutsPage>().unwrap();
    check!(!c.apps.root.is_visible() && page.search_targets.borrow().contains_key("shortcuts-apps"));
    // Another program writes the store while the page is open.
    app_store(&base, &[PTT, MUTE, OTHER]);
    check!(wait(|| c.apps.rows.borrow().len() == 3 && c.apps.root.is_visible(), 6.0), "the page did not follow the store");
    check!(texts(&c.apps.root).contains(&"Start <b>recording</b>".to_string()), "{:?}", texts(&c.apps.root));
    check!(c.apps.apps.borrow().len() == 2);
    shot("shortcuts-page-apps");
    // Change a key: desktop shortcuts and the same application's keys are refused, another application's is noted.
    c.apps.rows.borrow()[0].view.change.emit_clicked();
    let dialog = c.apps.dialog.borrow().clone().ok_or("no dialog")?;
    check!(!dialog.check("W-l").0 && !dialog.check("C-A-m").0 && !dialog.check("F9").0 && !dialog.check("C-nonsense").0);
    check!(dialog.check("F10") == (true, "org.example.Recorder also uses this key.".into(), None), "{:?}", dialog.check("F10"));
    dialog.set("Control_R", false);
    check!(dialog.save.is_sensitive(), "{}", dialog.message.text());
    dialog.apply_key();
    let changed = "org.example.Voice\tptt\tControl_R\t1\tF9\tPush to talk";
    check!(lines(&apps) == [changed, MUTE, OTHER], "{:?}", lines(&apps));
    check!(wait(|| !c.apps.rows.borrow()[0].view.pass.is_sensitive(), 3.0), "a modifier key always reaches the window");
    // The pass-through switch, then off.
    let pass = c.apps.rows.borrow()[1].view.pass.clone();
    check!(!pass.is_active());
    pass.set_active(true);
    check!(lines(&apps)[1] == MUTE.replace("\t0\t", "\t1\t"), "{:?}", lines(&apps));
    settle(0.3);
    check!(c.apps.rows.borrow()[1].view.pass == pass, "the row was built anew under the user's hand");
    c.apps.rows.borrow()[1].view.clear.emit_clicked();
    check!(lines(&apps)[1] == "org.example.Voice\tmute\t\t1\tCTRL+ALT+m\tMute microphone", "{:?}", lines(&apps));
    check!(wait(|| texts(&c.apps.rows.borrow()[1].view.root).contains(&"Off".to_string()), 3.0));
    // The search covers them.
    for (query, expected) in [("voice", 2), ("recording", 1), ("right ctrl", 1), ("zzzz", 0), ("", 3)] {
        c.search.set_text(query);
        check!(wait(|| c.apps.rows.borrow().iter().filter(|r| r.view.root.get_visible()).count() == expected, 2.0), "{query:?}");
        check!(c.apps.root.is_visible() == (expected > 0), "{query:?}");
    }
    // The desktop's own dialog notes the application's key and may take it.
    let lock = c.shortcuts.borrow().iter().find(|s| s.key == "W-l").cloned().unwrap();
    let own = RebindDialog::with_apps(Some(base.window.upcast_ref()), &lock, &c.shortcuts.borrow(), &c.apps.entries.borrow(), c.apply_callback());
    check!(own.check("F10").0 && own.check("F10").1.contains("org.example.Recorder"), "{}", own.check("F10").1);
    own.window.destroy();
    // Remove: asks first, then the application's lines are gone and the other's stay.
    let answers = Rc::new(RefCell::new(vec![1, 0]));
    let a = answers.clone();
    gs_base::style::set_chooser(Some(Rc::new(move |_, _, _, callback, _, _| callback(a.borrow_mut().pop()))));
    let remove = |index: usize| { let button = c.apps.apps.borrow()[index].2.clone(); button.emit_clicked() };
    remove(0);
    let kept = lines(&apps).len();
    remove(0);
    gs_base::style::set_chooser(None);
    check!(kept == 3 && lines(&apps) == [OTHER], "{:?}", lines(&apps));
    check!(wait(|| c.apps.rows.borrow().len() == 1, 3.0));
    std::fs::remove_file(&apps.path).unwrap();
    check!(wait(|| !c.apps.root.is_visible(), 6.0), "still shown without a store");
    base.keep(page);
    Ok(())
}

fn desktop_shortcuts(base: &Base) -> Result<Vec<gs_system::shortcuts_model::Shortcut>, String> {
    let rc = base.root.join("rc.xml");
    std::fs::write(&rc, RC).unwrap();
    store(&rc).load().map_err(|e| e.to_string())
}

type Approval = (Rc<ApprovalWindow>, Rc<std::cell::Cell<i32>>);

fn approval(base: &Base, apps: &AppShortcutStore, input: &str) -> Result<Approval, String> {
    let status = Rc::new(std::cell::Cell::new(-1));
    let s = status.clone();
    let window = ApprovalWindow::new("org.example.Voice", &parse_requests(input), desktop_shortcuts(base)?, apps.clone(), move |v| s.set(v))
        .map_err(|e| e.to_string())?;
    window.present();
    settle(0.2);
    Ok((window, status))
}

fn approval_window_stores_the_answer(app: &gtk::Application) -> Result<(), String> {
    let base = Base::new(app, "approval");
    let apps = app_store(&base, &[OTHER]);
    let input = "ptt\tF9\tPush to talk\nmute\tCTRL+ALT+m\tMute <b>microphone</b>\nbad\t<Control>x\t\n";
    // Closed: nothing is stored.
    let (window, status) = approval(&base, &apps, input)?;
    check!(window.heading.text().starts_with("org.example.Voice wants to use these keys"), "{}", window.heading.text());
    check!(window.allow.is_sensitive() && *window.rows[2].key.borrow() == "" && texts(&window.rows[2].view.root).contains(&"No key set".to_string()));
    check!(texts(&window.rows[1].view.root).contains(&"Mute <b>microphone</b>".to_string()));
    window.window.close();
    check!(status.get() == CLOSED && lines(&apps) == [OTHER]);
    // Don't Allow: every shortcut is stored as off.
    let (window, status) = approval(&base, &apps, input)?;
    window.deny.emit_clicked();
    check!(status.get() == ANSWERED);
    check!(lines(&apps)[1] == PTT.replacen("\tF9\t", "\t\t", 1) && lines(&apps).len() == 4, "{:?}", lines(&apps));
    // Don't Allow keeps what was allowed before: only the new shortcut is off, and the new suggestion is noted.
    let apps = app_store(&base, &["org.example.Voice\tptt\tF8\t0\tF8\tTalk", "org.example.Voice\tmute\tCTRL+ALT+m\t0\tCTRL+ALT+m\tMute"]);
    let (window, status) = approval(&base, &apps, "ptt\tF9\tPush to talk\nmute\tCTRL+ALT+m\tMute\nnew\tF7\tNew\n")?;
    window.deny.emit_clicked();
    check!(status.get() == ANSWERED);
    check!(lines(&apps) == ["org.example.Voice\tptt\tF8\t0\tF9\tPush to talk", "org.example.Voice\tmute\tCTRL+ALT+m\t0\tCTRL+ALT+m\tMute",
                            "org.example.Voice\tnew\t\t1\tF7\tNew"], "{:?}", lines(&apps));
    // Allow: with another key, the switch, and what another program stored meanwhile.
    let apps = app_store(&base, &[]);
    let (window, status) = approval(&base, &apps, input)?;
    std::fs::write(&apps.path, format!("{APP_HEADER}{OTHER}\n")).unwrap();
    check!(window.rows[0].view.pass.is_active() && !window.rows[1].view.pass.is_active(), "the defaults of the switch");
    window.rows[1].view.pass.set_active(true);
    window.rows[0].view.change.emit_clicked();
    let dialog = window.dialog.borrow().clone().ok_or("no dialog")?;
    check!(!dialog.check("W-l").0 && !dialog.check("C-A-m").0 && dialog.check("v").0);
    dialog.set("v", false);
    dialog.apply_key();
    window.allow.emit_clicked();
    check!(status.get() == ANSWERED);
    check!(lines(&apps) == [OTHER, "org.example.Voice\tptt\tv\t1\tF9\tPush to talk",
                            "org.example.Voice\tmute\tCTRL+ALT+m\t1\tCTRL+ALT+m\tMute <b>microphone</b>",
                            "org.example.Voice\tbad\t\t1\t<Control>x\t"], "{:?}", lines(&apps));
    Ok(())
}

fn approval_window_conflicts_and_changed_suggestions(app: &gtk::Application) -> Result<(), String> {
    let base = Base::new(app, "approval-conflicts");
    let apps = app_store(&base, &[OTHER]);
    // A desktop shortcut, the same key twice, and another application's key.
    let (window, _) = approval(&base, &apps, "a\tLOGO+l\tOne\nb\tF9\tTwo\nc\tF9\tThree\nd\tF10\tFour\n")?;
    let message = |index: usize| window.rows[index].view.message.text().to_string();
    check!(!window.allow.is_sensitive() && message(0) == "Already used by “Lock screen”.", "{}", message(0));
    check!(message(1) == "Already used by “Three”." && message(2) == "Already used by “Two”.");
    check!(message(3) == "org.example.Recorder also uses this key.", "{}", message(3));
    check!(window.status.is_visible(), "no reason is given next to the disabled button");
    window.rows[0].view.clear.emit_clicked();
    check!(!window.allow.is_sensitive() && message(0).is_empty());
    window.set_key(1, "Control_R");
    check!(window.allow.is_sensitive() && message(2).is_empty() && !window.rows[1].view.pass.is_visible() && !window.status.is_visible());
    window.window.close();
    // Stored keys stay; a changed suggestion takes their place, an unusable one does not.
    let apps = app_store(&base, &["org.example.Voice\tkept\tF7\t0\tF1\tKept", "org.example.Voice\tnew\tF8\t0\tF2\tNew",
                                  "org.example.Voice\toff\t\t1\tF3\tOff", "org.example.Voice\tbroken\tF6\t0\tF4\tBroken"]);
    let (window, status) = approval(&base, &apps, "kept\tF1\tKept\nnew\tF12\tNew\noff\tF3\tOff\nbroken\tnonsense\tBroken\n")?;
    let keys: Vec<String> = window.rows.iter().map(|r| r.key.borrow().clone()).collect();
    check!(keys == ["F7", "F12", "", "F6"], "{keys:?}");
    check!(window.rows[1].view.message.text() == "Until now: F8", "{}", window.rows[1].view.message.text());
    window.allow.emit_clicked();
    check!(status.get() == ANSWERED);
    check!(lines(&apps) == ["org.example.Voice\tkept\tF7\t0\tF1\tKept", "org.example.Voice\tnew\tF12\t1\tF12\tNew",
                            "org.example.Voice\toff\t\t1\tF3\tOff", "org.example.Voice\tbroken\tF6\t0\tnonsense\tBroken"], "{:?}", lines(&apps));
    Ok(())
}

/// wtype with its own arguments.
fn wtype_args(args: &[&str]) {
    let mut child = std::process::Command::new(wtype()).args(args).spawn().expect("wtype");
    while child.try_wait().unwrap().is_none() {
        settle(0.01);
    }
}

/// Single keys, also a modifier key alone, for applications; the desktop's own dialog takes no lone modifier.
fn recording_for_applications_takes_single_keys(app: &gtk::Application) -> Result<(), String> {
    let _keyboard = Keyboard::plug();
    let base = Base::new(app, "recording");
    let apps = app_store(&base, &[]);
    let markers = base.root.join("fired");
    std::fs::create_dir_all(&markers).unwrap();
    let compositor = Compositor::private()?;
    compositor.load(&bound_rc(&markers));
    let (window, _) = approval(&base, &apps, "ptt\tF8\tPush to talk\n")?;
    window.rows[0].view.change.emit_clicked();
    let dialog = window.dialog.borrow().clone().ok_or("no dialog")?;
    check!(wait(|| dialog.window.is_active() && inhibited(&dialog.window), 3.0), "the dialog never became active");
    let record = |args: &[&str], expected: &str| -> Result<(), String> {
        dialog.set("", false);
        wtype_args(args);
        let got = if expected.is_empty() { settle(0.4); dialog.key.borrow().is_empty() } else { wait(|| *dialog.key.borrow() == expected, 1.5) };
        check!(got, "{args:?}: {:?} instead of {expected:?}", dialog.key.borrow());
        Ok(())
    };
    record(&["-k", "v"], "v")?;
    record(&["-k", "F9"], "F9")?;
    record(&["-k", "KP_1"], "KP_1")?;
    record(&["-k", "XF86AudioMicMute"], "XF86AudioMicMute")?;
    record(&["-k", "Control_R"], "Control_R")?;
    record(&["-k", "Alt_L"], "Alt_L")?;
    record(&["-P", "Control_R", "-k", "F9", "-p", "Control_R"], "F9")?;
    // Held together with another modifier it is not alone.
    record(&["-P", "Control_R", "-P", "Alt_L", "-p", "Alt_L", "-p", "Control_R"], "")?;
    check!(fired(&markers).is_empty(), "a desktop shortcut ran while recording");
    record(&["-k", "Control_R"], "Control_R")?;
    check!(dialog.save.is_sensitive());
    dialog.apply_key();
    check!(*window.rows[0].key.borrow() == "Control_R" && window.rows[0].view.pass.is_active());
    window.window.close();
    let shortcuts = desktop_shortcuts(&base)?;
    let lock = shortcuts.iter().find(|s| s.key == "W-l").cloned().ok_or("no W-l")?;
    let own = RebindDialog::new(Some(base.window.upcast_ref()), &lock, &shortcuts, Rc::new(|_, _| {}));
    own.present();
    check!(wait(|| own.window.is_active(), 3.0));
    wtype_args(&["-k", "Control_R"]);
    settle(0.4);
    check!(*own.key.borrow() == "W-l", "{:?}", own.key.borrow());
    own.window.close();
    drop(compositor);
    Ok(())
}

/// `tessel-global-shortcuts` itself: $GS_SHORTCUTS_BIN, or the one built beside this test.
fn approval_program_answers_with_its_exit_status(app: &gtk::Application) -> Result<(), String> {
    use std::io::Write;
    let program = std::env::var_os("GS_SHORTCUTS_BIN").map(PathBuf::from)
        .or_else(|| Some(std::env::current_exe().ok()?.parent()?.parent()?.join("tessel-global-shortcuts"))).filter(|p| p.exists())
        .ok_or("tessel-global-shortcuts is not built (cargo build -p tessel-settings, or set GS_SHORTCUTS_BIN)")?;
    let _keyboard = Keyboard::plug();
    let base = Base::new(app, "approval-program");
    let config = base.root.join("config");
    let apps = AppShortcutStore::new(&config.join("tessel/global-shortcuts"));
    let start = |arguments: &[&str], input: &str| {
        let mut child = std::process::Command::new(&program).args(arguments).env("XDG_CONFIG_HOME", &config)
            .stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).spawn().unwrap();
        child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
        child
    };
    let finish = |mut child: std::process::Child| -> Result<Option<i32>, String> {
        let end = Instant::now() + Duration::from_secs(5);
        while child.try_wait().unwrap().is_none() {
            if Instant::now() > end {
                let _ = child.kill();
                let _ = child.wait();
                return Err("the program did not end".into());
            }
            settle(0.02);
        }
        let output = child.wait_with_output().unwrap();
        check!(output.stdout.is_empty(), "printed {:?}", output.stdout);
        Ok(output.status.code())
    };
    check!(finish(start(&["--approve"], "a\tF9\tA\n"))? == Some(2));
    check!(finish(start(&["--approve", "org.example.Voice"], ""))? == Some(2));
    let input = "ptt\tF9\tPush to talk\n";
    let open = || {
        let child = start(&["--approve", "org.example.Voice"], input);
        // Its window takes the focus from this test's.
        (wait(|| !base.window.is_active(), 5.0), child)
    };
    let refocus = || { focus_window(&base); wait(|| base.window.is_active(), 3.0) };
    base.window.set_title(Some("Approval parent"));
    check!(wait(|| base.window.is_active(), 3.0));
    // SIGTERM and Escape: no answer. Enter and Space before Escape answer nothing either.
    let (shown, child) = open();
    settle(0.5);
    // SAFETY: plain kill(2) on the child started above.
    unsafe { libc::kill(child.id() as i32, libc::SIGTERM) };
    check!(shown && finish(child)? == Some(1) && !apps.path.exists());
    refocus();
    let (shown, mut child) = open();
    settle(0.5);
    for key in ["Return", "space", "KP_Enter"] {
        wtype_args(&["-k", key]);
    }
    settle(0.3);
    check!(shown && child.try_wait().unwrap().is_none() && !apps.path.exists(), "Enter or Space answered");
    wtype_args(&["-k", "Escape"]);
    check!(finish(child)? == Some(1) && !apps.path.exists());
    refocus();
    // Only the keyboard: change, clear, the switch, Don't Allow, Allow.
    for (tabs, stored) in [(4, "org.example.Voice\tptt\t\t1\tF9\tPush to talk"), (5, "org.example.Voice\tptt\tF9\t1\tF9\tPush to talk")] {
        let _ = std::fs::remove_file(&apps.path);
        let (shown, child) = open();
        settle(0.5);
        for _ in 0..tabs {
            wtype_args(&["-k", "Tab"]);
        }
        wtype_args(&["-k", "Return"]);
        check!(shown && finish(child)? == Some(0), "{tabs} tabs");
        check!(lines(&apps) == [stored], "{tabs} tabs: {:?}", lines(&apps));
        refocus();
    }
    Ok(())
}

fn focus_window(base: &Base) { focus_title(&base.window.title().unwrap_or_default()) }

/// Pictures for a look (GS_TEST_SHOTS): a long list on the private display.
#[allow(deprecated)] // the light and dark preference, only for the pictures
fn approval_window_pictures(app: &gtk::Application) -> Result<(), String> {
    if std::env::var_os("GS_TEST_SHOTS").is_none() {
        return Ok(());
    }
    let base = Base::new(app, "approval-pictures");
    base.window.set_visible(false);
    let apps = app_store(&base, &[OTHER, "org.example.Voice\tmute\tF8\t1\tF2\tMute"]);
    let settings = gtk::Settings::default().unwrap();
    for (name, dark) in [("light", false), ("dark", true)] {
        settings.set_gtk_application_prefer_dark_theme(dark);
        let (window, _) = approval(&base, &apps, "ptt\tControl_R\tPush to talk\nmute\tCTRL+ALT+m\tMute microphone\nrec\tF10\tStart recording\nlock\tLOGO+l\tLeave the channel\nnone\t\tA shortcut whose description is so long that it needs more than one line in the window\n")?;
        shot(&format!("approval-{name}"));
        window.rows[0].view.change.emit_clicked();
        shot(&format!("approval-record-{name}"));
        window.dialog.borrow().as_ref().unwrap().window.close();
        let height = window.window.height();
        window.window.close();
        let many: String = (0..40).map(|i| format!("id{i}\t\tShortcut number {i}\n")).collect();
        let (window, _) = approval(&base, &apps, &many)?;
        shot(&format!("approval-many-{name}"));
        check!(height < 720 && window.window.height() < 720, "{height}, {}", window.window.height());
        window.window.close();
    }
    settings.set_gtk_application_prefer_dark_theme(false);
    // A small screen: the whole window fits.
    let mode = |size: &str| {
        let _ = std::process::Command::new("/usr/bin/wlr-randr").args(["--output", "HEADLESS-1", "--custom-mode", size]).status();
        settle(0.5);
    };
    mode("480x480");
    let many: String = (0..40).map(|i| format!("id{i}\tCTRL+ALT+F{}\tShortcut number {i}\n", i % 12 + 1)).collect();
    let (window, _) = approval(&base, &apps, &many)?;
    shot("approval-small");
    let size = (window.window.width(), window.window.height());
    window.window.close();
    mode("1280x720");
    check!(size.0 <= 480 && size.1 <= 480, "{size:?}");
    Ok(())
}

// ---- about / users ---------------------------------------------------------

fn about_values_copy_and_restart_command(app: &gtk::Application) -> Result<(), String> {
    let base = Base::new(app, "about");
    let calls = Rc::new(RefCell::new(Vec::<Vec<String>>::new()));
    let c2 = calls.clone();
    let values = AboutValues { os: "Test OS 1".into(), hostname: "box".into(), kernel: "6.0 (x86_64)".into(), cpu: "CPU × 4".into(),
                               memory: 8 * 1024u64.pow(3), gpu: vec!["GPU A".into(), "GPU B".into()], disk: (10u64.pow(12), 10u64.pow(11)),
                               desktop: String::new(), labwc: "0.20.2".into(), session: "wayland".into() };
    let page = base.show(gs_system::about_page::build_page_with(Some(Box::new(move || values)),
        Some(Rc::new(move |argv, done| { c2.borrow_mut().push(argv); done(true, String::new()) }))));
    let c = page.controller::<AboutPage>().unwrap();
    check!(wait(|| c.copy.is_sensitive(), 3.0));
    let text = c.text();
    check!(text.contains("Test OS 1"));
    check!(text.contains("GPU A; GPU B"));
    check!(text.contains("tessel-wc 0.20.2"));
    check!(text.contains("Development build"));
    c.copy_text();
    c.restart_shell();
    let expected: Vec<String> = RESTART_COMMAND.iter().map(|s| s.to_string()).collect();
    check!(*calls.borrow() == vec![expected]);
    check!(c.restart_status.text() == "The desktop shell was restarted.");
    for key in ["about-info", "about-copy", "about-restart"] {
        check!(page.search_targets.borrow().contains_key(key));
    }
    base.keep(page);
    Ok(())
}

struct FakeAccounts {
    changes: Mutex<Vec<String>>,
}

impl Accounts for FakeAccounts {
    fn current(&self) -> PyResult<Account> {
        Ok(Account { uid: 1000, user_name: "me".into(), real_name: "Old Name".into(), icon_file: String::new(), administrator: true,
                     path: "/user/1000".into() })
    }
    fn others(&self) -> PyResult<Vec<Account>> {
        Ok(vec![Account { uid: 1001, user_name: "guest".into(), real_name: "Guest".into(), path: "/user/1001".into(), ..Default::default() }])
    }
    fn set_real_name(&self, _account: &Account, name: &str) -> PyResult<()> {
        self.changes.lock().unwrap().push(name.into());
        Ok(())
    }
    fn set_icon(&self, _account: &Account, _path: &str) -> PyResult<()> { Ok(()) }
}

fn users_name_and_password_flow(app: &gtk::Application) -> Result<(), String> {
    let base = Base::new(app, "users");
    let accounts = Arc::new(FakeAccounts { changes: Mutex::new(Vec::new()) });
    let page = base.show(gs_system::users_page::build_page_with(Some(accounts.clone()), Some(Arc::new(|old: &str, _new: &str| (old == "a", "bad".into())))));
    let c = page.controller::<UsersPage>().unwrap();
    check!(wait(|| c.others.is_visible(), 3.0));
    check!(c.name_entry.text() == "Old Name");
    check!(texts(&c.others).contains(&"Guest".to_string()));
    check!(c.user_label.text() == "me · Administrator");
    c.name_entry.set_text("New Name");
    c.save_name();
    check!(wait(|| *accounts.changes.lock().unwrap() == ["New Name"], 3.0));
    let dialog = PasswordDialog::new(Some(base.window.upcast_ref()), c.page.closed_flag(),
                                     Arc::new(|old: &str, _new: &str| (old == "a", "rejected".into())));
    dialog.present();
    dialog.current.set_text("b");
    dialog.new.set_text("x");
    dialog.confirm.set_text("y");
    check!(!dialog.change.is_sensitive());
    check!(dialog.message.text() == "The new passwords do not match.");
    dialog.confirm.set_text("x");
    check!(dialog.change.is_sensitive());
    dialog.submit();
    check!(wait(|| dialog.message.text().contains("rejected"), 3.0));
    dialog.current.set_text("a");
    dialog.submit();
    check!(wait(|| !dialog.window.is_visible(), 3.0));
    base.keep(page);
    Ok(())
}

// ---- preference pages ------------------------------------------------------

struct FakeApps {
    calls: RefCell<Vec<(String, String)>>,
}

impl DefaultApps for FakeApps {
    fn candidates(&self, _key: &str, _types: &[&str]) -> Vec<App> { vec![App::new("a.desktop", "App A"), App::new("b.desktop", "App B")] }
    fn current(&self, _key: &str, _types: &[&str], _apps: &[App]) -> Option<App> { Some(App::new("a.desktop", "App A")) }
    fn set(&self, key: &str, _types: &[&str], app: &App, done: Done) -> PyResult<()> {
        self.calls.borrow_mut().push((key.into(), app.id.clone()));
        done(true, String::new());
        Ok(())
    }
}

fn default_apps_set_through_backend(app: &gtk::Application) -> Result<(), String> {
    let base = Base::new(app, "defaultapps");
    let backend = Rc::new(FakeApps { calls: RefCell::new(Vec::new()) });
    let page = base.show(gs_system::default_apps_page::build_page_with(Some(backend.clone())));
    let c = page.controller::<DefaultAppsPage>().unwrap();
    let mut keys: Vec<&str> = c.controls.borrow().keys().copied().collect();
    keys.sort();
    let mut expected: Vec<&str> = CATEGORIES.iter().map(|(k, _, _)| *k).collect();
    expected.sort();
    check!(keys == expected);
    let browser = c.controls.borrow()["browser"].clone();
    browser.set_selected(1);
    check!(*backend.calls.borrow() == [("browser".to_string(), "b.desktop".to_string())]);
    check!(c.status.text().contains("App B"));
    check!(page.search_targets.borrow().contains_key("default-terminal"));
    // Activation refreshes in place; search targets stay the same widgets.
    page.activate();
    check!(page.search_targets.borrow()["default-browser"] == browser.upcast::<gtk::Widget>());
    base.keep(page);
    Ok(())
}

/// Per-category candidates and current choices, and a `set` that can refuse.
struct StateApps {
    calls: RefCell<Vec<(String, String)>>,
    current: RefCell<Option<App>>,
    refuse: std::cell::Cell<bool>,
}

impl DefaultApps for StateApps {
    fn candidates(&self, key: &str, _types: &[&str]) -> Vec<App> {
        match key {
            "documents" => Vec::new(),
            "browser" => vec![App::new("firefox.desktop", "Firefox"), App::new("org.mozilla.firefox.desktop", "Firefox")],
            _ => vec![App::new("a.desktop", "App A"), App::new("b.desktop", "App B")],
        }
    }
    fn current(&self, key: &str, _types: &[&str], _apps: &[App]) -> Option<App> {
        match key {
            "documents" | "archives" => None,
            "images" => self.current.borrow().clone(),
            "browser" => Some(App::new("firefox.desktop", "Firefox")),
            _ => Some(App::new("a.desktop", "App A")),
        }
    }
    fn set(&self, key: &str, _types: &[&str], app: &App, done: Done) -> PyResult<()> {
        self.calls.borrow_mut().push((key.into(), app.id.clone()));
        if self.refuse.get() {
            return Err(gs_system::compat::Error::Os("refused".into()));
        }
        done(true, String::new());
        Ok(())
    }
}

fn names(widget: &gtk::DropDown) -> Vec<String> {
    let model = widget.model().unwrap();
    (0..model.n_items()).map(|i| model.item(i).and_downcast::<gtk::StringObject>().unwrap().string().to_string()).collect()
}

fn default_apps_states_new_categories_and_refusals(app: &gtk::Application) -> Result<(), String> {
    let base = Base::new(app, "defaultapps-states");
    let backend = Rc::new(StateApps { calls: RefCell::new(Vec::new()), current: RefCell::new(Some(App::new("a.desktop", "App A"))),
                                      refuse: std::cell::Cell::new(false) });
    let page = base.show(gs_system::default_apps_page::build_page_with(Some(backend.clone())));
    let c = page.controller::<DefaultAppsPage>().unwrap();
    for key in ["default-documents", "default-archives"] {
        check!(page.search_targets.borrow().contains_key(key), "missing target {key}");
    }
    // Nothing installed: one insensitive placeholder.
    let documents = c.controls.borrow()["documents"].clone();
    check!(names(&documents) == ["No applications installed"]);
    check!(!documents.is_sensitive());
    // Installed but no default: "Not set" first and selected; picking it does nothing.
    let archives = c.controls.borrow()["archives"].clone();
    check!(names(&archives) == ["Not set", "App A", "App B"]);
    check!(archives.selected() == 0 && archives.is_sensitive());
    archives.set_selected(2);
    check!(*backend.calls.borrow() == [("archives".to_string(), "b.desktop".to_string())]);
    // Two applications with one name are told apart.
    let browser = c.controls.borrow()["browser"].clone();
    check!(names(&browser) == ["Firefox (firefox)", "Firefox (org.mozilla.firefox)"], "{:?}", names(&browser));
    // A refused change reports the error and shows the real default again.
    backend.refuse.set(true);
    let images = c.controls.borrow()["images"].clone();
    check!(images.selected() == 0);
    images.set_selected(1);
    check!(c.status.has_css_class("error") && c.status.text().contains("refused"), "{}", c.status.text());
    check!(wait(|| images.selected() == 0, 2.0), "the dropdown went back to the current default");
    // A default that disappeared (uninstalled) reads as "Not set".
    backend.refuse.set(false);
    backend.current.replace(None);
    page.activate();
    check!(names(&images)[0] == "Not set" && images.selected() == 0);
    base.keep(page);
    Ok(())
}

fn accessibility_writes_gsettings_and_cursor_environment(app: &gtk::Application) -> Result<(), String> {
    let Some(interface) = settings(INTERFACE) else {
        println!("    (skipped: GNOME interface schema is not installed)");
        return Ok(());
    };
    let base = Base::new(app, "a11y");
    let env = base.root.join("environment");
    std::fs::write(&env, "XCURSOR_SIZE=24\n").unwrap();
    let commands = Rc::new(RefCell::new(Vec::<Vec<String>>::new()));
    let c2 = commands.clone();
    let mut backend = AccessibilityBackend::new(Some(env.clone()), Some(Rc::new(move |argv, _done| c2.borrow_mut().push(argv))));
    backend.orca = Some(true);
    let page = base.show(gs_system::accessibility_page::build_page_with(Some(backend)));
    let c = page.controller::<AccessibilityPage>().unwrap();
    c.motion.set_active(true);
    check!(!interface.boolean("enable-animations"));
    c.large_cursor.set_active(true);
    check!(interface.int("cursor-size") == 48);
    check!(read(&env) == "XCURSOR_SIZE=48\n", "{}", read(&env));
    check!(c.cursor_sizes[c.cursor_size.selected() as usize] == 48);
    let index = c.text_scales.iter().position(|v| *v == 1.5).unwrap();
    c.text_size.set_selected(index as u32);
    check!((interface.double("text-scaling-factor") - 1.5).abs() < 1e-9);
    if c.screen_reader.is_sensitive() {
        c.screen_reader.set_active(true);
        check!(commands.borrow().last().unwrap()[0] == "systemd-run");
        check!(commands.borrow().last().unwrap()[4] == "--unit=orca-screen-reader");
    }
    base.keep(page);
    Ok(())
}

/// Issue #114: "Find the pointer" writes tessel-wc's `<findPointer>` and asks
/// for one reload per change; both switches are off by default.
fn accessibility_find_pointer_writes_rc_xml(app: &gtk::Application) -> Result<(), String> {
    let base = Base::new(app, "a11y-find");
    let rc = base.root.join("rc.xml");
    let original = "<?xml version=\"1.0\"?>\n<labwc_config>\n  <mouse><default/></mouse>\n</labwc_config>\n";
    std::fs::write(&rc, original).unwrap();
    let reloads = Rc::new(Cell::new(0));
    let r2 = reloads.clone();
    let reconfigure: gs_system::labwc_settings::Reconfigure = Rc::new(move |done| {
        r2.set(r2.get() + 1);
        if let Some(done) = done { done(true, String::new()) }
    });
    let mut backend = AccessibilityBackend::new(Some(base.root.join("environment")), Some(Rc::new(|_argv, _done| {})));
    backend.orca = Some(false);
    let page = base.show(gs_system::accessibility_page::build_page_find_pointer(Some(backend), Some(rc.clone()), reconfigure));
    let c = page.controller::<AccessibilityPage>().unwrap();
    check!(!c.find_pointer_ctrl.is_active() && !c.find_pointer_shake.is_active() && c.find_pointer_ctrl.is_sensitive());
    check!(read(&rc) == original && reloads.get() == 0, "opening the page wrote: {}", read(&rc));
    c.find_pointer_ctrl.set_active(true);
    check!(read(&rc).contains("<findPointer ctrl=\"yes\" shake=\"no\"/>"), "{}", read(&rc));
    check!(reloads.get() == 1);
    c.find_pointer_shake.set_active(true);
    check!(read(&rc).contains("<findPointer ctrl=\"yes\" shake=\"yes\"/>") && reloads.get() == 2, "{}", read(&rc));
    check!(!c.status.has_css_class("error"), "{}", c.status.text());
    // Changed elsewhere: refused, and the switches show the file.
    std::fs::write(&rc, original.replace("</labwc_config>", "  <findPointer ctrl=\"no\" shake=\"yes\"/>\n</labwc_config>")).unwrap();
    c.find_pointer_shake.set_active(false);
    settle(0.1);
    check!(c.status.has_css_class("error"), "{} / {} / {}", c.status.text(), read(&rc), reloads.get());
    check!(!c.find_pointer_ctrl.is_active() && c.find_pointer_shake.is_active());
    check!(reloads.get() == 2);
    c.find_pointer_shake.set_active(false);
    check!(read(&rc) == original && reloads.get() == 3, "{}", read(&rc));
    for key in ["a11y-find-pointer-ctrl", "a11y-find-pointer-shake"] {
        check!(page.search_targets.borrow().contains_key(key), "missing target {key}");
    }
    // A broken rc.xml: the switches cannot be used.
    std::fs::write(&rc, "<labwc_config><findPointer/><findPointer/></labwc_config>").unwrap();
    let broken = gs_system::accessibility_page::build_page_find_pointer(None, Some(rc.clone()), Rc::new(|_| {}));
    let b = broken.controller::<AccessibilityPage>().unwrap();
    check!(!b.find_pointer_ctrl.is_sensitive() && b.status.has_css_class("error"));
    base.keep(page);
    base.keep(broken);
    Ok(())
}

fn night_light_saves_and_controls_the_unit_and_warns_about_hdr(app: &gtk::Application) -> Result<(), String> {
    let base = Base::new(app, "night");
    let store = NightLightStore::new(Some(&base.root.join("night.json")), Some(&base.root.join("weather.json")));
    let commands = Rc::new(RefCell::new(Vec::<Vec<String>>::new()));
    let c2 = commands.clone();
    let rc = r#"<labwc_config><hdrOutputs><output name="HDMI-A-1" enabled="yes"/></hdrOutputs></labwc_config>"#;
    let page = base.show(gs_system::night_light_page::build_page_with(Some(store.clone()),
        Some(Rc::new(move |argv, done| { c2.borrow_mut().push(argv); done(true, String::new()) })),
        Some((Some(vec!["HDMI-A-1".into(), "DP-1".into()]), rc.into())), Some(true)));
    let c = page.controller::<NightLightPage>().unwrap();
    check!(c.hdr_note.is_visible());
    check!(c.hdr_note.text().contains("HDMI-A-1"));
    check!(c.times_row.is_visible());
    c.enabled.set_active(true);
    check!(store.load().enabled);
    check!(*commands.borrow().last().unwrap() == ["systemctl", "--user", "enable", "--now", "tessel-night-light.service"]);
    c.schedule.set_selected(1);
    check!(store.load().schedule == "manual");
    check!(*commands.borrow().last().unwrap() == ["systemctl", "--user", "restart", "tessel-night-light.service"]);
    c.sunset.set_text("99:00");
    c.delayed();
    check!(c.status.text().contains("HH:MM"));
    check!(store.load().sunset == "20:00");
    base.keep(page);
    Ok(())
}

fn night_light_is_disabled_when_every_output_is_hdr(app: &gtk::Application) -> Result<(), String> {
    let base = Base::new(app, "night-hdr");
    let store = NightLightStore::new(Some(&base.root.join("n.json")), Some(&base.root.join("w.json")));
    let page = base.show(gs_system::night_light_page::build_page_with(Some(store), Some(Rc::new(|_, _| {})),
        Some((Some(vec!["DP-1".into()]), "<labwc_config><core><hdr>yes</hdr></core></labwc_config>".into())), Some(true)));
    check!(!page.controller::<NightLightPage>().unwrap().enabled.is_sensitive());
    base.keep(page);
    Ok(())
}

// ---- input -----------------------------------------------------------------

struct FakePolling {
    state: Mutex<PollingState>,
    writes: Mutex<Vec<i64>>,
    error: Mutex<String>,
}

impl FakePolling {
    fn new() -> Arc<FakePolling> {
        Arc::new(FakePolling {
            state: Mutex::new(PollingState { current: Some(1000), rates: vec![125, 500, 1000], backend: "OpenRazer".into(), owner: ":1.22".into(),
                                             target: "/mouse".into(), detail: "Test mouse".into(), ..Default::default() }),
            writes: Mutex::new(Vec::new()), error: Mutex::new(String::new()),
        })
    }
}

impl Polling for FakePolling {
    fn read(&self, _device: &InputDevice) -> PyResult<PollingState> { Ok(self.state.lock().unwrap().clone()) }
    fn apply(&self, _device: &InputDevice, _expected: &PollingState, value: i64) -> PyResult<PollingState> {
        self.writes.lock().unwrap().push(value);
        let error = self.error.lock().unwrap().clone();
        if !error.is_empty() {
            return Err(gs_system::compat::Error::Runtime(error));
        }
        let mut state = self.state.lock().unwrap();
        state.current = Some(value);
        Ok(state.clone())
    }
}

struct InputFixture {
    base: Base,
    path: PathBuf,
    reloads: Arc<Mutex<usize>>,
    backend: InputConfig,
    polling: Arc<FakePolling>,
    controller: Rc<InputControls>,
}

impl InputFixture {
    fn new(app: &gtk::Application, name: &str) -> InputFixture {
        let base = Base::new(app, name);
        let path = base.root.join("rc.xml");
        std::fs::write(&path, INPUT).unwrap();
        let reloads = Arc::new(Mutex::new(0));
        let r = reloads.clone();
        let backend = InputConfig::at(&path, base.root.join("backup"), Arc::new(move || { *r.lock().unwrap() += 1; Ok(()) }));
        let polling = FakePolling::new();
        let controller = InputControls::new(Some(backend.clone()), Some(Arc::new(|| (parse_devices(LAPTOP), String::new()))),
                                            Some(polling.clone()));
        base.window.set_child(Some(&controller.widget));
        settle(0.2);
        InputFixture { base, path, reloads, backend, polling, controller }
    }

    fn select(&self, name: &str) {
        let index = self.controller.profiles.borrow().iter().position(|(n, _, _)| n == name).unwrap();
        self.controller.selector.set_selected(index as u32);
        settle(0.1);
    }

    fn unchanged(&self) -> bool { read(&self.path) == INPUT }

    fn reload_count(&self) -> usize { *self.reloads.lock().unwrap() }
}

impl Drop for InputFixture {
    fn drop(&mut self) { self.controller.close() }
}

fn pending_value(c: &InputControls, name: &str, kind: &str, key: &str) -> Option<Option<String>> {
    c.pending.borrow().iter().find(|(p, _)| p.0 == name && p.1 == kind)
        .and_then(|(_, v)| v.as_ref().and_then(|v| v.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone())))
}

fn input_browsing_does_not_write_and_controls_reflect_capabilities(app: &gtk::Application) -> Result<(), String> {
    let f = InputFixture::new(app, "input-browse");
    let pad = parse_devices(LAPTOP)[0].clone();
    f.select(&pad.name);
    check!(f.controller.control("clickMethod").is_some());
    check!(f.controller.control("tap").unwrap().widget().is_sensitive());
    f.select("TPPS/2 Elan TrackPoint");
    check!(f.controller.control("tap").is_none());
    check!(f.controller.control("scrollButton").is_some());
    check!(!f.controller.apply_button.is_sensitive());
    check!(f.unchanged());
    check!(f.reload_count() == 0);
    Ok(())
}

fn input_edits_survive_switching_device_and_apply_once(app: &gtk::Application) -> Result<(), String> {
    let f = InputFixture::new(app, "input-edits");
    f.select("touchpad");
    let natural = f.controller.control("naturalScroll").unwrap();
    check!(!natural.switch().unwrap().is_active());
    natural.switch().unwrap().set_active(true);
    check!(f.controller.test_notice.borrow().as_ref().unwrap().is_visible());
    f.select("non-touch");
    f.controller.control("pointerSpeed").unwrap().scale().unwrap().set_value(0.65);
    f.select("touchpad");
    let natural = f.controller.control("naturalScroll").unwrap();
    check!(natural.switch().unwrap().is_active());
    check!(natural.reset().unwrap().is_visible());
    f.controller.apply_button.emit_clicked();
    settle(0.4);
    let state = f.backend.load().unwrap();
    check!(state.match_profile("pad", "touchpad").get("naturalScroll") == Some("yes"));
    check!(state.match_profile("mouse", "non-touch").get("pointerSpeed") == Some("0.65"));
    check!(f.reload_count() == 1);
    check!(!f.controller.has_pending());
    Ok(())
}

fn input_switch_reset_and_scroll_button_capture(app: &gtk::Application) -> Result<(), String> {
    let f = InputFixture::new(app, "input-switch");
    f.select("touchpad");
    let tap = f.controller.control("tap").unwrap();
    check!(tap.switch().unwrap().is_active()); // tessel-wc default, shown as the value in effect
    tap.switch().unwrap().set_active(false);
    check!(pending_value(&f.controller, "touchpad", "touchpad", "tap") == Some(Some("no".into())));
    f.controller.control("tap").unwrap().reset().unwrap().emit_clicked();
    check!(f.controller.value("tap").is_none());
    check!(f.controller.control("tap").unwrap().switch().unwrap().is_active());
    check!(!f.controller.control("tap").unwrap().reset().unwrap().is_visible());
    f.select("TPPS/2 Elan TrackPoint");
    let gs_system::input_page::Control::ScrollButton { capture, default, .. } = f.controller.control("scrollButton").unwrap() else {
        return Err("scrollButton is not a capture row".into());
    };
    capture.button.emit_clicked();
    check!(capture.listening());
    capture.record(8); // GDK "back" button
    check!(!capture.listening());
    check!(f.controller.value("scrollButton").as_deref() == Some("275"));
    check!(!default.is_active());
    Ok(())
}

fn input_closing_with_pending_changes_asks_apply_discard_or_cancel(app: &gtk::Application) -> Result<(), String> {
    let f = InputFixture::new(app, "input-close");
    let answers = Rc::new(RefCell::new(Vec::<i32>::new()));
    let a = answers.clone();
    gs_base::style::set_chooser(Some(Rc::new(move |_m, _d, _b, callback, _default, _cancel| {
        let answer = a.borrow_mut().remove(0);
        callback(Some(answer));
    })));
    let closed = Rc::new(RefCell::new(0));
    let host = || { let c = closed.clone(); Some(Rc::new(move || *c.borrow_mut() += 1) as Rc<dyn Fn()>) };
    let result = (|| {
        check!(f.controller.can_close(host()));
        f.controller.reset_button.emit_clicked();
        answers.borrow_mut().push(2); // Cancel keeps the edit and the window
        check!(!f.controller.can_close(host()));
        check!(f.controller.has_pending());
        check!(*closed.borrow() == 0);
        answers.borrow_mut().push(1); // Discard
        check!(!f.controller.can_close(host()));
        check!(!f.controller.has_pending());
        check!(*closed.borrow() == 1);
        check!(f.unchanged());
        f.controller.reset_button.emit_clicked();
        answers.borrow_mut().push(0); // Apply, then close
        f.controller.can_close(host());
        settle(0.4);
        check!(!f.controller.has_pending());
        check!(*closed.borrow() == 2);
        check!(!f.unchanged());
        Ok(())
    })();
    gs_base::style::set_chooser(None);
    result
}

fn input_reset_and_discard_do_not_apply(app: &gtk::Application) -> Result<(), String> {
    let f = InputFixture::new(app, "input-reset");
    f.controller.reset_button.emit_clicked();
    check!(f.controller.has_pending());
    check!(f.unchanged());
    f.controller.discard_button.emit_clicked();
    check!(!f.controller.has_pending());
    check!(f.controller.value("pointerSpeed").as_deref() == Some("0.2"));
    Ok(())
}

fn setting(target: &'static str) -> Setting { Setting { target, ..Setting::new("input", "x", "x", "") } }

fn input_search_reveals_touchpad_controls(app: &gtk::Application) -> Result<(), String> {
    let f = InputFixture::new(app, "input-reveal");
    f.controller.reveal_setting(&setting("clickMethod"));
    settle(0.1);
    check!(*f.controller.selected.borrow() == ("touchpad".to_string(), "touchpad".to_string()));
    check!(f.controller.row("clickMethod").unwrap().is_mapped());
    check!(!f.controller.has_pending());
    Ok(())
}

fn input_polling_reports_current_and_applies_without_saving_libinput_edits(app: &gtk::Application) -> Result<(), String> {
    let f = InputFixture::new(app, "input-poll");
    f.select("TPPS/2 Elan TrackPoint");
    let card = f.controller.polling_card.borrow().clone().unwrap();
    check!(wait(|| card.current.text().contains("1000 Hz"), 2.0), "{}", card.current.text());
    check!(!card.apply_button.is_sensitive());
    f.controller.control("leftHanded").unwrap().dropdown().unwrap().set_selected(2);
    let pending = f.controller.pending.borrow().clone();
    card.choice.set_selected(1);
    check!(card.apply_button.is_sensitive());
    card.apply_button.emit_clicked();
    check!(!f.controller.selector.is_sensitive());
    settle(0.3);
    check!(card.current.text().contains("500 Hz"));
    check!(*f.polling.writes.lock().unwrap() == [500]);
    check!(*f.controller.pending.borrow() == pending);
    check!(f.unchanged());
    check!(f.reload_count() == 0);
    check!(f.controller.selector.is_sensitive());
    Ok(())
}

fn input_polling_unavailable_and_failed_write(app: &gtk::Application) -> Result<(), String> {
    let f = InputFixture::new(app, "input-poll-fail");
    f.select("TPPS/2 Elan TrackPoint");
    let card = f.controller.polling_card.borrow().clone().unwrap();
    check!(wait(|| card.current.text().contains("1000 Hz"), 2.0));
    *f.polling.error.lock().unwrap() = "Mouse write failed".into();
    card.choice.set_selected(0);
    card.apply_button.emit_clicked();
    settle(0.3);
    check!(card.detail.text().contains("Mouse write failed"));
    check!(card.current.text().contains("1000 Hz"));
    {
        let mut state = f.polling.state.lock().unwrap();
        state.current = None;
        state.rates.clear();
        state.detail = "Not supported".into();
    }
    card.refresh(false);
    settle(0.2);
    check!(card.current.text().contains("Not reported"));
    check!(!card.choice.is_visible());
    check!(!card.apply_button.is_visible());
    Ok(())
}

fn input_polling_refresh_and_search_do_not_write_or_reset_pending_rate(app: &gtk::Application) -> Result<(), String> {
    let f = InputFixture::new(app, "input-poll-refresh");
    f.controller.reveal_setting(&setting("pollingRate"));
    settle(0.2);
    check!(f.controller.selected.borrow().0 != "non-touch");
    let card = f.controller.polling_card.borrow().clone().unwrap();
    check!(wait(|| card.current.text().contains("1000 Hz"), 2.0));
    card.choice.set_selected(0);
    f.polling.state.lock().unwrap().current = Some(500);
    let _ = card.tick();
    settle(0.2);
    check!(card.current.text().contains("500 Hz"));
    check!(card.value() == Some(125));
    check!(f.polling.writes.lock().unwrap().is_empty());
    check!(f.unchanged());
    f.select("touchpad");
    check!(card.closed.get());
    check!(card.timer.borrow().is_none());
    check!(f.controller.polling_card.borrow().is_none());
    Ok(())
}

fn input_private_compositor_accepts_all_input_options(app: &gtk::Application) -> Result<(), String> {
    let f = InputFixture::new(app, "input-session");
    let config = InputConfig::new(None, None, None, Some(f.base.root.join("private-backup"))).map_err(|e| e.to_string())?;
    let root = std::env::var("GS_ROOT").unwrap();
    check!(config.path().starts_with(&root), "{:?} not under {root}", config.path());
    let original = config.read().map_err(|e| e.to_string())?;
    let values: Vec<(&str, Option<&str>)> = vec![("sendEventsMode", Some("yes")), ("leftHanded", Some("no")), ("pointerSpeed", Some("0.2")),
        ("accelProfile", Some("adaptive")), ("naturalScroll", Some("yes")), ("scrollFactor", Some("1.2")), ("scrollMethod", Some("twofinger")),
        ("tap", Some("yes")), ("tapButtonMap", Some("lrm")), ("clickMethod", Some("buttonAreas")), ("tapAndDrag", Some("yes")),
        ("dragLock", Some("timeout")), ("threeFingerDrag", Some("3")), ("disableWhileTyping", Some("yes")), ("middleEmulation", Some("no"))];
    let result = config.save(&vec![update("touchpad", "touchpad", &values)], &config.load().unwrap());
    let loaded = config.load().map(|s| s.match_profile("touchpad", "touchpad").values_map());
    std::fs::write(config.path(), &original).unwrap();
    result.map_err(|e| e.to_string())?;
    let expected: std::collections::BTreeMap<String, String> = values.iter().map(|(k, v)| (k.to_string(), v.unwrap().to_string())).collect();
    check!(loaded.map_err(|e| e.to_string())? == expected);
    // tessel-wc --reconfigure went to the logging fake on PATH.
    let log = std::fs::read_to_string(Path::new(&root).join("tmp/calls.log")).unwrap_or_default();
    check!(log.contains("tessel-wc --reconfigure"), "{log}");
    Ok(())
}

fn input_remove_override_and_search_targets(app: &gtk::Application) -> Result<(), String> {
    let f = InputFixture::new(app, "input-remove");
    let updates: Updates = vec![update("Mouse", "non-touch", &[("pointerSpeed", Some("1"))])];
    f.backend.save(&updates, &f.backend.load().unwrap()).unwrap();
    f.controller.reload();
    f.select("Mouse");
    check!(f.controller.shared_button.is_visible());
    f.controller.shared_button.emit_clicked();
    check!(!f.controller.body.is_sensitive());
    f.controller.apply_button.emit_clicked();
    settle(0.3);
    check!(!f.backend.load().unwrap().contains("mouse"));
    check!(f.controller.value("pointerSpeed").as_deref() == Some("0.2"));
    // The page registers stable rows for every search target.
    let host = f.base.host.clone();
    let page = gs_system::input_page::build_page_with(&host, Some(f.backend.clone()),
        Some(Arc::new(|| (parse_devices(LAPTOP), String::new()))), Some(f.polling.clone()));
    f.base.window.set_child(Some(&page.widget));
    settle(0.2);
    let reveal = page.reveal_setting.borrow().clone().unwrap();
    let click = Setting { target: "clickMethod", ..Setting::new("input", "areas", "Physical click method", "") };
    reveal(&click);
    settle(0.2);
    let target = page.search_target(&click).unwrap();
    check!(target.is_mapped());
    check!(target.has_css_class("gs-row"));
    check!(page.search_target(&Setting { target: "pollingRate", ..Setting::new("input", "polling", "", "") }).is_some());
    page.close();
    Ok(())
}

const GESTURES: &str = r#"  <touchpad>
    <gesture type="swipe" fingers="3" direction="left"><action name="GoToDesktop" to="right" wrap="no"/></gesture>
    <gesture type="swipe" fingers="3" direction="up"><action name="Execute" command="/usr/bin/tessel-shell-cli show-activities"/></gesture>
    <gesture type="pinch" fingers="4" direction="in"><action name="Execute" command="my-zoom --in"/></gesture>
  </touchpad>
"#;

fn gesture_input() -> String { INPUT.replace("  <hdrOutputs>", &format!("{GESTURES}  <hdrOutputs>")) }

fn choice_index(id: &str) -> u32 { gs_system::gesture_config::CHOICES.iter().position(|(c, _)| *c == id).unwrap() as u32 }

fn gesture_dropdown(c: &InputControls, key: &str) -> Option<gtk::DropDown> { c.control(key).and_then(|c| c.dropdown().cloned()) }

fn input_gesture_card_shows_rc_and_applies_with_the_page(app: &gtk::Application) -> Result<(), String> {
    let f = InputFixture::new(app, "input-gestures");
    let original = gesture_input();
    std::fs::write(&f.path, &original).unwrap();
    f.controller.reload();
    settle(0.1);
    f.select("non-touch");
    check!(gesture_dropdown(&f.controller, "gesture-swipe-3-left").is_none(), "no gestures for mice");
    f.select(&parse_devices(LAPTOP)[0].name);
    check!(gesture_dropdown(&f.controller, "gesture-swipe-3-left").is_none(), "gestures are global, not per touchpad");
    check!(texts(&f.controller.body).iter().any(|t| t.contains("Set them in Touchpad defaults")));
    f.select("touchpad");
    check!(f.controller.gesture_root.is_mapped());
    let shown = texts(&f.controller.gesture_root);
    check!(shown.iter().any(|t| t == "Swipe & pinch gestures") && shown.iter().any(|t| t == "Four-finger pinch out"), "{shown:?}");
    check!(shown.iter().any(|t| t.contains("Two-finger pinch")), "{shown:?}");
    check!(!texts(&f.controller.body).iter().any(|t| t.contains("Pinch-to-zoom and swipe gestures")));
    let all = gs_system::gesture_config::slot_keys();
    check!(all.iter().all(|k| gesture_dropdown(&f.controller, k).is_some()));
    check!(gesture_dropdown(&f.controller, "gesture-swipe-3-left").unwrap().selected() == choice_index("next-workspace"));
    check!(gesture_dropdown(&f.controller, "gesture-swipe-3-up").unwrap().selected() == choice_index("overview"));
    check!(gesture_dropdown(&f.controller, "gesture-swipe-4-down").unwrap().selected() == choice_index("none"));
    let custom = gesture_dropdown(&f.controller, "gesture-pinch-4-in").unwrap();
    let model = custom.model().unwrap();
    check!(model.n_items() == 12 && custom.selected() == 11, "custom shown last and selected");
    check!(model.item(11).and_downcast::<gtk::StringObject>().unwrap().string().as_str() == "Custom");
    check!(!f.controller.apply_button.is_sensitive());
    // Edit, discard: nothing written.
    gesture_dropdown(&f.controller, "gesture-swipe-4-down").unwrap().set_selected(choice_index("close"));
    check!(f.controller.has_pending() && f.controller.apply_button.is_sensitive());
    f.controller.discard_button.emit_clicked();
    settle(0.1);
    check!(!f.controller.has_pending());
    check!(gesture_dropdown(&f.controller, "gesture-swipe-4-down").unwrap().selected() == choice_index("none"));
    // Picking the value it had is no edit; picking Custom again keeps it.
    gesture_dropdown(&f.controller, "gesture-pinch-4-in").unwrap().set_selected(choice_index("lock"));
    gesture_dropdown(&f.controller, "gesture-pinch-4-in").unwrap().set_selected(11);
    gesture_dropdown(&f.controller, "gesture-swipe-3-up").unwrap().set_selected(choice_index("none"));
    gesture_dropdown(&f.controller, "gesture-swipe-3-up").unwrap().set_selected(choice_index("overview"));
    check!(!f.controller.has_pending());
    // A gesture edit and a device edit go out in one write and one reload.
    gesture_dropdown(&f.controller, "gesture-swipe-3-down").unwrap().set_selected(choice_index("show-desktop"));
    gesture_dropdown(&f.controller, "gesture-swipe-3-left").unwrap().set_selected(choice_index("none"));
    f.select("non-touch");
    f.controller.control("pointerSpeed").unwrap().scale().unwrap().set_value(0.5);
    f.select("touchpad");
    check!(gesture_dropdown(&f.controller, "gesture-swipe-3-down").unwrap().selected() == choice_index("show-desktop"), "edits survive switching profile");
    f.controller.apply_button.emit_clicked();
    check!(wait(|| !f.controller.busy.get(), 2.0));
    settle(0.1);
    let text = read(&f.path);
    check!(f.reload_count() == 1);
    check!(!f.controller.has_pending());
    check!(text.contains("<gesture type=\"swipe\" fingers=\"3\" direction=\"down\"><action name=\"ToggleShowDesktop\"/></gesture>"), "{text}");
    check!(!text.contains("direction=\"left\""), "{text}");
    check!(text.contains("my-zoom --in") && text.contains("show-activities"), "{text}");
    check!(f.backend.load().unwrap().match_profile("mouse", "non-touch").get("pointerSpeed") == Some("0.50"), "{text}");
    check!(text[..text.find("<libinput>").unwrap()] == original[..original.find("<libinput>").unwrap()]);
    check!(text[text.find("</touchpad>").unwrap()..] == original[original.find("</touchpad>").unwrap()..]);
    check!(gesture_dropdown(&f.controller, "gesture-swipe-3-down").unwrap().selected() == choice_index("show-desktop"), "the page shows what was saved");
    Ok(())
}

fn input_gestures_without_a_section_and_search(app: &gtk::Application) -> Result<(), String> {
    let f = InputFixture::new(app, "input-gestures-new");
    check!(f.controller.gestures.borrow().as_ref().is_some_and(|g| !g.present));
    f.controller.reveal_setting(&setting("touchpadGestures"));
    settle(0.1);
    check!(*f.controller.selected.borrow() == ("touchpad".to_string(), "touchpad".to_string()));
    check!(f.controller.gesture_root.is_mapped());
    check!(gs_system::gesture_config::slot_keys().iter().all(|k| gesture_dropdown(&f.controller, k).unwrap().selected() == 0));
    f.select("non-touch");
    f.controller.reveal_setting(&setting("gesture-pinch-4-out"));
    settle(0.1);
    check!(f.controller.row("gesture-pinch-4-out").unwrap().is_mapped());
    gesture_dropdown(&f.controller, "gesture-pinch-4-out").unwrap().set_selected(choice_index("fullscreen"));
    f.controller.apply_button.emit_clicked();
    check!(wait(|| !f.controller.busy.get(), 2.0));
    settle(0.1);
    let text = read(&f.path);
    check!(text.contains("  <touchpad>\n    <gesture type=\"pinch\" fingers=\"4\" direction=\"out\"><action name=\"ToggleFullscreen\"/></gesture>\n  </touchpad>\n</labwc_config>"), "{text}");
    check!(text.starts_with(&INPUT[..INPUT.find("</labwc_config>").unwrap()]));
    // Setting the only gesture back to Do nothing keeps an empty section (the user's choice).
    gesture_dropdown(&f.controller, "gesture-pinch-4-out").unwrap().set_selected(0);
    f.controller.apply_button.emit_clicked();
    check!(wait(|| !f.controller.busy.get(), 2.0));
    settle(0.1);
    let text = read(&f.path);
    check!(text.contains("  <touchpad/>\n</labwc_config>") && !text.contains("<gesture"), "{text}");
    check!(f.reload_count() == 2);
    // A broken section is reported in the card; device settings still work.
    std::fs::write(&f.path, INPUT.replace("</labwc_config>", "<touchpad/><touchpad/></labwc_config>")).unwrap();
    f.controller.reload();
    settle(0.1);
    check!(f.controller.gestures.borrow().is_none());
    check!(texts(&f.controller.gesture_root).iter().any(|t| t.contains("at most one touchpad section")));
    Ok(())
}

fn input_window_drag_card_applies_with_the_page(app: &gtk::Application) -> Result<(), String> {
    let f = InputFixture::new(app, "input-window-drag");
    let drag = |c: &InputControls| c.control("windowDrag").and_then(|c| c.dropdown().cloned());
    f.select("touchpad");
    check!(drag(&f.controller).is_none(), "window dragging is shown with Mouse defaults");
    f.controller.reveal_setting(&setting("windowDrag"));
    settle(0.1);
    check!(f.controller.selected.borrow().0 == "non-touch");
    check!(f.controller.window_drag_root.is_mapped());
    let shown = texts(&f.controller.window_drag_root);
    check!(shown.iter().any(|t| t == "Window dragging") && shown.iter().any(|t| t == "Hold this key and drag to move a window"), "{shown:?}");
    let control = drag(&f.controller).ok_or("no window drag control")?;
    let model = control.model().unwrap();
    let names: Vec<String> = (0..model.n_items()).map(|i| model.item(i).and_downcast::<gtk::StringObject>().unwrap().string().to_string()).collect();
    check!(names == ["Super", "Super or Alt", "Alt"], "{names:?}");
    check!(control.selected() == 0 && !f.controller.apply_button.is_sensitive());
    // Edit, discard: nothing written.
    control.set_selected(1);
    check!(f.controller.has_pending() && f.controller.apply_button.is_sensitive());
    control.set_selected(0);
    check!(!f.controller.has_pending(), "picking the value it had is no edit");
    control.set_selected(1);
    f.controller.discard_button.emit_clicked();
    settle(0.1);
    check!(!f.controller.has_pending() && f.unchanged());
    check!(drag(&f.controller).unwrap().selected() == 0);
    // Alt only, together with a device edit: one write, one reload.
    drag(&f.controller).unwrap().set_selected(2);
    f.controller.control("pointerSpeed").unwrap().scale().unwrap().set_value(0.5);
    f.select("touchpad");
    f.select("non-touch");
    check!(drag(&f.controller).unwrap().selected() == 2, "the edit survives switching profile");
    f.controller.apply_button.emit_clicked();
    check!(wait(|| !f.controller.busy.get(), 2.0));
    settle(0.1);
    let text = read(&f.path);
    check!(f.reload_count() == 1 && !f.controller.has_pending());
    let block = tessel_core::session_keys::window_drag_xml("alt").unwrap();
    check!(text.contains(&format!("</context>\n    {block}</mouse>")), "{text}");
    check!(f.backend.load_window_drag().unwrap() == "alt");
    check!(f.backend.load().unwrap().match_profile("mouse", "non-touch").get("pointerSpeed") == Some("0.50"), "{text}");
    check!(text[..text.find("<mouse>").unwrap()] == INPUT[..INPUT.find("<mouse>").unwrap()]);
    check!(drag(&f.controller).unwrap().selected() == 2, "the page shows what was saved");
    // Back to Super, the default, removes the block again.
    drag(&f.controller).unwrap().set_selected(0);
    f.controller.apply_button.emit_clicked();
    check!(wait(|| !f.controller.busy.get(), 2.0));
    settle(0.1);
    let text = read(&f.path);
    check!(!text.contains("window drag") && text.contains("<mouse><default/><context name=\"Root\"><mousebind button=\"Right\" action=\"Press\"/></context></mouse>"), "{text}");
    check!(f.reload_count() == 2);
    // A broken block is reported in the card; device settings still work.
    std::fs::write(&f.path, INPUT.replace("</mouse>", "<!-- Tessel window drag begin: alt --></mouse>")).unwrap();
    f.controller.reload();
    settle(0.1);
    check!(f.controller.window_drag.borrow().is_none() && drag(&f.controller).is_none());
    check!(texts(&f.controller.window_drag_root).iter().any(|t| t.contains("repair its markers")));
    check!(f.controller.state.borrow().is_some());
    Ok(())
}

/// Issue #117: the extra mouse buttons card lists the side buttons, records
/// another button, and writes its block with the page's Apply.
fn input_mouse_buttons_card_applies_with_the_page(app: &gtk::Application) -> Result<(), String> {
    use gs_system::mouse_buttons_config::Binding;
    let f = InputFixture::new(app, "input-mouse-buttons");
    *f.controller.applications.borrow_mut() = Rc::new(Vec::new);
    let choice = |c: &InputControls, button: u32| c.control(&format!("mouseButton-{button}")).and_then(|c| c.dropdown().cloned());
    f.select("touchpad");
    check!(choice(&f.controller, 0x113).is_none(), "mouse buttons are shown with Mouse defaults");
    f.controller.reveal_setting(&setting("mouseButtons"));
    settle(0.1);
    check!(f.controller.selected.borrow().0 == "non-touch" && f.controller.mouse_buttons_root.is_mapped());
    let shown = texts(&f.controller.mouse_buttons_root);
    for wanted in ["Extra mouse buttons", "Back side button", "Forward side button", "Another button"] {
        check!(shown.iter().any(|t| t == wanted), "{wanted} missing: {shown:?}");
    }
    let side = choice(&f.controller, 0x113).ok_or("no side button control")?;
    let model = side.model().unwrap();
    let names: Vec<String> = (0..model.n_items()).map(|i| model.item(i).and_downcast::<gtk::StringObject>().unwrap().string().to_string()).collect();
    check!(names[..4] == ["Default (the application decides)", "Middle click", "Keyboard shortcut", "Run a command or application"], "{names:?}");
    check!(names.iter().any(|n| n == "Move window to the next monitor") && names.len() == 16, "{names:?}");
    check!(side.selected() == 0 && !f.controller.has_pending());
    // Middle click, then back: no edit.
    side.set_selected(1);
    check!(f.controller.has_pending());
    settle(0.1);
    choice(&f.controller, 0x113).unwrap().set_selected(0);
    check!(!f.controller.has_pending(), "picking the value it had is no edit");
    settle(0.1);
    // A keyboard shortcut opens the key dialog; its key is kept.
    choice(&f.controller, 0x113).unwrap().set_selected(2);
    settle(0.1);
    let dialog = f.controller.mouse_button_dialog.borrow().clone().ok_or("no key dialog")?;
    check!(dialog.window.is_visible());
    dialog.window.close();
    settle(0.1);
    f.controller.set_mouse_button_keys(0x113, "C-c");
    settle(0.1);
    check!(texts(&f.controller.mouse_buttons_root).iter().any(|t| t == "Sends Ctrl + C."), "{:?}", texts(&f.controller.mouse_buttons_root));
    // Another button, recorded with “Press a button…”: left and right cannot be used.
    let capture = f.controller.mouse_button_capture.borrow().clone().ok_or("no capture")?;
    capture.button.emit_clicked();
    check!(capture.listening());
    capture.record(1);
    check!(capture.button.label().unwrap() == "That button cannot be used. Try another.");
    capture.button.emit_clicked();
    capture.record(13);
    settle(0.1);
    let thirteen = choice(&f.controller, 0x118).ok_or("button 13 was not listed")?;
    check!(texts(&f.controller.mouse_buttons_root).iter().any(|t| t == "Button 13"));
    // Run a command: an entry appears.
    thirteen.set_selected(3);
    settle(0.1);
    let entry = find_widget::<gtk::Entry>(&f.controller.mouse_buttons_root).ok_or("no command entry")?;
    entry.set_text("tessel-files --new-window");
    choice(&f.controller, 0x114).unwrap().set_selected(4);
    settle(0.1);
    f.controller.apply_button.emit_clicked();
    check!(wait(|| !f.controller.busy.get(), 2.0));
    settle(0.1);
    let text = read(&f.path);
    check!(f.reload_count() == 1 && !f.controller.has_pending(), "{}", f.controller.status.text());
    check!(f.backend.load_mouse_buttons().unwrap() == vec![(0x113, Binding::Keys("C-c".into())), (0x114, Binding::Action("next-workspace".into())),
                                                            (0x118, Binding::Command("tessel-files --new-window".into()))], "{text}");
    check!(text.contains("<mousebind button=\"280\" action=\"Press\"><action name=\"Execute\" command=\"tessel-files --new-window\"/></mousebind>"), "{text}");
    check!(text[..text.find("<mouse>").unwrap()] == INPUT[..INPUT.find("<mouse>").unwrap()]);
    check!(choice(&f.controller, 0x118).is_some(), "the page shows what was saved");
    // An empty key is refused at Apply.
    choice(&f.controller, 0x113).unwrap().set_selected(0);
    settle(0.1);
    choice(&f.controller, 0x114).unwrap().set_selected(2);
    settle(0.1);
    if let Some(dialog) = f.controller.mouse_button_dialog.borrow().clone() { dialog.window.close() }
    settle(0.1);
    f.controller.apply_button.emit_clicked();
    check!(wait(|| !f.controller.busy.get(), 2.0));
    check!(f.controller.status.text().contains("Choose a key combination"), "{}", f.controller.status.text());
    check!(f.reload_count() == 1);
    // Every button back to Default removes the block.
    for button in [0x113, 0x114, 0x118] {
        if let Some(control) = choice(&f.controller, button) { control.set_selected(0) }
        settle(0.1);
    }
    f.controller.apply_button.emit_clicked();
    check!(wait(|| !f.controller.busy.get(), 2.0));
    settle(0.1);
    check!(f.unchanged(), "{}", read(&f.path));
    // A block edited by hand is reported; device settings still work.
    std::fs::write(&f.path, INPUT.replace("</mouse>", "<!-- Tessel mouse buttons begin --></mouse>")).unwrap();
    f.controller.reload();
    settle(0.1);
    check!(f.controller.mouse_buttons.borrow().is_none() && choice(&f.controller, 0x113).is_none());
    check!(texts(&f.controller.mouse_buttons_root).iter().any(|t| t.contains("edited by hand")));
    check!(f.controller.state.borrow().is_some());
    Ok(())
}

fn snapping_input() -> String {
    INPUT.replace("  <hdrOutputs>", "  <snapping>\n    <range inner=\"20\" outer=\"10\"/>\n    <cornerRange>40</cornerRange>\n  </snapping>\n  <hdrOutputs>")
}

fn input_snap_barrier_applies_with_the_page(app: &gtk::Application) -> Result<(), String> {
    let f = InputFixture::new(app, "input-snap-barrier");
    let original = snapping_input();
    std::fs::write(&f.path, &original).unwrap();
    f.controller.reload();
    settle(0.1);
    let barrier = |c: &InputControls| c.control("snapBarrier").and_then(|c| c.dropdown().cloned());
    f.select("touchpad");
    check!(barrier(&f.controller).is_none(), "the resistance is shown with Mouse defaults");
    f.controller.reveal_setting(&setting("snapBarrier"));
    settle(0.1);
    check!(f.controller.selected.borrow().0 == "non-touch");
    check!(f.controller.snap_barrier_root.is_mapped());
    let shown = texts(&f.controller.window_drag_root);
    check!(shown.iter().any(|t| t == "Resistance at display borders"), "{shown:?}");
    let control = barrier(&f.controller).ok_or("no resistance control")?;
    check!(names(&control) == ["Off", "Low", "Medium", "High"], "{:?}", names(&control));
    check!(control.selected() == 2 && !f.controller.apply_button.is_sensitive(), "Medium is the default");
    // Pick and pick back: no edit. Discard: nothing written.
    control.set_selected(3);
    check!(f.controller.has_pending());
    control.set_selected(2);
    check!(!f.controller.has_pending());
    control.set_selected(0);
    f.controller.discard_button.emit_clicked();
    settle(0.1);
    check!(read(&f.path) == original && barrier(&f.controller).unwrap().selected() == 2);
    // High with a window drag edit: one write, one reload, the other snapping children kept.
    barrier(&f.controller).unwrap().set_selected(3);
    f.controller.control("windowDrag").and_then(|c| c.dropdown().cloned()).unwrap().set_selected(1);
    f.controller.apply_button.emit_clicked();
    check!(wait(|| !f.controller.busy.get(), 2.0));
    settle(0.1);
    let text = read(&f.path);
    check!(f.reload_count() == 1 && !f.controller.has_pending());
    check!(text.contains("<snapping>\n    <range inner=\"20\" outer=\"10\"/>\n    <cornerRange>40</cornerRange>\n    <barrier>200</barrier>\n  </snapping>"), "{text}");
    check!(f.backend.load_snap_barrier().unwrap() == 200 && f.backend.load_window_drag().unwrap() == "both");
    check!(barrier(&f.controller).unwrap().selected() == 3, "the page shows what was saved");
    // Off, then back to Medium, the default: the element goes again.
    barrier(&f.controller).unwrap().set_selected(0);
    f.controller.apply_button.emit_clicked();
    check!(wait(|| !f.controller.busy.get(), 2.0));
    settle(0.1);
    check!(read(&f.path).contains("<cornerRange>40</cornerRange>\n    <barrier>0</barrier>\n  </snapping>"), "{}", read(&f.path));
    barrier(&f.controller).unwrap().set_selected(2);
    f.controller.control("windowDrag").and_then(|c| c.dropdown().cloned()).unwrap().set_selected(0);
    f.controller.apply_button.emit_clicked();
    check!(wait(|| !f.controller.busy.get(), 2.0));
    settle(0.1);
    check!(read(&f.path) == original, "{}", read(&f.path));
    check!(f.reload_count() == 3);
    // A value set by hand is one more choice; a malformed one is reported, device settings still work.
    std::fs::write(&f.path, original.replace("<cornerRange>", "<barrier>75</barrier><cornerRange>")).unwrap();
    f.controller.reload();
    settle(0.1);
    let control = barrier(&f.controller).ok_or("no resistance control")?;
    check!(names(&control).last().map(String::as_str) == Some("75 px") && control.selected() == 4, "{:?}", names(&control));
    std::fs::write(&f.path, original.replace("<cornerRange>", "<barrier>soft</barrier><cornerRange>")).unwrap();
    f.controller.reload();
    settle(0.1);
    check!(barrier(&f.controller).is_none() && f.controller.snap_barrier.borrow().is_none());
    check!(texts(&f.controller.window_drag_root).iter().any(|t| t.contains("not a number of pixels")));
    check!(f.controller.state.borrow().is_some() && barrier(&f.controller).is_none() && f.controller.control("windowDrag").is_some());
    Ok(())
}

/// The real nested compositor reads `<snapping><barrier>` after Apply: its
/// `tessel-wc --reconfigure` makes it read rc.xml again, and every read of a
/// deprecated `<snapping><range>` logs a line to its log.
fn input_snap_barrier_reconfigures_the_private_compositor(app: &gtk::Application) -> Result<(), String> {
    let root = PathBuf::from(std::env::var("GS_ROOT").unwrap());
    let runtime = std::env::var("XDG_RUNTIME_DIR").unwrap_or_default();
    check!(runtime.starts_with(root.to_str().unwrap()), "not a private session: {runtime}");
    let backend = InputConfig::new(None, None, None, Some(root.join("tmp/snap-backup"))).map_err(|e| e.to_string())?;
    check!(backend.path().starts_with(&root), "{:?}", backend.path());
    let config_before = backend.read().map_err(|e| e.to_string())?;
    let rc = INPUT.replace("  <hdrOutputs>", "  <snapping><range>10</range><cornerRange>40</cornerRange></snapping>\n  <hdrOutputs>");
    std::fs::write(backend.path(), &rc).unwrap();
    // The fake on PATH logs the call, then runs the private compositor's own binary.
    let fake = root.join("bin/tessel-wc");
    let saved_fake = std::fs::read(&fake).unwrap();
    std::fs::write(&fake, format!("#!/bin/sh\nprintf '%s\\n' \"tessel-wc $*\" >> '{0}/tmp/calls.log'\n\
        case \"$XDG_RUNTIME_DIR\" in '{0}'/*) ;; *) exit 1;; esac\n\
        [ \"$*\" = --reconfigure ] && exec \"$(readlink /proc/$TESSEL_WC_PID/exe)\" --reconfigure\nexit 0\n", root.display())).unwrap();
    let log = root.join("tessel-wc.log");
    let reads = || read(&log).matches("<snapping><range> is deprecated").count();
    let before = reads();
    let base = Base::new(app, "input-snap-reconfigure");
    let controller = InputControls::new(Some(backend.clone()), Some(Arc::new(|| (parse_devices(LAPTOP), String::new()))),
                                        Some(FakePolling::new()));
    base.window.set_child(Some(&controller.widget));
    settle(0.2);
    controller.reveal_setting(&setting("snapBarrier"));
    settle(0.1);
    let result: Result<(), String> = (|| {
        let control = controller.control("snapBarrier").and_then(|c| c.dropdown().cloned()).ok_or("no resistance control")?;
        control.set_selected(1);
        controller.apply_button.emit_clicked();
        check!(wait(|| !controller.busy.get(), 6.0));
        settle(0.1);
        check!(controller.status.text() == "Input settings applied and saved.", "{}", controller.status.text());
        let text = read(backend.path());
        check!(text.contains("<snapping><range>10</range><cornerRange>40</cornerRange>\n    <barrier>50</barrier></snapping>"), "{text}");
        let calls = read(&root.join("tmp/calls.log"));
        check!(calls.lines().filter(|l| *l == "tessel-wc --reconfigure").count() >= 1, "{calls}");
        check!(wait(|| reads() == before + 1, 3.0), "the compositor read rc.xml {} times after Apply", reads() - before);
        Ok(())
    })();
    controller.close();
    std::fs::write(&fake, saved_fake).unwrap();
    std::fs::write(backend.path(), config_before).unwrap();
    result
}

// ---- workspaces ------------------------------------------------------------

fn workspace_controls_load_apply_and_report_errors(app: &gtk::Application) -> Result<(), String> {
    let base = Base::new(app, "workspaces");
    let path = base.root.join("rc.xml");
    std::fs::write(&path, "<labwc_config><desktops number=\"4\"/></labwc_config>").unwrap();
    let reloads = Arc::new(Mutex::new(0));
    let r = reloads.clone();
    let config = WorkspaceConfig::at(&path, base.root.join("backups"), Arc::new(move || { *r.lock().unwrap() += 1; Ok(()) }));
    let controls = WorkspaceControls::new(Some(Rc::new(config)));
    base.window.set_child(Some(&controls.widget));
    settle(0.1);
    check!(controls.count.value_as_int() == 4);
    check!(controls.limit.text() == "This control supports 1–100 workspaces. tessel-wc has no fixed workspace-count cap.");
    controls.count.set_value(6.0);
    controls.refresh(); // keeps the unapplied edit
    check!(controls.count.value_as_int() == 6);
    check!(controls.apply());
    check!(read(&path).contains("number=\"6\""));
    check!(*reloads.lock().unwrap() == 1);
    std::fs::write(&path, "<labwc_config><desktops number=\"2\"/></labwc_config>").unwrap();
    controls.count.set_value(3.0);
    check!(!controls.apply());
    check!(controls.status.has_css_class("error") && controls.status.is_visible());
    check!(controls.status.text().contains("changed elsewhere"));
    let broken = WorkspaceConfig::at(base.root.join("missing/dir/rc.xml"), base.root.join("b"), Arc::new(|| Ok(())));
    std::fs::create_dir_all(base.root.join("missing/dir")).unwrap();
    std::fs::write(base.root.join("missing/dir/rc.xml"), "<other/>").unwrap();
    let failing = WorkspaceControls::new(Some(Rc::new(broken)));
    check!(!failing.count.is_sensitive());
    check!(failing.status.is_visible() && !failing.status.has_css_class("error"));
    check!(failing.apply());
    Ok(())
}

// ---- every section ---------------------------------------------------------

// ---- startup apps ----------------------------------------------------------

/// Every file under a directory with its bytes (links as their target).
fn tree(dir: &Path) -> Vec<(String, Vec<u8>)> {
    let mut found = Vec::new();
    fn walk(base: &Path, dir: &Path, found: &mut Vec<(String, Vec<u8>)>) {
        let Ok(items) = std::fs::read_dir(dir) else { return };
        for item in items.flatten() {
            let path = item.path();
            let name = path.strip_prefix(base).unwrap().display().to_string();
            match std::fs::symlink_metadata(&path) {
                Ok(m) if m.is_dir() => walk(base, &path, found),
                Ok(m) if m.file_type().is_symlink() => found.push((name, std::fs::read_link(&path).unwrap().display().to_string().into_bytes())),
                Ok(_) => found.push((name, std::fs::read(&path).unwrap_or_default())),
                Err(_) => {}
            }
        }
    }
    walk(dir, dir, &mut found);
    found.sort();
    found
}

fn autostart_options(root: &Path, runner: AutostartRunner) -> AutostartOptions {
    let apps = root.join("apps");
    let tool = root.join("home/bin/tool").display().to_string();
    AutostartOptions {
        user_dir: Some(root.join("cfg/autostart")),
        system_dirs: Some(vec![root.join("etc/autostart")]),
        desktops: Some(vec!["Tessel".into(), "wlroots".into()]),
        languages: Some(Vec::new()),
        home: Some(root.join("home")),
        exists: Some(Arc::new(move |p: &str| matches!(p, "true" | "sh" | "/usr/bin/true") || p == tool)),
        applications: Some(Rc::new(move || vec![
            AppChoice { id: "org.x.Chat.desktop".into(), name: "Chat".into(), icon: None, path: apps.join("org.x.Chat.desktop") },
            AppChoice { id: "applet.desktop".into(), name: "Applet".into(), icon: None, path: apps.join("applet.desktop") },
            AppChoice { id: "org.x.Music.desktop".into(), name: "Music".into(), icon: None, path: apps.join("org.x.Music.desktop") },
        ])),
        runner: Some(runner),
    }
}

fn put(dir: &Path, name: &str, content: &[u8]) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join(name), content).unwrap();
}

fn autostart_fixtures(root: &Path) {
    let (user, system, apps) = (root.join("cfg/autostart"), root.join("etc/autostart"), root.join("apps"));
    put(&user, "mine.desktop", b"# mine\n[Desktop Entry]\nType=Application\nName=Mine\nExec=true --mine\n");
    put(&user, "backup.desktop", b"[Desktop Entry]\nType=Application\nName=Backup\nExec=sh -c \"echo hi\"\nX-Tessel-Autostart=command\n");
    put(&user, "broken.desktop", b"[Desktop Entry]\nType=Application\nName=\xff\nExec=true\n");
    put(&user, "changed.desktop", b"[Desktop Entry]\nType=Application\nName=Changed\nExec=true --changed\n");
    put(&user, "nm-applet.desktop", b"[Desktop Entry]\nType=Application\nName=Network\nExec=true\nNotShowIn=Tessel;\n");
    put(&system, "applet.desktop", b"[Desktop Entry]\nType=Application\nName=Applet\nExec=true --tray\n");
    put(&system, "changed.desktop", b"[Desktop Entry]\nType=Application\nName=Changed\nExec=true\n");
    put(&system, "nm-applet.desktop", b"[Desktop Entry]\nType=Application\nName=Network\nExec=true\n");
    put(&system, "gnome-only.desktop", b"[Desktop Entry]\nType=Application\nName=GNOME thing\nExec=true\nOnlyShowIn=GNOME;\n");
    put(&system, "tessel-plumbing.desktop", b"[Desktop Entry]\nType=Application\nName=Plumbing\nExec=true\n");
    put(&system, "gone.desktop", b"[Desktop Entry]\nType=Application\nName=Gone\nExec=nope-zz\n");
    put(&apps, "org.x.Chat.desktop", b"[Desktop Entry]\nType=Application\nName=Chat\nExec=sh -c \"exit 0\" %U\nNoDisplay=true\nOnlyShowIn=GNOME;\n");
    put(&apps, "applet.desktop", b"[Desktop Entry]\nType=Application\nName=Applet\nExec=true --tray\n");
    put(&apps, "org.x.Music.desktop", b"[Desktop Entry]\nType=Application\nName=Music\nTerminal=true\nExec=true\n");
}

fn group_ids(c: &AutostartPage, group: gs_system::autostart::Group) -> Vec<String> {
    c.rows.borrow().iter().filter(|r| r.group == group).map(|r| r.id.clone()).collect()
}

fn row_switch(c: &AutostartPage, id: &str) -> Option<gtk::Switch> { c.rows.borrow().iter().find(|r| r.id == id).map(|r| r.switch.clone()) }

fn autostart_lists_entries_and_switches_write_private_files(app: &gtk::Application) -> Result<(), String> {
    use gs_system::autostart::Group;
    let base = Base::new(app, "autostart-list");
    autostart_fixtures(&base.root);
    let system_before = tree(&base.root.join("etc"));
    let real = PathBuf::from(std::env::var("XDG_CONFIG_HOME").unwrap()).join("autostart");
    let page = base.show(gs_system::autostart_page::build_page_with(autostart_options(&base.root, AutostartRunner::Thread)));
    let c = page.controller::<AutostartPage>().unwrap();
    check!(wait(|| c.is_loaded() && !c.is_busy(), 5.0), "never loaded");
    check!(group_ids(&c, Group::Yours) == ["backup.desktop", "broken.desktop", "changed.desktop", "mine.desktop"], "{:?}", group_ids(&c, Group::Yours));
    check!(group_ids(&c, Group::System) == ["applet.desktop"], "{:?}", group_ids(&c, Group::System));
    let shown = texts(&page.widget);
    for text in ["Startup Apps", "Your startup apps", "Add…", "Started by the system or other programs", "Changes apply the next time you sign in.",
                 "Mine", "true --mine", "Backup", "sh -c 'echo hi'", "Applet", "true --tray"] {
        check!(shown.iter().any(|t| t == text), "missing {text:?} in {shown:?}");
    }
    for hidden in ["Network", "GNOME thing", "Plumbing", "Gone"] {
        check!(!shown.iter().any(|t| t == hidden), "{hidden} should not be listed");
    }
    // Search targets and their labels.
    for (key, label) in [("autostart-apps", "Your startup apps"), ("autostart-add", "Add…"), ("autostart-system", "Started by the system or other programs")] {
        let setting = Setting { section: "autostart", key, title: "x", detail: "", keywords: "", labels: &[], target: "", subpage: "" };
        check!(page.search_target(&setting).is_some(), "no target {key}");
        check!(shown.iter().any(|t| t == label), "no label {label:?} on the page");
    }
    {
        let rows = c.rows.borrow();
        let row = |id: &str| rows.iter().find(|r| r.id == id).unwrap();
        check!(row("backup.desktop").edit.is_some() && row("backup.desktop").remove.is_some());
        check!(row("mine.desktop").edit.is_none() && row("mine.desktop").remove.is_some());
        check!(row("applet.desktop").edit.is_none() && row("applet.desktop").remove.is_none());
        check!(!row("broken.desktop").switch.is_sensitive() && row("broken.desktop").note.is_visible());
        check!(row("changed.desktop").note.is_visible() && row("changed.desktop").note.text().contains("Remove brings"), "{}", row("changed.desktop").note.text());
        check!(row("mine.desktop").switch.is_active() && row("applet.desktop").switch.is_active());
    }
    // A user entry: off and on again, byte for byte.
    row_switch(&c, "mine.desktop").unwrap().set_active(false);
    check!(wait(|| !c.is_busy(), 5.0));
    check!(read(&base.root.join("cfg/autostart/mine.desktop")) == "# mine\n[Desktop Entry]\nHidden=true\nType=Application\nName=Mine\nExec=true --mine\n");
    check!(!row_switch(&c, "mine.desktop").unwrap().is_active());
    row_switch(&c, "mine.desktop").unwrap().set_active(true);
    check!(wait(|| !c.is_busy(), 5.0));
    check!(read(&base.root.join("cfg/autostart/mine.desktop")) == "# mine\n[Desktop Entry]\nType=Application\nName=Mine\nExec=true --mine\n");
    // A system entry: an override in the user's directory, then none.
    row_switch(&c, "applet.desktop").unwrap().set_active(false);
    check!(wait(|| !c.is_busy(), 5.0));
    check!(read(&base.root.join("cfg/autostart/applet.desktop")) == "[Desktop Entry]\nHidden=true\nType=Application\nName=Applet\nExec=true --tray\n");
    check!(group_ids(&c, Group::System) == ["applet.desktop"] && !row_switch(&c, "applet.desktop").unwrap().is_active());
    row_switch(&c, "applet.desktop").unwrap().set_active(true);
    check!(wait(|| !c.is_busy(), 5.0));
    check!(!base.root.join("cfg/autostart/applet.desktop").exists());
    check!(row_switch(&c, "applet.desktop").unwrap().is_active());
    // A refused write is shown on the page and the switch shows the real state.
    let user = base.root.join("cfg/autostart");
    std::fs::set_permissions(&user, std::fs::Permissions::from_mode(0o555)).unwrap();
    let writable = std::fs::write(user.join(".probe"), b"").is_ok();
    if !writable {
        row_switch(&c, "mine.desktop").unwrap().set_active(false);
        check!(wait(|| !c.is_busy(), 5.0));
        check!(c.error.is_visible() && c.error.text().contains("Could not"), "{}", c.error.text());
        check!(row_switch(&c, "mine.desktop").unwrap().is_active(), "the switch went back");
    }
    std::fs::set_permissions(&user, std::fs::Permissions::from_mode(0o755)).unwrap();
    let _ = std::fs::remove_file(user.join(".probe"));
    // Files changed elsewhere are read again when the page is shown.
    put(&user, "later.desktop", b"[Desktop Entry]\nType=Application\nName=Later\nExec=true\n");
    page.activate();
    check!(wait(|| !c.is_busy() && group_ids(&c, Group::Yours).contains(&"later.desktop".to_owned()), 5.0));
    check!(!c.error.is_visible(), "{}", c.error.text());
    check!(tree(&base.root.join("etc")) == system_before, "a system file changed");
    check!(!real.exists(), "the session's autostart directory was touched");
    base.keep(page);
    Ok(())
}

fn autostart_add_edit_and_remove(app: &gtk::Application) -> Result<(), String> {
    use gs_system::autostart::Group;
    let base = Base::new(app, "autostart-add");
    autostart_fixtures(&base.root);
    let system_before = tree(&base.root.join("etc"));
    let apps_before = tree(&base.root.join("apps"));
    let real = PathBuf::from(std::env::var("XDG_CONFIG_HOME").unwrap()).join("autostart");
    let answers = Rc::new(RefCell::new(Vec::<(String, String)>::new()));
    let answer = Rc::new(std::cell::Cell::new(Some(1)));
    let (log, reply) = (answers.clone(), answer.clone());
    gs_base::style::set_chooser(Some(Rc::new(move |message: &str, detail: &str, _buttons: &[String], callback: Box<dyn FnOnce(Option<i32>)>, _d: i32, _c: Option<i32>| {
        log.borrow_mut().push((message.to_owned(), detail.to_owned()));
        callback(reply.get());
    })));
    let result = (|| -> Result<(), String> {
        let page = base.show(gs_system::autostart_page::build_page_with(autostart_options(&base.root, AutostartRunner::Inline)));
        let c = page.controller::<AutostartPage>().unwrap();
        check!(c.is_loaded());
        let user = base.root.join("cfg/autostart");
        // Choose an application: the chooser lists what can start (no terminal apps are offered by the real source).
        c.add_application.emit_clicked();
        let chooser = c.chooser.borrow().clone().ok_or("no chooser")?;
        check!(chooser.window.is_visible());
        chooser.search.set_text("cha");
        check!(wait(|| chooser.first_visible().is_some_and(|r| r.index() == 0) && chooser.row_of("applet.desktop").is_some_and(|r| !r.is_child_visible()), 2.0),
               "the search did not filter");
        chooser.choose(chooser.first_visible());
        check!(!chooser.window.is_visible());
        let chat = read(&user.join("org.x.Chat.desktop"));
        check!(chat == "[Desktop Entry]\nType=Application\nName=Chat\nExec=sh -c \"exit 0\" %U\nX-Tessel-Autostart=application\n", "{chat}");
        check!(group_ids(&c, Group::Yours).contains(&"org.x.Chat.desktop".to_owned()));
        check!(c.revealed.borrow().as_deref() == Some("org.x.Chat.desktop"));
        // An application already starting from the system: turned on, not copied.
        row_switch(&c, "applet.desktop").unwrap().set_active(false);
        check!(user.join("applet.desktop").exists());
        c.add_application.emit_clicked();
        let chooser = c.chooser.borrow().clone().unwrap();
        chooser.choose(chooser.row_of("applet.desktop"));
        check!(!user.join("applet.desktop").exists() && row_switch(&c, "applet.desktop").unwrap().is_active());
        check!(c.revealed.borrow().as_deref() == Some("applet.desktop"));
        // A terminal application is refused with a message, nothing written.
        c.add_application.emit_clicked();
        let chooser = c.chooser.borrow().clone().unwrap();
        chooser.choose(chooser.row_of("org.x.Music.desktop"));
        check!(c.error.is_visible() && c.error.text().contains("terminal"), "{}", c.error.text());
        check!(!user.join("org.x.Music.desktop").exists());
        // Enter a command: problems stay in the dialog.
        c.add_command.emit_clicked();
        let dialog = c.dialog.borrow().clone().ok_or("no dialog")?;
        check!(dialog.window.is_visible());
        dialog.command.set_text("true");
        check!(!dialog.submit());
        check!(dialog.error.is_visible() && dialog.error.text() == "Enter a name.", "{}", dialog.error.text());
        dialog.name.set_text("Sync notes");
        dialog.command.set_text("nope-zz --x");
        check!(!dialog.submit() && dialog.error.text().contains("nope-zz") && dialog.window.is_visible());
        dialog.command.set_text("sh -c 'unclosed");
        check!(!dialog.submit() && dialog.error.text().contains("quotation"));
        dialog.command.set_text("bin/tool");
        check!(!dialog.submit() && dialog.error.text().contains("full path"));
        dialog.command.set_text("~/bin/tool --sync \"my notes\" 100%");
        check!(dialog.submit());
        check!(!dialog.window.is_visible());
        let tool = base.root.join("home/bin/tool").display().to_string();
        let text = read(&user.join("sync-notes.desktop"));
        check!(text == format!("[Desktop Entry]\nType=Application\nName=Sync notes\nExec={tool} --sync \"my notes\" 100%%\nX-Tessel-Autostart=command\n"), "{text}");
        check!(c.revealed.borrow().as_deref() == Some("sync-notes.desktop"));
        // Edit… shows what is there and keeps the file name.
        let edit = c.rows.borrow().iter().find(|r| r.id == "sync-notes.desktop").and_then(|r| r.edit.clone()).ok_or("no Edit…")?;
        edit.emit_clicked();
        let dialog = c.dialog.borrow().clone().unwrap();
        check!(dialog.name.text() == "Sync notes" && dialog.command.text() == format!("{tool} --sync 'my notes' 100%"), "{}", dialog.command.text());
        dialog.command.set_text("");
        check!(!dialog.submit() && dialog.error.text() == "Enter a command.");
        dialog.name.set_text("Sync");
        dialog.command.set_text("true --now");
        check!(dialog.submit());
        check!(read(&user.join("sync-notes.desktop")) == "[Desktop Entry]\nType=Application\nName=Sync\nExec=true --now\nX-Tessel-Autostart=command\n");
        // Remove asks first; Cancel keeps the file.
        let remove = |id: &str| c.rows.borrow().iter().find(|r| r.id == id).and_then(|r| r.remove.clone());
        answer.set(Some(0));
        remove("sync-notes.desktop").ok_or("no Remove")?.emit_clicked();
        check!(user.join("sync-notes.desktop").exists());
        answer.set(Some(1));
        remove("sync-notes.desktop").unwrap().emit_clicked();
        check!(!user.join("sync-notes.desktop").exists() && !group_ids(&c, Group::Yours).contains(&"sync-notes.desktop".to_owned()));
        check!(answers.borrow().last().is_some_and(|(m, _)| m.contains("Sync")), "{:?}", answers.borrow());
        // Removing an override brings the system version back, and says so.
        remove("changed.desktop").unwrap().emit_clicked();
        check!(answers.borrow().last().is_some_and(|(_, d)| d.contains("system")), "{:?}", answers.borrow());
        check!(!user.join("changed.desktop").exists());
        check!(group_ids(&c, Group::System).contains(&"changed.desktop".to_owned()));
        // An unreadable file can be removed; it is never rewritten.
        check!(std::fs::read(user.join("broken.desktop")).unwrap() == b"[Desktop Entry]\nType=Application\nName=\xff\nExec=true\n");
        remove("broken.desktop").unwrap().emit_clicked();
        check!(!user.join("broken.desktop").exists());
        check!(tree(&base.root.join("etc")) == system_before, "a system file changed");
        check!(tree(&base.root.join("apps")) == apps_before, "a launcher changed");
        check!(!real.exists(), "the session's autostart directory was touched");
        base.keep(page);
        Ok(())
    })();
    gs_base::style::set_chooser(None);
    result
}

fn every_section_builds_with_search_targets(app: &gtk::Application) -> Result<(), String> {
    let base = Base::new(app, "sections");
    let expected: &[(&str, &[&str])] = &[
        ("keyboard", &["keyboard-layouts", "keyboard-switch", "keyboard-compose", "keyboard-level3", "keyboard-esperanto", "keyboard-caps", "keyboard-ctrl", "keyboard-repeat-delay", "keyboard-repeat-rate",
                       "keyboard-automatic", "automatic", "layout", "size", "devices"]),
        ("shortcuts", &["shortcuts-list", "shortcuts-search", "shortcuts-reset", "shortcuts-custom", "shortcuts-apps", "search"]),
        ("accessibility", &["a11y-text", "a11y-contrast", "a11y-motion", "a11y-cursor-size", "a11y-large-cursor", "a11y-screen-reader",
                            "a11y-find-pointer-ctrl", "a11y-find-pointer-shake"]),
        ("defaultapps", &["default-browser", "default-mail", "default-files", "default-terminal", "default-editor", "default-documents",
                          "default-images", "default-video", "default-music", "default-archives"]),
        ("autostart", &["autostart-apps", "autostart-add", "autostart-system"]),
        ("nightlight", &["night-enabled", "night-schedule", "night-temperature", "night-times"]),
        ("users", &["users-name", "users-picture", "users-password", "users-others"]),
    ];
    for (section, keys) in expected {
        let page = gs_system::build_page(section, &base.host)?;
        base.window.set_child(Some(&page.widget));
        settle(0.2);
        for key in *keys {
            check!(page.search_targets.borrow().contains_key(*key), "{section}: missing target {key}");
        }
        page.activate();
        page.deactivate();
        check!(page.can_close());
        page.close();
    }
    check!(gs_system::build_page("nope", &base.host).err().as_deref() == Some("nope"));
    let input = gs_system::input_page::build_page_with(&base.host, None, Some(Arc::new(|| (parse_devices(LAPTOP), String::new()))),
                                                        Some(FakePolling::new()));
    for key in ["pointerSpeed", "pollingRate", "accelProfile", "leftHanded", "middleEmulation", "naturalScroll", "scrollFactor",
                "scrollMethod", "tap", "clickMethod", "tapAndDrag", "threeFingerDrag", "disableWhileTyping", "sendEventsMode",
                "touchpadGestures", "gesture-swipe-3-left", "gesture-swipe-4-left", "gesture-pinch-4-in", "windowDrag", "snapBarrier"] {
        check!(input.search_targets.borrow().contains_key(key), "input: missing {key}");
    }
    input.close();
    check!(gs_system::SECTIONS == ["input", "keyboard", "shortcuts", "accessibility", "defaultapps", "autostart", "nightlight", "users"]);
    Ok(())
}

fn main() {
    let runtime = std::env::var("XDG_RUNTIME_DIR").unwrap_or_default();
    let display = std::env::var("WAYLAND_DISPLAY").unwrap_or_default();
    let root = std::env::var("GS_ROOT").unwrap_or_default();
    // The private compositor's socket lives in its own runtime dir under GS_ROOT.
    if std::env::var("GS_HEADLESS").as_deref() != Ok("1") || root.is_empty() || !runtime.starts_with(&root) || display.is_empty() {
        println!("ui_headless: skipped (run inside components/settings/tests/headless.sh)");
        return;
    }
    gtk::init().expect("GTK");
    let app = gtk::Application::new(None::<&str>, gio::ApplicationFlags::NON_UNIQUE);
    app.register(gio::Cancellable::NONE).expect("register");
    let cases: &[(&str, Case)] = &[
        ("keyboard_layout_edits_and_repeat_are_saved_to_private_files", keyboard_layout_edits_and_repeat_are_saved_to_private_files),
        ("keyboard_layout_changes_also_set_the_system_layout", keyboard_layout_changes_also_set_the_system_layout),
        ("keyboard_numlock_switch_reflects_and_writes_rc", keyboard_numlock_switch_reflects_and_writes_rc),
        ("keyboard_existing_caps_and_ctrl_options_are_picked_up", keyboard_existing_caps_and_ctrl_options_are_picked_up),
        ("shortcuts_listing_search_conflicts_and_rebinding", shortcuts_listing_search_conflicts_and_rebinding),
        ("shortcuts_reset_one_or_all_to_the_shipped_keys", shortcuts_reset_one_or_all_to_the_shipped_keys),
        ("shortcuts_add_custom_shortcuts_through_the_dialog", shortcuts_add_custom_shortcuts_through_the_dialog),
        ("shortcuts_move_window_to_another_monitor", shortcuts_move_window_to_another_monitor),
        ("shortcuts_search_recovers_after_no_results", shortcuts_search_recovers_after_no_results),
        ("shortcuts_every_shortcut_can_be_changed", shortcuts_every_shortcut_can_be_changed),
        ("shortcut_remaps_take_effect_in_the_private_compositor", shortcut_remaps_take_effect_in_the_private_compositor),
        ("cheat_sheet_filters_and_closes", cheat_sheet_filters_and_closes),
        ("rebind_dialog_keeps_compositor_shortcuts_from_firing", rebind_dialog_keeps_compositor_shortcuts_from_firing),
        ("app_shortcuts_page_edits_removes_and_follows_the_store", app_shortcuts_page_edits_removes_and_follows_the_store),
        ("approval_window_stores_the_answer", approval_window_stores_the_answer),
        ("approval_window_conflicts_and_changed_suggestions", approval_window_conflicts_and_changed_suggestions),
        ("recording_for_applications_takes_single_keys", recording_for_applications_takes_single_keys),
        ("approval_program_answers_with_its_exit_status", approval_program_answers_with_its_exit_status),
        ("approval_window_pictures", approval_window_pictures),
        ("about_values_copy_and_restart_command", about_values_copy_and_restart_command),
        ("users_name_and_password_flow", users_name_and_password_flow),
        ("default_apps_set_through_backend", default_apps_set_through_backend),
        ("default_apps_states_new_categories_and_refusals", default_apps_states_new_categories_and_refusals),
        ("autostart_lists_entries_and_switches_write_private_files", autostart_lists_entries_and_switches_write_private_files),
        ("autostart_add_edit_and_remove", autostart_add_edit_and_remove),
        ("accessibility_writes_gsettings_and_cursor_environment", accessibility_writes_gsettings_and_cursor_environment),
        ("accessibility_find_pointer_writes_rc_xml", accessibility_find_pointer_writes_rc_xml),
        ("night_light_saves_and_controls_the_unit_and_warns_about_hdr", night_light_saves_and_controls_the_unit_and_warns_about_hdr),
        ("night_light_is_disabled_when_every_output_is_hdr", night_light_is_disabled_when_every_output_is_hdr),
        ("input_browsing_does_not_write_and_controls_reflect_capabilities", input_browsing_does_not_write_and_controls_reflect_capabilities),
        ("input_edits_survive_switching_device_and_apply_once", input_edits_survive_switching_device_and_apply_once),
        ("input_switch_reset_and_scroll_button_capture", input_switch_reset_and_scroll_button_capture),
        ("input_closing_with_pending_changes_asks_apply_discard_or_cancel", input_closing_with_pending_changes_asks_apply_discard_or_cancel),
        ("input_reset_and_discard_do_not_apply", input_reset_and_discard_do_not_apply),
        ("input_search_reveals_touchpad_controls", input_search_reveals_touchpad_controls),
        ("input_polling_reports_current_and_applies_without_saving_libinput_edits", input_polling_reports_current_and_applies_without_saving_libinput_edits),
        ("input_polling_unavailable_and_failed_write", input_polling_unavailable_and_failed_write),
        ("input_polling_refresh_and_search_do_not_write_or_reset_pending_rate", input_polling_refresh_and_search_do_not_write_or_reset_pending_rate),
        ("input_private_compositor_accepts_all_input_options", input_private_compositor_accepts_all_input_options),
        ("input_remove_override_and_search_targets", input_remove_override_and_search_targets),
        ("input_gesture_card_shows_rc_and_applies_with_the_page", input_gesture_card_shows_rc_and_applies_with_the_page),
        ("input_gestures_without_a_section_and_search", input_gestures_without_a_section_and_search),
        ("input_window_drag_card_applies_with_the_page", input_window_drag_card_applies_with_the_page),
        ("input_mouse_buttons_card_applies_with_the_page", input_mouse_buttons_card_applies_with_the_page),
        ("input_snap_barrier_applies_with_the_page", input_snap_barrier_applies_with_the_page),
        ("input_snap_barrier_reconfigures_the_private_compositor", input_snap_barrier_reconfigures_the_private_compositor),
        ("workspace_controls_load_apply_and_report_errors", workspace_controls_load_apply_and_report_errors),
        ("every_section_builds_with_search_targets", every_section_builds_with_search_targets),
    ];
    let filter: Vec<String> = std::env::args().skip(1).filter(|a| !a.starts_with('-')).collect();
    let (mut passed, mut failed) = (0, Vec::new());
    for (name, case) in cases {
        if !filter.is_empty() && !filter.iter().any(|f| name.contains(f.as_str())) {
            continue;
        }
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| case(&app)));
        match outcome {
            Ok(Ok(())) => {
                passed += 1;
                println!("ok   {name}");
            }
            Ok(Err(message)) => {
                println!("FAIL {name}: {message}");
                failed.push(*name);
            }
            Err(_) => {
                println!("FAIL {name}: panicked");
                failed.push(*name);
            }
        }
        settle(0.05);
    }
    println!("ui_headless: {passed} passed, {} failed", failed.len());
    if !failed.is_empty() {
        std::process::exit(1);
    }
}
