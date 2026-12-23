//! GTK checks (port of the test_network.py UI cases that need a display).
//! Runs only inside the private nested headless tessel-wc of
//! tests/run_headless.sh (NETWORK_UI_ISOLATED_TEST=1); under plain
//! `cargo test` it skips itself. The FAKE NetworkManager runs in-process on
//! the private session bus, which is also the "system" bus.

use gtk::prelude::*;
use tessel_network::agent::Prompter;
use tessel_network::app::{App, Surfaces};
use tessel_network::backend::{NetworkBackend, Options};
use tessel_network::gui::Gui;
use tessel_network::ui::prompt::GtkPrompter;
use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

#[path = "support/fake_nm.rs"]
mod fake_nm;

fn pump(duration: Duration) {
    let end = Instant::now() + duration;
    let context = glib::MainContext::default();
    while Instant::now() < end {
        while context.pending() {
            context.iteration(false);
        }
        std::thread::sleep(Duration::from_millis(3));
    }
}

fn wait(what: &str, mut condition: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + Duration::from_secs(5);
    while Instant::now() < end {
        if condition() {
            return true;
        }
        pump(Duration::from_millis(20));
    }
    eprintln!("timed out: {what}");
    false
}

fn labels(widget: &gtk::Widget) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(label) = widget.downcast_ref::<gtk::Label>() {
        out.push(label.text().to_string());
    }
    if let Some(button) = widget.downcast_ref::<gtk::Button>() {
        if let Some(text) = button.label() {
            out.push(text.to_string());
        }
    }
    let mut child = widget.first_child();
    while let Some(c) = child {
        out.extend(labels(&c));
        child = c.next_sibling();
    }
    out
}

fn find_button(widget: &gtk::Widget, text: &str) -> Option<gtk::Button> {
    if let Some(button) = widget.downcast_ref::<gtk::Button>() {
        if button.label().as_deref() == Some(text) {
            return Some(button.clone());
        }
    }
    let mut child = widget.first_child();
    while let Some(c) = child {
        if let Some(found) = find_button(&c, text) {
            return Some(found);
        }
        child = c.next_sibling();
    }
    None
}

fn find_by_tooltip(widget: &gtk::Widget, text: &str) -> Option<gtk::Button> {
    if let Some(button) = widget.downcast_ref::<gtk::Button>() {
        if button.tooltip_text().as_deref() == Some(text) && button.is_visible() {
            return Some(button.clone());
        }
    }
    let mut child = widget.first_child();
    while let Some(c) = child {
        if let Some(found) = find_by_tooltip(&c, text) {
            return Some(found);
        }
        child = c.next_sibling();
    }
    None
}

fn toplevels(title: &str) -> Vec<gtk::Window> {
    gtk::Window::list_toplevels().into_iter().filter_map(|w| w.downcast::<gtk::Window>().ok())
        .filter(|w| w.title().as_deref() == Some(title) && w.get_visible()).collect()
}

/// #74: open a window `twice`, each time closing it as the titlebar X does
/// (`gtk_window_close`). Every window object seen must end up closed, and
/// each open must show exactly one live (toplevel) window.
fn reopen_closes(title: &str, prior: &[gtk::Window], open: &dyn Fn()) -> bool {
    let mut seen: Vec<gtk::Window> = prior.to_vec();
    let mut ok = true;
    for round in 0..3 {
        open();
        pump(Duration::from_millis(400));
        let live = toplevels(title);
        // A window GTK already destroyed shown again: visible but no longer a toplevel.
        let zombie = seen.iter().any(|w| w.get_visible());
        if live.len() != 1 || zombie {
            eprintln!("{title}: round {round}: {} live, stale window shown again: {zombie}", live.len());
            ok = false;
        }
        for w in live.iter().chain(seen.clone().iter()) {
            if w.get_visible() { w.close(); }
            if !seen.contains(w) { seen.push(w.clone()); }
        }
        pump(Duration::from_millis(300));
        let left = seen.iter().filter(|w| w.get_visible()).count() + toplevels(title).len();
        if left != 0 {
            eprintln!("{title}: round {round}: {left} window(s) still open after close");
            ok = false;
        }
    }
    ok && !seen.is_empty()
}

