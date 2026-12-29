//! Port of test_switcher_ui.py (SwitcherUITests), test_overview.py
//! (OverviewTests) and test_shell_integration.py (DaemonTests) for a private
//! headless tessel-wc with two outputs (tests/run_headless_switcher.sh). Under a
//! plain `cargo test` this binary skips itself.

use gtk::prelude::*;
use gtk::{gdk, gio};
use gtk4_layer_shell::{KeyboardMode, LayerShell};
use serde_json::Value;
use std::cell::RefCell;
use std::process::{Child, Command, Stdio};
use std::rc::Rc;
use std::time::{Duration, Instant};
use tessel_shell::switcher::overview::{CaptureFrame, OverviewCapture};
use tessel_shell::switcher::ui::{Item, Mode, SwitcherView, STYLE};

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

fn until(mut predicate: impl FnMut() -> bool, seconds: f64) -> bool {
    let end = Instant::now() + Duration::from_secs_f64(seconds);
    while Instant::now() < end {
        settle(0.015);
        if predicate() {
            return true;
        }
    }
    false
}

macro_rules! check {
    ($cond:expr) => { if !$cond { panic!("check failed: {} (line {})", stringify!($cond), line!()); } };
    ($cond:expr, $($msg:tt)+) => { if !$cond { panic!("check failed: {} (line {}): {}", stringify!($cond), line!(), format!($($msg)+)); } };
}

type Actions = Rc<RefCell<Vec<(String, String)>>>;

struct Ui {
    app: gtk::Application,
    view: Rc<SwitcherView>,
    actions: Actions,
    monitors: Vec<gdk::Monitor>,
}

fn view(app: &gtk::Application, actions: &Actions, close: bool, mute: bool) -> Rc<SwitcherView> {
    let (a1, a2, a3, a4) = (actions.clone(), actions.clone(), actions.clone(), actions.clone());
    SwitcherView::new(app, Rc::new(move |id: &str| a1.borrow_mut().push(("activate".into(), id.into()))),
                      Rc::new(move || a2.borrow_mut().push(("cancel".into(), String::new()))),
                      close.then(|| Rc::new(move |id: &str| a3.borrow_mut().push(("close".into(), id.into()))) as Rc<dyn Fn(&str)>),
                      mute.then(|| Rc::new(move |id: &str| a4.borrow_mut().push(("mute".into(), id.into()))) as Rc<dyn Fn(&str)>),
                      Rc::new(|_| None))
}

impl Ui {
    fn new(sequence: usize) -> Self {
        let app = gtk::Application::new(Some(&format!("org.tessel.SwitcherTest{sequence}")), gio::ApplicationFlags::NON_UNIQUE);
        app.register(None::<&gio::Cancellable>).unwrap();
        let actions: Actions = Rc::default();
        let view = view(&app, &actions, false, false);
        let mut monitors = tessel_shell::monitors::monitor_list(&gdk::Display::default().unwrap());
        monitors.sort_by_key(|m| m.connector().map(|c| c.to_string()));
        Ui { app, view, actions, monitors }
    }

    fn replace(&mut self, close: bool, mute: bool) {
        self.view.close();
        self.view = view(&self.app, &self.actions, close, mute);
    }

    fn actions(&self) -> Vec<(String, String)> {
        self.actions.borrow().clone()
    }

    fn point_at(&self, widget: &impl IsA<gtk::Widget>) {
        let bounds = widget.compute_bounds(&self.view.window).expect("bounds");
        let geometry = self.view.monitor.borrow().as_ref().unwrap().geometry();
        let x = geometry.x() as f32 + (geometry.width() - self.view.window.width()) as f32 / 2. + bounds.x() + bounds.width() / 2.;
        let y = geometry.y() as f32 + (geometry.height() - self.view.window.height()) as f32 / 2. + bounds.y() + bounds.height() / 2.;
        wlrctl(&["pointer", "move", "-100000", "-100000"]);
        wlrctl(&["pointer", "move", &(x as i32).to_string(), &(y as i32).to_string()]);
        settle(0.08);
    }
}

impl Drop for Ui {
    fn drop(&mut self) {
        self.view.close();
        settle(0.08);
    }
}

fn wlrctl(args: &[&str]) {
    let status = Command::new("wlrctl").args(args).status().unwrap();
    assert!(status.success());
}

fn items(count: usize) -> Vec<Item> {
    (0..count).map(|i| Item {
        id: i.to_string(), name: ["Terminal", "Web Browser", "Files"][i % 3].into(),
        title: format!("Project {i} — a long window title that should be ellipsized"),
        icon: Some(gio::ThemedIcon::new(["utilities-terminal", "web-browser", "system-file-manager"][i % 3]).upcast()),
        minimized: i == 1, ..Default::default()
    }).collect()
}

fn card<F: Fn(&tessel_shell::switcher::ui::Card) -> R, R>(v: &SwitcherView, id: &str, f: F) -> R {
    f(&v.cards.borrow()[id])
}

fn title_updates_keep_widgets_and_callbacks_alive(ui: &mut Ui) {
    let mut list = items(8);
    ui.view.render(&list, Some("0"));
    ui.view.show(Some(ui.monitors[0].clone()));
    settle(0.08);
    let cards: Vec<(String, gtk::Button, gtk::FlowBoxChild)> = ui.view.cards.borrow().iter().map(|(k, c)| (k.clone(), c.button.clone(), c.child.clone())).collect();
    check!(ui.view.window.keyboard_mode() == KeyboardMode::Exclusive);
    check!(ui.view.backdrop().unwrap().keyboard_mode() == KeyboardMode::None);
    check!(ui.view.window.is_visible());
    check!(ui.view.backdrop().unwrap().is_visible());
    check!(card(&ui.view, "0", |c| c.button.has_css_class("selected")));
    check!(card(&ui.view, "1", |c| c.button.has_css_class("minimized")));
    check!(ui.view.cards.borrow().values().all(|c| !c.close.property::<bool>("visible")));
    for index in 0..8 {
        list[0].title = format!("Build step {index} in progress");
        ui.view.render(&list, Some("2"));
    }
    settle(0.08);
    for (id, button, child) in &cards {
        check!(card(&ui.view, id, |c| c.button == *button && c.child == *child));
        check!(child.parent().as_ref() == Some(ui.view.grid.upcast_ref()));
    }
    check!(card(&ui.view, "0", |c| c.title.label() == "Build step 7 in progress"));
    check!(!card(&ui.view, "0", |c| c.button.has_css_class("selected")));
    check!(card(&ui.view, "2", |c| c.button.has_css_class("selected")));
    card(&ui.view, "3", |c| c.button.emit_clicked());
    ui.view.outside_click().unwrap().emit_by_name::<()>("released", &[&1i32, &10f64, &10f64]);
    check!(ui.actions() == vec![("activate".into(), "3".into()), ("cancel".into(), String::new())], "{:?}", ui.actions());
    let mut reordered: Vec<Item> = list[2..].to_vec();
    reordered.push(list[0].clone());
    ui.view.render(&reordered, Some("2"));
    check!(!ui.view.cards.borrow().contains_key("1"));
    check!(card(&ui.view, "0", |c| c.button == cards.iter().find(|x| x.0 == "0").unwrap().1));
}

fn card_actions_follow_audio_and_selection(ui: &mut Ui) {
    ui.replace(true, true);
    let mut list = items(3);
    list[1].audio_available = true;
    ui.view.render(&list, Some("0"));
    check!(!card(&ui.view, "0", |c| c.mute.property::<bool>("visible")), "No stream: no mute control");
    check!(card(&ui.view, "1", |c| c.mute.property::<bool>("visible")), "on_mute={} sensitive={}", ui.view.on_mute.borrow().is_some(), card(&ui.view, "1", |c| c.mute.is_sensitive()));
    check!(card(&ui.view, "0", |c| c.tile.has_css_class("selected")));
    check!(!card(&ui.view, "1", |c| c.tile.has_css_class("selected")));
    list[1].audio_available = false;
    ui.view.render(&list, Some("1"));
    check!(!card(&ui.view, "1", |c| c.mute.property::<bool>("visible")));
    check!(card(&ui.view, "1", |c| c.tile.has_css_class("selected")));
    check!(!card(&ui.view, "0", |c| c.tile.has_css_class("selected")));
    check!(card(&ui.view, "0", |c| c.preview.content_fit() == gtk::ContentFit::ScaleDown));
}

fn real_close_click_is_independent_and_survives_title_updates(ui: &mut Ui) {
    ui.replace(true, false);
    let mut list = items(8);
    ui.view.render(&list, Some("0"));
    ui.view.show(Some(ui.monitors[0].clone()));
    settle(0.08);
    let (button, close, tile) = card(&ui.view, "0", |c| (c.button.clone(), c.close.clone(), c.tile.clone()));
    check!(button.parent().as_ref() == Some(tile.upcast_ref()));
    check!(close.parent().as_ref() == Some(tile.upcast_ref()), "Close must be a sibling of the activation button");
    let image = close.child().and_downcast::<gtk::Image>().unwrap();
    check!(image.icon_name().as_deref() == Some("window-close-symbolic"));
    check!(image.pixel_size() == 12);
    check!(close.tooltip_text().as_deref() == Some("Close window"));
    check!(close.width() <= 28 && close.height() <= 28);
    let bounds = close.compute_bounds(&tile).unwrap();
    check!(bounds.x() + bounds.width() >= tile.width() as f32 - 5.);
    check!(bounds.y() <= 5.);
    ui.point_at(&close);
    for index in 0..12 {
        list[0].title = format!("Build step {index} is running");
        list[0].minimized = index % 2 == 1;
        ui.view.render(&list, Some("1"));
        settle(0.012);
    }
    check!(card(&ui.view, "0", |c| c.button == button && c.close == close && c.tile == tile));
    check!(close.state_flags().contains(gtk::StateFlags::PRELIGHT));
    wlrctl(&["pointer", "click"]);
    settle(0.12);
    check!(ui.actions() == vec![("close".into(), "0".into())], "{:?}", ui.actions());
    check!(ui.view.window.is_visible());
    ui.view.render(&list[1..], Some("1"));
    close.emit_clicked();
    check!(ui.actions() == vec![("close".into(), "0".into())], "Stale removed cards must not issue another close");
    settle(0.08);
    let other = card(&ui.view, "1", |c| c.button.clone());
    ui.point_at(&other);
    wlrctl(&["pointer", "click"]);
    settle(0.12);
    check!(ui.actions() == vec![("close".into(), "0".into()), ("activate".into(), "1".into())], "{:?}", ui.actions());
}

