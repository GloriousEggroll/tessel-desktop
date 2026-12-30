//! Embedded applet pages on fake services, in a private headless compositor
//! only (port of tessel-settings/test_applet_pages.py plus the
//! test_global_ui.py checks about these pages, and fake-HOME parity of the
//! files the pages write against the Python pages).
//!
//!   AGENT=gs-applets components/settings/tests/headless.sh \
//!       target/debug/deps/applets_headless-<hash>
//!
//! Under plain `cargo test` (no GS_HEADLESS) it only prints "skipped".
#![allow(deprecated)]

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gs_applets::*;
use gs_base::{Host, PageHost, SettingsPage};
use gtk::prelude::*;
use serde_json::{json, Map, Value};

#[path = "support/fake_nm.rs"]
mod fake_nm;

// ------------------------------------------------------------------ helpers

pub fn settle(seconds: f64) {
    let end = Instant::now() + Duration::from_secs_f64(seconds);
    let context = glib::MainContext::default();
    loop {
        while context.pending() {
            context.iteration(false);
        }
        if Instant::now() >= end {
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

pub fn wait(mut condition: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + Duration::from_secs(5);
    while Instant::now() < end {
        if condition() {
            return true;
        }
        settle(0.02);
    }
    condition()
}

macro_rules! check {
    ($cond:expr) => { if !$cond { panic!("check failed: {}", stringify!($cond)); } };
    ($cond:expr, $($msg:tt)+) => { if !$cond { panic!("check failed: {}: {}", stringify!($cond), format!($($msg)+)); } };
}

pub struct TestHost {
    pub window: gtk::ApplicationWindow,
    pub app: gtk::Application,
    pub navigation: RefCell<Vec<String>>,
}

impl PageHost for TestHost {
    fn show_section(&self, section: &str) { self.navigation.borrow_mut().push(section.into()) }
    fn application(&self) -> Option<gtk::Application> { Some(self.app.clone()) }
    fn window(&self) -> gtk::Window { self.window.clone().upcast() }
    fn show_page_error(&self, _section: &str, _error: &str, _title: Option<&str>, _icon: &str) {}
}

pub fn new_host(app: &gtk::Application) -> Rc<TestHost> {
    let window = gtk::ApplicationWindow::new(app);
    window.set_title(Some("Global Settings test"));
    window.set_default_size(1120, 750);
    Rc::new(TestHost { window, app: app.clone(), navigation: RefCell::default() })
}

// ------------------------------------------------------------------- fakes

pub struct FakeKeepAwake {
    changed: Changed,
    pub ready: Cell<bool>,
    pub active: Cell<bool>,
    pub requested: Cell<bool>,
    pub closed: Cell<bool>,
    pub history: RefCell<Vec<bool>>,
}

impl tessel_keep_awake::ui::Controls for FakeKeepAwake {
    fn ready(&self) -> bool { self.ready.get() }
    fn active(&self) -> bool { self.active.get() }
    fn requested(&self) -> bool { self.requested.get() }
    fn error(&self) -> String { String::new() }
    fn duration(&self) -> u32 { 0 }
    fn until(&self) -> Option<f64> { None }
    fn set_enabled(&self, enabled: bool) {
        self.history.borrow_mut().push(enabled);
        self.requested.set(enabled);
        self.active.set(enabled);
        (self.changed)();
    }
    fn set_duration(&self, _minutes: u32) {}
    fn has_set_duration(&self) -> bool { false }
}

impl KeepAwakeService for FakeKeepAwake {
    fn start(&self) { (self.changed)() }
    fn close(&self) { self.closed.set(true) }
}

pub struct FakePolicy {
    changed: Changed,
    pub closed: Cell<bool>,
    pub settings: RefCell<Value>,
    pub history: RefCell<Vec<Value>>,
    callback: RefCell<Option<SaveReply>>,
}

impl FakePolicy {
    pub fn finish(&self, ok: bool) {
        if ok {
            let last = self.history.borrow().last().cloned().unwrap();
            self.settings.replace(last);
        }
        let callback = self.callback.take().expect("a pending save");
        callback(ok, if ok { String::new() } else { "Policy service rejected this change".into() });
        (self.changed)();
    }
}

impl PowerPolicy for FakePolicy {
    fn ready(&self) -> bool { true }
    fn error(&self) -> String { String::new() }
    fn settings(&self) -> Option<Value> { Some(self.settings.borrow().clone()) }
    fn set_settings(&self, settings: &Value, callback: SaveReply) -> bool {
        self.history.borrow_mut().push(settings.clone());
        self.callback.replace(Some(callback));
        true
    }
    fn start(&self) { (self.changed)() }
    fn close(&self) { self.closed.set(true) }
}

pub struct FakeNotifications {
    pub changed: Changed,
    pub closed: Cell<bool>,
    pub state: RefCell<Map<String, Value>>,
    pub history: RefCell<Vec<Value>>,
}

impl tessel_notifications::ui::Client for FakeNotifications {
    fn state(&self) -> Map<String, Value> { self.state.borrow().clone() }
    fn ready(&self) -> bool { true }
    fn error(&self) -> String { String::new() }
    fn set_settings(&self, patch: Value) {
        self.history.borrow_mut().push(patch.clone());
        {
            let mut state = self.state.borrow_mut();
            let settings = state.get_mut("settings").and_then(Value::as_object_mut).unwrap();
            for (key, value) in patch.as_object().unwrap() {
                settings.insert(key.clone(), value.clone());
            }
        }
        (self.changed)();
    }
    fn clear_history(&self) {}
    fn clear_app(&self, _key: &str) {}
    fn mark_read(&self) {}
    fn dismiss(&self, _ident: u32) {}
    fn activate(&self, _ident: u32, _key: &str) {}
    fn show_settings(&self) {}
}

impl NotificationService for FakeNotifications {
    fn start(&self) { (self.changed)() }
    fn close(&self) { self.closed.set(true) }
}

pub struct FakeBattery {
    changed: Changed,
    pub closed: Cell<bool>,
    pub battery_history: RefCell<Vec<(String, bool)>>,
    pub charge_limit_history: RefCell<Vec<Value>>,
}

impl tessel_power_core::BatteryModel for FakeBattery {
    fn power_ready(&self) -> bool { true }
    fn power_source_known(&self) -> bool { true }
    fn on_battery(&self) -> bool { false }
    fn has_battery(&self) -> bool { false }
    fn percentage(&self) -> Option<f64> { None }
    fn busy(&self) -> bool { false }
    fn error(&self) -> String { String::new() }
    fn batteries(&self) -> Vec<Value> {
        vec![json!({"path": "/org/freedesktop/UPower/devices/controller", "name": "Sony Wireless Controller",
            "kind": "Game controller", "type": 12, "icon_name": "input-gaming-symbolic", "percentage": 100.0, "level": "",
            "state": "Fully charged", "state_code": 4, "power_supply": false, "rechargeable": true, "time_to_empty": null,
            "time_to_full": null, "health": null, "cycles": null, "warning": "", "bluetooth": false,
            "charge_threshold_supported": false, "charge_threshold_enabled": null, "charge_start_threshold": null,
            "charge_end_threshold": null, "busy": false})]
    }
    fn charge_limit(&self) -> Value {
        json!({"supported": false, "maximum": null, "battery_count": 0, "busy": false, "error": "", "reason": ""})
    }
    fn set_charge_thresholds(&self, path: &str, enabled: bool) -> bool {
        self.battery_history.borrow_mut().push((path.into(), enabled));
        true
    }
    fn set_charge_limit(&self, maximum: &Value) -> bool {
        self.charge_limit_history.borrow_mut().push(maximum.clone());
        true
    }
}

impl BatterySource for FakeBattery {
    fn start(&self) { (self.changed)() }
    fn close(&self) { self.closed.set(true) }
}

pub struct FakeLanguage {
    pub calls: Mutex<Vec<String>>,
}

impl tessel_language::ui::WizardBackend for FakeLanguage {
    fn status(&self) -> Result<Value, String> {
        Ok(json!({"language": "en", "locale": "en_US.UTF-8", "system_locale": "en_US.UTF-8", "system_available": true,
                  "account_available": true, "warnings": [],
                  "languages": tessel_language::backend::LANGUAGES.iter().map(|l| json!({"code": l.code, "name": l.name,
                      "locale": l.locale, "installed": true})).collect::<Vec<_>>()}))
    }
    fn apply(&self, code: &str, _progress: &dyn Fn(&str)) -> Result<tessel_language::backend::ApplyResult, String> {
        self.calls.lock().unwrap().push(code.into());
        let locale = tessel_language::backend::LANGUAGES.iter().find(|l| l.code == code).unwrap().locale;
        Ok(tessel_language::backend::ApplyResult::new(true, code, locale))
    }
}

/// Handles to every fake a factory created (Python kept them on the page).
#[derive(Default)]
pub struct Fakes {
    pub audio: RefCell<Option<Rc<tessel_audio::fake::FakeAudioBackend>>>,
    pub date: RefCell<Option<Rc<tessel_calendar::fake::FakeDateBackend>>>,
    pub battery: RefCell<Option<Rc<FakeBattery>>>,
    pub bluez: RefCell<Option<Rc<tessel_bluetooth::testing::FakeBluez>>>,
    pub keep: RefCell<Option<Rc<FakeKeepAwake>>>,
    pub power_backend: RefCell<Option<Rc<tessel_power::fakes::FakeSystem>>>,
    pub policy: RefCell<Option<Rc<FakePolicy>>>,
    pub notifications: RefCell<Option<Rc<FakeNotifications>>>,
    pub language: RefCell<Option<Arc<FakeLanguage>>>,
    pub printers: RefCell<Option<Arc<tessel_printers::testing::FakeBackend>>>,
    pub saved_modes: Rc<RefCell<Vec<String>>>,
    /// Commands System Information started.
    pub launched: Rc<RefCell<Vec<Vec<String>>>>,
}

pub fn factories(fakes: &Rc<Fakes>, scratch: &Path) -> Factories {
    let mut f = Factories::default();
    let k = fakes.clone();
    f.audio = Some(Box::new(move |changed, failed| {
        let fake = tessel_audio::fake::FakeAudioBackend::new(tessel_audio::fake::FakeMode::Populated);
        fake.set_callbacks(move || changed(), move |message| failed(message));
        k.audio.replace(Some(fake.clone()));
        fake
    }));
    let k = fakes.clone();
    f.datetime = Some(Box::new(move |changed, failed| {
        let fake = tessel_calendar::fake::FakeDateBackend::new(move || changed(), move |message| failed(message));
        k.date.replace(Some(fake.clone()));
        fake
    }));
    let k = fakes.clone();
    f.battery = Some(Box::new(move |changed, _failed| {
        let fake = Rc::new(FakeBattery { changed, closed: Cell::new(false), battery_history: RefCell::default(),
                                         charge_limit_history: RefCell::default() });
        k.battery.replace(Some(fake.clone()));
        fake
    }));
    let k = fakes.clone();
    f.bluetooth = Some(Box::new(move || {
        let fake = tessel_bluetooth::testing::FakeBluez::new("multi-adapter", false);
        k.bluez.replace(Some(fake.clone()));
        Ok(fake.bt.clone())
    }));
    let saved = fakes.saved_modes.clone();
    f.bluetooth_services = Some(tessel_bluetooth::manager::Services {
        load_receive_mode: Rc::new(|| "ask".into()),
        save_receive_mode: Rc::new(move |mode| { saved.borrow_mut().push(mode.into()); Ok(()) }),
        receiver: Rc::new(|_, _| panic!("no OBEX agent in Global Settings tests")),
        monitor_config: false,
        ..Default::default()
    });
    let k = fakes.clone();
    f.keepawake = Some(Box::new(move |changed| {
        let fake = Rc::new(FakeKeepAwake { changed, ready: Cell::new(true), active: Cell::new(false),
                                           requested: Cell::new(false), closed: Cell::new(false), history: RefCell::default() });
        k.keep.replace(Some(fake.clone()));
        fake
    }));
    let k = fakes.clone();
    f.power_backend = Some(Box::new(move |_changed, _failed| {
        let fake = tessel_power::fakes::FakeSystem::ready();
        k.power_backend.replace(Some(fake.clone()));
        fake
    }));
    let k = fakes.clone();
    f.power = Some(Box::new(move |changed| {
        let mut settings = tessel_power::config::validate_settings(&tessel_power::config::defaults()).unwrap();
        settings["lock_after"] = json!(777);
        let fake = Rc::new(FakePolicy { changed, closed: Cell::new(false), settings: RefCell::new(settings),
                                        history: RefCell::default(), callback: RefCell::new(None) });
        k.policy.replace(Some(fake.clone()));
        fake
    }));
    let k = fakes.clone();
    f.notifications = Some(Box::new(move |changed| {
        let state = json!({"settings": {"do_not_disturb": false, "suppress_fullscreen": true, "timeout_ms": 6000,
                                        "history_limit": 100}, "notifications": [], "unread": 0});
        let fake = Rc::new(FakeNotifications { changed, closed: Cell::new(false),
                                               state: RefCell::new(state.as_object().unwrap().clone()), history: RefCell::default() });
        k.notifications.replace(Some(fake.clone()));
        fake
    }));
    let k = fakes.clone();
    f.language = Some(Box::new(move || {
        let fake = Arc::new(FakeLanguage { calls: Mutex::default() });
        k.language.replace(Some(fake.clone()));
        fake
    }));
    let k = fakes.clone();
    f.printers = Some(Box::new(move || {
        let fake = Arc::new(tessel_printers::testing::FakeBackend::with_user("alice"));
        let mut office = tessel_printers::Printer::named("Office");
        office.description = "Office printer".into();
        office.is_default = true;
        fake.insert_printer(office);
        fake.add_printer_named("Lab");
        fake.add_job("Office", "report.pdf", "alice", tessel_printers::JobState::Pending);
        k.printers.replace(Some(fake.clone()));
        fake
    }));
    f.printers_settings_path = Some(scratch.join("printers/settings.json"));
    f.weather_store = Some(Arc::new(tessel_weather::backend::ConfigStore::new(Some(scratch.join("weather/config.json")))));
    f.weather_services = Some(tessel_weather::settings::Services {
        search: Some(Arc::new(|_query: &str| Ok(Vec::new()))),
        location_probe: Some(Arc::new(|| (false, String::new()))),
        fetch: Some(Arc::new(|_url: &str| Err(tessel_weather::backend::WeatherError("offline test".into())))),
        ..Default::default()
    });
    f.capture_path = Some(scratch.join("capture/config.json"));
    f.remote_control_path = Some(scratch.join("remote/remote-control.json"));
    f.archive_path = Some(scratch.join("archive/archive-manager.json"));
    f.clipboard_path = Some(scratch.join("clipboard/clipboard.json"));
    f.system_root = Some(scratch.join("system-root"));
    let launched = fakes.launched.clone();
    f.system_launch = Some(Rc::new(move |command: &[String]| {
        launched.borrow_mut().push(command.to_vec());
        if launched.borrow().len() > 1 { Err("not found".into()) } else { Ok(()) }
    }));
    f
}

// ----------------------------------------------------------------- fixture

pub struct Fx {
    pub app: gtk::Application,
    pub host: Rc<TestHost>,
    pub dyn_host: Host,
    pub fakes: Rc<Fakes>,
    pub factories: Factories,
    pub pages: RefCell<Vec<Rc<SettingsPage>>>,
}

impl Fx {
    pub fn new(app: &gtk::Application, scratch: &Path) -> Fx {
        let host = new_host(app);
        let fakes = Rc::new(Fakes::default());
        let factories = factories(&fakes, scratch);
        let dyn_host: Host = host.clone();
        Fx { app: app.clone(), host, dyn_host, fakes, factories, pages: RefCell::default() }
    }

    pub fn build(&self, name: &str) -> Rc<SettingsPage> {
        let page = Rc::new(build_page_with(name, &self.dyn_host, &self.factories).unwrap_or_else(|e| panic!("{name}: {e}")));
        self.pages.borrow_mut().push(page.clone());
        page
    }

    /// `page(name)`: build, show in the host, activate; it must be mapped
    /// inside the host and must not open a separate settings window.
    pub fn page(&self, name: &str) -> Rc<SettingsPage> {
        let page = self.build(name);
        self.host.window.set_child(Some(&page.widget));
        self.host.window.present();
        page.activate();
        settle(0.10);
        check!(wait(|| page.widget.is_mapped()), "{name} page is not mapped");
        check!(page.widget.root().map(|r| r == self.host.window.clone().upcast::<gtk::Root>()).unwrap_or(false));
        let host: gtk::Window = self.host.window.clone().upcast();
        let visible: Vec<String> = gtk::Window::list_toplevels().into_iter().filter_map(|w| w.downcast::<gtk::Window>().ok())
            .filter(|w| w.is_visible() && *w != host).map(|w| w.title().map(|t| t.to_string()).unwrap_or_default()).collect();
        check!(visible.is_empty(), "embedding opened a separate window: {visible:?}");
        page
    }

    pub fn teardown(&self) {
        for page in self.pages.borrow().iter().rev() {
            page.close();
            page.close(); // Idempotence matters when host close and shutdown race.
        }
        self.host.window.destroy();
        settle(0.05);
    }
}

fn controller<T: 'static>(page: &SettingsPage) -> Rc<T> {
    page.controller::<T>().expect("page controller type")
}

// ------------------------------------------------------------------- tests

fn test_audio_controls_and_loopback_dialog_are_embedded(fx: &Fx) {
    use tessel_audio::fake::{Call, SPEAKERS};
    let page = fx.page("audio");
    let audio = controller::<AudioPage>(&page);
    let backend = fx.fakes.audio.borrow().clone().unwrap();
    let row = audio.controller.node_rows.borrow().get(&SPEAKERS).cloned().expect("speaker row");
    row.mute_button.set_active(true);
    check!(backend.history.borrow().contains(&Call::Mute(SPEAKERS, true)));
    audio.controller.add_loopback();
    let dialog = audio.controller.loopback_dialog.borrow().clone().expect("loopback dialog");
    check!(dialog.dialog.transient_for() == Some(fx.host.window.clone().upcast()));
    // Tab headings repeat the sidebar names and are hidden; the footer is shared.
    check!(audio.controller.status_label.has_css_class("gs-footer"));
    check!(page.widget.last_child() == Some(audio.controller.status_label.clone().upcast()));
    check!(page.widget.has_css_class("audiomanager"));
    let row = audio.controller.navigation.row_at_index(3).unwrap();
    check!(gs_base::tags::get_str(&row, gs_base::tags::PAGE_NAME).as_deref() == Some("inputs"));
    let headings: Vec<gtk::Widget> = gs_applets::embed::descendants(&audio.controller.stack, 5).into_iter()
        .filter(|w| w.has_css_class("section-title")).collect();
    check!(!headings.is_empty() && headings.iter().all(|w| !w.is_visible()), "tab headings hidden");
    page.close();
    check!(backend.closed.get());
    check!(!dialog.dialog.is_visible());
}

fn test_bluetooth_stays_embedded_and_scan_uses_host(fx: &Fx) {
    let page = fx.page("bluetooth");
    let bz = fx.fakes.bluez.borrow().clone().unwrap();
    check!(bz.history().is_empty(), "{:?}", bz.history().iter().map(|c| c.method.clone()).collect::<Vec<_>>());
    let bt = controller::<BluetoothPage>(&page);
    let view = &bt.controller;
    check!(view.window.child().is_none(), "content moved into the page");
    view.on_add_device_clicked();
    let add = view.add.borrow().as_ref().map(|a| a.window.clone()).expect("add window");
    check!(add.transient_for() == Some(fx.host.window.clone().upcast()));
    settle(0.05);
    check!(bz.pending().last().map(|p| p.0.clone()).as_deref() == Some("StartDiscovery"), "{:?}", bz.pending());
    bz.complete(None);
    settle(0.05);
    page.deactivate();
    settle(0.05);
    check!(view.add.borrow().is_none());
    check!(bz.pending().last().map(|p| p.0.clone()).as_deref() == Some("StopDiscovery"), "{:?}", bz.pending());
    bz.complete(None);
    let subscriptions = bz.conn.subscription_count();
    check!(!bz.bt.objmgr_ids.borrow().is_empty());
    page.close();
    check!(bz.bt.objmgr_ids.borrow().is_empty(), "ObjectManager subscriptions released");
    check!(bz.conn.subscription_count() < subscriptions);
    check!(view.manager.watched().is_empty());
}

fn test_battery_is_a_live_monitor_with_charge_controls(fx: &Fx) {
    let page = fx.page("battery");
    let battery = controller::<BatteryPage>(&page);
    let fake = fx.fakes.battery.borrow().clone().unwrap();
    check!(battery.controller.batteries.root.is_mapped());
    check!(!battery.controller.close_button.is_visible(), "close button hidden in a page");
    check!(fake.battery_history.borrow().is_empty());
    check!(fake.charge_limit_history.borrow().is_empty());
    page.close();
    check!(fake.closed.get());
    check!(battery.controller.is_destroyed());
}

fn test_datetime_applies_only_explicit_interaction(fx: &Fx) {
    use tessel_calendar::fake::FakeOp;
    let page = fx.page("datetime");
    let date = controller::<DatePage>(&page);
    let backend = fx.fakes.date.borrow().clone().unwrap();
    check!(backend.history.borrow().is_empty());
    check!(date.ticking(), "15 s timer runs while active");
    date.controller.0.ntp_switch.set_active(false);
    settle(0.02);
    check!(backend.history.borrow().contains(&FakeOp::Ntp(false)), "{:?}", backend.history.borrow());
    page.deactivate();
    check!(!date.ticking(), "timer stops while hidden");
    page.activate();
    check!(date.ticking());
    page.close();
    check!(!date.ticking());
    check!(backend.closed.get());
}

fn test_datetime_clock_preferences_share_store_without_system_changes(fx: &Fx) {
    use tessel_core::clock::ClockPreferencesStore;
    let page = fx.page("datetime");
    let c = controller::<DatePage>(&page).controller.0.clone();
    let backend = fx.fakes.date.borrow().clone().unwrap();
    c.clock_stack_switch.set_active(false);
    c.clock_reverse_switch.set_active(true);
    c.clock_hour_combo.set_selected(1);
    c.clock_date_combo.set_selected(3);
    c.clock_show_year_switch.set_active(false);
    c.clock_show_weekday_switch.set_active(true);
    c.clock_show_date_switch.set_active(false);
    let settings = ClockPreferencesStore::default().load();
    check!(!settings.stacked);
    check!(settings.date_first);
    check!(settings.use_24_hour);
    check!(settings.date_order == "ydm");
    check!(!settings.show_date);
    check!(!settings.show_year);
    check!(settings.show_weekday);
    check!(!c.clock_date_preview.is_visible());
    check!(c.clock_weekday_preview.is_visible());
    check!(backend.history.borrow().is_empty());
    page.deactivate();
    let mut changes = Map::new();
    changes.insert("date_order".into(), json!("dmy"));
    changes.insert("show_date".into(), json!(true));
    changes.insert("show_weekday".into(), json!(false));
    ClockPreferencesStore::default().update(&changes).unwrap();
    page.activate();
    check!(c.clock_date_combo.selected() == 1);
    check!(c.clock_show_date_switch.is_active());
    check!(!c.clock_show_weekday_switch.is_active());
    check!(c.clock_date_preview.is_visible());
    check!(!c.clock_weekday_preview.is_visible());
    check!(c.clock_date_preview.text() == "18/9", "{}", c.clock_date_preview.text());
    check!(backend.history.borrow().is_empty());
    let _ = std::fs::remove_file(ClockPreferencesStore::default().path);
}

fn test_keepawake_closing_page_preserves_service_state(fx: &Fx) {
    let page = fx.page("keepawake");
    let keep = controller::<KeepAwakePage>(&page);
    let fake = fx.fakes.keep.borrow().clone().unwrap();
    keep.controller.toggle().set_active(true);
    check!(fake.active.get());
    check!(*fake.history.borrow() == vec![true]);
    // Inner margins, no popup chrome, shared footer.
    check!(keep.controller.content().margin_top() == 24 && keep.controller.content().margin_start() == 24);
    check!(!page.widget.first_child().unwrap().has_css_class("popup-surface"));
    check!(page.widget.last_child().unwrap().has_css_class("gs-footer"));
    // Companion theme handover: the host supplies the palette; the applet's own is closed.
    check!(gs_applets::embed::companion_theme(keep.controller.window()).is_none());
    check!(!keep.controller.window().css_classes().iter().any(|c| c.starts_with("tessel-dock-companion-")));
    check!(page.widget.has_css_class("tessel-keep-awake"));
    page.close();
    check!(fake.closed.get());
    check!(fake.active.get());
    check!(*fake.history.borrow() == vec![true]);
}

fn network_world() -> fake_nm::Shared {
    WORLD.with(|w| w.clone())
}

thread_local!(static WORLD: fake_nm::Shared = Default::default());

fn calls(method: &str) -> usize {
    network_world().borrow().calls.iter().filter(|c| c.1 == method).count()
}

const WIFI_PROFILE: &str = "22222222-2222-4222-8222-222222222222";
const WIFI_DEVICE: &str = "/org/freedesktop/NetworkManager/Devices/11";

fn test_network_controls_and_editors_share_host_without_an_agent(fx: &Fx) {
    let page = fx.page("network");
    let net = controller::<NetworkPage>(&page);
    check!(wait(|| net.backend.ready()), "fake NetworkManager loaded");
    check!(net.application.0.agent.borrow().is_none());
    check!(net.gapp.application_id().as_deref() == Some(NETWORK_FACADE_ID));
    check!(net.gapp.flags().contains(gio::ApplicationFlags::NON_UNIQUE));
    let titles: Vec<String> = tessel_gtk::utils::children(&net.tabs).iter()
        .map(|c| net.tabs.page(c).title().map(|t| t.to_string()).unwrap_or_default()).collect();
    check!(titles == ["Connections", "Saved connections"], "{titles:?}");
    net.overview.settings_button.emit_clicked();
    check!(net.tabs.visible_child_name().as_deref() == Some("saved"));
    settle(0.1);
    let row = net.controller.rows.borrow().get(WIFI_PROFILE).cloned().expect("wifi profile row");
    let before = calls("ActivateConnection");
    row.connect_button.emit_clicked();
    check!(wait(|| calls("ActivateConnection") > before), "activate_profile reached NetworkManager");
    net.controller.add_button.emit_clicked();
    settle(0.1);
    let editors = net.gui.editors();
    check!(!editors.is_empty());
    check!(editors[0].1.window.transient_for() == Some(fx.host.window.clone().upcast()));
    let profile = net.backend.state().profiles.get(WIFI_PROFILE).cloned().unwrap();
    let dialog = net.controller.confirm_remove(&profile).expect("confirm dialog");
    check!(dialog.transient_for() == Some(fx.host.window.clone().upcast()));
    dialog.response(gtk::ResponseType::Cancel);
    page.close();
    check!(net.backend.closed());
    check!(net.gui.children().is_empty());
}

fn test_network_overview_scans_toggles_and_native_wifi_wizards(fx: &Fx) {
    let page = fx.page("network");
    let net = controller::<NetworkPage>(&page);
    check!(wait(|| net.backend.ready()));
    settle(0.1);
    let popup = &net.overview;
    check!(popup.controller().is_none());
    check!(net.tabs.visible_child_name().as_deref() == Some("connections"));
    check!(wait(|| popup.scan_buttons.borrow().contains_key(WIFI_DEVICE)), "wifi scan button");
    let before = calls("RequestScan");
    let scan = popup.scan_buttons.borrow().get(WIFI_DEVICE).cloned().unwrap();
    scan.emit_clicked();
    check!(wait(|| calls("RequestScan") > before), "scan reached NetworkManager");
    let previous = network_world().borrow().calls.len();
    popup.hidden_button.emit_clicked();
    settle(0.1);
    let dialog = net.gui.children().last().cloned().expect("hidden network dialog");
    check!(dialog.transient_for() == Some(fx.host.window.clone().upcast()));
    check!(dialog.title().as_deref() == Some("Hidden Wi-Fi Network"));
    dialog.destroy();
    popup.hotspot_button.emit_clicked();
    settle(0.1);
    let dialog = net.gui.children().last().cloned().expect("hotspot dialog");
    check!(dialog.transient_for() == Some(fx.host.window.clone().upcast()));
    check!(dialog.title().as_deref() == Some("Create Wi-Fi Network"));
    check!(network_world().borrow().calls.len() == previous, "Opening a wizard must not change networking");
    check!(net.tabs.visible_child_name().as_deref() == Some("connections"));
    // One header above the tabs; the overview's settings button is replaced by the tabs.
    check!(!popup.settings_button.is_visible());
    check!(popup.subtitle.is_ancestor(&page.widget.first_child().unwrap()));
    // Notification preferences button in the saved tab's heading.
    let heading = net.controller.window.child().is_none();
    check!(heading, "settings content moved into the page");
}

fn test_power_save_waits_for_resident_service_acknowledgement(fx: &Fx) {
    let page = fx.page("power");
    let power = controller::<PowerPage>(&page);
    let view = &power.controller;
    let client = fx.fakes.policy.borrow().clone().unwrap();
    check!(view.lock_choice.active_id().as_deref() == Some("777"));
    view.lock_choice.set_active_id(Some("600"));
    check!(view.save_button.is_sensitive());
    check!(view.saved.borrow()["lock_after"] == 777);
    view.save_button.emit_clicked();
    check!(client.history.borrow().last().unwrap()["lock_after"] == 600);
    check!(view.saved.borrow()["lock_after"] == 777);
    check!(!view.save_button.is_sensitive());
    client.finish(false);
    check!(view.save_button.is_sensitive());
    check!(view.status_label.text().contains("rejected"), "{}", view.status_label.text());
    view.save_button.emit_clicked();
    client.finish(true);
    check!(view.saved.borrow()["lock_after"] == 600);
    check!(view.status_label.has_css_class("gs-footer"));
    check!(!view.close_button.is_visible());
    page.close();
    let backend = fx.fakes.power_backend.borrow().clone().unwrap();
    check!(backend.closed.get() == 1);
    check!(client.closed.get());
}

fn test_switching_pages_preserves_controls_and_resident_state(fx: &Fx) {
    let stack = gtk::Stack::new();
    fx.host.window.set_child(Some(&stack));
    fx.host.window.present();
    let mut by_name = BTreeMap::new();
    for name in APPLET_SECTIONS {
        let page = fx.build(name);
        stack.add_named(&page.widget, Some(name));
        stack.set_visible_child_name(name);
        page.activate();
        settle(0.03);
        check!(wait(|| page.widget.is_mapped()), "{name}");
        page.deactivate();
        by_name.insert(*name, page);
    }
    controller::<KeepAwakePage>(&by_name["keepawake"]).controller.toggle().set_active(true);
    stack.set_visible_child_name("audio");
    by_name["audio"].activate();
    let audio = controller::<AudioPage>(&by_name["audio"]);
    let row = audio.controller.node_rows.borrow().get(&tessel_audio::fake::SPEAKERS).cloned().unwrap();
    row.mute_button.set_active(true);
    let fake = fx.fakes.audio.borrow().clone().unwrap();
    check!(fake.history.borrow().contains(&tessel_audio::fake::Call::Mute(tessel_audio::fake::SPEAKERS, true)));
    let keep = fx.fakes.keep.borrow().clone().unwrap();
    check!(keep.active.get());
    check!(*keep.history.borrow() == vec![true]);
}

fn test_notifications_share_service_controls_and_release_subscription(fx: &Fx) {
    let page = fx.page("notifications");
    let view = controller::<NotificationsPage>(&page).controller.0.clone();
    let client = fx.fakes.notifications.borrow().clone().unwrap();
    view.dnd_switch.set_active(true);
    view.fullscreen_switch.set_active(false);
    view.timeout_spin.set_value(9.0);
    check!(*client.history.borrow() == vec![json!({"do_not_disturb": true}), json!({"suppress_fullscreen": false}),
                                          json!({"timeout_ms": 9000})], "{:?}", client.history.borrow());
    client.state.borrow_mut().get_mut("settings").unwrap()["do_not_disturb"] = json!(false);
    (client.changed)();
    check!(!view.dnd_switch.is_active());
    check!(client.history.borrow().len() == 3);
    // Margins + scroller + shared footer.
    check!(page.widget.first_child().unwrap().is::<gtk::ScrolledWindow>());
    check!(page.widget.last_child() == Some(view.status_label.clone().upcast()));
    // Sounds (#99): searchable, on without the setting, written through the service.
    for key in ["dnd_switch", "sounds_switch", "device_sounds"] {
        check!(page.search_targets.borrow().contains_key(key), "notifications target {key}");
    }
    check!(view.sounds_switch.is_active(), "sounds on without the setting");
    view.sounds_switch.set_active(false);
    check!(client.history.borrow().last() == Some(&json!({"sounds_enabled": false})), "{:?}", client.history.borrow());
    let (_, added) = view.sound_rows.iter().find(|(kind, _)| *kind == tessel_notifications::sound::Kind::DeviceAdded).unwrap();
    added.dropdown().set_selected(1);
    check!(client.history.borrow().last() == Some(&json!({"sounds": {"device-added": "none"}})), "{:?}", client.history.borrow());
    page.close();
    check!(client.closed.get());
}

fn test_language_wizard_is_embedded_with_close_and_can_close(fx: &Fx) {
    let page = fx.page("language");
    let wizard = controller::<tessel_language::ui::LanguageWizard>(&page);
    check!(!wizard.cancel_button.is_visible());
    check!(page.widget.has_css_class("languagemanager"));
    check!(wizard.window.transient_for() == Some(fx.host.window.clone().upcast()));
    check!(wait(|| !wizard.progress_row.is_visible()), "status loaded");
    check!(page.can_close());
    wizard.busy.set(true);
    check!(!page.can_close(), "an in-flight change refuses close");
    wizard.busy.set(false);
    // The result page's Close button returns to the first step and reloads.
    wizard.show_page("result");
    wizard.close();
    check!(wizard.page.get() == "choose");
    check!(wait(|| !wizard.progress_row.is_visible()));
    page.close();
    check!(wizard.closed.get());
}

fn test_weather_and_capture_register_search_targets(fx: &Fx) {
    let weather = fx.page("weather");
    for key in ["location", "current_location", "units", "forecast"] {
        check!(weather.search_targets.borrow().contains_key(key), "weather {key}");
    }
    let capture = fx.page("capture");
    let controls = controller::<CapturePage>(&capture);
    let card = controls.card.clone().expect("shared card");
    check!(card.has_css_class("gs-card"));
    for key in ["copy_to_clipboard", "open_editor", "play_sound"] {
        let switch = controls.controls.switches[key].clone();
        check!(capture.search_targets.borrow().get(key) == Some(&switch.clone().upcast()));
        let row = switch.parent().unwrap();
        check!(row.parent() == Some(card.clone().upcast()));
        check!(row.has_css_class("gs-row"));
        let title = row.first_child().unwrap().first_child().unwrap();
        check!(title.has_css_class("gs-row-title"));
        let hint = title.next_sibling().unwrap();
        check!(hint.has_css_class("gs-row-subtitle") && !hint.has_css_class("dim-label"));
    }
    check!(controls.controls.page.margin_top() == 24);
    // The screenshot sound (#116): on by default, the switch writes Capture's config.
    let path = fx.factories.capture_path.clone().expect("private capture config");
    let switch = controls.controls.switches["play_sound"].clone();
    check!(switch.is_active() == tessel_capture::settings::sound_enabled(Some(&path)));
    switch.set_active(false);
    check!(!tessel_capture::settings::sound_enabled(Some(&path)));
    let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    check!(saved["play_sound"] == serde_json::json!(false), "{saved}");
    switch.set_active(true);
    check!(tessel_capture::settings::sound_enabled(Some(&path)));
}

/// The "Remote control" group below Capture's card: one switch and the
/// screen it hands out, saved at once to the screen picker's file.
fn test_capture_remote_control_group_saves_the_picker_file(fx: &Fx) {
    use tessel_core::remote_control::RemoteControl;
    let dir = fx.factories.remote_control_path.clone().unwrap().parent().unwrap().join("group");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("remote-control.json");
    let screens: Rc<dyn Fn() -> Vec<(String, String)>> =
        Rc::new(|| vec![("DP-1".into(), "DP-1 · Left".into()), ("DP-2".into(), "DP-2 · Right".into())]);
    let build = |path: &Path| {
        let factories = Factories { capture_path: fx.factories.capture_path.clone(), remote_control_path: Some(path.into()),
                                    remote_control_screens: Some(screens.clone()), ..Default::default() };
        let page = Rc::new(build_page_with("capture", &fx.dyn_host, &factories).unwrap());
        fx.pages.borrow_mut().push(page.clone());
        fx.host.window.set_child(Some(&page.widget));
        fx.host.window.present();
        page.activate();
        settle(0.05);
        page
    };
    let labels = |dropdown: &gtk::DropDown| -> Vec<String> {
        let model = dropdown.model().and_downcast::<gtk::StringList>().unwrap();
        (0..model.n_items()).map(|i| model.string(i).unwrap().to_string()).collect()
    };

    // No file: off, the screen row insensitive, below the screenshot card.
    let page = build(&path);
    let controls = controller::<CapturePage>(&page);
    let remote = controls.remote.clone();
    check!(remote.heading.label() == "Remote control" && remote.heading.has_css_class("gs-section-title"));
    check!(remote.card.has_css_class("gs-card"));
    let card = controls.card.clone().unwrap();
    check!(remote.heading.prev_sibling() == Some(card.upcast()));
    check!(remote.card.prev_sibling() == Some(remote.heading.clone().upcast()));
    check!(remote.switch.parent().unwrap().parent() == Some(remote.card.clone().upcast()));
    check!(!remote.switch.is_active());
    check!(!remote.screen.is_sensitive());
    check!(labels(&remote.screen) == ["First available screen", "DP-1 · Left", "DP-2 · Right"], "{:?}", labels(&remote.screen));
    check!(remote.connectors() == ["", "DP-1", "DP-2"]);
    check!(remote.screen.selected() == 0);
    check!(!path.exists());
    check!(page.search_targets.borrow().get("remote_unattended") == Some(&remote.switch.clone().upcast()));
    check!(page.search_targets.borrow().get("remote_screen") == Some(&remote.screen.clone().upcast()));

    // On: written at once, first screen.
    remote.switch.set_active(true);
    check!(RemoteControl::load(&path) == RemoteControl { unattended: true, output: String::new() });
    let written: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    check!(written == json!({"version": 1, "unattended": true, "output": ""}), "{written}");
    check!(remote.screen.is_sensitive());
    check!(!remote.error.is_visible());

    // A screen stores its connector.
    remote.screen.set_selected(2);
    check!(RemoteControl::load(&path) == RemoteControl { unattended: true, output: "DP-2".into() });
    settle(0.3);
    if let Some(path) = screenshot("remote-control") {
        println!("     screenshot: {}", path.display());
    }

    // Off keeps the screen.
    remote.switch.set_active(false);
    check!(RemoteControl::load(&path) == RemoteControl { unattended: false, output: "DP-2".into() });
    check!(!remote.screen.is_sensitive());
    check!(remote.screen.selected() == 2);

    // A saved screen that is not connected is listed and kept.
    RemoteControl { unattended: true, output: "HDMI-A-9".into() }.save(&path).unwrap();
    let page = build(&path);
    let remote = controller::<CapturePage>(&page).remote.clone();
    check!(remote.switch.is_active() && remote.screen.is_sensitive());
    check!(remote.connectors() == ["", "DP-1", "DP-2", "HDMI-A-9"]);
    check!(labels(&remote.screen).last().map(String::as_str) == Some("HDMI-A-9"));
    check!(remote.screen.selected() == 3);
    remote.switch.set_active(false);
    remote.switch.set_active(true);
    check!(RemoteControl::load(&path) == RemoteControl { unattended: true, output: "HDMI-A-9".into() });
    remote.refresh();
    check!(remote.connectors() == ["", "DP-1", "DP-2", "HDMI-A-9"] && remote.screen.selected() == 3);

    // A failed save reports it and shows the stored value again.
    let blocker = dir.join("blocker");
    std::fs::write(&blocker, "not a directory").unwrap();
    let broken = blocker.join("remote-control.json");
    let page = build(&broken);
    let remote = controller::<CapturePage>(&page).remote.clone();
    check!(!remote.switch.is_active() && !remote.error.is_visible());
    remote.switch.set_active(true);
    check!(!remote.switch.is_active(), "the switch went back to the stored value");
    check!(!remote.screen.is_sensitive());
    check!(remote.error.is_visible() && remote.error.has_css_class("error"));
    check!(remote.error.label().starts_with("Could not save settings: "), "{}", remote.error.label());
    check!(!broken.exists());
    // The default screen source lists the compositor's outputs.
    let page = fx.page("capture");
    let remote = controller::<CapturePage>(&page).remote.clone();
    check!(remote.connectors().len() == 3 && remote.connectors().iter().skip(1).all(|c| !c.is_empty()),
           "{:?}", remote.connectors());
}

fn test_archive_page_edits_the_archive_manager_settings_file(fx: &Fx) {
    let page = fx.page("archive");
    let controls = controller::<gs_applets::ArchivePage>(&page).controls.clone();
    let path = fx.factories.archive_path.clone().unwrap();
    for key in ["show_info_panel", "open_destination", "close_after_extraction", "preserve_paths", "extract_subfolder",
                "internal_preview", "limit_preview_size", "plugin-cli7z", "preview_max_mb"] {
        check!(page.search_targets.borrow().contains_key(key), "archive target {key}");
    }
    check!(controls.page.margin_top() == 24);
    check!(controls.page.first_child().is_some());
    controls.switches["open_destination"].set_active(true);
    controls.plugin_switches["clizip"].set_active(false);
    let saved: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    check!(saved["open_destination"] == serde_json::json!(true));
    check!(saved["disabled_plugins"] == serde_json::json!(["clizip"]));
    // Archive Manager writes the same file: the page follows.
    tessel_archive_settings::Store::new(Some(path.clone())).update(|s| s.preserve_paths = false).unwrap();
    check!(wait(|| !controls.switches["preserve_paths"].is_active()), "page did not reload");
    page.close();
}

fn test_clipboard_page_edits_the_clipboard_settings_file(fx: &Fx) {
    let page = fx.page("clipboard");
    let controls = controller::<gs_applets::ClipboardPage>(&page).controls.clone();
    let path = fx.factories.clipboard_path.clone().unwrap();
    for key in ["keep_clipboard", "keep_primary", "skip_secrets", "max_mb"] {
        check!(page.search_targets.borrow().contains_key(key), "clipboard target {key}");
    }
    check!(controls.page.margin_top() == 24);
    check!(controls.switches["keep_clipboard"].is_active() && !controls.switches["keep_primary"].is_active());
    controls.switches["keep_primary"].set_active(true);
    controls.max_size.set_value(8.0);
    let saved: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    check!(saved["keep_primary"] == serde_json::json!(true));
    check!(saved["max_mb"] == serde_json::json!(8));
    controls.switches["keep_clipboard"].set_active(false);
    controls.switches["keep_primary"].set_active(false);
    check!(!controls.max_size.is_sensitive() && !controls.switches["skip_secrets"].is_sensitive());
    // Another writer changes the file: the page follows.
    tessel_clipboard_settings::Store::new(Some(path.clone())).update(|s| s.keep_clipboard = true).unwrap();
    check!(wait(|| controls.switches["keep_clipboard"].is_active()), "page did not reload");
    check!(controls.max_size.is_sensitive());
    page.close();
}

fn test_passwords_page_lists_copies_and_deletes_tessel_keyring_entries(fx: &Fx) {
    let page_without = fx.page("passwords");
    let controls = controller::<gs_applets::PasswordsPage>(&page_without).controls.clone();
    check!(controls.status_title.label().contains("Another"), "no tessel-keyring yet: {}", controls.status_title.label());
    page_without.close();
    // A real tessel-keyring on this private bus (scratch keyring, no kernel keyring, fake prompt).
    let bin = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../target/debug/tessel-keyring");
    check!(bin.exists(), "build it first: cargo build -p tessel-keyring ({})", bin.display());
    let dir = fx.factories.clipboard_path.clone().unwrap().parent().unwrap().parent().unwrap().join("keyring");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let prompt = dir.join("prompt.sh");
    std::fs::write(&prompt, "#!/bin/sh\necho pw\n").unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&prompt, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut login = std::process::Command::new(&bin).args(["--login", "--no-kernel", "--dir"]).arg(dir.join("k"))
        .stdin(std::process::Stdio::piped()).spawn().unwrap();
    use std::io::Write;
    login.stdin.take().unwrap().write_all(b"pw").unwrap();
    check!(login.wait().unwrap().success());
    let kwallets = dir.join("kwalletd");
    std::fs::create_dir_all(&kwallets).unwrap();
    let fixtures = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../keyring/tests/fixtures/kwalletd");
    for name in ["old.kwl", "old.salt"] {
        std::fs::copy(fixtures.join(name), kwallets.join(name)).unwrap();
    }
    let mut daemon = std::process::Command::new(&bin).arg("--dir").arg(dir.join("k")).arg("--gnome-dir").arg(dir.join("g"))
        .arg("--kwallet-dir").arg(&kwallets)
        .arg("--prompt").arg(&prompt).args(["--no-kernel", "--no-chkpwd"]).spawn().unwrap();
    let store = |label: &str, attrs: &[&str], secret: &str| {
        let mut c = std::process::Command::new("secret-tool").arg("store").arg(format!("--label={label}")).args(attrs)
            .stdin(std::process::Stdio::piped()).spawn().unwrap();
        c.stdin.take().unwrap().write_all(secret.as_bytes()).unwrap();
        c.wait().unwrap().success()
    };
    check!(wait(|| store("GitHub", &["server", "github.com", "user", "me"], "token")), "secret-tool store");
    check!(store("Slack Safe Storage", &["application", "Slack"], "s2"));
    let page = fx.page("passwords");
    let controls = controller::<gs_applets::PasswordsPage>(&page).controls.clone();
    for key in ["saved", "status", "import"] {
        check!(page.search_targets.borrow().contains_key(key), "passwords target {key}");
    }
    check!(controls.status_title.label() == "Protected by your login password", "{}", controls.status_title.label());
    let rows = |c: &tessel_keyring_ui::page::PasswordsPage| {
        let mut n = 0;
        let mut child = c.list.first_child();
        while let Some(w) = child {
            n += 1;
            child = w.next_sibling();
        }
        n
    };
    check!(rows(&controls) == 2, "rows {}", rows(&controls));
    let github = controls.list.first_child().unwrap();
    check!(github.widget_name().contains("/collection/login/"));
    controls.search.set_text("slack");
    check!(wait(|| rows(&controls) == 1));
    controls.search.set_text("nothing-like-this");
    check!(wait(|| rows(&controls) == 0 && controls.empty.is_visible()));
    controls.search.set_text("");
    check!(wait(|| rows(&controls) == 2));
    let client = controls.client.clone().unwrap();
    check!(client.secret(github.widget_name().as_str()).as_deref() == Some(&b"token"[..]));
    controls.delete(github.widget_name().as_str());
    check!(wait(|| rows(&controls) == 1), "delete");
    // Another client adds an entry: the page follows tessel-keyring's Changed signal.
    check!(store("Git", &["protocol", "https", "host", "gitlab.com"], "t3"));
    check!(wait(|| rows(&controls) == 2), "page did not follow Changed");
    // Import: the pending KDE wallet has a row; its password dialog retries in place.
    let wallet_row = controls.import_card.first_child().unwrap();
    check!(wallet_row.widget_name().starts_with("kwallet:"), "{}", wallet_row.widget_name());
    let dialog = controls.ask_wallet_password(&controls.import_file, &kwallets.join("old.kwl").to_string_lossy());
    let descendants = |root: &gtk::Widget| {
        let mut all = Vec::new();
        let mut stack = vec![root.clone()];
        while let Some(w) = stack.pop() {
            let mut c = w.first_child();
            while let Some(x) = c {
                stack.push(x.clone());
                c = x.next_sibling();
            }
            all.push(w);
        }
        all
    };
    let widgets = descendants(dialog.upcast_ref());
    let entry = widgets.iter().find_map(|w| w.clone().downcast::<gtk::Entry>().ok()).unwrap();
    let error = widgets.iter().filter_map(|w| w.clone().downcast::<gtk::Label>().ok()).find(|l| l.has_css_class("error")).unwrap();
    entry.set_text("wrong");
    entry.emit_activate();
    check!(wait(|| error.is_visible()), "wrong password shown");
    check!(dialog.is_visible() && error.label() == "That wallet password is not correct.");
    entry.set_text("kpw");
    entry.emit_activate();
    check!(wait(|| !dialog.is_visible()), "dialog closes after import");
    check!(wait(|| controls.import_status.label() == "Imported 3 entries."), "{}", controls.import_status.label());
    check!(wait(|| !controls.import_card.first_child().unwrap().widget_name().starts_with("kwallet:")), "row gone");
    check!(wait(|| rows(&controls) == 5), "imported rows {}", rows(&controls));
    let gnome = dir.join("plain.keyring");
    std::fs::write(&gnome, "[keyring]\ndisplay-name=x\n\n[1]\nitem-type=0\ndisplay-name=Mail\nsecret=m\n").unwrap();
    controls.import_path(&controls.import_file, &gnome.to_string_lossy());
    check!(wait(|| controls.import_status.label() == "Imported 1 entries."), "{}", controls.import_status.label());
    controls.lock.emit_clicked();
    check!(wait(|| controls.status_title.label() == "Locked" && controls.unlock.is_visible()));
    controls.unlock.emit_clicked();
    check!(wait(|| controls.status_title.label() == "Protected by your login password"), "unlock via prompt");
    page.close();
    let _ = daemon.kill();
    let _ = daemon.wait();
}

/// A fake root: os-release, /proc and /sys of a laptop with one Intel GPU.
fn fake_system_root(root: &Path) {
    let _ = std::fs::remove_dir_all(root);
    let put = |path: &str, text: &str| {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    put("etc/os-release", "NAME=Fedora\nPRETTY_NAME=\"Fedora Linux 44 (Workstation Edition)\"\nLOGO=fedora-logo-icon\n");
    put("proc/sys/kernel/hostname", "testbox\n");
    put("proc/sys/kernel/osrelease", "6.20.1-100.fc44.x86_64\n");
    put("proc/sys/kernel/arch", "x86_64\n");
    put("proc/cpuinfo", "processor\t: 0\nmodel name\t: Intel(R) Core(TM) Ultra 7 155H\nprocessor\t: 1\nprocessor\t: 2\nprocessor\t: 3\n");
    put("proc/meminfo", "MemTotal:       32768000 kB\n");
    for (file, value) in [("sys_vendor", "LENOVO"), ("product_name", "21KC"), ("product_version", "ThinkPad X1 Carbon Gen 12"),
                          ("bios_vendor", "LENOVO"), ("bios_version", "N3YET55W (1.20 )")] {
        put(&format!("sys/class/dmi/id/{file}"), value);
    }
    put("sys/devices/pci/0000:00:02.0/vendor", "0x8086\n");
    put("sys/devices/pci/0000:00:02.0/device", "0x7d55\n");
    std::fs::create_dir_all(root.join("sys/class/drm/card1")).unwrap();
    std::os::unix::fs::symlink(root.join("sys/devices/pci/0000:00:02.0"), root.join("sys/class/drm/card1/device")).unwrap();
    put("usr/share/hwdata/pci.ids", "8086  Intel Corporation\n\t7d55  Meteor Lake-P [Intel Arc Graphics]\n");
    put("sys/block/nvme0n1/removable", "0");
    put("sys/block/nvme0n1/size", "2000409264");
    put("sys/block/loop0/removable", "0");
    put("sys/block/loop0/size", "999");
}

fn row_value(card: &gtk::Box, title: &str) -> Option<String> {
    let mut child = card.first_child();
    while let Some(row) = child {
        child = row.next_sibling();
        if row.widget_name() != title {
            continue;
        }
        let mut stack = vec![row.last_child()?];
        while let Some(widget) = stack.pop() {
            if let Ok(value) = widget.clone().downcast::<gtk::Label>() {
                return Some(value.label().to_string());
            }
            let mut inner = widget.first_child();
            while let Some(x) = inner {
                inner = x.next_sibling();
                stack.push(x);
            }
        }
    }
    None
}

/// grim of the private nested output only (main() refused the live session).
fn screenshot(name: &str) -> Option<PathBuf> {
    let root = PathBuf::from(std::env::var("GS_ROOT").ok()?);
    let runtime = std::env::var("XDG_RUNTIME_DIR").unwrap_or_default();
    check!(runtime != "/run/user/1000" && runtime.starts_with(root.to_str().unwrap()), "private session only");
    let path = root.join(format!("{name}.png"));
    let status = std::process::Command::new("/usr/bin/grim").arg(&path).status().ok()?;
    status.success().then_some(path)
}

fn test_system_info_page_reads_the_fake_root_and_copies_plain_text(fx: &Fx) {
    fake_system_root(fx.factories.system_root.as_ref().unwrap());
    let page = fx.page("systeminfo");
    let controls = controller::<SystemInfoPage>(&page);
    for key in ["device_name", "software", "hardware", "copy", "monitor"] {
        check!(page.search_targets.borrow().contains_key(key), "systeminfo target {key}");
    }
    check!(controls.page.content.has_css_class("system-page") || controls.page.widget.has_css_class("system-page"));
    check!(wait(|| controls.copy.is_sensitive()), "system information did not load");
    check!(controls.device_name.label() == "testbox", "{}", controls.device_name.label());
    let software = |title: &str| row_value(&controls.software, title).unwrap_or_else(|| panic!("no {title} row"));
    let hardware = |title: &str| row_value(&controls.hardware, title).unwrap_or_else(|| panic!("no {title} row"));
    check!(software("Operating system") == "Fedora Linux 44 (Workstation Edition)");
    check!(software("Kernel version") == "6.20.1-100.fc44.x86_64 (64-bit)", "{}", software("Kernel version"));
    check!(software("Desktop environment") == format!("Tessel {}", gs_applets::TESSEL_VERSION));
    // A fake root says nothing about the running compositor.
    check!(software("Windowing system") == "Wayland (tessel-wc)", "{}", software("Windowing system"));
    check!(software("GTK version") == format!("{}.{}.{}", gtk::major_version(), gtk::minor_version(), gtk::micro_version()));
    check!(hardware("Manufacturer") == "LENOVO");
    check!(hardware("Model") == "21KC ThinkPad X1 Carbon Gen 12");
    check!(hardware("Processor") == "Intel(R) Core(TM) Ultra 7 155H × 4", "{}", hardware("Processor"));
    check!(hardware("Memory").ends_with("GiB"), "{}", hardware("Memory"));
    check!(hardware("Graphics") == "Intel Arc Graphics", "{}", hardware("Graphics"));
    check!(hardware("Disk capacity") == glib::format_size(2000409264 * 512).as_str(), "{}", hardware("Disk capacity"));
    check!(hardware("Firmware") == "LENOVO N3YET55W (1.20 )", "{}", hardware("Firmware"));
    settle(0.3);
    if let Some(path) = screenshot("system-info") {
        println!("     screenshot: {}", path.display());
    }
    let scroll = controls.page.widget.vadjustment();
    scroll.set_value(scroll.upper());
    settle(0.3);
    if let Some(path) = screenshot("system-info-end") {
        println!("     screenshot: {}", path.display());
    }
    controls.copy.emit_clicked();
    let copied: Rc<RefCell<Option<String>>> = Rc::default();
    let sink = copied.clone();
    controls.page.widget.clipboard().read_text_async(gio::Cancellable::NONE, move |text| {
        sink.replace(Some(text.ok().flatten().map(|t| t.to_string()).unwrap_or_default()));
    });
    check!(wait(|| copied.borrow().is_some()), "clipboard read");
    let text = copied.borrow().clone().unwrap();
    check!(text == controls.text(), "{text}");
    check!(text.starts_with("Device name: testbox\nOperating system: Fedora Linux 44 (Workstation Edition)\n"), "{text}");
    check!(text.contains("\nGraphics: Intel Arc Graphics\n") && text.ends_with("Firmware: LENOVO N3YET55W (1.20 )\n"), "{text}");
    check!(controls.status.label() == "Copied to the clipboard.");
    // System Monitor goes through the injected launcher; a failure is shown.
    controls.monitor.emit_clicked();
    check!(*fx.fakes.launched.borrow() == [vec!["tessel-system-monitor".to_owned()]]);
    check!(!controls.status.has_css_class("error"));
    controls.monitor.emit_clicked();
    check!(controls.status.has_css_class("error") && controls.status.label() == "Could not open System Monitor: not found");
}

/// A FAKE systemd-hostnamed on the private bus (which is also the "system" bus here).
#[derive(Default)]
struct HostState {
    pretty: String,
    static_name: String,
    hostname: String,
    /// Answer AccessDenied, as hostnamed does when the polkit prompt is dismissed.
    deny: bool,
    /// (method, value, interactive argument, ALLOW_INTERACTIVE_AUTHORIZATION flag).
    calls: Vec<(String, String, bool, bool)>,
}

struct FakeHostname {
    connection: gio::DBusConnection,
    registration: Option<gio::RegistrationId>,
    state: Rc<RefCell<HostState>>,
}

impl FakeHostname {
    fn serve(pretty: &str, static_name: &str) -> FakeHostname {
        let address = std::env::var("DBUS_SYSTEM_BUS_ADDRESS").expect("private bus");
        let connection = fake_nm::connect(&address);
        let state = Rc::new(RefCell::new(HostState { pretty: pretty.into(), static_name: static_name.into(), hostname: static_name.into(),
                                                     ..Default::default() }));
        let (s, g) = (state.clone(), state.clone());
        let registration = fake_nm::export(&connection, HOSTNAME1_PATH, r#"<node><interface name="org.freedesktop.hostname1">
            <property name="Hostname" type="s" access="read"/><property name="StaticHostname" type="s" access="read"/>
            <property name="PrettyHostname" type="s" access="read"/>
            <method name="SetPrettyHostname"><arg type="s" direction="in"/><arg type="b" direction="in"/></method>
            <method name="SetStaticHostname"><arg type="s" direction="in"/><arg type="b" direction="in"/></method>
            </interface></node>"#, HOSTNAME1, Rc::new(move |method, params, invocation| {
                let (value, interactive) = params.get::<(String, bool)>().expect("(sb)");
                let flagged = invocation.message().flags().contains(gio::DBusMessageFlags::ALLOW_INTERACTIVE_AUTHORIZATION);
                let mut state = s.borrow_mut();
                state.calls.push((method.into(), value.clone(), interactive, flagged));
                if state.deny {
                    drop(state);
                    return invocation.return_dbus_error("org.freedesktop.DBus.Error.AccessDenied", "Access denied");
                }
                match method {
                    "SetPrettyHostname" => state.pretty = value,
                    _ => {
                        state.static_name = value.clone();
                        state.hostname = value;
                    }
                }
                drop(state);
                invocation.return_value(None);
            }), Some(Rc::new(move |name| {
                let state = g.borrow();
                match name {
                    "PrettyHostname" => state.pretty.to_variant(),
                    "StaticHostname" => state.static_name.to_variant(),
                    _ => state.hostname.to_variant(),
                }
            })));
        fake_nm::own(&connection, HOSTNAME1);
        FakeHostname { connection, registration: Some(registration), state }
    }

    fn calls(&self) -> Vec<(String, String, bool, bool)> { self.state.borrow().calls.clone() }
}

impl Drop for FakeHostname {
    fn drop(&mut self) {
        fake_nm::release(&self.connection, HOSTNAME1);
        if let Some(id) = self.registration.take() {
            let _ = self.connection.unregister_object(id);
        }
    }
}

/// Issue #27: Rename… changes the device name through hostname1 (interactive,
/// so polkit asks for the password); a refusal is shown and nothing else is tried.
fn test_system_info_renames_the_device_through_hostname1(fx: &Fx) {
    fake_system_root(fx.factories.system_root.as_ref().unwrap());
    let fake = FakeHostname::serve("Living Room PC", "living-room-pc");
    let page = fx.page("systeminfo");
    let controls = controller::<SystemInfoPage>(&page);
    check!(page.search_targets.borrow().contains_key("rename"));
    check!(wait(|| controls.rename.is_sensitive() && controls.copy.is_sensitive()), "hostname1 was not read");
    check!(controls.device_name.label() == "Living Room PC", "{}", controls.device_name.label());
    check!(controls.network_row.is_visible() && controls.network_name.label() == "living-room-pc");
    check!(controls.text().starts_with("Device name: Living Room PC\n"), "{}", controls.text());

    // The dialog starts with the current name; an unchanged name cannot be applied.
    controls.rename.emit_clicked();
    let dialog = controls.rename_dialog.borrow().clone().expect("rename dialog");
    check!(dialog.window.is_visible() && dialog.entry.text() == "Living Room PC");
    check!(!dialog.rename.is_sensitive());
    dialog.entry.set_text("  Tom's Gaming Rig  ");
    check!(dialog.rename.is_sensitive());
    check!(dialog.network.label() == "Network name: toms-gaming-rig", "{}", dialog.network.label());
    settle(0.2);
    if let Some(path) = screenshot("system-info-rename") {
        println!("     screenshot: {}", path.display());
    }

    // Refused (password prompt dismissed): the dialog stays open with the reason.
    fake.state.borrow_mut().deny = true;
    dialog.rename.emit_clicked();
    check!(wait(|| dialog.message.has_css_class("error")), "no error shown: {}", dialog.message.label());
    check!(dialog.message.label().contains("not allowed"), "{}", dialog.message.label());
    check!(fake.calls() == [("SetPrettyHostname".to_owned(), "Tom's Gaming Rig".to_owned(), true, true)], "{:?}", fake.calls());
    check!(controls.rename_dialog.borrow().is_some() && dialog.rename.is_sensitive() && dialog.entry.is_sensitive());
    check!(controls.device_name.label() == "Living Room PC");

    // Allowed: the pretty name, then the static hostname derived from it.
    fake.state.borrow_mut().deny = false;
    dialog.rename.emit_clicked();
    check!(wait(|| controls.rename_dialog.borrow().is_none()), "dialog did not close: {:?} {:?} {}", fake.calls(), dialog.message.label(), dialog.window.is_visible());
    check!(wait(|| controls.device_name.label() == "Tom's Gaming Rig"), "{}", controls.device_name.label());
    check!(controls.rename_status.is_visible() && controls.rename_status.label() == "This device is now called Tom's Gaming Rig.",
           "{}", controls.rename_status.label());
    check!(fake.calls()[1..] == [("SetPrettyHostname".to_owned(), "Tom's Gaming Rig".to_owned(), true, true),
                                 ("SetStaticHostname".to_owned(), "toms-gaming-rig".to_owned(), true, true)], "{:?}", fake.calls());
    check!(wait(|| controls.network_name.label() == "toms-gaming-rig") && controls.network_row.is_visible());
    check!(controls.text().starts_with("Device name: Tom's Gaming Rig\n"), "{}", controls.text());

    // Nothing ASCII left: only the pretty name changes.
    controls.rename.emit_clicked();
    let dialog = controls.rename_dialog.borrow().clone().expect("rename dialog");
    check!(dialog.entry.text() == "Tom's Gaming Rig");
    dialog.entry.set_text("日本");
    check!(dialog.network.label() == "The network name stays the same.", "{}", dialog.network.label());
    dialog.rename.emit_clicked();
    check!(wait(|| controls.device_name.label() == "日本"), "{}", controls.device_name.label());
    check!(fake.calls().len() == 4 && fake.calls()[3].0 == "SetPrettyHostname" && fake.calls()[3].1 == "日本", "{:?}", fake.calls());
    check!(fake.state.borrow().static_name == "toms-gaming-rig");

    // Cancel closes without a call; closing the page closes an open dialog.
    controls.rename.emit_clicked();
    let dialog = controls.rename_dialog.borrow().clone().expect("rename dialog");
    dialog.cancel.emit_clicked();
    check!(wait(|| controls.rename_dialog.borrow().is_none()));
    controls.rename.emit_clicked();
    check!(controls.rename_dialog.borrow().is_some());
    page.close();
    check!(controls.rename_dialog.borrow().is_none());
    check!(fake.calls().len() == 4);
}

/// (section, key, target) of the `Setting { … }` rows in the shell's search table.
fn search_rows(text: &str) -> Vec<(String, String, String)> {
    let field = |line: &str, name: &str| line.split(&format!("{name}: \"")).nth(1).and_then(|rest| rest.split('"').next()).map(str::to_owned);
    text.lines().filter(|line| line.trim_start().starts_with("Setting {")).filter_map(|line| {
        let section = field(line, "section")?;
        let key = field(line, "key")?;
        gs_applets::SECTIONS.contains(&section.as_str()).then(|| (section, key, field(line, "target").unwrap_or_default()))
    }).filter(|row| !row.1.is_empty()).collect()
}

/// Every `target:` of these sections in the search table resolves to a widget.
fn test_search_targets_match_settings_search(fx: &Fx) {
    let rows = search_rows(include_str!("../../src/search.rs"));
    check!(!rows.is_empty());
    let mut built: BTreeMap<String, Rc<SettingsPage>> = BTreeMap::new();
    for (section, key, target) in rows {
        let page = built.entry(section.clone()).or_insert_with(|| fx.build(&section)).clone();
        let targets = page.search_targets.borrow();
        let found = targets.contains_key(&key) || (!target.is_empty() && targets.contains_key(&target));
        check!(found || target.is_empty(), "{section}.{key} target {target:?} not registered");
    }
}

/// Printers: the tessel-printers manager embedded on a FakeBackend (never
/// CUPS); it polls only while shown and stops for good when the page closes.
fn test_printers_page_embeds_the_manager_and_stops_polling(fx: &Fx) {
    let page = fx.page("printers");
    let view = controller::<PrintersPage>(&page);
    let manager = view.manager.clone();
    let fake = fx.fakes.printers.borrow().clone().expect("fake print system");
    check!(manager.window.is_none() && manager.host.as_ref() == Some(&fx.host.window.clone().upcast()));
    check!(wait(|| manager.printer_rows.borrow().len() == 2), "printers listed");
    let names: Vec<String> = manager.printer_rows.borrow().iter().map(|r| r.title.text().to_string()).collect();
    check!(names == ["Office printer", "Lab"], "{names:?}");
    check!(manager.printer_rows.borrow()[0].badge.is_visible());
    check!(manager.queue.rows.borrow().len() == 1);
    check!(manager.store.active() && manager.store.polling());
    for key in ["printers", "add", "queue", "default", "tray_icon", "notify_finished", "notify_problems"] {
        check!(page.search_targets.borrow().contains_key(key), "{key}");
    }
    // Settings are written at once.
    manager.notify_finished.set_active(false);
    let path = fx.factories.printers_settings_path.clone().unwrap();
    check!(!tessel_printers::settings::load_from(&path).notify_finished);
    // Actions reach the backend.
    let row = manager.printer_rows.borrow()[1].row.clone();
    manager.printer_list.select_row(Some(&row));
    manager.details.pause.emit_clicked();
    check!(wait(|| fake.calls().iter().any(|c| c == "pause_printer Lab")), "{:?}", fake.calls());
    // Dialogs belong to the Global Settings window; leaving the page closes them.
    let dialog = manager.open_add();
    check!(dialog.window().transient_for() == Some(fx.host.window.clone().upcast()));
    page.deactivate();
    check!(dialog.closed());
    check!(!manager.store.active());
    check!(wait(|| !manager.store.polling()), "no polling while the page is not shown");
    page.activate();
    check!(wait(|| manager.store.active() || manager.root.is_mapped()));
    page.close();
    check!(manager.closed() && !manager.store.active());
    check!(wait(|| !manager.store.polling()), "a poll still running when the page closed is dropped");
    let (polls, calls) = (manager.store.polls(), fake.calls().len());
    settle(2.5);
    check!(manager.store.polls() == polls && fake.calls().len() == calls, "polling stopped on cleanup");
}

/// test_global_ui: every page shares one lifecycle; network has one header
/// above its tabs; tessel-keep-awake has no popup chrome and a shared footer.
fn test_multiple_embedded_applets_and_language_share_one_lifecycle(fx: &Fx) {
    let stack = gtk::Stack::new();
    fx.host.window.set_child(Some(&stack));
    fx.host.window.present();
    let mut pages = BTreeMap::new();
    for name in SECTIONS.iter().chain(["audio"].iter()) {
        let page = match pages.get(*name) {
            Some(page) => Rc::clone(page),
            None => {
                let page = fx.build(name);
                stack.add_named(&page.widget, Some(name));
                pages.insert(*name, page.clone());
                page
            }
        };
        stack.set_visible_child_name(name);
        page.activate();
        settle(0.03);
        check!(page.widget.is_mapped(), "{name}");
        page.deactivate();
    }
    let wizard = controller::<tessel_language::ui::LanguageWizard>(&pages["language"]);
    check!(!wizard.cancel_button.is_visible());
    let network = &pages["network"].widget;
    check!(network.has_css_class("networkmanager"));
    check!(!network.first_child().unwrap().is::<gtk::StackSwitcher>(), "header above the tabs");
    let keepawake = &pages["keepawake"].widget;
    check!(!keepawake.first_child().unwrap().has_css_class("popup-surface"));
    check!(keepawake.last_child().unwrap().has_css_class("gs-footer"));
    for page in pages.values() {
        check!(page.can_close());
    }
}

fn test_unknown_section_is_an_error(fx: &Fx) {
    check!(build_page_with("displays", &fx.dyn_host, &fx.factories).is_err());
    check!(SECTIONS.len() == 16);
}

// --------------------------------------------------------------------- main

type Test = (&'static str, fn(&Fx));

const TESTS: &[Test] = &[
    ("audio_controls_and_loopback_dialog_are_embedded", test_audio_controls_and_loopback_dialog_are_embedded),
    ("bluetooth_stays_embedded_and_scan_uses_host", test_bluetooth_stays_embedded_and_scan_uses_host),
    ("battery_is_a_live_monitor_with_charge_controls", test_battery_is_a_live_monitor_with_charge_controls),
    ("datetime_applies_only_explicit_interaction", test_datetime_applies_only_explicit_interaction),
    ("datetime_clock_preferences_share_store_without_system_changes",
     test_datetime_clock_preferences_share_store_without_system_changes),
    ("keepawake_closing_page_preserves_service_state", test_keepawake_closing_page_preserves_service_state),
    ("network_controls_and_editors_share_host_without_an_agent", test_network_controls_and_editors_share_host_without_an_agent),
    ("network_overview_scans_toggles_and_native_wifi_wizards", test_network_overview_scans_toggles_and_native_wifi_wizards),
    ("power_save_waits_for_resident_service_acknowledgement", test_power_save_waits_for_resident_service_acknowledgement),
    ("switching_pages_preserves_controls_and_resident_state", test_switching_pages_preserves_controls_and_resident_state),
    ("notifications_share_service_controls_and_release_subscription",
     test_notifications_share_service_controls_and_release_subscription),
    ("language_wizard_is_embedded_with_close_and_can_close", test_language_wizard_is_embedded_with_close_and_can_close),
    ("weather_and_capture_register_search_targets", test_weather_and_capture_register_search_targets),
    ("search_targets_match_settings_search", test_search_targets_match_settings_search),
    ("capture_remote_control_group_saves_the_picker_file", test_capture_remote_control_group_saves_the_picker_file),
    ("archive_page_edits_the_archive_manager_settings_file", test_archive_page_edits_the_archive_manager_settings_file),
    ("clipboard_page_edits_the_clipboard_settings_file", test_clipboard_page_edits_the_clipboard_settings_file),
    ("passwords_page_lists_copies_and_deletes_tessel_keyring_entries",
     test_passwords_page_lists_copies_and_deletes_tessel_keyring_entries),
    ("system_info_page_reads_the_fake_root_and_copies_plain_text",
     test_system_info_page_reads_the_fake_root_and_copies_plain_text),
    ("system_info_renames_the_device_through_hostname1", test_system_info_renames_the_device_through_hostname1),
    ("printers_page_embeds_the_manager_and_stops_polling", test_printers_page_embeds_the_manager_and_stops_polling),
    ("multiple_embedded_applets_and_language_share_one_lifecycle",
     test_multiple_embedded_applets_and_language_share_one_lifecycle),
    ("unknown_section_is_an_error", test_unknown_section_is_an_error),
];

fn main() {
    if std::env::var_os("GS_HEADLESS").is_none() {
        println!("applets_headless: skipped (run through components/settings/tests/headless.sh)");
        return;
    }
    let runtime = std::env::var("XDG_RUNTIME_DIR").unwrap_or_default();
    assert!(!runtime.is_empty() && runtime != "/run/user/1000", "refusing to run on the live session");
    let args: Vec<String> = std::env::args().collect();
    let address = std::env::var("DBUS_SESSION_BUS_ADDRESS").expect("private bus");
    assert_eq!(std::env::var("DBUS_SYSTEM_BUS_ADDRESS").ok().as_deref(), Some(address.as_str()), "system bus must be private");
    gtk::init().expect("headless display");
    tessel_core::i18n::initialize();
    let _nm = fake_nm::serve_nm(&address, &network_world());
    let root = PathBuf::from(std::env::var("GS_ROOT").expect("GS_ROOT"));
    let scratch = root.join("tmp/applets");
    let app = gtk::Application::new(None::<&str>, gio::ApplicationFlags::NON_UNIQUE);
    app.register(None::<&gio::Cancellable>).expect("register");
    let filter: Vec<String> = args.iter().skip(1).filter(|a| !a.starts_with('-')).cloned().collect();
    let mut failed = Vec::new();
    let mut passed = 0;
    for (name, test) in TESTS {
        if !filter.is_empty() && !filter.iter().any(|f| name.contains(f.as_str())) {
            continue;
        }
        let fx = Fx::new(&app, &scratch);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| test(&fx)));
        let teardown = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| fx.teardown()));
        match (result, teardown) {
            (Ok(()), Ok(())) => {
                passed += 1;
                println!("ok   {name}");
            }
            _ => {
                println!("FAIL {name}");
                failed.push(name.to_string());
            }
        }
    }
    println!("applets_headless: {passed} passed, {} failed {:?}", failed.len(), failed);
    std::process::exit(if failed.is_empty() { 0 } else { 1 });
}