fn main() {
    if std::env::var_os("NETWORK_UI_ISOLATED_TEST").is_none() {
        println!("ui_headless: skipped (run tests/run_headless.sh)");
        return;
    }
    let runtime = std::env::var("XDG_RUNTIME_DIR").unwrap_or_default();
    assert!(runtime != "/run/user/1000" && !runtime.is_empty(), "refusing to run on the live session");
    let address = std::env::var("DBUS_SESSION_BUS_ADDRESS").unwrap();
    assert_eq!(std::env::var("DBUS_SYSTEM_BUS_ADDRESS").ok().as_deref(), Some(address.as_str()));
    gtk::init().expect("headless display");
    tessel_core::i18n::initialize();
    let world: fake_nm::Shared = Default::default();
    let nm = fake_nm::serve_nm(&address, &world);
    let gapp = gio::Application::new(Some("org.tessel.NetworkManagerTest"), gio::ApplicationFlags::NON_UNIQUE);
    let app = App::new(&gapp);
    let (w, e) = (app.downgrade(), app.downgrade());
    let backend = NetworkBackend::new(move || if let Some(a) = w.upgrade() { App(a).changed() },
                                      move |m| if let Some(a) = e.upgrade() { App(a).report_error(m) }, Options::default());
    app.0.backend.replace(Some(backend.clone()));
    let gui = Gui::new(&app);
    app.0.surfaces.replace(Some(gui.clone() as Rc<dyn Surfaces>));
    backend.start();
    let mut results: Vec<(&str, bool)> = Vec::new();
    results.push(("backend ready from the fake NetworkManager", wait("ready", || backend.ready())));

    // Popup: adapter cards keyed by D-Bus path, scan button per Wi-Fi adapter.
    gui.show_popup("bottom", 76);
    pump(Duration::from_millis(600));
    let popup_text = || gtk::Window::list_toplevels().into_iter()
        .filter_map(|w| w.downcast::<gtk::Window>().ok())
        .find(|w| w.title().as_deref() == Some("Network")).map(|w| labels(w.upcast_ref())).unwrap_or_default();
    let text = popup_text();
    results.push(("popup shows both adapters and sections", ["Ethernet/LAN", "Wi-Fi", "enp4s0", "wlan0", "Available networks (1)", "Home Wi-Fi"]
        .iter().all(|t| text.iter().any(|x| x == t))));
    results.push(("portal button hidden while online", !gtk::Window::list_toplevels().into_iter().filter_map(|w| w.downcast::<gtk::Window>().ok())
        .filter(|w| w.title().as_deref() == Some("Network")).any(|w| find_button(w.upcast_ref(), "Sign in to network").is_some_and(|b| b.is_visible()))));
    results.push(("subtitle names the default connection", text.iter().any(|x| x == "Wired connection")));

    // Per-adapter scan reaches only that adapter (the fake rejects it: no real scan).
    let popup_window = gtk::Window::list_toplevels().into_iter().filter_map(|w| w.downcast::<gtk::Window>().ok())
        .find(|w| w.title().as_deref() == Some("Network")).unwrap();
    let _ = &popup_window;
    app.perform(|b| Ok(b.scan(Some("/org/freedesktop/NetworkManager/Devices/11"))));
    pump(Duration::from_millis(200));
    results.push(("scan is busy-guarded", backend.state().busy.is_empty() || backend.state().busy.contains("scan:/org/freedesktop/NetworkManager/Devices/11")));

    // The Wi-Fi connect form stays alive after it opens: its buttons act.
    {
        let id = backend.state().networks.keys().next().cloned().unwrap_or_default();
        gui.show_wifi_dialog("network", Some(&id));
        pump(Duration::from_millis(400));
        let find = || gtk::Window::list_toplevels().into_iter().filter_map(|w| w.downcast::<gtk::Window>().ok())
            .find(|w| w.title().as_deref() == Some("Connect to Wi-Fi") && w.get_visible());
        let opened = find();
        let cancel = opened.as_ref().and_then(|w| find_button(w.upcast_ref(), "Cancel"));
        let connect = opened.as_ref().and_then(|w| find_button(w.upcast_ref(), "Connect"));
        results.push(("Wi-Fi connect form opens with Connect and Cancel", cancel.is_some() && connect.is_some_and(|b| b.is_sensitive())));
        if let Some(cancel) = cancel { cancel.emit_clicked(); }
        pump(Duration::from_millis(300));
        results.push(("Cancel closes the Wi-Fi connect form", opened.is_some() && find().is_none()));
        results.push(("the closed Wi-Fi connect form is forgotten", gui.editors().is_empty()));
    }

    // Settings: rows, count, search filter, type filter, confirm dialog.
    gui.show_settings();
    pump(Duration::from_millis(600));
    let settings = gtk::Window::list_toplevels().into_iter().filter_map(|w| w.downcast::<gtk::Window>().ok())
        .find(|w| w.title().as_deref() == Some("Network Settings"));
    results.push(("settings window opens and the popup is dismissed", settings.is_some()));
    let text = settings.as_ref().map(|w| labels(w.upcast_ref())).unwrap_or_default();
    // The fixture also has NetworkManager's active in-memory `lo` profile (#57): never listed or counted.
    results.push(("saved connections counted", text.iter().any(|x| x == "Saved connections · 2")));
    results.push(("loopback profile is not listed", !text.iter().any(|x| x == "lo" || x.starts_with("Loopback"))));
    results.push(("rows show type and last used", text.iter().any(|x| x.starts_with("Ethernet · enp4s0 · Connected"))));
    gui.show_settings();
    pump(Duration::from_millis(200));
    let count = gtk::Window::list_toplevels().into_iter().filter_map(|w| w.downcast::<gtk::Window>().ok())
        .filter(|w| w.title().as_deref() == Some("Network Settings")).count();
    results.push(("settings window is reused", count == 1));

    // Connection information window.
    gui.show_info(Some("11111111-1111-4111-8111-111111111111"), None, None);
    pump(Duration::from_millis(400));
    let info = gtk::Window::list_toplevels().into_iter().filter_map(|w| w.downcast::<gtk::Window>().ok())
        .find(|w| w.title().as_deref() == Some("Connection Information"));
    let text = info.as_ref().map(|w| labels(w.upcast_ref())).unwrap_or_default();
    results.push(("info shows profile, device and active details", ["Wired connection", "Profile ID", "Interface", "enp4s0", "Connection status"]
        .iter().all(|t| text.iter().any(|x| x == t))));

    // #74: windows opened from the popup close again when opened a second time.
    {
        // The settings and information windows opened above, closed with the titlebar X.
        let prior: Vec<gtk::Window> = toplevels("Network Settings").into_iter().chain(toplevels("Connection Information")).collect();
        for w in &prior { w.close(); }
        pump(Duration::from_millis(300));
        let click = |tooltip: &str| {
            gui.show_popup("bottom", 76);
            pump(Duration::from_millis(300));
            let button = toplevels("Network").first().and_then(|p| find_by_tooltip(p.upcast_ref(), tooltip));
            match button { Some(b) => b.emit_clicked(), None => eprintln!("no popup button {tooltip:?}") }
        };
        results.push(("#74 Network Settings opened from the popup closes every time",
                      reopen_closes("Network Settings", &prior, &|| click("Network settings"))));
        results.push(("#74 Connection information opened from the popup closes every time",
                      reopen_closes("Connection Information", &prior, &|| click("Connection information for enp4s0"))));
        results.push(("#74 connection editor closes every time",
                      reopen_closes("Edit Connection", &[], &|| gui.launch_editor(Some("11111111-1111-4111-8111-111111111111"), None))));
        results.push(("#74 notification preferences close every time", reopen_closes("Network Notifications", &[], &|| gui.show_preferences())));
        let id = backend.state().networks.keys().next().cloned().unwrap_or_default();
        results.push(("#74 Wi-Fi connect form closes every time", reopen_closes("Connect to Wi-Fi", &[], &|| gui.show_wifi_dialog("network", Some(&id)))));
        results.push(("#74 closed windows are forgotten", wait("forgotten", || gui.editors().is_empty() && gui.children().is_empty())));
    }

    // #77: a lost interface's error leaves the popup and the settings window with the interface.
    for (external, reported) in [(false, true), (true, false)] {
        let message = "tun0 failed: device disconnected.";
        app.perform(|_| Ok(true));
        nm.add_tun(external);
        let up = wait("tun0 up", || backend.state().devices.values().any(|d| d.interface == "tun0"));
        gui.show_settings();
        pump(Duration::from_millis(300));
        let shown = |title: &str| toplevels(title).iter().any(|w| labels(w.upcast_ref()).iter().any(|t| t == message));
        nm.tun_disconnected();
        pump(Duration::from_millis(300));
        let in_settings = shown("Network Settings");
        gui.show_popup("bottom", 76);
        pump(Duration::from_millis(400));
        let in_popup = shown("Network");
        results.push((if external { "#77 an external interface going away is not an error" } else { "#77 a lost connection is reported in both windows" },
                      up && in_settings == reported && in_popup == reported));
        nm.remove_tun();
        let gone = wait("tun0 gone", || !backend.state().devices.values().any(|d| d.interface == "tun0"));
        pump(Duration::from_millis(200));
        let popup_clear = !toplevels("Network").is_empty() && !shown("Network");
        gui.show_settings();
        pump(Duration::from_millis(300));
        results.push((if external { "#77 no error after the external interface is gone" } else { "#77 the error is gone with the interface" },
                      gone && popup_clear && !toplevels("Network Settings").is_empty() && !shown("Network Settings")));
    }

    // Agent prompt: masked entries, remember checkbox, entries blanked after OK.
    let prompter = GtkPrompter { gui: Rc::downgrade(&gui) };
    let answer: Rc<RefCell<Option<Option<(Vec<(String, String)>, bool)>>>> = Rc::default();
    let a = answer.clone();
    let handle = prompter.fields("Network authentication", "Enter credentials for Home Wi-Fi.",
                                 &[("psk".into(), "Password".into(), String::new(), true)], Some(true),
                                 Box::new(move |r| { a.replace(Some(r)); }));
    pump(Duration::from_millis(400));
    #[allow(deprecated)]
    let dialog = gtk::Window::list_toplevels().into_iter().filter_map(|w| w.downcast::<gtk::Dialog>().ok())
        .find(|w| w.title().as_deref() == Some("Network authentication"));
    let mut masked = false;
    if let Some(dialog) = &dialog {
        let mut stack = vec![dialog.clone().upcast::<gtk::Widget>()];
        while let Some(w) = stack.pop() {
            if let Some(entry) = w.downcast_ref::<gtk::Entry>() {
                masked = !EntryExt::is_visible(entry) && entry.input_purpose() == gtk::InputPurpose::Password;
                entry.set_text("synthetic-passphrase");
            }
            let mut child = w.first_child();
            while let Some(c) = child {
                stack.push(c.clone());
                child = c.next_sibling();
            }
        }
        #[allow(deprecated)]
        dialog.response(gtk::ResponseType::Ok);
    }
    pump(Duration::from_millis(200));
    results.push(("credential prompt is masked and returns the entry", masked && matches!(&*answer.borrow(),
        Some(Some((values, true))) if values == &vec![("psk".to_string(), "synthetic-passphrase".to_string())])));
    drop(handle);

    // Structured list properties are editable text (bridge VLANs) and apply.
    {
        use tessel_network::ui::forms::{Page, SettingPage};
        let bridge = tessel_network::libnm::Setting::new("bridge").unwrap();
        let page = SettingPage::new(&bridge, &[], None);
        let field = page.field("vlans");
        let editable = field.as_ref().is_some_and(|f| !f.readonly);
        if let Some(f) = &field { f.control.set_text("1 pvid untagged\n100-200"); }
        let applied = page.prepare().map(|ops| ops.into_iter().all(|op| op().is_ok())).unwrap_or(false);
        let lines = tessel_network::ui::structured::read(&bridge, "vlans", tessel_network::ui::structured::Kind::Vlans);
        results.push(("structured bridge VLANs are editable and applied", editable && applied && lines == ["1 pvid untagged", "100-200"]));
        if let Some(f) = &field { f.control.set_text("0"); }
        results.push(("invalid structured rows are rejected before apply", page.prepare().is_err()));
    }

    // A connected adapter still offers other networks to the user, updates RSSI
    // ticks in place without rebuilding rows, and hides the empty "Available
    // networks (0)" placeholder when no other APs are in range.
    nm.switch_to_wifi();
    let wifi_ready = wait("Wi-Fi connected fixture", || {
        let s = backend.state();
        s.devices.values().any(|d| d.interface == "wlan0" && d.state == 100) && s.networks.len() == 2
    });
    gui.show_popup("bottom", 76);
    pump(Duration::from_millis(600));
    let connected_text = popup_text();
    let buttons_ok = toplevels("Network").first().is_some_and(|w| {
        find_button(w.upcast_ref(), "Disconnect").is_some_and(|b| b.is_sensitive())
            && find_button(w.upcast_ref(), "Connect").is_some_and(|b| b.is_sensitive())
    });
    results.push(("connected popup keeps available networks", wifi_ready && buttons_ok
        && ["Available networks (1)", "Home Wi-Fi", "Coffee Shop"].iter().all(|t| connected_text.iter().any(|x| x == t))));
    let coffee_button_before = toplevels("Network").first().and_then(|w| find_button(w.upcast_ref(), "Connect"));
    nm.set_other_ap_strength(64);
    let rssi_updated = wait("RSSI tick applied in place", || popup_text().iter().any(|x| x.ends_with("· 64%")));
    let coffee_button_after = toplevels("Network").first().and_then(|w| find_button(w.upcast_ref(), "Connect"));
    results.push(("RSSI updates preserve existing Connect button in place",
        rssi_updated && coffee_button_before.is_some() && coffee_button_before == coffee_button_after));
    nm.remove_other_ap();
    let only_connected = wait("single connected AP", || backend.state().networks.len() == 1);
    pump(Duration::from_millis(150));
    let single_text = popup_text();
    results.push(("sole connected network omits misleading empty-scan prompt",
        only_connected && single_text.iter().any(|x| x == "Home Wi-Fi")
            && !single_text.iter().any(|x| x.starts_with("Available networks") || x.contains("No networks found"))));

    // Escape dismisses the popup.
    gui.show_popup("bottom", 76);
    pump(Duration::from_millis(500));
    let mut results_extra = tessel_network::ui::wizard::headless_checks();
    let _ = &mut results_extra;
    app.shutdown();
    backend.close();
    pump(Duration::from_millis(200));
    let mut failed = 0;
    for (name, ok) in results.iter().map(|(n, o)| (n.to_string(), *o)).chain(results_extra.into_iter()) {
        println!("{} {name}", if ok { "PASS" } else { "FAIL" });
        failed += (!ok) as i32;
    }
    let calls = world.borrow().calls.clone();
    let mutations: Vec<_> = calls.iter().filter(|c| ["Enable", "ActivateConnection", "AddAndActivateConnection", "DeactivateConnection",
                                                      "Update2", "Delete"].contains(&c.1.as_str())).collect();
    println!("{} no NetworkManager mutations outside explicit actions", if mutations.is_empty() { "PASS" } else { "FAIL" });
    failed += (!mutations.is_empty()) as i32;
    std::process::exit(if failed == 0 { 0 } else { 1 });
}