fn many_windows_scroll_and_surfaces_follow_selected_monitor(ui: &mut Ui) {
    check!(ui.monitors.len() >= 2, "needs two outputs");
    ui.view.render(&items(120), Some("119"));
    ui.view.show(Some(ui.monitors[1].clone()));
    settle(0.25);
    let geometry = ui.monitors[1].geometry();
    check!(ui.view.window.monitor().as_ref() == Some(&ui.monitors[1]));
    check!(ui.view.backdrop().unwrap().monitor().as_ref() == Some(&ui.monitors[1]));
    check!(ui.view.window.width() <= 800.min(geometry.width() - 48));
    check!(ui.view.window.height() <= geometry.height() - 48);
    let adjustment = ui.view.scroller.vadjustment();
    check!(adjustment.upper() > adjustment.page_size());
    check!(adjustment.value() > 0., "{}", adjustment.value());
    ui.view.dismiss();
    check!(!ui.view.window.is_visible());
    check!(!ui.view.backdrop().unwrap().is_visible());
    ui.view.render(&items(1), Some("0"));
    ui.view.show(Some(ui.monitors[0].clone()));
    settle(0.08);
    check!(ui.view.window.monitor().as_ref() == Some(&ui.monitors[0]));
    check!(ui.view.window.height() <= 300, "{}", ui.view.window.height());
}

fn manual_scroll_survives_window_updates_but_keyboard_selection_is_revealed(ui: &mut Ui) {
    let mut list = items(120);
    ui.view.set_mode(Mode::Activities);
    ui.view.render(&list, Some("0"));
    ui.view.show(Some(ui.monitors[0].clone()));
    settle(0.25);
    let adjustment = ui.view.scroller.vadjustment();
    adjustment.set_value(450.);
    settle(0.08);
    for index in 0..8 {
        list[0].title = format!("Working {index}");
        list[1].minimized = index % 2 == 1;
        ui.view.render(&list, Some("0"));
        settle(0.025);
        check!((adjustment.value() - 450.).abs() <= 1., "{}", adjustment.value());
    }
    ui.view.render(&list, Some("119"));
    settle(0.08);
    check!(adjustment.value() > 450.);
}

fn fallback_css_parses(_ui: &mut Ui) {
    let errors = Rc::new(RefCell::new(Vec::<String>::new()));
    let provider = gtk::CssProvider::new();
    let e = errors.clone();
    provider.connect_parsing_error(move |_, _, error| e.borrow_mut().push(error.to_string()));
    provider.load_from_string(STYLE);
    check!(errors.borrow().is_empty(), "{:?}", errors.borrow());
}

fn mute_click_does_not_activate_or_close(ui: &mut Ui) {
    ui.replace(true, true);
    let mut list = items(2);
    list[0].audio_available = true;
    list[0].muted = true;
    ui.view.render(&list, Some("0"));
    ui.view.show(Some(ui.monitors[0].clone()));
    settle(0.15);
    let mute = card(&ui.view, "0", |c| c.mute.clone());
    check!(mute.child().and_downcast::<gtk::Image>().unwrap().icon_name().as_deref() == Some("audio-volume-muted-symbolic"));
    check!(!card(&ui.view, "1", |c| c.mute.is_sensitive()));
    ui.point_at(&mute);
    wlrctl(&["pointer", "click"]);
    settle(0.08);
    check!(ui.actions() == vec![("mute".into(), "0".into())], "{:?}", ui.actions());
}

fn target_window(app: &gtk::Application, title: &str, w: i32, h: i32) -> gtk::Window {
    let target = gtk::Window::builder().application(app).title(title).default_width(w).default_height(h).build();
    target.set_child(Some(&gtk::Label::new(Some("A real native window preview"))));
    target.present();
    target
}

fn real_window_capture_and_overview_cleanup(ui: &mut Ui) {
    let target = target_window(&ui.app, "Unique overview native capture target", 640, 400);
    settle(0.15);
    let frames: Rc<RefCell<Vec<(String, String, i32)>>> = Rc::default();
    let done = Rc::new(RefCell::new(false));
    let (f, d) = (frames.clone(), done.clone());
    let capture = OverviewCapture::new(move |frame| {
        let entry = match frame {
            CaptureFrame::Desktop(t) => ("desktop".into(), String::new(), t.width()),
            CaptureFrame::Identities(_) => ("identities".into(), String::new(), 0),
            CaptureFrame::Window { key, texture } => (key.0, key.1, texture.width()),
        };
        f.borrow_mut().push(entry);
    }, move || *d.borrow_mut() = true);
    let started = Instant::now();
    capture.start(&ui.monitors[0].connector().unwrap());
    for _ in 0..60 {
        settle(0.05);
        if *done.borrow() {
            break;
        }
    }
    println!("capture_complete_ms={:.0}", started.elapsed().as_secs_f64() * 1000.);
    capture.close();
    check!(*done.borrow());
    check!(frames.borrow().iter().any(|f| f.0 == "desktop"));
    let native = frames.borrow().iter().find(|f| f.1 == "Unique overview native capture target").cloned();
    check!(native.is_some(), "Compositor must produce a window preview: {:?}", frames.borrow());
    let native = native.unwrap();
    check!(native.2 > 100 && native.2 <= 640, "{}", native.2);
    let item = Item { id: "native".into(), name: "Test".into(), title: target.title().unwrap().to_string(), app_id: native.0.clone(), ..Default::default() };
    ui.view.set_mode(Mode::Activities);
    ui.view.render(&[item], Some("native"));
    let t0 = Instant::now();
    ui.view.show(Some(ui.monitors[0].clone()));
    let mut mapped = None;
    let mut previewed = None;
    while t0.elapsed() < Duration::from_millis(1500) {
        settle(0.005);
        if mapped.is_none() && ui.view.window.is_mapped() {
            mapped = Some(t0.elapsed());
        }
        if previewed.is_none() && card(&ui.view, "native", |c| c.preview.paintable().is_some()) {
            previewed = Some(t0.elapsed());
        }
        if mapped.is_some() && previewed.is_some() && t0.elapsed() > Duration::from_millis(800) {
            break;
        }
    }
    println!("overview_open_ms mapped={:?} first_preview={:?}", mapped.map(|d| d.as_millis()), previewed.map(|d| d.as_millis()));
    let geometry = ui.monitors[0].geometry();
    check!(card(&ui.view, "native", |c| c.preview.paintable().is_some()));
    check!((ui.view.window.width(), ui.view.window.height()) == (geometry.width(), geometry.height()));
    check!(ui.view.stage.progress() == 1.);
    check!(!ui.view.stage.has_desktop());
    ui.view.dismiss();
    check!(card(&ui.view, "native", |c| c.preview.paintable().is_none()));
    check!(ui.view.capture.borrow().is_none());
    check!(!ui.view.stage.tick_active());
    target.destroy();
}

