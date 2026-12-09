//! Issue #44: an arrangement of more than one row (three screens side by side and
//! a fourth above the middle one) against the real `tessel-displays --daemon`, in
//! the private nested tessel-wc with four outputs of `run_layout_headless.sh`.
//! Output positions come from wlr-randr, not from what the GUI believes.
use gtk::glib;
use gtk::prelude::*;
use serde_json::Value;
use std::path::PathBuf;
use std::process::{Child, Command};
use std::rc::Rc;
use std::time::{Duration, Instant};
use tessel_displays::window::{self, ClientFactory, Hooks, TesselDisplaysApp};

const OUTPUTS: [&str; 4] = ["HEADLESS-1", "HEADLESS-2", "HEADLESS-3", "HEADLESS-4"];

fn settle(seconds: f64) {
    let context = glib::MainContext::default();
    let end = Instant::now() + Duration::from_secs_f64(seconds);
    while Instant::now() < end {
        while context.iteration(false) {}
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// (x, y) of each output, in `OUTPUTS` order.
fn positions() -> Vec<(i64, i64)> {
    let out = Command::new("wlr-randr").arg("--json").output().expect("wlr-randr");
    let outputs: Vec<Value> = serde_json::from_slice(&out.stdout).expect("wlr-randr json");
    OUTPUTS.iter().map(|name| {
        let output = outputs.iter().find(|o| o["name"] == *name).unwrap_or_else(|| panic!("no {name}"));
        (output["position"]["x"].as_i64().unwrap(), output["position"]["y"].as_i64().unwrap())
    }).collect()
}

fn wait_for(what: &str, seconds: f64, mut check: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs_f64(seconds);
    while Instant::now() < end {
        if check() {
            return;
        }
        settle(0.1);
    }
    panic!("timed out: {what}: {:?}", positions());
}

fn saved() -> String {
    let path = PathBuf::from(std::env::var("XDG_CONFIG_HOME").unwrap()).join("tessel/displays/cfg.yaml");
    std::fs::read_to_string(path).unwrap_or_default()
}

fn daemon() -> Child {
    let child = Command::new(std::env::var("DISPLAYS").unwrap()).arg("--daemon").spawn().expect("tessel-displays --daemon");
    let end = Instant::now() + Duration::from_secs(5);
    while !tessel_displays::ipc::get_config_data() {
        assert!(Instant::now() < end, "the daemon answers");
        std::thread::sleep(Duration::from_millis(100));
    }
    child
}

fn open(application: &gtk::Application) -> Rc<TesselDisplaysApp> {
    assert!(tessel_displays::ipc::get_config_data());
    let factory: ClientFactory = Box::new(|_| Err("no brightness in this test".to_owned()));
    let window = TesselDisplaysApp::new(application, Some(factory), false);
    let folder = PathBuf::from(std::env::var("TMPDIR").unwrap());
    window.labwc_environment_path.replace(folder.join("environment"));
    window.labwc_config_path.replace(folder.join("rc.xml"));
    window.window.present();
    settle(0.5);
    window
}

/// The preview's shapes (x, y), in `OUTPUTS` order.
fn shapes(window: &TesselDisplaysApp) -> Vec<(i64, i64)> {
    let layout = window.layout_area.borrow().clone().unwrap();
    let model = layout.model.borrow();
    OUTPUTS.iter().map(|name| {
        let entry = model.entries.iter().find(|e| e.name == *name).unwrap_or_else(|| panic!("no shape for {name}"));
        (entry.x, entry.y)
    }).collect()
}

/// Drag the shapes into a T, as a person would: three in a row and the fourth
/// above the middle one.
fn drag_into_t(window: &TesselDisplaysApp) {
    let layout = window.layout_area.borrow().clone().unwrap();
    let mut model = layout.model.borrow_mut();
    let (w, h) = (model.entries[0].width, model.entries[0].height);
    for (name, spot) in OUTPUTS.iter().zip([(20, 150), (20 + w, 150), (20 + 2 * w, 150), (20 + w, 150 - h)]) {
        let entry = model.entries.iter_mut().find(|e| e.name == *name).unwrap();
        (entry.x, entry.y) = spot;
    }
}

/// Width and height of the outputs' current mode (all four are alike).
fn output_size() -> (i64, i64) {
    let out = Command::new("wlr-randr").arg("--json").output().expect("wlr-randr");
    let outputs: Vec<Value> = serde_json::from_slice(&out.stdout).expect("wlr-randr json");
    let mode = outputs[0]["modes"].as_array().unwrap().iter().find(|m| m["current"] == true).unwrap();
    (mode["width"].as_i64().unwrap(), mode["height"].as_i64().unwrap())
}

fn main() {
    assert_eq!(std::env::var("TESSEL_DISPLAYS_LAYOUT_ISOLATED").as_deref(), Ok("1"), "run tests/run_layout_headless.sh");
    gtk::init().unwrap();
    let application = gtk::Application::builder().application_id("org.tessel.LayoutTest").build();
    application.register(None::<&gtk::gio::Cancellable>).unwrap();
    let folder = PathBuf::from(std::env::var("TMPDIR").unwrap());
    std::fs::write(folder.join("rc.xml"), "<labwc_config>\n</labwc_config>\n").unwrap();
    window::set_default_hooks(Some(Hooks { confirm_seconds: 3, ..Hooks::default() }));

    // An old file (ARRANGE, ALIGN, no POSITION) places the screens as before.
    let (w, h) = output_size();
    let t = [(0, h), (w, h), (2 * w, h), (w, 0)];
    let row = [(0, 0), (w, 0), (2 * w, 0), (3 * w, 0)];
    let mut child = daemon();
    wait_for("the old file's row", 3.0, || positions() == row);
    println!("ok an old ROW file: one row");

    // Apply a T, then Revert: back to the row, nothing saved.
    let window = open(&application);
    let file_before = saved();
    drag_into_t(&window);
    window.save_config();
    wait_for("the T goes live", 3.0, || positions() == t);
    assert!(window.trial_dialog().is_some());
    window.revert_display_changes();
    wait_for("Revert puts the row back", 3.0, || positions() == row);
    assert_eq!(saved(), file_before);
    println!("ok T applied and reverted");

    // Apply a T and keep it: live and saved with POSITION.
    window.load_monitor_data();
    settle(0.5);
    drag_into_t(&window);
    window.save_config();
    wait_for("the T goes live", 3.0, || positions() == t);
    window.keep_display_changes();
    settle(4.0);
    assert_eq!(positions(), t, "kept past the countdown");
    let file = saved();
    assert!(file.contains("POSITION:") && file.contains(&format!("X: {w}")) && file.contains(&format!("'Y': {h}")), "saved: {file}");
    println!("ok T kept: live and saved\n{file}");

    // Login: a new daemon reads the file and puts the T back, whatever the outputs had.
    child.kill().unwrap();
    child.wait().unwrap();
    for name in OUTPUTS {
        Command::new("wlr-randr").args(["--output", name, "--pos", "0,0"]).status().unwrap();
    }
    settle(0.5);
    let mut child = daemon();
    wait_for("the T after a restart", 3.0, || positions() == t);
    println!("ok T restored by a new daemon");

    // The window opens showing the T.
    let window = open(&application);
    let spots = shapes(&window);
    let (x, y) = spots[0];
    let (sw, sh) = { let layout = window.layout_area.borrow().clone().unwrap(); let m = layout.model.borrow(); (m.entries[0].width, m.entries[0].height) };
    assert_eq!(spots, [(x, y), (x + sw, y), (x + 2 * sw, y), (x + sw, y - sh)], "the preview");
    println!("ok the window shows the T");

    // Back into one row: POSITION is removed and the row is applied and saved.
    {
        let layout = window.layout_area.borrow().clone().unwrap();
        let mut model = layout.model.borrow_mut();
        let (right, top) = model.entries.iter().find(|e| e.name == "HEADLESS-3").map(|e| (e.x + e.width, e.y)).unwrap();
        let fourth = model.entries.iter_mut().find(|e| e.name == "HEADLESS-4").unwrap();
        (fourth.x, fourth.y) = (right, top);
    }
    window.save_config();
    wait_for("the row goes live", 3.0, || positions() == row);
    window.keep_display_changes();
    settle(4.0);
    assert!(!saved().contains("POSITION"), "saved: {}", saved());
    println!("ok back to one row: POSITION removed");
    child.kill().unwrap();
    child.wait().unwrap();
    println!("layout_real_daemon: all checks passed");
}