/// Issue #126: Alt+Tab with window pictures. The switcher shows at once with
/// icons, the pictures (Activities' capture) follow, and closing frees them.
fn alt_tab_previews_fill_in_after_icons_and_are_freed(ui: &mut Ui) {
    use tessel_shell::switcher::overview::{layout_limits, preview_limits, SWITCHER_PREVIEW};
    use tessel_shell::switcher::ui::PREVIEW_DELAY;
    ui.replace(true, false);
    let titles = ["Alt+Tab preview target one", "Alt+Tab preview target two", "Alt+Tab preview target three"];
    let targets: Vec<gtk::Window> = titles.iter().enumerate().map(|(i, t)| target_window(&ui.app, t, 700 - i as i32 * 120, 420)).collect();
    settle(0.3);
    let app_id = ui.app.application_id().unwrap().to_string();
    let list: Vec<Item> = titles.iter().enumerate().map(|(i, t)| Item {
        id: i.to_string(), name: "Preview test".into(), title: t.to_string(), app_id: app_id.clone(),
        icon: Some(gio::ThemedIcon::new("utilities-terminal").upcast()), ..Default::default()
    }).collect();
    let all_pictures = |v: &SwitcherView| v.cards.borrow().values().all(|c| c.preview.paintable().is_some());
    let no_pictures = |v: &SwitcherView| v.cards.borrow().values().all(|c| c.preview.paintable().is_none());
    ui.view.set_mode(Mode::Keyboard);
    ui.view.set_previews(true);
    check!(ui.view.previews());
    ui.view.render(&list, Some("1"));
    let t0 = Instant::now();
    ui.view.show(Some(ui.monitors[0].clone()));
    let shown_us = t0.elapsed().as_micros();
    // Shown at once, with icons where the pictures will be; nothing captured yet.
    check!(ui.view.window.is_visible());
    check!(ui.view.capture.borrow().is_none());
    for c in ui.view.cards.borrow().values() {
        check!(c.preview_layer.is_visible() && c.preview.paintable().is_none() && c.fallback.is_visible());
    }
    let mut mapped = None;
    let mut first = None;
    let mut filled = None;
    while t0.elapsed() < Duration::from_secs(4) && filled.is_none() {
        settle(0.005);
        if mapped.is_none() && ui.view.window.is_mapped() {
            mapped = Some(t0.elapsed().as_millis());
        }
        if first.is_none() && ui.view.cards.borrow().values().any(|c| c.preview.paintable().is_some()) {
            first = Some(t0.elapsed().as_millis());
        }
        if all_pictures(&ui.view) {
            filled = Some(t0.elapsed().as_millis());
        }
    }
    println!("alt_tab_previews show_call_us={shown_us} mapped_ms={mapped:?} first_picture_ms={first:?} all_pictures_ms={filled:?}");
    check!(mapped.is_some_and(|m| m < 500), "{mapped:?}");
    check!(first.is_some_and(|f| f as u128 >= PREVIEW_DELAY.as_millis()), "{first:?}");
    check!(filled.is_some(), "pictures never arrived");
    for c in ui.view.cards.borrow().values() {
        let texture = c.preview.paintable().unwrap();
        check!(texture.intrinsic_width() <= SWITCHER_PREVIEW.0 && texture.intrinsic_height() <= SWITCHER_PREVIEW.1,
               "{}x{}", texture.intrinsic_width(), texture.intrinsic_height());
        check!(!c.fallback.is_visible());
    }
    // The selected window was taken first; the window stays a panel, not a full-screen layer.
    let geometry = ui.monitors[0].geometry();
    let limits = preview_limits(geometry.width(), geometry.height(), list.len());
    check!(ui.view.columns() == limits.columns, "{}", ui.view.columns());
    check!(ui.view.window.width() < geometry.width() && ui.view.window.height() < geometry.height(),
           "{}x{}", ui.view.window.width(), ui.view.window.height());
    let _ = Command::new("grim").args(["-o", &ui.monitors[0].connector().unwrap(), &format!("{}/tessel-alt-tab-previews.png", std::env::var("TMPDIR").unwrap())]).status();
    // Closing frees every picture and stops the capture.
    ui.view.dismiss();
    check!(ui.view.capture.borrow().is_none());
    check!(no_pictures(&ui.view));
    // A quick Alt+Tab (released before the delay) captures nothing at all.
    ui.view.render(&list, Some("0"));
    ui.view.show(Some(ui.monitors[0].clone()));
    settle(0.03);
    ui.view.dismiss();
    settle(PREVIEW_DELAY.as_secs_f64() + 0.25);
    check!(ui.view.capture.borrow().is_none() && no_pictures(&ui.view));
    // Option off: icons only, no capture, the old layout.
    ui.view.set_previews(false);
    ui.view.render(&list, Some("0"));
    ui.view.show(Some(ui.monitors[0].clone()));
    settle(PREVIEW_DELAY.as_secs_f64() + 0.3);
    check!(ui.view.capture.borrow().is_none() && no_pictures(&ui.view));
    for c in ui.view.cards.borrow().values() {
        check!(!c.preview_layer.is_visible());
    }
    check!(ui.view.columns() == layout_limits(geometry.width(), geometry.height(), list.len()).columns);
    // Turned on while open: the pictures follow.
    ui.view.set_previews(true);
    check!(until(|| all_pictures(&ui.view), 3.0), "pictures after turning previews on");
    // Alt+Tab pressed in Activities becomes the switcher: pictures again, Activities' freed.
    ui.view.dismiss();
    ui.view.set_mode(Mode::Activities);
    ui.view.show(Some(ui.monitors[0].clone()));
    check!(until(|| all_pictures(&ui.view), 3.0), "Activities pictures");
    ui.view.set_mode(Mode::Keyboard);
    check!(ui.view.capture.borrow().is_none() && no_pictures(&ui.view));
    check!(until(|| all_pictures(&ui.view), 3.0), "pictures after Activities became Alt+Tab");
    ui.view.dismiss();
    check!(no_pictures(&ui.view));
    for t in targets {
        t.destroy();
    }
}

/// The controller reads the option at every Alt+Tab (Global Settings writes it).
fn alt_tab_reads_the_previews_option_each_time(ui: &mut Ui) {
    use tessel_shell::switcher::{backend::WinInfo, WindowSwitcher};
    let window = |id: &str, title: &str| WinInfo { id: id.into(), app_id: "org.example.Test".into(), title: title.into(), ..Default::default() };
    let path = std::path::PathBuf::from(std::env::var("TMPDIR").unwrap()).join("switcher-option/switcher.json");
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
    // GLib watches only the application folders that exist when it first
    // reads them: create the one a later test installs an entry into.
    std::fs::create_dir_all(std::path::PathBuf::from(std::env::var("XDG_DATA_HOME").unwrap()).join("applications")).unwrap();
    let mut seen = Vec::new();
    for on in [None, Some(true), Some(false), Some(true)] {
        if let Some(on) = on {
            tessel_shell::switcher::config::save(&path, &tessel_shell::switcher::config::SwitcherConfig { window_previews: on }).unwrap();
        }
        // A fresh switcher each time: one that closed ignores Tab until Alt is pressed again.
        let backend = Rc::new(FakeWindows(RefCell::new(vec![window("1:1", "One"), window("1:2", "Two")])));
        let factory: tessel_shell::switcher::BackendFactory = Box::new(move |_, _| backend as Rc<dyn tessel_shell::switcher::backend::Backend>);
        let audio: tessel_shell::switcher::AudioFactory = Rc::new(|_| Rc::new(Silent) as Rc<dyn tessel_shell::switcher::audio::Audio>);
        let switcher = WindowSwitcher::new(&ui.app, Some(factory), Some(audio), WindowSwitcher::default_view_factory(Rc::new(|_| None)), None);
        switcher.set_config_path(Some(path.clone()));
        check!(switcher.step(false));
        seen.push(switcher.view.borrow().as_ref().unwrap().previews());
        switcher.close();
        settle(0.05);
    }
    check!(seen == [false, true, false, true], "{seen:?}");
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

fn overview_visual_layout(ui: &mut Ui) {
    ui.replace(true, true);
    let names = ["Project notes", "Music library", "Files and folders", "Desktop settings"];
    let icons = ["accessories-text-editor", "multimedia-player", "system-file-manager", "preferences-system"];
    let targets: Vec<gtk::Window> = names.iter().enumerate().map(|(i, n)| target_window(&ui.app, n, 620 - i as i32 * 50, 390 + i as i32 * 20)).collect();
    settle(0.3);
    let app_id = ui.app.application_id().unwrap().to_string();
    let list: Vec<Item> = names.iter().enumerate().map(|(i, n)| Item {
        id: i.to_string(), name: n.to_string(), title: n.to_string(), app_id: app_id.clone(),
        icon: Some(gio::ThemedIcon::new(icons[i]).upcast()), ..Default::default()
    }).collect();
    ui.view.set_mode(Mode::Activities);
    ui.view.render(&list, Some("0"));
    ui.view.show(Some(ui.monitors[0].clone()));
    settle(1.2);
    check!(ui.view.columns() == 2, "{}", ui.view.columns());
    let adj = ui.view.scroller.vadjustment();
    check!(adj.upper() <= adj.page_size() + 1.);
    let _ = Command::new("grim").args(["-o", &ui.monitors[0].connector().unwrap(), &format!("{}/tessel-overview-review.png", std::env::var("TMPDIR").unwrap())]).status();
    for c in ui.view.cards.borrow().values() {
        check!(c.preview.paintable().is_some());
    }
    for t in targets {
        t.destroy();
    }
}

// ----------------------------------------------------------- DaemonTests

fn run_cli(cli: &[String], args: &[&str]) -> (i32, String, String) {
    let out = Command::new(&cli[0]).args(&cli[1..]).args(args).stdin(Stdio::null()).output().unwrap();
    (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).into_owned(), String::from_utf8_lossy(&out.stderr).into_owned())
}

/// The production daemon with ordinary client windows and a frosted palette in
/// its private cache. This exercises `app::run`'s startup guard and the real
/// compositor keybinding/socket path rather than an in-process switcher.
struct RealDaemon {
    windows: Vec<gtk::ApplicationWindow>,
    process: Child,
    home: std::path::PathBuf,
    monitor: String,
    cli: Vec<String>,
    keys: RefCell<Vec<Child>>,
    stopped: bool,
}

impl RealDaemon {
    fn spawn(ui: &Ui) -> Self {
        Self::spawn_with(ui, &["First window", "Second window", "Third window"], false)
    }

    fn spawn_desktop(ui: &Ui) -> Self {
        Self::spawn_with(ui, &[], true)
    }

    fn spawn_with(ui: &Ui, titles: &[&str], solid_desktop: bool) -> Self {
        let mut windows = Vec::new();
        for title in titles {
            let window = gtk::ApplicationWindow::builder().application(&ui.app).title(*title).default_width(360).default_height(220).build();
            window.set_child(Some(&gtk::Label::new(Some(*title))));
            window.present();
            windows.push(window);
            settle(0.12);
        }
        let monitor = ui.monitors[0].clone();
        let geometry = monitor.geometry();
        let monitor_name = monitor.connector().unwrap().to_string();
        let flavor = if solid_desktop { "-desktop" } else { "" };
        let home = std::path::PathBuf::from(std::env::var("TMPDIR").unwrap()).join(format!("real-daemon-blur-{}{flavor}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        for directory in ["Desktop", "config", "data", "state"] {
            std::fs::create_dir_all(home.join(directory)).unwrap();
        }
        let cache = home.join("cache");
        let palette_path = cache.join("tessel/dock/palette.json");
        std::fs::create_dir_all(palette_path.parent().unwrap()).unwrap();
        let palette = serde_json::json!({
            "version": 1, "is_dark": true, "apps_frosted": true, "apps_frost_strength": 50,
            "apps_rounded_corners": true, "apps_transparency_enabled": false,
            "monitors": [{
                "name": monitor_name, "geometry": [geometry.x(), geometry.y(), geometry.width(), geometry.height()],
                "background": [18, 25, 35], "foreground": [222, 228, 240], "accent": [105, 167, 255]
            }]
        });
        std::fs::write(&palette_path, palette.to_string()).unwrap();
        if solid_desktop {
            // Do not depend on a distribution default wallpaper being installed:
            // an unpainted layer never maps and cannot receive the right-click.
            let mut config = serde_json::Map::new();
            for monitor in &ui.monitors {
                config.insert(monitor.connector().unwrap().to_string(), serde_json::json!({
                    "file_path": null, "mode": "Color Only", "color": "#121923"
                }));
            }
            config.insert("_view_prefs".into(), serde_json::json!({"show_trash": false}));
            let path = home.join("config/tessel/shell/wallpapers.json");
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, Value::Object(config).to_string()).unwrap();
        }
        let socket = std::path::PathBuf::from(std::env::var("XDG_RUNTIME_DIR").unwrap()).join("tessel-shell.sock");
        let _ = std::fs::remove_file(&socket);
        let log = std::fs::File::create(home.join("daemon.log")).unwrap();
        let words = |v: &str| std::env::var(v).unwrap().split_whitespace().map(str::to_string).collect::<Vec<_>>();
        let daemon = words("TESSEL_SHELL_DAEMON");
        let process = Command::new(&daemon[0]).args(&daemon[1..])
            .env("HOME", &home).env("XDG_CONFIG_HOME", home.join("config")).env("XDG_CACHE_HOME", &cache)
            .env("XDG_DATA_HOME", home.join("data")).env("XDG_STATE_HOME", home.join("state"))
            .env("WAYLAND_DEBUG", "1").env_remove("GDK_WAYLAND_DISABLE")
            .stdout(log.try_clone().unwrap()).stderr(log).spawn().unwrap();
        Self { windows, process, home, monitor: monitor_name, cli: words("TESSEL_SHELL_KEY_CLI"), keys: RefCell::default(), stopped: false }
    }

    fn log(&self) -> String {
        std::fs::read_to_string(self.home.join("daemon.log")).unwrap_or_default()
    }

    fn log_tail(&self) -> String {
        let log = self.log();
        let lines: Vec<&str> = log.lines().collect();
        lines[lines.len().saturating_sub(40)..].join("\n")
    }

    fn effect_count(&self) -> usize {
        self.log().matches("get_background_effect").count()
    }

    fn desktop_mapped(&self) -> bool {
        let log = self.log();
        let namespace = format!("\"desktop-grid-{}\"", self.monitor);
        let Some(line) = log.lines().find(|line| {
            line.contains(".get_layer_surface(new id") && line.contains(&namespace)
        }) else { return false };
        let Some(id) = line.split("wl_surface#").nth(1)
            .and_then(|tail| tail.split(|c: char| !c.is_ascii_digit()).next())
            .filter(|id| !id.is_empty()) else { return false };
        log.contains(&format!("wl_surface#{id}.attach(wl_buffer"))
    }

    fn status(&self) -> Option<Value> {
        let (code, out, _) = run_cli(&self.cli, &["switcher-status"]);
        (code == 0).then(|| serde_json::from_str(&out).ok()).flatten()
    }

    fn wait_status(&self, predicate: impl Fn(&Value) -> bool, seconds: f64) -> Value {
        let mut last = Value::Null;
        let found = until(|| {
            if let Some(status) = self.status() {
                last = status;
                if predicate(&last) {
                    return true;
                }
            }
            false
        }, seconds);
        check!(found, "timed out waiting for daemon status; last={last} log={}", self.log_tail());
        last
    }

    fn wait_ready(&self) {
        self.wait_ready_for(3);
    }

    fn wait_ready_for(&self, windows: usize) {
        let status = self.wait_status(|s| s["ready"] == Value::Bool(true) && s["windows"] == serde_json::json!(windows), 8.0);
        check!(status["can_activate"] == Value::Bool(true), "{status}");
    }

    fn type_async(&self, args: &[&str]) -> usize {
        let child = Command::new("wtype").args(args).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
        self.keys.borrow_mut().push(child);
        self.keys.borrow().len() - 1
    }

    fn done(&self, index: usize) -> bool {
        self.keys.borrow_mut()[index].try_wait().ok().flatten().is_some()
    }

    fn compositor_request(command: &str) -> Option<serde_json::Map<String, Value>> {
        let runtime = std::path::PathBuf::from(std::env::var("XDG_RUNTIME_DIR").unwrap());
        let display = std::env::var("WAYLAND_DISPLAY").unwrap();
        let target = tessel_shell::switcher::compositor::socket_path(&runtime, &display)?;
        tessel_shell::switcher::compositor::request_at(&runtime, &target, command).ok()
    }

    fn active_title() -> Option<String> {
        let reply = Self::compositor_request("windows")?;
        let active = reply.get("windows")?.as_array()?.iter().find(|window| window.get("active") == Some(&Value::Bool(true)))?;
        active.get("title")?.as_str().map(str::to_string)
    }

    fn wait_active(&self, title: &str) {
        let found = until(|| Self::active_title().as_deref() == Some(title), 3.0);
        let actual = Self::active_title();
        check!(found, "active window did not become {title:?}; actual={actual:?}; log={}", self.log_tail());
    }

    fn activate(&self, title: &str) {
        let reply = Self::compositor_request("windows").unwrap();
        let window = reply["windows"].as_array().unwrap().iter().find(|window| window["title"] == title).unwrap();
        let id = window["id"].as_i64().unwrap();
        let workspace = window["workspace"].as_str().filter(|name| !name.is_empty()).unwrap_or("1");
        let command = format!("send-window {id} {workspace}");
        check!(Self::compositor_request(&command).is_some(), "could not activate {title:?} with {command:?}");
        self.wait_active(title);
        // Let the daemon's foreign-toplevel backend observe this MRU change
        // before the next activation or gesture.
        settle(0.1);
    }

    fn alt_tab(&mut self, reverse: bool, expected: &str) {
        // Virtual keyboards trigger the compositor keybinding but do not join
        // its modifier group, so the shell completes the gesture immediately.
        // Check the real focus result and blur lifecycle instead of pretending
        // that a synthetic Alt can hold the overlay open.
        let before = self.effect_count();
        let args: &[&str] = if reverse {
            &["-M", "alt", "-M", "shift", "-k", "Tab", "-m", "shift", "-m", "alt"]
        } else {
            &["-M", "alt", "-k", "Tab", "-m", "alt"]
        };
        let keyboard = self.type_async(args);
        check!(until(|| self.done(keyboard), 3.0));
        self.wait_status(|s| s["visible"] == Value::Bool(false) && s["mode"] == "hidden", 3.0);
        self.wait_active(expected);
        check!(self.effect_count() > before, "Alt+Tab created no background effect; log={}", self.log_tail());
        check!(self.process.try_wait().unwrap().is_none(), "daemon exited during Alt+Tab: {}", self.log_tail());
    }

    fn overview(&mut self, expected: &str) {
        let before = self.effect_count();
        let (code, out, err) = run_cli(&self.cli, &["show-activities", "--monitor", self.monitor.as_str()]);
        check!(code == 0, "show-activities: {out}{err} log={}", self.log_tail());
        self.wait_status(|s| s["visible"] == Value::Bool(true) && s["mode"] == "activities", 3.0);
        // Mode changes just before the layer surface maps. Repeat Escape until
        // the mapped overview receives it instead of racing a fixed sleep.
        let deadline = Instant::now() + Duration::from_secs(4);
        loop {
            let escape = self.type_async(&["-k", "Escape"]);
            let _ = until(|| self.done(escape), 0.5);
            if self.status().is_some_and(|s| s["visible"] == Value::Bool(false) && s["mode"] == "hidden") {
                break;
            }
            check!(Instant::now() < deadline, "overview did not dismiss; log={}", self.log_tail());
            settle(0.05);
        }
        self.wait_active(expected);
        check!(self.effect_count() > before, "overview created no background effect; log={}", self.log_tail());
        check!(self.process.try_wait().unwrap().is_none(), "daemon exited during overview: {}", self.log_tail());
    }

    fn stop(&mut self) {
        if self.stopped {
            return;
        }
        if self.process.try_wait().unwrap().is_none() {
            unsafe { libc::kill(self.process.id() as i32, libc::SIGTERM) };
        }
        let _ = self.process.wait();
        self.stopped = true;
    }
}

impl Drop for RealDaemon {
    fn drop(&mut self) {
        for child in self.keys.borrow_mut().iter_mut() {
            let _ = child.kill();
            let _ = child.wait();
        }
        self.stop();
        for window in &self.windows {
            window.destroy();
        }
        settle(0.05);
        let socket = std::path::PathBuf::from(std::env::var("XDG_RUNTIME_DIR").unwrap()).join("tessel-shell.sock");
        let _ = std::fs::remove_file(socket);
    }
}

fn real_daemon_frosted_blur_survives_repeated_shell_cycles(ui: &mut Ui) {
    let mut daemon = RealDaemon::spawn(ui);
    daemon.wait_ready();
    for cycle in 0..6 {
        // Rebuild a known MRU order: Third, Second, First. Activation order in
        // the compositor's initial window list is not a test assumption.
        for title in ["First window", "Second window", "Third window"] {
            daemon.activate(title);
        }
        daemon.alt_tab(false, "Second window");
        daemon.activate("Third window");
        // Virtual Alt never reaches the seat, so use the public Activities
        // path to reset the shell's held-gesture latch between synthetic Alt+Tab
        // gestures. This is also independent overview blur-lifecycle coverage.
        daemon.overview("Third window");
        daemon.alt_tab(true, "First window");
        daemon.overview("First window");
        println!("real_daemon_blur_cycle={} ok", cycle + 1);
    }
    daemon.stop();
    let log = daemon.log();
    let effects = log.matches("get_background_effect").count();
    println!("real_daemon_blur_effects={effects}");
    check!(effects >= 24, "expected a background effect for every forward/reverse/overview cycle: {}", daemon.log_tail());
    let lower = log.to_lowercase();
    check!(!lower.contains("protocol error") && !lower.contains("background_effect_exists")
        && !lower.contains("already has a background effect") && !lower.contains("error 71") && !lower.contains("panicked"), "{}", daemon.log_tail());
}

fn real_daemon_desktop_context_menu_blur_survives_open_and_dismiss(ui: &mut Ui) {
    let mut daemon = RealDaemon::spawn_desktop(ui);
    daemon.wait_ready_for(0);
    let mapped = until(|| daemon.desktop_mapped(), 8.0);
    check!(mapped, "desktop layer for {} did not map: {}", daemon.monitor, daemon.log_tail());
    let geometry = ui.monitors[0].geometry();
    let point = |x: i32, y: i32| {
        wlrctl(&["pointer", "move", "-100000", "-100000"]);
        wlrctl(&["pointer", "move", &x.to_string(), &y.to_string()]);
        settle(0.08);
    };
    let popup_count = |daemon: &RealDaemon| daemon.log().matches("get_popup(new id xdg_popup").count();
    let destroy_count = |daemon: &RealDaemon| daemon.log().lines().filter(|line| {
        line.contains("xdg_popup#") && line.contains(".destroy()")
    }).count();
    let clean = |daemon: &RealDaemon| {
        let lower = daemon.log().to_lowercase();
        !lower.contains("protocol error") && !lower.contains("background_effect_exists")
            && !lower.contains("already has a background effect") && !lower.contains("error 71")
            && !lower.contains("panicked")
    };

    let effects = daemon.effect_count();
    let popups = popup_count(&daemon);
    point(geometry.x() + geometry.width() / 2, geometry.y() + geometry.height() / 2);
    wlrctl(&["pointer", "click", "right"]);
    let opened = until(|| popup_count(&daemon) > popups && daemon.effect_count() > effects, 3.0);
    check!(opened, "right-click did not open and blur a desktop menu: {}", daemon.log_tail());
    // Allow GTK's own realization and the delayed blur commits to finish. The
    // menu must remain alive until we explicitly dismiss it below.
    settle(0.5);
    check!(clean(&daemon), "desktop context menu broke the Wayland connection: {}", daemon.log_tail());
    check!(daemon.process.try_wait().unwrap().is_none(), "daemon exited during desktop context menu: {}", daemon.log_tail());
    check!(daemon.effect_count() == effects + 1, "expected one new popup effect owner: {}", daemon.log_tail());
    let binds = daemon.log().lines().filter(|line| {
        line.contains("-> wl_registry#") && line.contains(".bind(") && line.contains("\"ext_background_effect_manager_v1\"")
    }).count();
    check!(binds == 1, "expected one effect-manager owner, got {binds}: {}", daemon.log_tail());
    let destroys = destroy_count(&daemon);
    check!(destroys == 0, "desktop menu dismissed itself: {}", daemon.log_tail());

    // An ordinary outside click dismisses the popup; this is not a crash or a
    // grab/focus failure. The private desktop has no icons at this corner.
    point(geometry.x() + 10, geometry.y() + 10);
    wlrctl(&["pointer", "click"]);
    let closed = until(|| destroy_count(&daemon) > destroys, 3.0);
    check!(closed, "outside click did not dismiss the desktop menu: {}", daemon.log_tail());
    check!(clean(&daemon), "dismissing the desktop menu broke the Wayland connection: {}", daemon.log_tail());
    check!(daemon.process.try_wait().unwrap().is_none(), "daemon exited while dismissing the desktop menu: {}", daemon.log_tail());
    daemon.stop();
    println!("real_daemon_context_menu_effects={}", daemon.effect_count());
}

/// test_shell_integration: the real daemon in a private HOME, driven by both
/// the keyboard launcher and the daemon binary's own CLI. `DAEMON` and the
/// CLIs come from the runner (Rust, or Python for cross-checks).
fn real_daemon_starts_switcher_and_forwards_socket_commands(ui: &mut Ui) {
    let words = |v: &str| std::env::var(v).unwrap().split_whitespace().map(str::to_string).collect::<Vec<_>>();
    let (daemon, key_cli, own_cli) = (words("TESSEL_SHELL_DAEMON"), words("TESSEL_SHELL_KEY_CLI"), words("TESSEL_SHELL_DAEMON"));
    let home = std::path::PathBuf::from(std::env::var("TMPDIR").unwrap()).join("home");
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(home.join("Desktop")).unwrap();
    let socket = std::path::PathBuf::from(std::env::var("XDG_RUNTIME_DIR").unwrap()).join("tessel-shell.sock");
    // A stale socket from a previous daemon must not break startup.
    let _ = std::fs::remove_file(&socket);
    let stale = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    drop(stale);
    let log = std::fs::File::create(home.join("daemon.log")).unwrap();
    let t0 = Instant::now();
    let mut process = Command::new(&daemon[0]).args(&daemon[1..]).env("HOME", &home).env("XDG_CONFIG_HOME", home.join(".config"))
        .stdout(log.try_clone().unwrap()).stderr(log).spawn().unwrap();
    let mut ready: Option<Value> = None;
    while t0.elapsed() < Duration::from_secs(8) && process.try_wait().unwrap().is_none() {
        let (code, out, _) = run_cli(&key_cli, &["switcher-status"]);
        if code == 0 {
            let v: Value = serde_json::from_str(&out).unwrap();
            if v["ready"] == Value::Bool(true) {
                ready = Some(v);
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    println!("daemon_ready_ms={}", t0.elapsed().as_millis());
    check!(process.try_wait().unwrap().is_none(), "{}", std::fs::read_to_string(home.join("daemon.log")).unwrap_or_default());
    let ready = ready.expect("ready");
    check!(ready["visible"] == Value::Bool(false));
    check!(ready["windows"] == 0, "Desktop layers must not become window-switcher cards");
    let pid = process.id();
    let rss = |pid: u32| {
        let status = std::fs::read_to_string(format!("/proc/{pid}/status")).unwrap_or_default();
        let smaps = std::fs::read_to_string(format!("/proc/{pid}/smaps_rollup")).unwrap_or_default();
        let field = |text: &str, key: &str| text.lines().find(|l| l.starts_with(key)).and_then(|l| l.split_whitespace().nth(1)).unwrap_or("?").to_string();
        format!("rss_kb={} pss_kb={}", field(&status, "VmRSS:"), field(&smaps, "Pss:"))
    };
    std::thread::sleep(Duration::from_secs(3));
    println!("daemon_idle {}", rss(pid));
    for args in [&["switch-window"][..], &["switch-window", "--reverse"], &["list-monitors"]] {
        let launchers: Vec<&Vec<String>> = if args[0] == "switch-window" { vec![&key_cli, &own_cli] } else { vec![&own_cli] };
        for launcher in launchers {
            let (code, out, err) = run_cli(launcher, args);
            check!(code == 0, "{launcher:?} {args:?}: {out}{err}");
        }
    }
    let (_, out, _) = run_cli(&own_cli, &["list-monitors"]);
    check!(out.lines().count() == ui.monitors.len(), "{out}");
    let geometry = ui.monitors[1].geometry();
    for (launcher, monitor) in [(&key_cli, "HEADLESS-2"), (&own_cli, "HEADLESS-1")] {
        let (code, out, err) = run_cli(launcher, &["show-activities", "--monitor", monitor]);
        check!(code == 0, "{out}{err}");
        std::thread::sleep(Duration::from_millis(250));
        let (_, out, _) = run_cli(&key_cli, &["switcher-status"]);
        let status: Value = serde_json::from_str(&out).unwrap();
        check!(status["visible"] == Value::Bool(true));
        check!(status["mode"] == "activities");
        check!(status["monitor"] == monitor);
        check!(status["windows"] == 0);
        for cmd in [vec!["pointer", "move", "-100000", "-100000"], vec!["pointer", "move", &(geometry.x() + 30).to_string(), &(geometry.y() + 30).to_string()], vec!["pointer", "click"]] {
            let cmd: Vec<&str> = cmd.iter().map(|s| s.as_ref()).collect();
            wlrctl(&cmd);
            std::thread::sleep(Duration::from_millis(30));
        }
        let (_, out, _) = run_cli(&key_cli, &["switcher-status"]);
        let status: Value = serde_json::from_str(&out).unwrap();
        check!(status["visible"] == Value::Bool(false), "Outside click did not dismiss real Activities daemon");
    }
    println!("daemon_after_activities {}", rss(pid));
    let (code, _, _) = run_cli(&key_cli, &["show-activities", "--monitor", "disconnected-output"]);
    check!(code == 1);
    // `set` with "file": null (Global Settings, Color Only) over the raw socket.
    let mut stream = std::os::unix::net::UnixStream::connect(&socket).unwrap();
    use std::io::{Read, Write};
    stream.write_all(b"{\"cmd\": \"set\", \"monitor\": \"HEADLESS-1\", \"file\": null, \"mode\": \"Color Only\", \"color\": \"rgb(10,20,30)\"}\n").unwrap();
    let mut reply = String::new();
    stream.read_to_string(&mut reply).unwrap();
    check!(reply.trim() == r#"{"ok": true, "msg": "OK"}"#, "{reply}");
    unsafe { libc::kill(pid as i32, libc::SIGTERM) };
    let _ = process.wait();
    let log = std::fs::read_to_string(home.join("daemon.log")).unwrap_or_default();
    check!(!log.contains("Traceback") && !log.contains("panicked"), "{log}");
    // Shutdown leaves the socket file behind (Python parity).
    check!(socket.exists());
}

// ---- names and icons of windows without desktop entries (issue #52) ----------

struct FakeWindows(RefCell<Vec<tessel_shell::switcher::backend::WinInfo>>);

impl tessel_shell::switcher::backend::Backend for FakeWindows {
    fn start(&self) {}
    fn ready(&self) -> bool { true }
    fn can_activate(&self) -> bool { true }
    fn error(&self) -> String { String::new() }
    fn windows(&self) -> Vec<tessel_shell::switcher::backend::WinInfo> { self.0.borrow().clone() }
    fn activate(&self, _: &str) -> bool { true }
    fn close_window(&self, _: &str) -> bool { false }
    fn close(&self) {}
}

struct Silent;

impl tessel_shell::switcher::audio::Audio for Silent {
    fn start(&self) {}
    fn state(&self, _: &str) -> (bool, bool) { (false, false) }
    fn toggle(&self, _: &str) -> bool { false }
    fn close(&self) {}
}

/// A private home with a native Steam (Brotato's manifest and cached icon)
/// and a non-Steam shortcut naming wow.exe.
fn steam_home() -> std::path::PathBuf {
    use tessel_core::app_identity::{binary_vdf, Vdf};
    let home = std::path::PathBuf::from(std::env::var("TMPDIR").unwrap()).join("steam-home");
    let _ = std::fs::remove_dir_all(&home);
    let steam = home.join(".local/share/Steam");
    std::fs::create_dir_all(steam.join("steamapps")).unwrap();
    std::fs::write(steam.join("steamapps/appmanifest_1942280.acf"), "\"AppState\"\n{\n\t\"appid\"\t\"1942280\"\n\t\"name\"\t\"Brotato\"\n}\n").unwrap();
    std::fs::create_dir_all(steam.join("appcache/librarycache")).unwrap();
    std::fs::write(steam.join("appcache/librarycache/1942280_icon.jpg"), b"not decoded by this test").unwrap();
    let shortcut = Vdf::Map(vec![
        ("appid".into(), Vdf::Int(3_000_000_001)),
        ("AppName".into(), Vdf::Str("World of Warcraft: Forever".into())),
        ("Exe".into(), Vdf::Str("\"/games/wow/Wow.exe\"".into())),
        ("icon".into(), Vdf::Str(String::new())),
    ]);
    let shortcuts = Vdf::Map(vec![("shortcuts".into(), Vdf::Map(vec![("0".into(), shortcut)]))]);
    std::fs::create_dir_all(steam.join("userdata/1/config")).unwrap();
    std::fs::write(steam.join("userdata/1/config/shortcuts.vdf"), binary_vdf(&shortcuts)).unwrap();
    home
}

fn unknown_app_ids_get_steam_names_and_new_entries_appear(ui: &mut Ui) {
    use tessel_shell::switcher::{backend::WinInfo, WindowSwitcher};
    let home = steam_home();
    let applications = std::path::PathBuf::from(std::env::var("XDG_DATA_HOME").unwrap()).join("applications");
    std::fs::create_dir_all(&applications).unwrap();
    let entry = applications.join("tessel-test-lightforge.desktop");
    let _ = std::fs::remove_file(&entry);
    let mut catalog = tessel_shell::app_catalog::AppCatalog::new();
    catalog.set_identity_paths(home.clone(), Vec::new());
    let window = |id: &str, app_id: &str, title: &str| WinInfo { id: id.into(), app_id: app_id.into(), title: title.into(), ..Default::default() };
    let backend = Rc::new(FakeWindows(RefCell::new(vec![
        window("1:1", "steam_app_1942280", "Brotato"),
        window("1:2", "steam_app_3431300", "Slow Roads"),
        window("1:3", "wow.exe", "World of Warcraft"),
        window("1:4", "pro.tuxcore.Lightforge", "Lightforge 2.1"),
    ])));
    let factory_backend = backend.clone();
    let factory: tessel_shell::switcher::BackendFactory = Box::new(move |_, _| factory_backend as Rc<dyn tessel_shell::switcher::backend::Backend>);
    let audio: tessel_shell::switcher::AudioFactory = Rc::new(|_| Rc::new(Silent) as Rc<dyn tessel_shell::switcher::audio::Audio>);
    let switcher = WindowSwitcher::new(&ui.app, Some(factory), Some(audio), WindowSwitcher::default_view_factory(Rc::new(|_| None)), Some(catalog));
    check!(switcher.show_activities(Some(&Value::from("HEADLESS-1"))));
    settle(0.2);
    let view = switcher.view.borrow().clone().expect("view");
    let shown = |id: &str| -> (String, String) {
        let cards = view.cards.borrow();
        let card = &cards[id];
        (card.name.text().to_string(), card.image.gicon().map(|i| IconExt::to_string(&i).map(|s| s.to_string()).unwrap_or_default()).unwrap_or_default())
    };
    let brotato = shown("1:1");
    check!(brotato.0 == "Brotato", "{brotato:?}");
    check!(brotato.1.ends_with("appcache/librarycache/1942280_icon.jpg"), "{brotato:?}");
    check!(shown("1:2").0 == "Slow Roads", "{:?}", shown("1:2"));
    check!(shown("1:2").1.contains("steam_icon_3431300"), "{:?}", shown("1:2"));
    check!(shown("1:3").0 == "World of Warcraft: Forever", "{:?}", shown("1:3"));
    check!(shown("1:4").0 == "Lightforge", "{:?}", shown("1:4"));
    println!("switcher cards: {:?}", ["1:1", "1:2", "1:3", "1:4"].map(shown));
    // A desktop entry installed while the switcher is open shows up without a restart.
    std::fs::write(&entry, "[Desktop Entry]\nType=Application\nName=Lightforge Studio\nExec=true\nIcon=tessel-test-lightforge\n\
                            StartupWMClass=pro.tuxcore.Lightforge\nNoDisplay=true\n").unwrap();
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(5) && shown("1:4").0 != "Lightforge Studio" {
        settle(0.05);
    }
    check!(shown("1:4").0 == "Lightforge Studio", "catalog never refreshed: {:?}", shown("1:4"));
    check!(shown("1:4").1.contains("tessel-test-lightforge"), "{:?}", shown("1:4"));
    println!("catalog_refresh_ms={}", start.elapsed().as_millis());
    switcher.close();
    let _ = std::fs::remove_file(&entry);
    let _ = std::fs::remove_dir_all(&home);
}

// ---- dragging previews to another display -----------------------------------

/// tessel-wc's control socket, faked at a private path: `reply(command, n)`
/// answers the n-th request (counted from 0); every command is recorded.
struct FakeCtl {
    path: std::path::PathBuf,
    commands: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl FakeCtl {
    fn new(name: &str, reply: impl Fn(&str, usize) -> String + Send + 'static) -> FakeCtl {
        use std::os::unix::net::UnixDatagram;
        let dir = std::path::PathBuf::from(std::env::var("TMPDIR").unwrap()).join(format!("ctl-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("ctl.sock");
        let server = UnixDatagram::bind(&path).unwrap();
        server.set_read_timeout(Some(Duration::from_millis(100))).unwrap();
        let commands: std::sync::Arc<std::sync::Mutex<Vec<String>>> = Default::default();
        let stop: std::sync::Arc<std::sync::atomic::AtomicBool> = Default::default();
        let (c, st) = (commands.clone(), stop.clone());
        let worker = std::thread::spawn(move || {
            let mut buffer = [0u8; 512];
            while !st.load(std::sync::atomic::Ordering::SeqCst) {
                let Ok((length, peer)) = server.recv_from(&mut buffer) else { continue };
                let command = String::from_utf8_lossy(&buffer[..length]).into_owned();
                let n = { let mut c = c.lock().unwrap(); c.push(command.clone()); c.len() - 1 };
                if let Some(peer) = peer.as_pathname() {
                    let _ = server.send_to(reply(&command, n).as_bytes(), peer);
                }
            }
        });
        FakeCtl { path, commands, stop, worker: Some(worker) }
    }

    fn commands(&self) -> Vec<String> {
        self.commands.lock().unwrap().clone()
    }
}

impl Drop for FakeCtl {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn ctl_reply(supported: bool, error: &str, windows: &str) -> String {
    format!(r#"{{"version":1,"ready":true,"error":"{error}","move_supported":true,"send_window_supported":true{}, "windows":[{windows}]}}"#,
            if supported { r#","send_output_supported":true"# } else { "" })
}

/// The tessel-wc side of the windows below: a game fullscreen on HEADLESS-1
/// (id 41), an editor on HEADLESS-2 (id 42), two identical terminals on
/// HEADLESS-1 (ids 51 and 52; 51 is active once the shell activated it).
fn ctl_windows(terminal_active: bool) -> String {
    format!(r#"{{"id":41,"active":false,"app_id":"org.test.Game","title":"Game","minimized":false,"fullscreen":true,"output_name":"HEADLESS-1"}},
        {{"id":42,"active":false,"app_id":"org.test.Editor","title":"Notes","minimized":false,"fullscreen":false,"output_name":"HEADLESS-2"}},
        {{"id":51,"active":{terminal_active},"app_id":"org.test.Terminal","title":"~","minimized":false,"fullscreen":false,"output_name":"HEADLESS-1"}},
        {{"id":52,"active":false,"app_id":"org.test.Terminal","title":"~","minimized":false,"fullscreen":false,"output_name":"HEADLESS-1"}}"#)
}

/// A standard reply to everything; `send-window-output` to an unknown display is refused.
fn standard_ctl(name: &str, supported: bool) -> FakeCtl {
    FakeCtl::new(name, move |command, _| {
        let refused = command.starts_with("send-window-output ") && !command.ends_with(" HEADLESS-1") && !command.ends_with(" HEADLESS-2");
        ctl_reply(supported, if refused { "No such output." } else { "" }, &if command == "windows" { ctl_windows(false) } else { String::new() })
    })
}

/// Foreign-toplevel windows the test controls; activations are recorded.
struct Movable {
    windows: RefCell<Vec<tessel_shell::switcher::backend::WinInfo>>,
    activated: RefCell<Vec<String>>,
    changed: RefCell<Option<Rc<dyn Fn()>>>,
}

impl Movable {
    fn set_outputs(&self, id: &str, outputs: &[&str]) {
        for w in self.windows.borrow_mut().iter_mut().filter(|w| w.id == id) {
            w.outputs = outputs.iter().map(|o| o.to_string()).collect();
        }
        let changed = self.changed.borrow().clone();
        if let Some(changed) = changed {
            changed();
        }
    }
}

impl tessel_shell::switcher::backend::Backend for Movable {
    fn start(&self) {}
    fn ready(&self) -> bool { true }
    fn can_activate(&self) -> bool { true }
    fn error(&self) -> String { String::new() }
    fn windows(&self) -> Vec<tessel_shell::switcher::backend::WinInfo> { self.windows.borrow().clone() }
    fn activate(&self, id: &str) -> bool {
        self.activated.borrow_mut().push(id.into());
        for w in self.windows.borrow_mut().iter_mut() {
            w.activated = w.id == id;
        }
        true
    }
    fn close_window(&self, _: &str) -> bool { false }
    fn close(&self) {}
}

struct Moves {
    switcher: Rc<tessel_shell::switcher::WindowSwitcher>,
    backend: Rc<Movable>,
    view: Rc<SwitcherView>,
    /// A keyboard and pointer that exist before the overview maps, as on a
    /// real seat (a keyboard added later never gets the focus enter).
    devices: std::process::Child,
}

impl Drop for Moves {
    fn drop(&mut self) {
        let _ = self.devices.kill();
        let _ = self.devices.wait();
    }
}

fn moves(ui: &Ui, ctl: &FakeCtl) -> Moves {
    use tessel_shell::switcher::{backend::WinInfo, WindowSwitcher};
    let window = |id: &str, app_id: &str, title: &str, output: &str, fullscreen: bool| WinInfo {
        id: id.into(), app_id: app_id.into(), title: title.into(), outputs: vec![output.into()], fullscreen, ..Default::default()
    };
    let backend = Rc::new(Movable {
        windows: RefCell::new(vec![
            window("1:1", "org.test.Game", "Game", "HEADLESS-1", true),
            window("1:2", "org.test.Editor", "Notes", "HEADLESS-2", false),
            window("1:5", "org.test.Terminal", "~", "HEADLESS-1", false),
            window("1:6", "org.test.Terminal", "~", "HEADLESS-1", false),
        ]),
        activated: RefCell::default(), changed: RefCell::default(),
    });
    let factory_backend = backend.clone();
    let factory: tessel_shell::switcher::BackendFactory = Box::new(move |changed, _| {
        *factory_backend.changed.borrow_mut() = Some(changed);
        factory_backend as Rc<dyn tessel_shell::switcher::backend::Backend>
    });
    let audio: tessel_shell::switcher::AudioFactory = Rc::new(|_| Rc::new(Silent) as Rc<dyn tessel_shell::switcher::audio::Audio>);
    let switcher = WindowSwitcher::new(&ui.app, Some(factory), Some(audio), WindowSwitcher::default_view_factory(Rc::new(|_| None)), None);
    switcher.set_sender(Rc::new(tessel_shell::switcher::compositor::SocketSender::at(ctl.path.clone())));
    check!(ui.monitors.len() == 2, "two outputs needed");
    let (w, h) = extent(ui);
    let devices = Command::new(std::env::var("VINPUT").expect("VINPUT")).arg(w.to_string()).arg(h.to_string()).arg("s:120000").spawn().expect("vinput");
    settle(0.3);
    check!(switcher.show_activities(Some(&Value::from("HEADLESS-1"))));
    let view = switcher.view.borrow().clone().expect("view");
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(3) && !(view.window.is_mapped() && view.can_move()) {
        settle(0.05);
    }
    settle(0.4);
    Moves { switcher, backend, view, devices }
}

/// The layout extent and the middle of a card in layout coordinates.
fn card_point(ui: &Ui, view: &SwitcherView, id: &str) -> (i32, i32) {
    let bounds = card(view, id, |c| c.tile.compute_bounds(&view.window)).expect("card bounds");
    let geometry = view.monitor.borrow().as_ref().unwrap().geometry();
    let _ = ui;
    ((geometry.x() as f32 + bounds.x() + bounds.width() / 2.) as i32, (geometry.y() as f32 + bounds.y() + bounds.height() / 2.) as i32)
}

fn extent(ui: &Ui) -> (i32, i32) {
    ui.monitors.iter().fold((0, 0), |(w, h), m| {
        let g = m.geometry();
        (w.max(g.x() + g.width()), h.max(g.y() + g.height()))
    })
}

fn middle(monitor: &gdk::Monitor) -> (i32, i32) {
    let g = monitor.geometry();
    (g.x() + g.width() / 2, g.y() + g.height() / 2)
}

/// Runs the virtual pointer/keyboard (`VINPUT`, built for the private
/// compositor) with `steps`, iterating the main loop meanwhile; `watch` sees
/// the view state while it runs.
fn vinput(ui: &Ui, steps: &[String], mut watch: impl FnMut()) {
    let tool = std::env::var("VINPUT").expect("VINPUT");
    let (w, h) = extent(ui);
    let mut child = Command::new(tool).arg(w.to_string()).arg(h.to_string()).args(steps).spawn().expect("vinput");
    let start = Instant::now();
    loop {
        settle(0.01);
        watch();
        if child.try_wait().unwrap().is_some() || start.elapsed() > Duration::from_secs(20) {
            break;
        }
    }
    let status = child.wait().unwrap();
    check!(status.success(), "vinput {status:?}");
    settle(0.3);
}

/// The drag tests need a virtual pointer and keyboard client for the private
/// compositor (`VINPUT`, see run_headless_switcher.sh).
fn have_vinput() -> bool {
    let found = std::env::var("VINPUT").is_ok_and(|v| std::path::Path::new(&v).is_file());
    if !found {
        println!("skipped: VINPUT (virtual pointer/keyboard client) not set");
    }
    found
}

fn at((x, y): (i32, i32)) -> String {
    format!("a:{x}:{y}")
}

fn dragging_a_preview_to_the_other_display_sends_it_there(ui: &mut Ui) {
    if !have_vinput() {
        return;
    }
    let ctl = standard_ctl("drag", true);
    let m = moves(ui, &ctl);
    check!(m.view.can_move(), "the compositor offers send-window-output");
    check!(m.view.drop_targets().is_empty());
    let from = card_point(ui, &m.view, "1:1");
    let to = middle(&ui.monitors[1]);
    let mut seen: Vec<(Option<String>, Vec<(String, bool)>, bool)> = Vec::new();
    let steps: Vec<String> = vec![at(from), "s:150".into(), "d".into(), "s:80".into(), "r:4:3:6:16".into(), "s:300".into(),
                                  at(to), "r:2:2:4:16".into(), "s:900".into(), "u".into(), "s:150".into()];
    let view = m.view.clone();
    let mut shot: Option<Instant> = None;
    vinput(ui, &steps, || {
        let state = (view.drag_target(), view.drop_targets(), view.dragging());
        if state.0.is_some() && shot.is_none() {
            shot = Some(Instant::now());
        }
        // A review screenshot of both displays once the drop target is lit.
        if shot.is_some_and(|t| t.elapsed() > Duration::from_millis(300)) {
            shot = Some(Instant::now() + Duration::from_secs(3600));
            let _ = Command::new("grim").arg(format!("{}/tessel-overview-drag.png", std::env::var("TMPDIR").unwrap())).status();
        }
        if seen.last() != Some(&state) {
            seen.push(state);
        }
    });
    println!("drag states: {seen:?}");
    // On its own display the fullscreen game has no target there, only the other display.
    check!(seen.iter().any(|(t, zones, d)| *d && t.is_none() && zones == &vec![("HEADLESS-2".to_string(), false)]), "{seen:?}");
    check!(seen.iter().any(|(t, zones, d)| *d && t.as_deref() == Some("HEADLESS-2") && zones == &vec![("HEADLESS-2".to_string(), true)]), "{seen:?}");
    check!(!m.view.dragging() && m.view.drop_targets().is_empty());
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(3) && !ctl.commands().iter().any(|c| c.starts_with("send-window-output")) {
        settle(0.05);
    }
    check!(ctl.commands() == ["status", "windows", "send-window-output 41 HEADLESS-2"], "{:?}", ctl.commands());
    // No pick: the overview stays open, nothing was activated.
    check!(m.switcher.mode() == Mode::Activities && m.view.window.is_visible());
    check!(m.backend.activated.borrow().is_empty(), "{:?}", m.backend.activated.borrow());
    // The compositor moved it: the overview follows, and that display is no target for it any more.
    m.backend.set_outputs("1:1", &["HEADLESS-2"]);
    settle(0.2);
    check!(card(&m.view, "1:1", |c| c.tile.is_visible()));
    check!(m.view.open_move_menu("1:1"));
    let entries: Vec<String> = m.view.move_menu().unwrap().1.into_iter().map(|(c, _)| c).collect();
    check!(entries == ["HEADLESS-1"], "{entries:?}");
    m.view.close_menu();
    m.switcher.close();
}

fn a_click_still_picks_and_escape_cancels_a_drag(ui: &mut Ui) {
    if !have_vinput() {
        return;
    }
    let ctl = standard_ctl("click", true);
    let m = moves(ui, &ctl);
    let from = card_point(ui, &m.view, "1:2");
    let to = middle(&ui.monitors[0]);
    // Drag the editor (on HEADLESS-2) over the overview's own display, then Escape before letting go.
    let mut seen: Vec<(Option<String>, Vec<(String, bool)>, bool)> = Vec::new();
    let steps: Vec<String> = vec![at(from), "s:150".into(), "d".into(), "s:80".into(), "r:-5:4:8:16".into(), at(to), "r:2:2:3:16".into(),
                                  "s:500".into(), "esc".into(), "s:300".into(), "r:3:3:3:16".into(), "u".into(), "s:150".into()];
    let view = m.view.clone();
    let mut shot = false;
    vinput(ui, &steps, || {
        let state = (view.drag_target(), view.drop_targets(), view.dragging());
        if state.0.is_some() && !shot {
            shot = true;
            settle(0.25);
            let _ = Command::new("grim").arg(format!("{}/tessel-overview-drag-here.png", std::env::var("TMPDIR").unwrap())).status();
        }
        if seen.last() != Some(&state) {
            seen.push(state);
        }
    });
    println!("escape states: {seen:?}");
    check!(seen.iter().any(|(t, zones, d)| *d && t.as_deref() == Some("HEADLESS-1") && zones == &vec![("HEADLESS-1".to_string(), true)]), "{seen:?}");
    settle(0.3);
    check!(!m.view.dragging() && m.view.drop_targets().is_empty());
    check!(ctl.commands() == ["status"], "{:?}", ctl.commands());
    check!(m.switcher.mode() == Mode::Activities && m.view.window.is_visible(), "Escape ends only the drag");
    check!(m.backend.activated.borrow().is_empty());
    // A plain click picks the window as before.
    let from = card_point(ui, &m.view, "1:2");
    vinput(ui, &[at(from), "s:150".into(), "d".into(), "s:60".into(), "u".into(), "s:200".into()], || {});
    check!(*m.backend.activated.borrow() == ["1:2"], "{:?}", m.backend.activated.borrow());
    check!(m.switcher.mode() == Mode::Hidden);
    check!(ctl.commands() == ["status"], "{:?}", ctl.commands());
    m.switcher.close();
}

fn the_menu_key_moves_the_selected_preview(ui: &mut Ui) {
    if !have_vinput() {
        return;
    }
    let ctl = standard_ctl("menu", true);
    let m = moves(ui, &ctl);
    let selected = m.switcher.model.borrow().selected_id().expect("selection");
    vinput(ui, &["menu".into(), "s:300".into()], || {});
    let menu = m.view.move_menu();
    check!(menu.as_ref().is_some_and(|(id, _)| *id == selected), "{:?}", menu.as_ref().map(|m| m.0.clone()));
    // Escape closes only the menu.
    vinput(ui, &["esc".into(), "s:300".into()], || {});
    check!(!m.view.menu_open() && m.switcher.mode() == Mode::Activities, "menu open: {}", m.view.menu_open());
    vinput(ui, &["Sf10".into(), "s:300".into()], || {});
    let (_, entries) = m.view.move_menu().expect("Shift+F10 opens it too");
    let window = m.backend.windows.borrow().iter().find(|w| w.id == selected).cloned().unwrap();
    let other = if window.outputs == ["HEADLESS-1"] { "HEADLESS-2" } else { "HEADLESS-1" };
    check!(entries.iter().map(|(c, _)| c.as_str()).collect::<Vec<_>>() == [other]);
    entries[0].1.emit_clicked();
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(3) && ctl.commands().len() < 3 {
        settle(0.05);
    }
    let commands = ctl.commands();
    check!(commands.len() == 3 && commands[2].starts_with("send-window-output ") && commands[2].ends_with(other), "{commands:?}");
    check!(!m.view.menu_open() && m.switcher.mode() == Mode::Activities);
    m.switcher.close();
}

fn identical_windows_are_moved_through_activation(ui: &mut Ui) {
    if !have_vinput() {
        return;
    }
    let ctl = FakeCtl::new("ambiguous", |command, n| {
        let active = command == "windows" && n > 1;
        ctl_reply(true, "", &if command == "windows" { ctl_windows(active) } else { String::new() })
    });
    let m = moves(ui, &ctl);
    check!(m.switcher.move_to_output("1:5", "HEADLESS-2"));
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(4) && ctl.commands().len() < 4 {
        settle(0.05);
    }
    check!(ctl.commands() == ["status", "windows", "windows", "send-window-output 51 HEADLESS-2"], "{:?}", ctl.commands());
    check!(*m.backend.activated.borrow() == ["1:5"]);
    m.switcher.close();
}

fn refusals_show_and_no_capability_means_no_drags(ui: &mut Ui) {
    if !have_vinput() {
        return;
    }
    let ctl = standard_ctl("refused", true);
    let m = moves(ui, &ctl);
    // A display that went away between the drop and the request.
    check!(m.switcher.move_to_output("1:2", "HEADLESS-1"));
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(3) && ctl.commands().len() < 3 {
        settle(0.05);
    }
    check!(ctl.commands()[2] == "send-window-output 42 HEADLESS-1", "{:?}", ctl.commands());
    check!(m.view.notice().is_none(), "{:?}", m.view.notice());
    check!(m.switcher.move_to_output("1:2", "HEADLESS-9"));
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(3) && m.view.notice().is_none() {
        settle(0.05);
    }
    check!(m.view.notice().as_deref() == Some("This display is no longer available."), "{:?}", m.view.notice());
    m.switcher.close();
    drop(ctl);
    let ctl = standard_ctl("unsupported", false);
    let m = moves(ui, &ctl);
    check!(!m.view.can_move() && !m.view.open_move_menu("1:1"));
    let from = card_point(ui, &m.view, "1:1");
    let mut dragged = false;
    let view = m.view.clone();
    vinput(ui, &[at(from), "s:150".into(), "d".into(), "r:6:0:10:16".into(), at(middle(&ui.monitors[1])), "s:300".into(), "u".into(), "s:150".into()],
           || dragged |= view.dragging());
    check!(!dragged);
    check!(ctl.commands() == ["status"], "{:?}", ctl.commands());
    m.switcher.close();
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).filter(|a| !a.starts_with("--")).collect();
    if std::env::var("TESSEL_DOCK_TEST_ISOLATED").as_deref() != Ok("1") {
        println!("switcher_ui: skipped (run tests/run_headless_switcher.sh)");
        return;
    }
    gtk::init().unwrap();
    let tests: Vec<(&str, fn(&mut Ui))> = vec![
        ("title_updates_keep_widgets_and_callbacks_alive", title_updates_keep_widgets_and_callbacks_alive),
        ("card_actions_follow_audio_and_selection", card_actions_follow_audio_and_selection),
        ("real_close_click_is_independent_and_survives_title_updates", real_close_click_is_independent_and_survives_title_updates),
        ("many_windows_scroll_and_surfaces_follow_selected_monitor", many_windows_scroll_and_surfaces_follow_selected_monitor),
        ("manual_scroll_survives_window_updates_but_keyboard_selection_is_revealed", manual_scroll_survives_window_updates_but_keyboard_selection_is_revealed),
        ("fallback_css_parses", fallback_css_parses),
        ("mute_click_does_not_activate_or_close", mute_click_does_not_activate_or_close),
        ("real_window_capture_and_overview_cleanup", real_window_capture_and_overview_cleanup),
        ("overview_visual_layout", overview_visual_layout),
        ("alt_tab_previews_fill_in_after_icons_and_are_freed", alt_tab_previews_fill_in_after_icons_and_are_freed),
        ("alt_tab_reads_the_previews_option_each_time", alt_tab_reads_the_previews_option_each_time),
        ("real_daemon_starts_switcher_and_forwards_socket_commands", real_daemon_starts_switcher_and_forwards_socket_commands),
        ("real_daemon_frosted_blur_survives_repeated_shell_cycles", real_daemon_frosted_blur_survives_repeated_shell_cycles),
        ("real_daemon_desktop_context_menu_blur_survives_open_and_dismiss", real_daemon_desktop_context_menu_blur_survives_open_and_dismiss),
        ("unknown_app_ids_get_steam_names_and_new_entries_appear", unknown_app_ids_get_steam_names_and_new_entries_appear),
        ("dragging_a_preview_to_the_other_display_sends_it_there", dragging_a_preview_to_the_other_display_sends_it_there),
        ("a_click_still_picks_and_escape_cancels_a_drag", a_click_still_picks_and_escape_cancels_a_drag),
        ("the_menu_key_moves_the_selected_preview", the_menu_key_moves_the_selected_preview),
        ("identical_windows_are_moved_through_activation", identical_windows_are_moved_through_activation),
        ("refusals_show_and_no_capability_means_no_drags", refusals_show_and_no_capability_means_no_drags),
    ];
    let mut failed = 0;
    for (i, (name, test)) in tests.iter().enumerate() {
        if !args.is_empty() && !args.iter().any(|a| a == name) {
            continue;
        }
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut ui = Ui::new(i);
            test(&mut ui);
        }));
        match result {
            Ok(()) => println!("test {name} ... ok"),
            Err(_) => {
                println!("test {name} ... FAILED");
                failed += 1;
            }
        }
    }
    println!("switcher_ui: {failed} failed");
    std::process::exit(if failed > 0 { 1 } else { 0 });
}
