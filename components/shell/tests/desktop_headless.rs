//! Desktop layer in a PRIVATE nested headless tessel-wc with 2 outputs
//! (tests/run_headless_desktop.sh). Ports test_desktop_workarea,
//! test_desktop_visibility, test_desktop_efficiency and the desktop parts of
//! test_shell_integration, plus layer-shell, menu, keyboard, clipboard,
//! rename, sort, wallpaper and mpvpaper parity checks. HOME, XDG dirs and
//! ~/Desktop live under TMPDIR; wl-copy, mpvpaper, systemd-run, xdg-settings
//! and tessel-displays are logging fakes. Skips itself anywhere else.
#![cfg(feature = "desktop")]

use gio::prelude::*;
use gtk::gdk;
use gtk::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use serde_json::{json, Map, Value};
use std::cell::RefCell;
use std::collections::HashMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};
use tessel_shell::desktop::config;
use tessel_shell::desktop::icon_layout::{contains, point_of, Rect, EDGE_MARGIN as M};
use tessel_shell::desktop::menus;
use tessel_shell::desktop::view::{self, ConfirmRequest, DesktopView};
use tessel_shell::desktop::workarea::{Areas, WorkareaSource};
use tessel_shell::desktop::{launch, Desktops, DesktopsInner};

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

fn wait_until(mut predicate: impl FnMut() -> bool, timeout: f64) -> bool {
    let end = Instant::now() + Duration::from_secs_f64(timeout);
    while !predicate() && Instant::now() < end {
        settle(0.01);
    }
    predicate()
}

/// The saved icons in global pixels (they are saved per monitor).
fn positions() -> Map<String, Value> {
    assert!(config::icon_store_file().exists(), "the per-monitor layout is saved");
    tessel_shell::desktop::saved_global_positions()
}

/// Write global positions the old way (`desktop_view_order.json`): the next
/// load migrates them onto the monitors.
fn write_positions(value: Value) {
    std::fs::create_dir_all(config::order_config().parent().unwrap()).unwrap();
    std::fs::write(config::order_config(), value.to_string()).unwrap();
    let _ = std::fs::remove_file(config::icon_store_file());
}

fn desktop() -> PathBuf {
    config::desktop_dir()
}

fn reset_desktop(files: &[&str]) {
    let _ = std::fs::remove_dir_all(desktop());
    std::fs::create_dir_all(desktop()).unwrap();
    for name in files {
        std::fs::write(desktop().join(name), name).unwrap();
    }
    let _ = std::fs::remove_file(config::order_config());
    let _ = std::fs::remove_file(config::icon_store_file());
    // The scenarios below count files; the Trash icon has its own (`trash_icon`).
    std::fs::create_dir_all(config::config_file().parent().unwrap()).unwrap();
    std::fs::write(config::config_file(), json!({"_view_prefs": {"show_trash": false}}).to_string()).unwrap();
}

fn fake(bin: &Path, name: &str, body: &str) {
    let path = bin.join(name);
    std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[derive(Default)]
struct Fixture {
    areas: RefCell<HashMap<String, Rect>>,
    known: RefCell<Option<Areas>>,
}

impl WorkareaSource for Fixture {
    fn rectangle(&self, name: Option<&str>, geometry: Rect) -> Rect {
        name.and_then(|n| self.areas.borrow().get(n).copied()).unwrap_or(geometry)
    }
    fn known(&self) -> Areas {
        self.known.borrow().clone().unwrap_or_default()
    }
}

struct Env {
    root: PathBuf,
    bin: PathBuf,
    notes: Rc<RefCell<Vec<(String, String)>>>,
}

fn monitors_sorted() -> Vec<gdk::Monitor> {
    let mut list = tessel_shell::monitors::monitor_list(&gdk::Display::default().unwrap());
    list.sort_by_key(|m| m.geometry().x());
    list
}

fn geometry(monitor: &gdk::Monitor) -> Rect {
    let g = monitor.geometry();
    (g.x() as i64, g.y() as i64, g.width() as i64, g.height() as i64)
}

fn check_icons(views: &[Rc<DesktopView>], fixture: &Fixture) {
    settle(0.1);
    let saved = positions();
    let mut seen = std::collections::BTreeSet::new();
    for view in views {
        let full = geometry(&view.monitor);
        let workarea = fixture.rectangle(view.connector().as_deref(), full);
        for name in view.item_names() {
            assert!(seen.insert(name.clone()), "{name} shown twice");
            let point = point_of(&saved[&name]).unwrap();
            assert!(contains(workarea, point), "{name} {point:?} outside {workarea:?}");
            let (lx, ly) = view.item_point(&name).unwrap();
            assert_eq!((lx + view.origin.0, ly + view.origin.1), point, "{name}");
        }
    }
    let files: std::collections::BTreeSet<String> = std::fs::read_dir(desktop()).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    assert_eq!(seen, files);
}

// ------------------------------------------------------------ layer shell

fn layer_surfaces_and_workareas(env: &Env, app: &gtk::Application) {
    reset_desktop(&["obscured.txt", "clear.txt", "second.txt"]);
    let desktops = Desktops::new(app);
    let fixture = Rc::new(Fixture::default());
    desktops.set_workarea_source(Some(fixture.clone()));
    desktops.start();
    assert!(desktops.started());
    let count = desktops.views.borrow().len();
    desktops.start();
    assert_eq!(desktops.views.borrow().len(), count, "activate is idempotent");
    let monitors = monitors_sorted();
    assert_eq!(monitors.len(), 2, "run with WLR_HEADLESS_OUTPUTS=2");
    settle(0.3);
    let views: Vec<Rc<DesktopView>> = monitors.iter().map(|m| desktops.monitor_desktop(&m.connector().unwrap()).unwrap()).collect();
    for (view, monitor) in views.iter().zip(&monitors) {
        let conn = monitor.connector().unwrap();
        let w = &view.window;
        assert!(w.is_layer_window());
        assert_eq!(w.layer(), Layer::Background);
        for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
            assert!(w.is_anchor(edge));
        }
        assert_eq!(w.exclusive_zone(), -1);
        assert_eq!(w.keyboard_mode(), KeyboardMode::OnDemand);
        assert_eq!(w.namespace().unwrap(), format!("desktop-grid-{conn}"));
        assert_eq!(w.widget_name(), format!("desktop-grid-win-{conn}"));
        assert!(w.has_css_class("tessel-shell-desktop"));
        // With no wallpapers.json entry the screen shows the default picture
        // when one is installed (the distribution's list, e.g. Nobara
        // Hexfield on the host), which names the overlay for its color.
        let g = monitor.geometry();
        let overlay = match tessel_core::wallpaper::default_wallpaper(Some((g.width(), g.height()))) {
            Some(_) => format!("overlay-bg-{conn}"),
            None => "main-overlay".to_owned(),
        };
        assert_eq!(view.overlay.widget_name(), overlay);
        assert!(view.grid.has_css_class("desktop-grid"));
        assert!(!view.background.can_target() && !view.ghost_layer.can_target());
        assert_eq!(w.monitor().unwrap(), *monitor);
        assert!(wait_until(|| (w.width(), w.height()) == (g.width(), g.height()), 3.0), "surface spans the physical monitor");
    }

    // --- test_desktop_workarea, step by step.
    let first = geometry(&monitors[0]);
    let second = geometry(&monitors[1]);
    let (x, y, width, height) = first;
    let baseline = json!({"clear.txt": [x + 256, y + 256], "second.txt": [second.0 + 128, second.1 + 128]});
    let connector = monitors[0].connector().unwrap().to_string();
    for (edge, area, obscured) in [
        ("top", (x, y + 52, width, height - 52), [x, y]),
        ("bottom", (x, y, width, height - 52), [x, y + height - 128]),
        ("left", (x + 52, y, width - 52, height), [x, y]),
        ("right", (x, y, width - 52, height), [x + width - 128, y]),
    ] {
        fixture.areas.borrow_mut().insert(connector.clone(), area);
        let mut value = baseline.clone();
        value["obscured.txt"] = json!(obscured);
        write_positions(value);
        desktops.workareas_changed();
        check_icons(&views, &fixture);
        assert_eq!(positions()["clear.txt"], baseline["clear.txt"], "{edge}");
        assert_eq!(positions()["second.txt"], baseline["second.txt"], "{edge}");
    }
    fixture.areas.borrow_mut().insert(connector.clone(), (x, y + 40, width, height - 40));
    let mut value = baseline.clone();
    value["obscured.txt"] = json!([x, y + 40]);
    write_positions(value);
    desktops.workareas_changed();
    fixture.areas.borrow_mut().insert(connector.clone(), (x, y + 52, width, height - 52));
    desktops.workareas_changed();
    assert_eq!(positions()["obscured.txt"], json!([x + M, y + 52 + M]));
    assert_eq!(positions()["second.txt"], baseline["second.txt"]);

    std::fs::write(desktop().join("new.txt"), "new file").unwrap();
    desktops.workareas_changed();
    check_icons(&views, &fixture);
    desktops.sort_all_by_name();
    check_icons(&views, &fixture);
    assert_eq!(positions()["clear.txt"], json!([x + M, y + 52 + M]));

    // A bar changing edges carries the whole arrangement on that monitor.
    let area = fixture.areas.borrow()[&connector];
    fixture.known.replace(Some([(connector.clone(), (first, area))].into()));
    desktops.workareas_changed();
    let before = positions();
    fixture.areas.borrow_mut().insert(connector.clone(), (x + 70, y, width - 70, height));
    fixture.known.replace(Some([(connector.clone(), (first, (x + 70, y, width - 70, height)))].into()));
    desktops.workareas_changed();
    let after = positions();
    for (name, value) in &before {
        let (px, py) = point_of(value).unwrap();
        let moved = tessel_shell::desktop::icon_layout::contains_sized(first, (px, py), (1, 1));
        assert_eq!(point_of(&after[name]).unwrap(), if moved { (px + 70, py - 52) } else { (px, py) }, "{name}");
    }
    check_icons(&views, &fixture);
    fixture.known.replace(None);

    // A drop on the second output is saved in global space and clamped with
    // that output's own reservation (the target comes from the unsnapped point).
    let (sx, sy, sw, sh) = second;
    let second_conn = monitors[1].connector().unwrap().to_string();
    fixture.areas.borrow_mut().insert(second_conn.clone(), (sx + 64, sy, sw - 64, sh));
    let source = &views[0];
    let (gx, gy) = point_of(&positions()["new.txt"]).unwrap();
    source.set_drag_state(false, vec![("new.txt".into(), (gx - source.origin.0, gy - source.origin.1))], (sx + 10 - gx, sy + 145 - gy));
    source.drag_end(&desktop().join("new.txt").to_string_lossy());
    check_icons(&views, &fixture);
    assert_eq!(positions()["new.txt"], json!([sx + 64 + M, sy + 128 + M]));
    assert!(source.item("new.txt").is_none());
    assert!(views[1].item("new.txt").is_some());
    views[1].save_icon_position("new.txt", -500, 99999);
    // Clamped into the grid's whole cells: the last row (#132).
    assert_eq!(positions()["new.txt"], json!([sx + 64 + M, sy + M + ((sh - 2 * M).div_euclid(128) - 1) * 128]));
    // Snapping past the edge lands on the last whole row, not between rows (#32).
    assert_eq!(views[1].snap_to_grid(-500, 99999), (64 + M, M + ((sh - 2 * M).div_euclid(128) - 1) * 128));
    desktops.workareas_changed();
    check_icons(&views, &fixture);
    assert!(views[1].item("new.txt").is_some());

    // Removing the dock reservation preserves valid placements.
    let saved = positions();
    fixture.areas.borrow_mut().clear();
    desktops.workareas_changed();
    assert_eq!(positions(), saved);
    check_icons(&views, &fixture);

    wallpapers_and_mpvpaper(env, &desktops, &monitors);
    desktops.shutdown();
    assert!(desktops.views.borrow().is_empty());
    settle(0.1);
}

// ---------------------------------------------------------- wallpaper

fn write_png(path: &Path) {
    let (w, h) = (160usize, 120usize);
    let mut data = Vec::with_capacity(w * h * 4);
    for _ in 0..w * h {
        data.extend_from_slice(&[0x33, 0x44, 0x55, 0xff]);
    }
    let texture = gdk::MemoryTexture::new(w as i32, h as i32, gdk::MemoryFormat::R8g8b8a8, &glib::Bytes::from_owned(data), w * 4);
    texture.save_to_png(path).unwrap();
}

/// RGB of one pixel of the private outputs (grim).
fn screen_pixel((x, y): (i32, i32)) -> [u8; 3] {
    let data = std::process::Command::new("grim").args(["-t", "ppm", "-g", &format!("{x},{y} 1x1"), "-"]).output()
        .map(|o| o.stdout).unwrap_or_default();
    let n = data.len();
    if n < 3 { [0, 0, 0] } else { [data[n - 3], data[n - 2], data[n - 1]] }
}

fn wallpapers_and_mpvpaper(env: &Env, desktops: &Rc<Desktops>, monitors: &[gdk::Monitor]) {
    let conn = monitors[0].connector().unwrap().to_string();
    let png = env.root.join("wallpaper.png");
    write_png(&png);
    // Merge-write keeps _view_prefs and unknown keys; colours in GDK form.
    std::fs::create_dir_all(config::config_file().parent().unwrap()).unwrap();
    std::fs::write(config::config_file(), json!({"_view_prefs": {"hide_icons": false, "show_hidden": false}, "unknown": {"x": 1}}).to_string()).unwrap();
    let rgba = gdk::RGBA::parse("#102030").unwrap();
    desktops.apply_wallpaper_to_keys(&[conn.clone()], Some(png.to_str().unwrap()), "Fill", &rgba);
    let text = std::fs::read_to_string(config::config_file()).unwrap();
    assert_eq!(text, format!("{{\n  \"_view_prefs\": {{\n    \"hide_icons\": false,\n    \"show_hidden\": false\n  }},\n  \"unknown\": {{\n    \"x\": 1\n  }},\n  \"{conn}\": {{\n    \"file_path\": \"{}\",\n    \"mode\": \"Fill\",\n    \"color\": \"rgb(16,32,48)\"\n  }}\n}}", png.display()));
    let view = desktops.monitor_desktop(&conn).unwrap();
    assert_eq!(view.overlay.widget_name(), format!("overlay-bg-{conn}"));
    let paintable = desktops.wallpaper_paintable(&conn).expect("still image shown");
    assert_eq!(desktops.wallpaper_color(&conn).unwrap().to_str(), "rgb(16,32,48)");
    assert_eq!(view.background.content_fit(), gtk::ContentFit::Cover);
    // Same file on the second monitor shares the texture (one decode).
    let conn2 = monitors[1].connector().unwrap().to_string();
    desktops.apply_wallpaper_to_keys(&[conn2.clone()], Some(png.to_str().unwrap()), "Fit", &gdk::RGBA::parse("rgba(1,2,3,0.5)").unwrap());
    assert_eq!(desktops.wallpaper_paintable(&conn2).unwrap(), paintable);
    let view2 = desktops.monitor_desktop(&conn2).unwrap();
    assert_eq!(view2.background.content_fit(), gtk::ContentFit::Contain);
    assert_eq!(view2.background.halign(), gtk::Align::Center);
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(config::config_file()).unwrap()).unwrap();
    assert_eq!(saved[&conn2]["color"], "rgba(1,2,3,0.5)");
    // Color Only persists file_path null and clears the picture.
    desktops.apply_wallpaper_to_keys(&[conn2.clone()], Some(png.to_str().unwrap()), "Color Only", &rgba);
    assert!(desktops.wallpaper_paintable(&conn2).is_none());
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(config::config_file()).unwrap()).unwrap();
    assert_eq!(saved[&conn2]["file_path"], Value::Null);
    assert_eq!(saved["_view_prefs"], json!({"hide_icons": false, "show_hidden": false}));

    // Video: mpvpaper (FAKE) with the exact argv, then the layer bounce.
    let log = env.root.join("mpvpaper.log");
    fake(&env.bin, "mpvpaper", &format!("for a in \"$@\"; do printf '%s\\n' \"$a\"; done > '{}'\nexec sleep 30", log.display()));
    let before = desktops.layer_bounces.get();
    desktops.apply_wallpaper_to_keys(&[conn.clone()], Some("/videos/loop.webm"), "Fit", &rgba);
    assert!(desktops.wallpaper_paintable(&conn).is_none());
    // #118: mpvpaper can create its surface seconds after it starts, so the
    // raises go on well past the first few hundred milliseconds.
    assert!(wait_until(|| desktops.layer_bounces.get() == before + 3, 2.0), "idle, +120 ms and +300 ms bounces");
    let expected = before + 1 + tessel_shell::desktop::VIDEO_RAISE_DELAYS_MS.len() as u32;
    assert!(*tessel_shell::desktop::VIDEO_RAISE_DELAYS_MS.last().unwrap() >= 10_000);
    assert!(wait_until(|| desktops.layer_bounces.get() == expected, 12.0), "raises continue until 10 s after the start");
    settle(0.05);
    assert_eq!(view.window.layer(), Layer::Background, "the bounce ends on BACKGROUND");
    assert!(wait_until(|| log.exists(), 3.0));
    assert!(wait_until(|| std::fs::read_to_string(&log).unwrap().lines().count() == 6, 3.0));
    assert_eq!(std::fs::read_to_string(&log).unwrap(), format!("-l\nbackground\n-o\nno-audio osc=no cursor-autohide=no keep-open=yes loop-file=inf loop-playlist=inf keepaspect=yes\n{conn}\n/videos/loop.webm\n"));
    let pid = desktops.mpv.borrow_mut().running(&conn).expect("player running");
    // #36: over a video the desktop surface is see-through (no window or
    // solid colour background), so the player's own background-layer surface
    // shows under the icons. A green layer window stands in for mpvpaper's.
    assert!(view.window.has_css_class(view::VIDEO_CLASS), "video class on the desktop window");
    let geometry = monitors[0].geometry();
    let probe = (geometry.x() + geometry.width() - 40, geometry.y() + geometry.height() - 40);
    let player = gtk::Window::new();
    player.init_layer_shell();
    player.set_layer(Layer::Background);
    player.set_monitor(Some(&monitors[0]));
    player.set_namespace(Some("mpvpaper"));
    player.set_exclusive_zone(-1);
    for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
        player.set_anchor(edge, true);
    }
    let green = gtk::CssProvider::new();
    green.load_from_string("window.fake-player { background: rgb(0, 200, 0); }");
    gtk::style_context_add_provider_for_display(&gdk::Display::default().unwrap(), &green, 900);
    player.add_css_class("fake-player");
    player.present();
    settle(0.3);
    desktops.raise_grids_over_wallpaper();
    settle(0.5);
    assert_eq!(view.window.layer(), Layer::Background);
    assert_eq!(screen_pixel(probe), [0, 200, 0], "the video shows through the desktop surface");
    // Back to a still image stops the player.
    desktops.apply_wallpaper_to_keys(&[conn.clone()], Some(png.to_str().unwrap()), "Fill", &rgba);
    assert!(!view.window.has_css_class(view::VIDEO_CLASS), "an image takes the video class away");
    settle(0.3);
    assert_ne!(screen_pixel(probe), [0, 200, 0], "the image covers what is below again");
    player.destroy();
    assert!(desktops.mpv.borrow_mut().running(&conn).is_none());
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
    assert!(stat.is_empty() || stat.contains(") Z "), "player stopped");
    // Missing mpvpaper notifies.
    // (PATH limited to the fake bin dir: the real /usr/bin/mpvpaper must never run.)
    std::fs::remove_file(env.bin.join("mpvpaper")).unwrap();
    let saved_path = std::env::var("PATH").unwrap();
    std::env::set_var("PATH", &env.bin);
    env.notes.borrow_mut().clear();
    desktops.apply_wallpaper_to_keys(&[conn.clone()], Some("/videos/loop.mp4"), "Fill", &rgba);
    std::env::set_var("PATH", saved_path);
    assert!(desktops.mpv.borrow_mut().running(&conn).is_none());
    assert!(env.notes.borrow().iter().any(|(s, b)| s == "Could not play the video wallpaper" && b.contains("mpvpaper")));
}

// -------------------------------------------------------------- visibility

fn visibility(app: &gtk::Application) {
    reset_desktop(&["left.txt", "right.txt", ".secret.txt"]);
    let before: Vec<(String, Vec<u8>)> = std::fs::read_dir(desktop()).unwrap().map(|e| e.unwrap()).map(|e| (e.file_name().to_string_lossy().into_owned(), std::fs::read(e.path()).unwrap())).collect();
    std::fs::create_dir_all(config::config_file().parent().unwrap()).unwrap();
    std::fs::write(config::config_file(), json!({"HEADLESS-9": {"file_path": null, "mode": "Color Only", "color": "rgb(0,0,0)"}, "_view_prefs": {"hide_icons": true, "show_hidden": false, "show_trash": false}}).to_string()).unwrap();
    let inner = DesktopsInner::new(app);
    let monitors = monitors_sorted();
    let mut views = Vec::new();
    let mut saved = Map::new();
    for (monitor, name) in monitors.iter().zip(["left.txt", "right.txt"]) {
        let g = geometry(monitor);
        saved.insert(name.into(), json!([g.0 + 128, g.1 + 128]));
        let view = inner.make_view(monitor, (g.0, g.1), false);
        view.is_grid.set(true);
        inner.register_grid(&monitor.connector().unwrap(), &view);
        views.push(view);
    }
    write_positions(Value::Object(saved));
    for view in &views {
        view.load_view_prefs();
        view.load_icons();
        assert!(view.item_names().is_empty());
        assert_eq!(view.act_hide_icons.state().unwrap().get::<bool>(), Some(true));
    }
    views[0].act_hide_icons.activate(None);
    assert_eq!(views[0].item_names(), ["left.txt"]);
    assert_eq!(views[1].item_names(), ["right.txt"]);
    for view in &views {
        assert!(!view.hide_icons_enabled() && !view.show_hidden());
        assert_eq!(view.act_hide_icons.state().unwrap().get::<bool>(), Some(false));
        assert!(view.items.borrow().iter().all(|i| i.widget.get_visible()));
        view.set_selected_names(view.item_names());
    }
    let cfg: Value = serde_json::from_str(&std::fs::read_to_string(config::config_file()).unwrap()).unwrap();
    assert_eq!(cfg["_view_prefs"]["hide_icons"], false);
    assert_eq!(cfg["HEADLESS-9"]["mode"], "Color Only", "other keys survive");

    views[1].act_hide_icons.activate(None);
    for view in &views {
        assert_eq!(view.act_hide_icons.state().unwrap().get::<bool>(), Some(true));
        assert!(view.selected_names().is_empty());
        assert!(view.items.borrow().iter().all(|i| !i.widget.get_visible()));
    }
    let after: Vec<(String, Vec<u8>)> = std::fs::read_dir(desktop()).unwrap().map(|e| e.unwrap()).map(|e| (e.file_name().to_string_lossy().into_owned(), std::fs::read(e.path()).unwrap())).collect();
    assert_eq!(before.len(), after.len());

    std::fs::remove_file(desktop().join("left.txt")).unwrap();
    std::fs::write(desktop().join("new.txt"), "new").unwrap();
    for view in &views {
        view.load_icons();
    }
    views[0].act_hide_icons.activate(None);
    let shown: std::collections::BTreeSet<String> = views.iter().flat_map(|v| v.item_names()).collect();
    assert_eq!(shown, ["new.txt".to_string(), "right.txt".into()].into());
    for view in &views {
        assert!(!view.show_hidden());
        assert_eq!(view.act_show_hidden.state().unwrap().get::<bool>(), Some(false));
    }
    views[1].act_show_hidden.activate(None);
    for view in &views {
        assert!(view.show_hidden());
        assert_eq!(view.act_show_hidden.state().unwrap().get::<bool>(), Some(true));
    }
    views[0].act_hide_icons.activate(None);
    views[1].act_hide_icons.activate(None);
    let shown: std::collections::BTreeSet<String> = views.iter().flat_map(|v| v.item_names()).collect();
    assert_eq!(shown, ["new.txt".to_string(), "right.txt".into(), ".secret.txt".into()].into());
    let cfg: Value = serde_json::from_str(&std::fs::read_to_string(config::config_file()).unwrap()).unwrap();
    assert_eq!(cfg["_view_prefs"], json!({"hide_icons": false, "show_hidden": true, "show_trash": false}));
    // The `desktop-icons` request (a desktop layout): every monitor, saved, Show Hidden kept.
    inner.set_icons_shown(false).unwrap();
    for view in &views {
        assert!(view.hide_icons_enabled());
        assert_eq!(view.act_hide_icons.state().unwrap().get::<bool>(), Some(true));
    }
    let cfg: Value = serde_json::from_str(&std::fs::read_to_string(config::config_file()).unwrap()).unwrap();
    assert_eq!(cfg["_view_prefs"], json!({"hide_icons": true, "show_hidden": true, "show_trash": false}));
    inner.set_icons_shown(true).unwrap();
    inner.set_icons_shown(true).unwrap();
    assert!(views.iter().all(|view| !view.hide_icons_enabled()));
    let cfg: Value = serde_json::from_str(&std::fs::read_to_string(config::config_file()).unwrap()).unwrap();
    assert_eq!(cfg["_view_prefs"], json!({"hide_icons": false, "show_hidden": true, "show_trash": false}));
    // Ctrl+H is the window's own shortcut for the same action.
    assert!(views[0].actions.lookup_action("toggle_show_hidden").is_some());
    inner.shutdown();
}

// -------------------------------------------------------------- efficiency

fn efficiency(env: &Env, app: &gtk::Application) {
    let names: Vec<String> = (0..12).map(|i| format!("file-{i:02}.txt")).collect();
    reset_desktop(&[]);
    for name in &names {
        std::fs::write(desktop().join(name), "example").unwrap();
    }
    let inner = DesktopsInner::new(app);
    let monitor = monitors_sorted()[0].clone();
    let view = inner.make_view(&monitor, (0, 0), false);
    view.is_grid.set(true);
    inner.register_grid(&monitor.connector().unwrap(), &view);
    view.load_icons();
    assert_eq!(view.item_names().len(), 12);

    // Unchanged refresh: same widgets, same selection, positions not rewritten.
    let items: Vec<_> = view.items.borrow().clone();
    view.set_selected_names(["file-00.txt".to_string()]);
    let before = std::fs::metadata(config::icon_store_file()).unwrap().modified().unwrap();
    std::thread::sleep(Duration::from_millis(20));
    for _ in 0..100 {
        view.load_icons();
    }
    assert!(view.items.borrow().iter().zip(&items).all(|(a, b)| Rc::ptr_eq(a, b)));
    assert_eq!(view.selected_names(), ["file-00.txt".to_string()].into());
    assert!(view.item("file-00.txt").unwrap().highlight.has_css_class("selected"));
    assert_eq!(std::fs::metadata(config::icon_store_file()).unwrap().modified().unwrap(), before);

    // Removed or changed icons are released; others survive.
    let old0 = Rc::downgrade(&view.item("file-00.txt").unwrap());
    let old1 = view.item("file-01.txt").unwrap();
    let unchanged = view.item("file-02.txt").unwrap();
    std::fs::remove_file(desktop().join("file-00.txt")).unwrap();
    std::fs::write(desktop().join("file-01.txt"), "different contents").unwrap();
    drop(items);
    view.load_icons();
    assert!(old0.upgrade().is_none(), "removed item released");
    assert!(old1.widget.parent().is_none(), "changed item's widget removed");
    assert!(!Rc::ptr_eq(&old1, &view.item("file-01.txt").unwrap()));
    drop(old1);
    assert!(Rc::ptr_eq(&unchanged, &view.item("file-02.txt").unwrap()));
    assert!(view.item("file-00.txt").is_none());

    // Event bursts coalesce and the refresh waits for the drag.
    view.set_dragging(true);
    std::fs::write(desktop().join("burst.txt"), "x").unwrap();
    for _ in 0..100 {
        view.desktop_changed(gio::FileMonitorEvent::Created);
    }
    settle(0.15);
    assert!(view.item("burst.txt").is_none(), "no reload during the drag");
    assert!(inner.refresh_pending());
    view.set_dragging(false);
    settle(0.15);
    assert!(view.item("burst.txt").is_some());
    assert!(!inner.refresh_pending());
    // Rubber band defers the same way.
    view.set_rubber_drag_active(true);
    std::fs::write(desktop().join("band.txt"), "x").unwrap();
    view.desktop_changed(gio::FileMonitorEvent::Created);
    settle(0.15);
    assert!(view.item("band.txt").is_none());
    view.set_rubber_drag_active(false);
    settle(0.15);
    assert!(view.item("band.txt").is_some());

    // Paste and drop share the async conflict prompt and the worker copy.
    let prompts: Rc<RefCell<Vec<ConfirmRequest>>> = Rc::default();
    let p = prompts.clone();
    view.confirm_hook.replace(Some(Rc::new(move |r| p.borrow_mut().push(r))));
    let source = env.root.join("src");
    let _ = std::fs::remove_dir_all(&source);
    std::fs::create_dir_all(&source).unwrap();
    std::fs::write(source.join("file-03.txt"), "pasted").unwrap();
    std::fs::write(source.join("new.txt"), "new").unwrap();
    let uris: Vec<String> = ["file-03.txt", "new.txt"].iter().map(|n| gio::File::for_path(source.join(n)).uri().to_string()).collect();
    view.do_paste_from_bytes(&format!("copy\n{}", uris.join("\n")), "x-special/gnome-copied-files");
    assert!(prompts.borrow().is_empty(), "asking never runs a nested loop");
    assert!(wait_until(|| !prompts.borrow().is_empty(), 5.0));
    let first = prompts.borrow()[0].clone();
    assert!(first.title.contains("file-03.txt"));
    assert_eq!(first.buttons, ["Skip", "Keep Both", "Replace"]);
    assert!(first.check_label.is_none() && first.on_dismiss);
    assert!(!desktop().join("new.txt").exists());
    (first.callback)(Some(1), false);
    assert!(wait_until(|| desktop().join("file-03 (1).txt").exists() && desktop().join("new.txt").exists() && view.transfer.borrow().is_none(), 5.0));
    assert_eq!(std::fs::read_to_string(desktop().join("file-03.txt")).unwrap(), "example");
    let saved = positions();
    assert!(saved.contains_key("file-03 (1).txt") && saved.contains_key("new.txt"));
    std::fs::write(source.join("dropped.txt"), "d").unwrap();
    view.set_dropped_files(vec![gio::File::for_path(source.join("dropped.txt"))]);
    view.handle_drop("move");
    assert!(wait_until(|| desktop().join("dropped.txt").exists() && !source.join("dropped.txt").exists(), 5.0), "drop → move");

    // Several conflicts offer apply-to-all; failures show a dialog.
    prompts.borrow_mut().clear();
    for name in ["file-04.txt", "file-05.txt", "file-06.txt"] {
        std::fs::write(source.join(name), "replacement").unwrap();
    }
    view.start_file_transfer(["file-04.txt", "file-05.txt", "file-06.txt"].iter().map(|n| gio::File::for_path(source.join(n))).collect(), "cut", None);
    assert!(wait_until(|| !prompts.borrow().is_empty(), 5.0));
    let first = prompts.borrow()[0].clone();
    assert!(first.check_label.as_deref().unwrap().contains('3'));
    (first.callback)(Some(2), true);
    assert!(wait_until(|| !source.join("file-06.txt").exists() && view.transfer.borrow().is_none(), 5.0));
    assert_eq!(prompts.borrow().len(), 1);
    assert_eq!(std::fs::read_to_string(desktop().join("file-05.txt")).unwrap(), "replacement");
    view.start_file_transfer(vec![gio::File::for_path(source.join("gone.txt"))], "copy", None);
    assert!(wait_until(|| prompts.borrow().len() == 2, 5.0));
    assert_eq!(prompts.borrow()[1].title, "Could not copy 'gone.txt'");
    assert_eq!(prompts.borrow()[1].buttons, ["Close"]);

    // Progress toast cancels and is removed.
    let cancelled = Rc::new(RefCell::new(false));
    let c = cancelled.clone();
    let (row, _, _) = view.add_transfer_row("Copying", Rc::new(move || *c.borrow_mut() = true));
    assert!(view.transfer_toast.borrow().is_some());
    let button = row.last_child().unwrap().downcast::<gtk::Button>().unwrap();
    button.emit_clicked();
    assert!(*cancelled.borrow());
    assert!(!button.is_sensitive());
    view.remove_transfer_row(&row);
    assert!(view.transfer_toast.borrow().is_none());

    // Browser lookup is async; failures notify.
    fake(&env.bin, "xdg-settings", "echo firefox-not-installed.desktop");
    prompts.borrow_mut().clear();
    view.launch_web_browser();
    assert!(prompts.borrow().is_empty(), "lookup is asynchronous");
    assert!(wait_until(|| !prompts.borrow().is_empty(), 5.0));
    assert_eq!(prompts.borrow()[0].title, "Could not open application");
    assert_eq!(prompts.borrow()[0].body, "That application is no longer installed.");
    fake(&env.bin, "xdg-settings", "exit 0");
    env.notes.borrow_mut().clear();
    view.launch_web_browser();
    assert!(wait_until(|| !env.notes.borrow().is_empty(), 5.0));
    assert_eq!(env.notes.borrow()[0].0, "Could not open the web browser");

    // Trash and monitor changes are signal-driven.
    let watcher = inner.trash_watcher();
    let grid = inner.make_view(&monitor, (0, 0), true);
    let id = grid.trash_listener().unwrap();
    assert!(watcher.has_listener(id));
    grid.destroy();
    assert!(!watcher.has_listener(id));
    inner.monitor_snapshot.replace(inner.snapshot_monitors());
    inner.watch_monitors();
    assert!(inner.geometry_watch_count() > 0);
    let rebuilt = Rc::new(RefCell::new(0));
    let r = rebuilt.clone();
    inner.rebuild_hook.replace(Some(Rc::new(move || *r.borrow_mut() += 1)));
    for _ in 0..5 {
        inner.monitors_changed();
    }
    assert!(inner.monitor_check_pending());
    settle(0.35);
    assert!(!inner.monitor_check_pending());
    assert_eq!(*rebuilt.borrow(), 0, "unchanged topology never rebuilds");
    inner.unwatch_monitors();
    assert_eq!(inner.geometry_watch_count(), 0);

    // A screen with no entry in wallpapers.json shows the default picture; an
    // entry, even one with no picture, is a choice and is left alone.
    let conn = monitor.connector().unwrap().to_string();
    let saved_config = std::fs::read(config::config_file()).ok();
    let slate_png = tessel_core::wallpaper::default_dir().join("slate-3840x2160.png");
    std::fs::create_dir_all(slate_png.parent().unwrap()).unwrap();
    write_png(&slate_png);
    // The distribution's default (e.g. Nobara Hexfield) when its list names an
    // installed one, else the Slate render made for the screen.
    let geometry = monitor.geometry();
    let default_png = tessel_core::wallpaper::default_wallpaper(Some((geometry.width(), geometry.height()))).unwrap();
    std::fs::create_dir_all(config::config_file().parent().unwrap()).unwrap();
    std::fs::write(config::config_file(), "{}").unwrap();
    view.load_saved_wallpaper();
    let (default_texture, _) = inner.wallpaper_texture(default_png.to_str().unwrap()).unwrap();
    assert_eq!(view.background.paintable().as_ref(), Some(default_texture.upcast_ref::<gdk::Paintable>()), "the default wallpaper is shown");
    assert_eq!(view.wallpaper_signature.borrow().as_ref().map(|key| key.0.clone()), Some(default_png.clone()));
    std::fs::write(config::config_file(), json!({conn: {"file_path": null, "mode": "Color Only", "color": "rgb(16,32,48)"}}).to_string()).unwrap();
    view.load_saved_wallpaper();
    assert!(view.background.paintable().is_none(), "a plain color is not replaced by the default");
    drop(default_texture);
    match saved_config {
        Some(bytes) => std::fs::write(config::config_file(), bytes).unwrap(),
        None => { let _ = std::fs::remove_file(config::config_file()); }
    }
    // Only the Slate written above: the default may be a system folder.
    let _ = std::fs::remove_file(&slate_png);

    // The wallpaper texture is shared across views and released on destroy.
    let png = env.root.join("wall2.png");
    write_png(&png);
    let rgba = gdk::RGBA::parse("#000000").unwrap();
    view.set_monitor_wallpaper(&monitor, Some(png.to_str().unwrap()), Some("Fill"), &rgba);
    let other = inner.make_view(&monitor, (0, 0), false);
    other.set_monitor_wallpaper(&monitor, Some(png.to_str().unwrap()), Some("Fill"), &rgba);
    let texture = view.background.paintable().unwrap();
    assert_eq!(Some(&texture), other.background.paintable().as_ref());
    let provider = view.wallpaper_provider.borrow().clone().unwrap();
    view.set_monitor_wallpaper(&monitor, Some(png.to_str().unwrap()), Some("Fit"), &rgba);
    assert_eq!(view.background.paintable().as_ref(), Some(&texture));
    assert_eq!(view.wallpaper_provider.borrow().as_ref(), Some(&provider), "one provider per view");
    let weak = texture.downgrade();
    drop(texture);
    let background = view.background.clone();
    view.destroy();
    other.destroy();
    assert!(background.paintable().is_none());
    settle(0.05);
    assert!(weak.upgrade().is_none(), "texture released");
    assert_eq!(inner.textures.borrow_mut().len(), 0);
    assert!(view.style_providers.borrow().is_empty());
    inner.shutdown();
}

// ------------------------------------------------- menus, keys, rename, sort

fn interaction(env: &Env, app: &gtk::Application) {
    reset_desktop(&["a.txt", "b.txt", "c.txt"]);
    std::fs::write(desktop().join("computer.desktop"), "[Desktop Entry]\nType=Application\nName=Computer\nExec=true\n").unwrap();
    std::fs::write(desktop().join("trash-can.desktop"), "[Desktop Entry]\nType=Link\nName=Trash\nURL=trash:///\n").unwrap();
    std::fs::write(desktop().join("app.desktop"), "[Desktop Entry]\nType=Application\nName=Old Name\nExec=true\n").unwrap();
    let inner = DesktopsInner::new(app);
    let monitor = monitors_sorted()[0].clone();
    let g = geometry(&monitor);
    let view = inner.make_view(&monitor, (g.0, g.1), false);
    view.is_grid.set(true);
    inner.register_grid(&monitor.connector().unwrap(), &view);
    view.load_icons();
    assert_eq!(view.item_names().len(), 6);
    // Trash item: icon + label.
    let trash = view.item("trash-can.desktop").unwrap();
    assert!(trash.is_trash);
    assert_eq!(trash.label.text(), "Trash");
    assert_eq!(trash.image.icon_name().unwrap(), "user-trash");
    view.update_trash_status(3);
    assert_eq!(trash.label.text(), "Trash (3)");
    assert_eq!(trash.image.icon_name().unwrap(), "user-trash-full");
    assert_eq!(view.item("app.desktop").unwrap().label.text(), "Old Name");
    // Item widget tree and classes.
    let item = view.item("a.txt").unwrap();
    assert!(item.highlight.has_css_class("label-highlight") && item.label.has_css_class("desktop-label"));
    assert_eq!((item.label.lines(), item.label.max_width_chars()), (2, 14));
    assert_eq!(item.widget.size_request(), (128, 128));

    // Menus: four sections; Configure Displays only with tessel-displays.
    let model = menus::background_model(true, false);
    assert_eq!(menus::labels(&model), vec![
        vec!["Open Terminal", "Open File Manager", "Open Web Browser"],
        vec!["Hide Icons", "Show Trash", "Align to Grid", "Show Hidden", "Sort by", "Icon Size"],
        vec!["Cut", "Copy", "Paste", "Move to Trash"],
        vec!["System Monitor", "Settings", "Change Wallpaper", "Configure Displays"],
    ]);
    assert_eq!(menus::labels(&menus::background_model(false, false))[3], ["System Monitor", "Settings", "Change Wallpaper"]);
    // A second right-click opens at the pointer, not where the last menu opened.
    let overlay: gtk::Widget = view.overlay.clone().upcast();
    view.window.present();
    assert!(wait_until(|| overlay.width() > 10 && overlay.height() > 10, 5.0), "desktop view is laid out");
    view.set_menu_anchor(&overlay, 5, 5);
    menus::background_menu(&view);
    let popovers = || {
        let mut found = Vec::new();
        let mut child = overlay.first_child();
        while let Some(c) = child {
            if let Ok(p) = c.clone().downcast::<gtk::PopoverMenu>() {
                found.push(p);
            }
            child = c.next_sibling();
        }
        found
    };
    let menu = popovers().pop().expect("background menu is parented to the view");
    let (_, point) = menu.pointing_to();
    let (_, x, y, _) = view.state.borrow().last_menu_anchor.clone().unwrap();
    assert_ne!((point.x(), point.y()), (5, 5), "menu reused the previous menu's position");
    assert_eq!((point.x(), point.y()), (x, y), "a confirmation from this menu opens where it opened");
    menu.popdown();
    assert!(wait_until(|| popovers().is_empty(), 2.0));
    // Only the fakes count as installed, on PATH and as Tessel programs.
    let saved_path = std::env::var("PATH").unwrap();
    std::env::set_var("PATH", &env.bin);
    std::env::set_var("TESSEL_PROGRAM_DIR", &env.bin);
    assert!(!menus::has_display_settings());
    fake(&env.bin, "tessel-displays", "exit 0");
    assert!(menus::has_display_settings());
    std::env::set_var("PATH", saved_path);
    std::env::remove_var("TESSEL_PROGRAM_DIR");
    view.set_selected_names(["computer.desktop".to_string()]);
    let group = menus::background_actions(&view);
    for name in ["cut", "copy", "delete_item"] {
        assert!(!group.lookup_action(name).unwrap().is_enabled(), "{name} disabled for protected");
    }
    assert!(group.lookup_action("paste").unwrap().is_enabled());
    let (_, multi) = { view.set_selected_names(["computer.desktop".to_string(), "a.txt".into()]); menus::multi_actions(&view) };
    assert!(!multi.lookup_action("cut_items").unwrap().is_enabled());
    view.set_selected_names(["a.txt".to_string()]);
    assert!(menus::background_actions(&view).lookup_action("cut").unwrap().is_enabled());
    let (menu, group) = menus::item_actions(&view, &desktop().join("a.txt").to_string_lossy());
    assert_eq!(menus::labels(&menu), vec![vec!["Open", "Rename", "Cut", "Copy", "Move to Trash"]]);
    assert!(group.lookup_action("rename").unwrap().is_enabled());
    let (menu, _) = menus::item_actions(&view, &desktop().join("trash-can.desktop").to_string_lossy());
    assert_eq!(menus::labels(&menu), vec![vec!["Open", "Empty Trash"]]);
    let (_, group) = menus::item_actions(&view, &desktop().join("Computer.desktop").to_string_lossy());
    assert!(["rename", "cut", "copy", "delete"].iter().all(|a| !group.lookup_action(a).unwrap().is_enabled()));
    view.set_selected_names(["a.txt".to_string(), "b.txt".into()]);
    let (_, group) = menus::item_actions(&view, &desktop().join("a.txt").to_string_lossy());
    assert!(!group.lookup_action("rename").unwrap().is_enabled());

    // Keyboard: Esc clears; arrows move by cell; Shift extends; Delete asks.
    let none = gdk::ModifierType::empty();
    view.key_press(gdk::Key::Escape, none);
    assert!(view.selected_names().is_empty());
    view.key_press(gdk::Key::Down, none);
    let snapshot = view.grid_snapshot();
    let top_left = snapshot.iter().min_by_key(|(_, r, c)| (*r, *c)).unwrap().0.clone();
    assert_eq!(view.selected_names(), [top_left.clone()].into());
    view.key_press(gdk::Key::Down, none);
    assert_eq!(view.selected_names().len(), 1);
    assert_ne!(view.selected_names(), [top_left.clone()].into());
    view.key_press(gdk::Key::Down, gdk::ModifierType::SHIFT_MASK);
    assert_eq!(view.selected_names().len(), 2);
    view.key_press(gdk::Key::Up, gdk::ModifierType::SHIFT_MASK);
    assert_eq!(view.selected_names().len(), 1, "reverse shrinks");
    let prompts: Rc<RefCell<Vec<ConfirmRequest>>> = Rc::default();
    let p = prompts.clone();
    view.confirm_hook.replace(Some(Rc::new(move |r| p.borrow_mut().push(r))));
    view.key_press(gdk::Key::Delete, none);
    assert_eq!(prompts.borrow()[0].title, "Move to Trash");
    assert_eq!(prompts.borrow()[0].buttons, ["Cancel", "Move to Trash"]);
    (prompts.borrow()[0].callback.clone())(Some(0), false); // never touch any Trash

    // Clipboard: both GDK formats and wl-copy twice (FAKE wl-copy).
    let log = env.root.join("wl-copy.log");
    let _ = std::fs::remove_file(&log);
    fake(&env.bin, "wl-copy", &format!("printf '%s|' \"$@\" >> '{}'; echo >> '{}'", log.display(), log.display()));
    view.set_selected_names(["a.txt".to_string()]);
    assert!(view.key_press(gdk::Key::c, gdk::ModifierType::CONTROL_MASK));
    assert!(wait_until(|| std::fs::read_to_string(&log).map(|t| t.contains("-p|") && t.contains("gnome-copied-files")).unwrap_or(false), 3.0));
    let uri = format!("file://{}", desktop().join("a.txt").display());
    let text = std::fs::read_to_string(&log).unwrap();
    assert!(text.contains(&format!("-t|x-special/gnome-copied-files|copy\n{uri}|")), "{text}");
    assert!(text.contains(&format!("-p|-t|text/uri-list|{uri}|")), "{text}");
    let formats = WidgetExt::display(&view.window).clipboard().formats();
    assert!(formats.contain_mime_type("x-special/gnome-copied-files") && formats.contain_mime_type("text/uri-list"));
    std::fs::remove_file(&log).unwrap();
    view.set_selected_names(["computer.desktop".to_string()]);
    view.key_press(gdk::Key::x, gdk::ModifierType::CONTROL_MASK);
    settle(0.3);
    assert!(!log.exists(), "protected items are never cut/copied");
    // Paste the copied file: same-path copy keeps both.
    view.set_selected_names(["a.txt".to_string()]);
    view.multi_copy();
    settle(0.1);
    view.multi_paste();
    assert!(wait_until(|| desktop().join("a (1).txt").exists(), 5.0), "paste reads the clipboard asynchronously");

    // Double click: 350 ms / 8 px.
    let launched: Rc<RefCell<Vec<String>>> = Rc::default();
    let l = launched.clone();
    view.launch_hook.replace(Some(Rc::new(move |p| l.borrow_mut().push(p.to_owned()))));
    let path = desktop().join("b.txt").to_string_lossy().into_owned();
    assert!(!view.release_at(1000.0, (10, 10), &path));
    assert!(view.release_at(1300.0, (14, 14), &path));
    assert!(!view.release_at(1400.0, (14, 14), &path), "a triple click does not reopen");
    assert!(!view.release_at(2000.0, (14, 14), &path));
    assert!(!view.release_at(2400.0, (14, 14), &path), "outside 350 ms");
    assert!(!view.release_at(2500.0, (30, 14), &path), "moved more than 8 px");
    assert_eq!(*launched.borrow(), [path.clone()]);

    // Rename: .desktop edits Name=, invalid names are rejected, position reserved.
    let app_item = view.item("app.desktop").unwrap();
    view.on_rename_commit("  New Name ", &app_item);
    let content = std::fs::read_to_string(desktop().join("app.desktop")).unwrap();
    assert!(content.contains("Name=New Name") && desktop().join("app.desktop").exists());
    assert_eq!(app_item.label.text(), "New Name");
    env.notes.borrow_mut().clear();
    let c_item = view.item("c.txt").unwrap();
    view.on_rename_commit("x/y", &c_item);
    assert_eq!(env.notes.borrow()[0], ("Could not rename 'c.txt'".to_string(), "A name can't contain \"/\".".to_string()));
    assert_eq!(c_item.label.text(), "c.txt");
    for bad in [".", ".."] {
        view.on_rename_commit(bad, &c_item);
    }
    assert!(desktop().join("c.txt").exists());
    let old = positions()["c.txt"].clone();
    view.on_rename_commit("renamed.txt", &c_item);
    assert_eq!(positions()["renamed.txt"], old, "position reserved before the rename finishes");
    assert!(wait_until(|| desktop().join("renamed.txt").exists() && !desktop().join("c.txt").exists(), 3.0));
    settle(0.2);
    assert_eq!(point_of(&positions()["renamed.txt"]), point_of(&old));

    // Sort by type groups folders, desktop types, then extensions.
    std::fs::create_dir(desktop().join("Folder")).unwrap();
    std::fs::write(desktop().join("pic.png"), "").unwrap();
    std::fs::write(desktop().join("doc.pdf"), "").unwrap();
    std::fs::write(desktop().join("notes.md"), "").unwrap();
    std::fs::write(desktop().join("movie.mkv"), "").unwrap();
    std::fs::write(desktop().join("weird.bin"), "").unwrap();
    inner.sort_all_by_type();
    let order: Vec<String> = positions().keys().cloned().collect();
    assert_eq!(order, ["Folder", "app.desktop", "computer.desktop", "trash-can.desktop", "a (1).txt", "a.txt", "b.txt", "notes.md", "renamed.txt", "pic.png", "doc.pdf", "movie.mkv", "weird.bin"]);
    let regions = inner.icon_regions();
    assert_eq!(point_of(&positions()["Folder"]).unwrap(), (regions[0].1 .0, regions[0].1 .1));
    inner.sort_all_by_name();
    let order: Vec<String> = positions().keys().cloned().collect();
    // Display names without extension, lowercased: "a" < "a (1)".
    assert_eq!(&order[..3], ["a.txt", "a (1).txt", "b.txt"]);
    // Display names drive name sort: "New Name" (app.desktop) sorts under N.
    let n = order.iter().position(|n| n == "app.desktop").unwrap();
    let m = order.iter().position(|n| n == "movie.mkv").unwrap();
    assert!(m < n);

    // Wallpaper Settings window: per-monitor controls, Apply merges, Escape/close clear it.
    let conn = monitor.connector().unwrap().to_string();
    std::fs::write(config::config_file(), json!({&conn: {"file_path": "/x/old.png", "mode": "Center", "color": "rgb(1,2,3)"}, "_view_prefs": {"hide_icons": false, "show_hidden": false}}).to_string()).unwrap();
    tessel_shell::desktop::settings::show_wallpaper_manager(&view);
    let window = inner.wallpaper_window.borrow().clone().unwrap();
    assert!(window.window.has_css_class("tessel-shell-wallpaper-settings"));
    assert_eq!(window.window.title().unwrap(), "Wallpaper Settings");
    assert_eq!(window.window.default_size(), (620, 610));
    assert!(window.apply.has_css_class("suggested-action") && window.apply.is_sensitive());
    assert_eq!(window.controls.len(), 2);
    let entry = window.controls.iter().find(|c| c.key == conn).unwrap();
    assert_eq!(entry.mode.selected(), 3, "Center preselected");
    assert_eq!(entry.chooser.label().unwrap(), "old.png");
    assert_eq!(entry.color.rgba().to_str(), "rgb(1,2,3)");
    tessel_shell::desktop::settings::show_wallpaper_manager(&view);
    assert!(Rc::ptr_eq(&window, inner.wallpaper_window.borrow().as_ref().unwrap()), "presented, not duplicated");
    entry.mode.set_selected(5);
    tessel_shell::desktop::settings::apply_wallpaper_settings(&view);
    let cfg: Value = serde_json::from_str(&std::fs::read_to_string(config::config_file()).unwrap()).unwrap();
    assert_eq!(cfg[&conn], json!({"file_path": null, "mode": "Color Only", "color": "rgb(1,2,3)"}));
    assert_eq!(cfg["_view_prefs"], json!({"hide_icons": false, "show_hidden": false}));
    assert_eq!(entry.chooser.label().unwrap(), "Choose image or video…");
    window.window.close();
    settle(0.05);
    assert!(inner.wallpaper_window.borrow().is_none());
    inner.shutdown();
}

/// Issue #23: a click on "Portal 2" went to "Portal", whose name it begins with.
fn similar_names(app: &gtk::Application) {
    reset_desktop(&[]);
    for (file, name) in [("Portal.desktop", "Portal"), ("Portal 2.desktop", "Portal 2"), ("Portal 3.desktop", "Portal 3"),
                         ("first.desktop", "Twin"), ("second.desktop", "Twin")] {
        std::fs::write(desktop().join(file), format!("[Desktop Entry]\nType=Application\nName={name}\nExec=true\n")).unwrap();
    }
    let inner = DesktopsInner::new(app);
    let monitor = monitors_sorted()[0].clone();
    let g = geometry(&monitor);
    let view = inner.make_view(&monitor, (g.0, g.1), false);
    view.is_grid.set(true);
    inner.register_grid(&monitor.connector().unwrap(), &view);
    view.load_icons();
    // Mapped, as a desktop always is, so the item menus below really open
    // and can be closed again.
    view.window.present();
    assert_eq!(view.item_names().len(), 5);
    let gestures = |name: &str| -> Vec<gtk::GestureClick> {
        let item = view.item(name).unwrap();
        let controllers = item.widget.observe_controllers();
        (0..controllers.n_items()).filter_map(|i| controllers.item(i).and_then(|c| c.downcast::<gtk::GestureClick>().ok())).collect()
    };
    for name in ["Portal 3.desktop", "Portal 2.desktop", "Portal.desktop", "second.desktop", "first.desktop"] {
        for button in [1, 3] {
            view.clear_selection();
            let gesture = gestures(name).into_iter().find(|g| g.button() == button).expect("click gesture");
            gesture.emit_by_name::<()>("pressed", &[&1i32, &5.0f64, &5.0f64]);
            settle(0.05);
            assert_eq!(view.selected_names(), [name.to_string()].into(), "button {button} on {name}");
            // Close the item menu a right click opened, as interaction() does: a
            // menu still open (or popped up on an unmapped window) when its
            // desktop is destroyed keeps this process's later real drags from
            // starting (files_dnd).
            popdown_all(view.window.upcast_ref());
        }
    }
    inner.shutdown();
}

/// Pop down every popover inside `widget`.
fn label_in(widget: &gtk::Widget, text: &str) -> Option<gtk::Widget> {
    if widget.is_mapped() && widget.downcast_ref::<gtk::Label>().is_some_and(|l| l.text() == text) {
        return Some(widget.clone());
    }
    std::iter::successors(widget.first_child(), |c| c.next_sibling()).find_map(|c| label_in(&c, text))
}

fn popdown_all(widget: &gtk::Widget) {
    let mut child = widget.first_child();
    while let Some(c) = child {
        if let Some(popover) = c.downcast_ref::<gtk::Popover>() {
            popover.popdown();
        }
        popdown_all(&c);
        child = c.next_sibling();
    }
}

/// Issue #25: a program runs instead of opening in an archive manager, an
/// AppImage that may not run yet asks first, and an executable script asks
/// Run / Run in Terminal / Open. systemd-run and the terminal are logging fakes.
fn programs(env: &Env, app: &gtk::Application) {
    reset_desktop(&["notes.txt"]);
    let make = |name: &str, content: &[u8], mode: u32| -> String {
        let path = desktop().join(name);
        std::fs::write(&path, content).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
        path.to_string_lossy().into_owned()
    };
    let mode = |path: &str| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
    let mut elf = b"\x7fELF\x02\x01\x01\x00".to_vec();
    elf.resize(256, 0);
    let mut appimage = elf.clone();
    appimage[8..11].copy_from_slice(b"AI\x02");
    let tool = make("tool", &elf, 0o755);
    let game = make("Game.AppImage", &appimage, 0o644);
    let script = make("run me.sh", b"#!/bin/sh\nexit 0\n", 0o755);
    let plain = make("plain.sh", b"#!/bin/sh\nexit 0\n", 0o644);
    let entry = make("app.desktop", b"#!/usr/bin/env xdg-open\n[Desktop Entry]\nType=Application\nName=App\nExec=true\n", 0o755);
    let notes = desktop().join("notes.txt").to_string_lossy().into_owned();
    let log = env.root.join("systemd-run.log");
    let _ = std::fs::remove_file(&log);
    fake(&env.bin, "systemd-run", &format!("printf '%s|' \"$@\" >> '{}'; echo >> '{}'", log.display(), log.display()));
    fake(&env.bin, "foot", "exit 0");
    std::env::set_var("TERMINAL", "foot");
    let services = || -> Vec<Vec<String>> {
        std::fs::read_to_string(&log).unwrap_or_default().lines().map(|l| l.trim_end_matches('|').split('|').map(str::to_owned).collect()).collect()
    };
    let wait_services = |count: usize| {
        assert!(wait_until(|| services().len() >= count, 5.0), "{:?}", services());
        settle(0.05);
        assert_eq!(services().len(), count, "{:?}", services());
        services().pop().unwrap()
    };
    let inner = DesktopsInner::new(app);
    let monitor = monitors_sorted()[0].clone();
    let g = geometry(&monitor);
    let view = inner.make_view(&monitor, (g.0, g.1), false);
    let opened: Rc<RefCell<Vec<String>>> = Rc::default();
    let o = opened.clone();
    view.launch_hook.replace(Some(Rc::new(move |p| o.borrow_mut().push(p.to_owned()))));
    let asked: Rc<RefCell<Vec<ConfirmRequest>>> = Rc::default();
    let a = asked.clone();
    view.confirm_hook.replace(Some(Rc::new(move |r| a.borrow_mut().push(r))));
    let next = || {
        let mut list = asked.borrow_mut();
        assert_eq!(list.len(), 1, "exactly one question");
        list.remove(0)
    };
    let desktop_dir = desktop().to_string_lossy().into_owned();
    let program_service = |argv: &[String], tail: &[String]| {
        assert!(argv.iter().any(|a| a == "--user") && argv.iter().any(|a| a == "--service-type=exec"), "{argv:?}");
        assert!(argv.contains(&format!("--working-directory={desktop_dir}")), "{argv:?}");
        let start = argv.iter().position(|a| a == "--").unwrap() + 1;
        assert_eq!(argv[start..], tail[..]);
    };

    // Programs run directly; other files, plain scripts and desktop entries open as before.
    view.launch_path(&tool);
    program_service(&wait_services(1), &[tool.clone()]);
    for path in [&plain, &notes, &entry] {
        view.launch_path(path);
    }
    assert_eq!(*opened.borrow(), [plain.clone(), notes.clone(), entry.clone()]);
    assert!(asked.borrow().is_empty());

    // AppImage without permission: Cancel keeps it, Allow and Run runs it.
    view.launch_path(&game);
    let request = next();
    assert_eq!(request.body, "Game.AppImage is a program that is not allowed to run yet. Allow it to run and start it?");
    assert_eq!(request.buttons, ["Cancel", "Allow and Run"]);
    (request.callback)(Some(0), false);
    assert_eq!(mode(&game), 0o644);
    view.launch_path(&game);
    (next().callback)(Some(1), false);
    assert_eq!(mode(&game), 0o755);
    program_service(&wait_services(2), &[game.clone()]);

    // Executable script: Run, Run in Terminal, Open, Cancel.
    view.launch_path(&script);
    let request = next();
    assert!(request.body.starts_with("run me.sh is an executable script."), "{}", request.body);
    assert_eq!(request.buttons, ["Cancel", "Open", "Run in Terminal", "Run"]);
    (request.callback)(Some(3), false);
    program_service(&wait_services(3), &[script.clone()]);
    view.launch_path(&script);
    (next().callback)(Some(2), false);
    program_service(&wait_services(4), &["foot".to_string(), script.clone()]);
    view.launch_path(&script);
    (next().callback)(Some(1), false);
    assert_eq!(opened.borrow().last(), Some(&script));
    view.launch_path(&script);
    (next().callback)(Some(0), false);
    settle(0.2);
    assert_eq!(services().len(), 4);
    assert_eq!(opened.borrow().len(), 4);
    std::env::remove_var("TERMINAL");
    fake(&env.bin, "systemd-run", "exit 0");
    inner.shutdown();
}

// ------------------------------------------------- overlapping outputs

/// Place outputs in one configuration. tessel-wc moves only an output whose
/// position changes; the others stay placed automatically (and make way).
fn randr_pos(outputs: &[(&str, (i64, i64))]) {
    let mut args = Vec::new();
    for (connector, (x, y)) in outputs {
        args.extend(["--output".to_string(), connector.to_string(), "--pos".into(), format!("{x},{y}")]);
    }
    let status = std::process::Command::new("wlr-randr").args(&args).status().expect("wlr-randr");
    assert!(status.success(), "wlr-randr {args:?}");
}

type Shown = Vec<Vec<(String, (i64, i64))>>;

/// Per view: the icons it shows and their window-local cells.
fn shown_on(views: &[Rc<DesktopView>]) -> Shown {
    views
        .iter()
        .map(|view| {
            let mut names = view.item_names();
            names.sort();
            names.into_iter().map(|name| {
                let point = view.item_point(&name).unwrap();
                (name, point)
            }).collect()
        })
        .collect()
}

/// Discord report: "desktop icons are mirrored: if I move them on my main
/// monitor I move them on my second monitor as well". Icons were saved in
/// global layout pixels and every monitor showed the icons whose point lay on
/// it, so outputs that overlap (a larger mode next to a saved position, or a
/// layout putting both at the origin) showed the same icons, and a move on one
/// moved both. Each icon now lives on one monitor, saved per monitor.
fn overlapping_outputs(app: &gtk::Application) {
    if std::process::Command::new("wlr-randr").arg("--help").output().is_err() {
        eprintln!("overlapping_outputs: skipped (wlr-randr is not installed)");
        return;
    }
    reset_desktop(&["left.txt", "right.txt"]);
    let desktops = Desktops::new(app);
    desktops.set_workarea_source(Some(Rc::new(Fixture::default())));
    desktops.start();
    settle(0.3);
    let monitors = monitors_sorted();
    let left_conn = monitors[0].connector().unwrap().to_string();
    let right_conn = monitors[1].connector().unwrap().to_string();
    let home = geometry(&monitors[1]);
    let grid = |conn: &str| desktops.monitor_desktop(conn).unwrap();
    let views = || vec![grid(&left_conn), grid(&right_conn)];
    grid(&left_conn).save_icon_position("left.txt", M + 256, M + 128);
    grid(&right_conn).save_icon_position("right.txt", M + 128, M + 256);
    for view in views() {
        view.load_icons();
    }
    let mut expected: Shown = vec![vec![("left.txt".into(), (M + 256, M + 128))], vec![("right.txt".into(), (M + 128, M + 256))]];
    assert_eq!(shown_on(&views()), expected, "side by side");

    // Pin the left output first: one placed automatically would make way.
    let left_home = geometry(&monitors[0]);
    randr_pos(&[(&left_conn, (left_home.0, left_home.1 + 1))]);
    assert!(wait_until(|| geometry(&monitors[0]).1 == left_home.1 + 1, 5.0));
    for pos in [(0, 0), (home.2 / 2, 0)] {
        randr_pos(&[(&left_conn, (left_home.0, left_home.1)), (&right_conn, pos)]);
        // The hotplug watcher rebuilds the desktops once the geometry settles.
        assert!(wait_until(|| geometry(&monitors[1]).0 == pos.0 && grid(&right_conn).origin == pos, 5.0), "rebuilt at {pos:?}");
        assert_eq!(geometry(&monitors[0]), left_home, "the outputs overlap");
        settle(0.3);
        assert_eq!(shown_on(&views()), expected, "each icon stays on its own monitor, output at {pos:?}");
        // Any later refresh (a file or workarea change) keeps it so.
        desktops.workareas_changed();
        assert_eq!(shown_on(&views()), expected, "after a refresh, output at {pos:?}");
    }

    // A move on the left output moves the icon there only.
    let left = grid(&left_conn);
    left.set_drag_state(false, vec![("left.txt".into(), (M + 256, M + 128))], (128, 128));
    left.drag_end(&desktop().join("left.txt").to_string_lossy());
    settle(0.3);
    expected[0] = vec![("left.txt".into(), (M + 384, M + 256))];
    assert_eq!(shown_on(&views()), expected, "moved on the left output only");
    let right = grid(&right_conn);
    right.set_drag_state(false, vec![("right.txt".into(), (M + 128, M + 256))], (0, -128));
    right.drag_end(&desktop().join("right.txt").to_string_lossy());
    settle(0.3);
    expected[1] = vec![("right.txt".into(), (M + 128, M + 128))];
    assert_eq!(shown_on(&views()), expected, "moved on the right output only");

    // Back side by side: both layouts are kept.
    randr_pos(&[(&right_conn, (home.0, home.1))]);
    assert!(wait_until(|| geometry(&monitors[1]) == home && grid(&right_conn).origin == (home.0, home.1), 5.0));
    settle(0.3);
    assert_eq!(shown_on(&views()), expected, "side by side again");
    // Saved per monitor, by the monitor's identity (its description), not its connector.
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(config::icon_store_file()).unwrap()).unwrap();
    for (monitor, name) in monitors.iter().zip(["left.txt", "right.txt"]) {
        let connector = monitor.connector().unwrap().to_string();
        let id = monitor.description().map(|d| d.to_string()).filter(|d| !d.is_empty()).unwrap_or_else(|| connector.clone());
        let id = id.strip_suffix(&format!("({connector})")).map(|d| d.trim_end().to_owned()).unwrap_or(id);
        assert_eq!(saved["monitors"][&id]["connector"], json!(connector), "{saved}");
        assert!(saved["monitors"][&id]["icons"].get(name).is_some(), "{saved}");
    }
    desktops.shutdown();
    settle(0.1);
}

// ----------------------------------------------------- stacked icons (#54)

/// No two icons a view shows share (or overlap) a cell.
fn assert_unstacked(views: &[Rc<DesktopView>], what: &str) {
    for view in views {
        let shown: Vec<(String, (f64, f64))> = view.item_names().into_iter().map(|n| { let p = view.item_position(&n).unwrap(); (n, p) }).collect();
        for (i, (a, pa)) in shown.iter().enumerate() {
            for (b, pb) in &shown[i + 1..] {
                assert!((pa.0 - pb.0).abs() >= 128.0 || (pa.1 - pb.1).abs() >= 128.0, "{what}: {a} {pa:?} and {b} {pb:?} stacked on {:?}", view.connector());
            }
        }
    }
}

/// An icon's grid (saved) point on its view.
fn local_of(view: &DesktopView, name: &str) -> (i64, i64) {
    view.item_point(name).unwrap()
}

/// #54: an icon dropped on another one stacked on it.
fn stacked_icons(app: &gtk::Application) {
    reset_desktop(&["a.txt", "b.txt", "c.txt", "d.txt"]);
    let desktops = Desktops::new(app);
    desktops.set_workarea_source(Some(Rc::new(Fixture::default())));
    desktops.start();
    settle(0.3);
    let monitors = monitors_sorted();
    let conn = monitors[0].connector().unwrap().to_string();
    let view = desktops.monitor_desktop(&conn).unwrap();
    let views = desktops.grid_views();
    let first = geometry(&monitors[0]);
    let mut layout = Map::new();
    for (name, cell) in [("a.txt", (M, M)), ("b.txt", (M + 128, M)), ("c.txt", (M + 256, M)), ("d.txt", (M, M + 128))] {
        layout.insert(name.into(), json!([first.0 + cell.0, first.1 + cell.1]));
    }
    write_positions(Value::Object(layout));
    desktops.workareas_changed();
    assert_eq!(local_of(&view, "a.txt"), (M, M));
    assert_eq!(local_of(&view, "c.txt"), (M + 256, M));
    let path = |name: &str| desktop().join(name).to_string_lossy().into_owned();

    // One icon dropped on another goes to the nearest free cell of that monitor.
    view.set_drag_state(false, vec![("a.txt".into(), (M, M))], (256, 0));
    view.drag_end(&path("a.txt"));
    settle(0.3);
    assert_unstacked(&views, "single drop");
    assert_eq!(local_of(&view, "c.txt"), (M + 256, M), "the icon already there stays");
    assert_eq!(local_of(&view, "a.txt"), (M + 256, M + 128), "nearest free cell: {:?}", shown_on(&views));
    assert!(desktops.grid_views().iter().filter(|v| v.item("a.txt").is_some()).count() == 1);

    // A group keeps its arrangement where the cells are free...
    view.set_drag_state(true, vec![("b.txt".into(), (M + 128, M)), ("c.txt".into(), (M + 256, M))], (0, 384));
    view.drag_end(&path("b.txt"));
    settle(0.3);
    assert_eq!((local_of(&view, "b.txt"), local_of(&view, "c.txt")), ((M + 128, M + 384), (M + 256, M + 384)));
    // ...and never lands on others where they are not.
    view.set_drag_state(true, vec![("b.txt".into(), (M + 128, M + 384)), ("c.txt".into(), (M + 256, M + 384))], (-128, -256));
    view.drag_end(&path("b.txt"));
    settle(0.3);
    assert_unstacked(&views, "group drop");
    assert_eq!(local_of(&view, "c.txt"), (M + 128, M + 128), "a free target is kept");
    assert_eq!(local_of(&view, "b.txt"), (M, M), "a taken one goes to the nearest free cell");
    assert_eq!(local_of(&view, "d.txt"), (M, M + 128), "the icon already there stays");

    // A saved layout with icons on one cell (the old bug, or the old file) is spread out.
    let mut saved: Value = serde_json::from_str(&std::fs::read_to_string(config::icon_store_file()).unwrap()).unwrap();
    let id = saved["monitors"].as_object().unwrap().iter().find(|(_, s)| s["icons"].get("a.txt").is_some()).map(|(k, _)| k.clone()).unwrap();
    for name in ["a.txt", "b.txt", "c.txt", "d.txt"] {
        saved["monitors"][&id]["icons"][name] = json!([M, M]);
    }
    std::fs::write(config::icon_store_file(), saved.to_string()).unwrap();
    desktops.workareas_changed();
    assert_unstacked(&views, "stacked file");
    assert_eq!(views.iter().map(|v| v.item_names().len()).sum::<usize>(), 4);
    write_positions(json!({"a.txt": [first.0 + M, first.1 + M], "b.txt": [first.0 + M, first.1 + M], "c.txt": [first.0 + M + 5, first.1 + M], "d.txt": [first.0 + M, first.1 + M]}));
    desktops.workareas_changed();
    assert_unstacked(&views, "stacked old file");
    assert_eq!(views.iter().map(|v| v.item_names().len()).sum::<usize>(), 4);
    desktops.shutdown();
    settle(0.1);
}

// ------------------------------------------------------- dead zones (#132)

/// #132: "there seem to be some blank places since I can't put the trash
/// there and it automatically is put next to where I wanted, it's mostly the
/// upper-left corner and the whole right". A 1280-px output with a bottom bar
/// leaves the same 104 px past the last whole column as the reporter's 2560.
fn dead_zones(app: &gtk::Application) {
    use tessel_shell::desktop::trash::{TRASH_KEY, TRASH_URI};
    reset_desktop(&["notes.txt", ".directory"]);
    let _ = std::fs::remove_file(config::config_file()); // Show Trash on
    let monitors = monitors_sorted();
    let conn = monitors[0].connector().unwrap().to_string();
    let first = geometry(&monitors[0]);
    let fixture = Rc::new(Fixture::default());
    fixture.areas.borrow_mut().insert(conn.clone(), (first.0, first.1, first.2, first.3 - 46));
    // Saved before: the Trash on the last column; a hidden dotfile (shown
    // once with Ctrl+H) still saved on the top-left cell.
    let last = M + (first.2 - 2 * M).div_euclid(128) * 128 - 128;
    write_positions(json!({".directory": [first.0 + M, first.1 + M], TRASH_KEY: [first.0 + last, first.1 + M], "notes.txt": [first.0 + M + 128, first.1 + M]}));
    let desktops = Desktops::new(app);
    desktops.set_workarea_source(Some(fixture.clone()));
    desktops.start();
    settle(0.3);
    let view = desktops.monitor_desktop(&conn).unwrap();
    let views = desktops.grid_views();
    assert!(view.item(".directory").is_none(), "dotfiles are hidden");
    assert_eq!(local_of(&view, TRASH_KEY), (last, M), "saved cells are kept");
    assert_eq!(local_of(&view, "notes.txt"), (M + 128, M));
    // The last column shows as far from the right edge as the first from the left.
    let (tx, ty) = view.item_position(TRASH_KEY).unwrap();
    assert_eq!((tx as i64, ty as i64), (first.2 - M - 128, M), "last column at the right edge");
    assert_eq!(view.item_position("notes.txt").unwrap().1 as i64, M);
    shot("i132-before");

    // The Trash let go with the pointer in the top-left cell lands there.
    let pointer_at = |view: &DesktopView, name: &str, grab: (i64, i64), to: (i64, i64)| {
        let (x, y) = view.item_position(name).unwrap();
        (to.0 - x as i64 - grab.0, to.1 - y as i64 - grab.1)
    };
    view.set_drag_state(false, vec![(TRASH_KEY.into(), (last, M))], pointer_at(&view, TRASH_KEY, (64, 64), (40, 100)));
    view.drag_end(TRASH_URI);
    settle(0.3);
    assert_eq!(local_of(&view, TRASH_KEY), (M, M), "the top-left cell: {:?}", shown_on(&views));
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(config::icon_store_file()).unwrap()).unwrap();
    let section = saved["monitors"].as_object().unwrap().values().next().unwrap()["icons"].clone();
    assert!(section.get(".directory").is_some(), "the hidden file keeps a saved place: {section}");
    assert_ne!(section[".directory"], json!([M, M]), "but not the Trash's cell");
    assert_unstacked(&views, "trash to the corner");

    // Held near its top-left corner, an icon still lands on the cell under the
    // pointer (rounding its corner put it one cell to the right and down).
    let target = view.to_screen((M + 256, M + 128));
    let delta = pointer_at(&view, "notes.txt", (10, 10), (target.0 + 120, target.1 + 120));
    view.set_drag_state(false, vec![("notes.txt".into(), (M + 128, M))], delta);
    view.set_drag_grab((10.0, 10.0));
    view.drag_end(&desktop().join("notes.txt").to_string_lossy());
    settle(0.3);
    assert_eq!(local_of(&view, "notes.txt"), (M + 256, M + 128), "the cell under the pointer");

    // Let go in the strip past the old last column: the last column, shown at the edge.
    for x in [first.2 - 40, first.2 - 5, first.2 - M - 128 + 2] {
        let from = local_of(&view, "notes.txt");
        let delta = pointer_at(&view, "notes.txt", (64, 64), (x, 300));
        view.set_drag_state(false, vec![("notes.txt".into(), from)], delta);
        view.drag_end(&desktop().join("notes.txt").to_string_lossy());
        settle(0.3);
        let (nx, ny) = local_of(&view, "notes.txt");
        assert_eq!(nx, last, "pointer at x {x}");
        assert_eq!(view.item_position("notes.txt").unwrap().0 as i64, first.2 - M - 128, "pointer at x {x}");
        assert_eq!(view.cell_under((x, 300)), view.to_screen((nx, ny)));
        // And back to the second column.
        view.set_drag_state(false, vec![("notes.txt".into(), (nx, ny))], pointer_at(&view, "notes.txt", (64, 64), (200, 300)));
        view.drag_end(&desktop().join("notes.txt").to_string_lossy());
        settle(0.3);
        assert_eq!(local_of(&view, "notes.txt").0, M + 128);
    }
    // The bottom row ends as far above the bar as the top row starts below the top.
    let rows = (first.3 - 46 - 2 * M).div_euclid(128);
    assert_eq!(view.to_screen((M, M + (rows - 1) * 128)).1 + 128, first.3 - 46 - M);
    let delta = pointer_at(&view, "notes.txt", (64, 64), (first.2 - 5, first.3 - 50));
    view.set_drag_state(false, vec![("notes.txt".into(), local_of(&view, "notes.txt"))], delta);
    view.drag_end(&desktop().join("notes.txt").to_string_lossy());
    settle(0.3);
    assert_eq!(local_of(&view, "notes.txt"), (last, M + (rows - 1) * 128), "the bottom-right cell");
    let (nx, ny) = view.item_position("notes.txt").unwrap();
    assert_eq!((nx as i64 + 128, ny as i64 + 128), (first.2 - M, first.3 - 46 - M));
    shot("i132-after");
    assert_unstacked(&views, "dead zones");
    desktops.shutdown();
    settle(0.1);
}

// ------------------------------------------------------------ icon size

/// Icon Size (the background menu's Small/Medium/Large Icons): every
/// monitor, the cell, icon and label sizes, the icons keep their columns and
/// rows, back to Medium restores the layout, Global Settings' saved choice
/// is followed, and a choice saved while the desktop was off is applied.
fn icon_sizes(app: &gtk::Application) {
    use tessel_shell::desktop::icon_layout::{cell, IconSize, DEFAULT_CELL};
    const LONG: &str = "A rather long desktop file name that has to wrap and be shortened.txt";
    reset_desktop(&["a.txt", "b.txt", "c.txt", "d.txt", LONG]);
    let desktops = Desktops::new(app);
    desktops.set_workarea_source(Some(Rc::new(Fixture::default())));
    desktops.start();
    settle(0.3);
    let monitors = monitors_sorted();
    let view = desktops.monitor_desktop(&monitors[0].connector().unwrap()).unwrap();
    // Every icon (the long name too) is drawn inside its cell: labels never reach the next one.
    let fits = |views: &[Rc<DesktopView>], size: IconSize| {
        let (w, h) = size.cell();
        let all = || views.iter().flat_map(|v| v.items.borrow().iter().map(|i| (i.name.clone(), i.widget.width(), i.widget.height())).collect::<Vec<_>>());
        assert!(wait_until(|| all().all(|(_, width, _)| width > 0), 3.0), "laid out");
        settle(0.1);
        for (name, width, height) in all() {
            assert!(width as i64 == w && height as i64 == h, "{size:?}: {name} is {width}x{height}, its cell {w}x{h}");
        }
    };
    let right = desktops.monitor_desktop(&monitors[1].connector().unwrap()).unwrap();
    let (first, second) = (geometry(&monitors[0]), geometry(&monitors[1]));
    write_positions(json!({
        "a.txt": [first.0 + M, first.1 + M], "b.txt": [first.0 + M + 128, first.1 + M + 256],
        "c.txt": [first.0 + M + 384, first.1 + M], "d.txt": [second.0 + M + 128, second.1 + M + 128],
        LONG: [first.0 + M + 128, first.1 + M],
    }));
    desktops.workareas_changed();
    settle(0.2);
    // Medium: the look from before the choice.
    assert_eq!(desktops.icon_size(), IconSize::Medium);
    assert_eq!(cell(), DEFAULT_CELL);
    let item = view.item("a.txt").unwrap();
    assert_eq!((item.widget.size_request(), item.image.pixel_size(), item.label.max_width_chars()), ((128, 128), 64, 14));
    assert_eq!(view.act_icon_size.state().unwrap().get::<String>().as_deref(), Some("medium"));
    fits(&desktops.grid_views(), IconSize::Medium);
    let medium_layout = positions();
    assert!(!std::fs::read_to_string(config::icon_store_file()).unwrap().contains("\"cell\""), "a Medium layout file is as before");

    // Large Icons from the background menu: every monitor, saved.
    menus::background_actions(&view).activate_action("icon_size", Some(&"large".to_variant()));
    settle(0.2);
    let large = IconSize::Large.cell();
    assert_eq!((desktops.icon_size(), cell(), config::load_icon_size()), (IconSize::Large, large, IconSize::Large));
    for v in desktops.grid_views() {
        assert_eq!(v.act_icon_size.state().unwrap().get::<String>().as_deref(), Some("large"), "{:?}", v.connector());
    }
    for (v, name) in [(&view, "a.txt"), (&view, "b.txt"), (&right, "d.txt")] {
        let item = v.item(name).unwrap();
        assert_eq!((item.widget.size_request(), item.image.pixel_size(), item.label.max_width_chars()), ((large.0 as i32, large.1 as i32), 96, 18), "{name}");
    }
    assert_eq!(local_of(&view, "a.txt"), (M, M));
    assert_eq!(local_of(&view, "b.txt"), (M + large.0, M + 2 * large.1), "same column and row");
    assert_eq!(local_of(&view, "c.txt"), (M + 3 * large.0, M));
    assert_eq!(local_of(&right, "d.txt"), (M + large.0, M + large.1));
    assert_eq!(local_of(&view, LONG), (M + large.0, M));
    fits(&desktops.grid_views(), IconSize::Large);
    assert_unstacked(&desktops.grid_views(), "large");
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(config::icon_store_file()).unwrap()).unwrap();
    assert_eq!(saved["cell"], json!([large.0, large.1]), "saved with its cell");
    assert_eq!(point_of(&positions()["b.txt"]), Some((first.0 + M + large.0, first.1 + M + 2 * large.1)));
    let prefs: Value = serde_json::from_str(&std::fs::read_to_string(config::config_file()).unwrap()).unwrap();
    assert_eq!(prefs["_view_prefs"]["show_trash"], json!(false), "other view prefs are kept");
    assert_eq!(prefs["_view_prefs"]["icon_size"], json!("large"));
    // Dropping snaps to the Large grid.
    assert_eq!(view.snap_to_grid(M + large.0 + 20, M + 10), (M + large.0, M));

    // Back to Medium: exactly the layout from before.
    view.act_icon_size.activate(Some(&"medium".to_variant()));
    settle(0.2);
    assert_eq!(positions(), medium_layout, "Large and back restores the layout");
    assert_eq!(local_of(&view, "b.txt"), (M + 128, M + 256));
    assert_eq!(view.item("a.txt").unwrap().widget.size_request(), (128, 128));
    assert!(!std::fs::read_to_string(config::icon_store_file()).unwrap().contains("\"cell\""));

    // Global Settings saves Small in wallpapers.json: the desktop follows.
    config::set_icon_size(IconSize::Small).unwrap();
    assert!(wait_until(|| desktops.icon_size() == IconSize::Small, 3.0), "follows the saved choice");
    settle(0.1);
    let small = IconSize::Small.cell();
    assert_eq!(local_of(&view, "b.txt"), (M + small.0, M + 2 * small.1));
    let item = view.item("c.txt").unwrap();
    assert_eq!((item.widget.size_request(), item.image.pixel_size(), item.label.max_width_chars()), ((small.0 as i32, small.1 as i32), 48, 11));
    assert_eq!(local_of(&view, LONG), (M + small.0, M));
    fits(&desktops.grid_views(), IconSize::Small);
    assert!(right.act_icon_size.state().unwrap().get::<String>().as_deref() == Some("small"));
    // Ctrl + mouse wheel steps through the sizes, saved, and stops at the ends.
    view.step_icon_size(-1);
    assert_eq!(desktops.icon_size(), IconSize::Small, "nothing below Small");
    view.step_icon_size(1);
    settle(0.1);
    assert_eq!((desktops.icon_size(), config::load_icon_size()), (IconSize::Medium, IconSize::Medium));
    assert_eq!(right.act_icon_size.state().unwrap().get::<String>().as_deref(), Some("medium"), "every monitor");
    view.step_icon_size(-1);
    settle(0.1);
    assert_eq!((desktops.icon_size(), config::load_icon_size()), (IconSize::Small, IconSize::Small));
    desktops.shutdown();
    settle(0.1);

    // Large saved while the desktop was off (Global Settings' fallback): the
    // Small layout file moves onto the Large grid when it starts.
    config::set_icon_size(IconSize::Large).unwrap();
    let desktops = Desktops::new(app);
    desktops.set_workarea_source(Some(Rc::new(Fixture::default())));
    desktops.start();
    settle(0.3);
    let view = desktops.monitor_desktop(&monitors[0].connector().unwrap()).unwrap();
    assert_eq!(desktops.icon_size(), IconSize::Large);
    assert_eq!(local_of(&view, "b.txt"), (M + large.0, M + 2 * large.1));
    assert_eq!(view.item("b.txt").unwrap().image.pixel_size(), 96);
    assert_eq!(view.act_icon_size.state().unwrap().get::<String>().as_deref(), Some("large"));
    desktops.shutdown();
    settle(0.1);
    // Later scenarios start at Medium.
    config::set_icon_size(IconSize::Medium).unwrap();
    tessel_shell::desktop::icon_layout::set_cell(DEFAULT_CELL);
}

// ------------------------------------------------------------ trash icon

/// The Trash icon: shown by default on the leftmost monitor, full/empty from
/// the private Trash folder (no gvfs: GIO_USE_VFS=local), Show Trash and Hide
/// Icons, its saved place, drops on it, Open and Empty Trash.
fn trash_icon(app: &gtk::Application) {
    use tessel_shell::desktop::trash::{self, TRASH_KEY, TRASH_URI};
    reset_desktop(&["a.txt", "b.txt", "c.txt"]);
    let _ = std::fs::remove_file(config::config_file()); // a new user: Show Trash is on
    let bin = trash::home_trash();
    assert!(bin.starts_with(tessel_core::paths::home()), "the private Trash only");
    let _ = std::fs::remove_dir_all(&bin);
    assert!(!trash::gvfs_trash(), "this run has no gvfs: the Trash folder is watched directly");
    let desktops = Desktops::new(app);
    desktops.set_workarea_source(Some(Rc::new(Fixture::default())));
    desktops.start();
    settle(0.3);
    let monitors = monitors_sorted();
    let left = desktops.monitor_desktop(&monitors[0].connector().unwrap()).unwrap();
    let views = desktops.grid_views();
    let shown_count = |views: &[Rc<DesktopView>]| views.iter().filter(|v| v.item(TRASH_KEY).is_some_and(|i| i.widget.parent().is_some() && i.widget.get_visible())).count();
    // One Trash icon, on the leftmost monitor, in its first cell, saved under its key.
    assert_eq!(shown_count(&views), 1, "{:?}", shown_on(&views));
    let item = left.item(TRASH_KEY).expect("the Trash icon is on the leftmost monitor");
    assert_eq!(item.label.text(), "Trash");
    assert_eq!(item.image.icon_name().unwrap(), "user-trash");
    assert!(item.is_trash && item.fullpath == TRASH_URI);
    assert_eq!(local_of(&left, TRASH_KEY), (M, M));
    let first = geometry(&monitors[0]);
    assert_eq!(point_of(&positions()[TRASH_KEY]), Some((first.0 + M, first.1 + M)));
    assert_unstacked(&views, "trash and files");
    assert!(bin.join("files").is_dir() && bin.join("info").is_dir(), "the Trash folder is made to be watched");
    let watcher = desktops.trash_watcher();
    assert!(watcher.is_monitoring());
    assert!(left.act_show_trash.state().unwrap().get::<bool>().unwrap());

    // Full when something is in the (private) Trash, empty again when it is gone.
    std::fs::write(bin.join("files/outside.txt"), "x").unwrap();
    assert!(wait_until(|| item.image.icon_name().as_deref() == Some("user-trash-full"), 3.0), "full icon");
    assert_eq!(item.label.text(), "Trash", "the name stays");
    std::fs::remove_file(bin.join("files/outside.txt")).unwrap();
    assert!(wait_until(|| item.image.icon_name().as_deref() == Some("user-trash"), 3.0), "empty icon");

    // Files dropped on it (from another app) go to the Trash.
    assert!(left.trash_files(vec![gio::File::for_path(desktop().join("a.txt"))]));
    assert!(wait_until(|| !desktop().join("a.txt").exists() && bin.join("files/a.txt").exists() && bin.join("info/a.txt.trashinfo").exists(), 5.0), "dropped file trashed");
    assert!(wait_until(|| item.image.icon_name().as_deref() == Some("user-trash-full"), 3.0));
    assert!(!left.trash_files(vec![gio::File::for_uri(TRASH_URI)]), "the Trash is never put in the Trash");
    // A desktop icon let go over it goes to the Trash; the Trash stays where it is.
    settle(0.3);
    let b = local_of(&left, "b.txt");
    // Held by its middle (set_drag_state): the pointer ends 30 px into the Trash.
    let shown = left.to_screen(b);
    let delta = (M - shown.0 + 30 - 64, M - shown.1 + 30 - 64);
    left.set_drag_state(false, vec![("b.txt".into(), b)], delta);
    left.drag_end(&desktop().join("b.txt").to_string_lossy());
    assert!(wait_until(|| !desktop().join("b.txt").exists() && bin.join("files/b.txt").exists(), 5.0), "icon dropped on the Trash");
    settle(0.3);
    assert_eq!(local_of(&left, TRASH_KEY), (M, M));
    assert!(left.item("b.txt").is_none());

    // Not a file: no Rename/Cut/Copy/Move to Trash, Delete asks nothing.
    let prompts: Rc<RefCell<Vec<ConfirmRequest>>> = Rc::default();
    let p = prompts.clone();
    left.confirm_hook.replace(Some(Rc::new(move |r| p.borrow_mut().push(r))));
    left.set_selected_names([TRASH_KEY.to_string()]);
    let none = gdk::ModifierType::empty();
    left.key_press(gdk::Key::Delete, none);
    assert!(prompts.borrow().is_empty(), "the Trash icon is never moved to the Trash");
    let group = menus::background_actions(&left);
    for name in ["cut", "copy", "delete_item"] {
        assert!(!group.lookup_action(name).unwrap().is_enabled(), "{name}");
    }
    left.state.borrow_mut().context_item = Some(TRASH_URI.to_owned());
    left.action_rename_item(None);
    assert!(item.highlight.first_child().unwrap().downcast_ref::<gtk::Label>().is_some(), "no rename entry");
    let (menu, group) = menus::item_actions(&left, TRASH_URI);
    assert_eq!(menus::labels(&menu), vec![vec!["Open", "Empty Trash…"]]);
    assert!(group.lookup_action("empty_trash").unwrap().is_enabled());
    assert!(group.lookup_action("rename").is_none() && group.lookup_action("delete").is_none());
    // Enter and a double click open trash:/// in the file manager.
    let opened: Rc<RefCell<Vec<String>>> = Rc::default();
    let o = opened.clone();
    left.launch_hook.replace(Some(Rc::new(move |path| o.borrow_mut().push(path.to_owned()))));
    left.key_press(gdk::Key::Return, none);
    assert!(!left.release_at(1000.0, (20, 20), TRASH_URI));
    assert!(left.release_at(1100.0, (21, 20), TRASH_URI));
    assert_eq!(*opened.borrow(), [TRASH_URI, TRASH_URI]);
    left.launch_hook.replace(None);
    // Keyboard and rubber band treat it like an icon.
    left.clear_selection();
    left.key_press(gdk::Key::Right, none);
    assert_eq!(left.selected_names(), [TRASH_KEY.to_string()].into(), "the top-left icon");
    left.update_selection_in_rect(0, 0, M + 10, M + 10);
    assert!(left.selected_names().contains(TRASH_KEY));

    // Empty Trash asks first; Cancel keeps everything.
    left.action_empty_trash();
    assert_eq!(prompts.borrow().len(), 1);
    let ask = prompts.borrow()[0].clone();
    assert_eq!((ask.title.as_str(), ask.buttons.clone()), ("Empty Trash", vec!["Cancel".to_string(), "Empty Trash".into()]));
    (ask.callback)(Some(0), false);
    settle(0.3);
    assert!(bin.join("files/a.txt").exists() && bin.join("files/b.txt").exists());
    (ask.callback)(Some(1), false);
    assert!(wait_until(|| std::fs::read_dir(bin.join("files")).unwrap().count() == 0 && std::fs::read_dir(bin.join("info")).unwrap().count() == 0, 5.0), "emptied");
    assert!(wait_until(|| item.image.icon_name().as_deref() == Some("user-trash"), 3.0));
    let (_, group) = menus::item_actions(&left, TRASH_URI);
    assert!(!group.lookup_action("empty_trash").unwrap().is_enabled(), "nothing to empty");

    // Dragged: saved there; dropped on another icon: the nearest free cell.
    left.set_drag_state(false, vec![(TRASH_KEY.into(), (M, M))], (256, 128));
    left.drag_end(TRASH_URI);
    settle(0.3);
    assert_eq!(local_of(&left, TRASH_KEY), (M + 256, M + 128));
    assert_eq!(point_of(&positions()[TRASH_KEY]), Some((first.0 + M + 256, first.1 + M + 128)));
    let c = local_of(&left, "c.txt");
    left.set_drag_state(false, vec![(TRASH_KEY.into(), (M + 256, M + 128))], (c.0 - M - 256, c.1 - M - 128));
    left.drag_end(TRASH_URI);
    settle(0.3);
    assert_eq!(local_of(&left, "c.txt"), c, "the icon already there stays");
    assert_unstacked(&desktops.grid_views(), "trash dropped on an icon");

    // Show Trash off (the menu's check item): gone everywhere, saved; on: back.
    left.act_show_trash.activate(None);
    assert_eq!(shown_count(&desktops.grid_views()), 0);
    assert!(!config::load_show_trash());
    assert!(desktops.grid_views().iter().all(|v| v.act_show_trash.state().unwrap().get::<bool>() == Some(false)));
    left.act_show_trash.activate(None);
    assert_eq!(shown_count(&desktops.grid_views()), 1);
    assert!(config::load_show_trash());

    // Hide Icons hides it too, even with Show Trash on; showing icons brings it back.
    left.act_hide_icons.activate(None);
    assert!(left.show_trash());
    assert_eq!(shown_count(&desktops.grid_views()), 0, "Hide Icons wins");
    left.act_hide_icons.activate(None);
    assert_eq!(shown_count(&desktops.grid_views()), 1);
    // ...but not when Show Trash was turned off meanwhile.
    left.act_hide_icons.activate(None);
    left.act_show_trash.activate(None);
    left.act_hide_icons.activate(None);
    assert_eq!(shown_count(&desktops.grid_views()), 0, "Show Trash off stays off");
    assert!(left.item("c.txt").is_some_and(|i| i.widget.get_visible()), "the other icons are back");

    // Global Settings saves Show Trash in wallpapers.json: the desktop follows.
    config::set_show_trash(true).unwrap();
    assert!(wait_until(|| shown_count(&desktops.grid_views()) == 1, 3.0), "follows the saved choice");
    assert_unstacked(&desktops.grid_views(), "shown again");
    config::set_show_trash(false).unwrap();
    assert!(wait_until(|| shown_count(&desktops.grid_views()) == 0, 3.0));
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(config::icon_store_file()).unwrap()).unwrap();
    assert!(!saved.to_string().contains(TRASH_KEY), "a hidden Trash gives its cell back");
    desktops.shutdown();
    settle(0.1);
    let _ = std::fs::remove_dir_all(&bin);
}

/// Right click → Properties on a launcher: the shared dialog edits the file
/// in place (mode kept, other keys and actions kept), a symlinked launcher
/// becomes a regular file, and the icon and label follow at once.
fn launcher_properties(app: &gtk::Application) {
    use std::os::unix::fs::PermissionsExt;
    reset_desktop(&["notes.txt"]);
    let editor = desktop().join("editor.desktop");
    let original = "[Desktop Entry]\nType=Application\nName=Text Editor\nComment=Edit text\nExec=gedit %U\nIcon=accessories-text-editor\nX-Kept=1\nActions=new;\n\n[Desktop Action new]\nName=New Window\nExec=gedit --new-window\n";
    std::fs::write(&editor, original).unwrap();
    std::fs::set_permissions(&editor, std::fs::Permissions::from_mode(0o755)).unwrap();
    let shared = desktop().parent().unwrap().join("shared");
    std::fs::create_dir_all(&shared).unwrap();
    let target = shared.join("site.desktop");
    std::fs::write(&target, "[Desktop Entry]\nType=Link\nName=Web Site\nURL=https://example.org/\nIcon=web-browser\n").unwrap();
    std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o444)).unwrap();
    std::os::unix::fs::symlink(&target, desktop().join("site.desktop")).unwrap();
    let desktops = Desktops::new(app);
    desktops.set_workarea_source(Some(Rc::new(Fixture::default())));
    desktops.start();
    settle(0.3);
    let views = desktops.grid_views();
    let view = views.iter().find(|v| v.item("editor.desktop").is_some()).expect("the launcher is shown").clone();
    assert_eq!(view.item("editor.desktop").unwrap().label.text(), "Text Editor");

    // The menu: Properties only for a single launcher, in its own section.
    view.set_selected_names(["editor.desktop".to_string()]);
    let (menu, group) = menus::item_actions(&view, &editor.to_string_lossy());
    assert_eq!(menus::labels(&menu), vec![vec!["Open", "Rename", "Cut", "Copy", "Move to Trash"], vec!["Properties"]]);
    assert!(group.lookup_action("properties").unwrap().is_enabled());
    let (menu, group) = menus::item_actions(&view, &desktop().join("notes.txt").to_string_lossy());
    assert_eq!(menus::labels(&menu), vec![vec!["Open", "Rename", "Cut", "Copy", "Move to Trash"]]);
    assert!(group.lookup_action("properties").is_none(), "plain files have no Properties");
    view.set_selected_names(["editor.desktop".to_string(), "notes.txt".into()]);
    let (menu, _) = menus::item_actions(&view, &editor.to_string_lossy());
    assert_eq!(menus::labels(&menu).len(), 1, "not with several selected");
    view.set_selected_names(["editor.desktop".to_string()]);

    // Properties from the menu's action.
    let (_, group) = menus::item_actions(&view, &editor.to_string_lossy());
    group.activate_action("properties", None);
    settle(0.4);
    let dialog = view.show_launcher_properties(&editor.to_string_lossy()).expect("dialog");
    let d = dialog.widgets();
    assert!(d.window.is_visible());
    assert_eq!((d.name.text().as_str(), d.comment.text().as_str(), d.command.text().as_str()), ("Text Editor", "Edit text", "gedit %U"));
    assert_eq!(d.kind.text(), "Application");
    assert_eq!(d.location.text(), editor.to_string_lossy().as_ref());
    assert!(d.modified.is_some() && d.desktop_id.is_none() && d.restore.is_none());
    assert!(!d.save.is_sensitive());
    d.name.set_text("My Editor");
    d.terminal.set_active(true);
    assert!(d.save.is_sensitive());
    let chooser = dialog.open_icon_chooser();
    assert!(wait_until(|| chooser.is_loaded(), 20.0), "icons listed");
    assert_eq!(chooser.current(), "accessories-text-editor");
    chooser.choose("utilities-terminal");
    chooser.confirm();
    settle(0.2);
    assert_eq!(d.header_icon.icon_name().as_deref(), Some("utilities-terminal"));
    assert_eq!(d.icon_value.text(), "utilities-terminal");
    let _ = std::fs::create_dir_all(std::env::temp_dir().join("shots"));
    settle(0.5);
    let _ = std::process::Command::new("grim").arg(std::env::temp_dir().join("shots/desktop-properties.png")).status();
    d.save.emit_clicked();
    settle(0.2);
    assert!(!d.window.is_visible(), "Save closes the dialog");
    assert_eq!(std::fs::read_to_string(&editor).unwrap(),
        "[Desktop Entry]\nType=Application\nName=My Editor\nComment=Edit text\nExec=gedit %U\nIcon=utilities-terminal\nX-Kept=1\nActions=new;\nTerminal=true\n\n[Desktop Action new]\nName=New Window\nExec=gedit --new-window\n");
    assert_eq!(std::fs::metadata(&editor).unwrap().permissions().mode() & 0o7777, 0o755, "still executable (trusted)");
    // The icon and label follow (the folder monitor and the save's refresh).
    assert!(wait_until(|| view.item("editor.desktop").is_some_and(|i| i.label.text() == "My Editor"), 5.0), "label refreshed");
    assert_eq!(view.item("editor.desktop").unwrap().image.icon_name().as_deref(), Some("utilities-terminal"));

    // A symlinked link launcher: URL edited; the link becomes a regular file.
    let link = desktop().join("site.desktop");
    let dialog = view.show_launcher_properties(&link.to_string_lossy()).expect("dialog");
    let d = dialog.widgets();
    assert_eq!((d.kind.text().as_str(), d.command_label.text().as_str(), d.command.text().as_str()), ("Link", "URL:", "https://example.org/"));
    assert!(!WidgetExt::is_visible(&d.path) && !d.terminal.is_visible(), "links have no folder or terminal");
    d.command.set_text("https://example.com/docs");
    dialog.save().unwrap();
    let meta = std::fs::symlink_metadata(&link).unwrap();
    assert!(meta.file_type().is_file(), "a regular file now");
    assert_eq!(std::fs::read_to_string(&link).unwrap(), "[Desktop Entry]\nType=Link\nName=Web Site\nURL=https://example.com/docs\nIcon=web-browser\n");
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "[Desktop Entry]\nType=Link\nName=Web Site\nURL=https://example.org/\nIcon=web-browser\n", "the shared file is untouched");
    std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o644)).unwrap();
    desktops.shutdown();
    settle(0.1);
}

#[test]
fn desktop_headless() {
    let runtime = std::env::var("XDG_RUNTIME_DIR").unwrap_or_default();
    if runtime == "/run/user/1000" || runtime.is_empty() || std::env::var_os("WAYLAND_DISPLAY").is_none() || std::env::var_os("DESKTOP_UI_ISOLATED_TEST").is_none() {
        eprintln!("desktop_headless: skipped (run tests/run_headless_desktop.sh)");
        return;
    }
    let root = std::env::temp_dir().join(format!("ws-desk-ui-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let home = root.join("home");
    let bin = root.join("bin");
    std::fs::create_dir_all(home.join("Desktop")).unwrap();
    std::fs::create_dir_all(&bin).unwrap();
    std::env::set_var("HOME", &home);
    std::env::set_var("XDG_CONFIG_HOME", home.join(".config"));
    std::env::set_var("XDG_DATA_HOME", home.join(".local/share"));
    std::env::set_var("XDG_CACHE_HOME", home.join(".cache"));
    std::env::set_var("PATH", format!("{}:{}", bin.display(), std::env::var("PATH").unwrap_or_default()));
    assert!(config::config_file().starts_with(&home) && config::order_config().starts_with(&home) && config::icon_store_file().starts_with(&home) && config::desktop_dir().starts_with(&home));
    fake(&bin, "systemd-run", "exit 0");
    launch::set_systemd_run_path(Some(bin.join("systemd-run")));
    let notes: Rc<RefCell<Vec<(String, String)>>> = Rc::default();
    let n = notes.clone();
    view::set_notify_hook(Some(Rc::new(move |s, b| n.borrow_mut().push((s.into(), b.into())))));
    gtk::init().unwrap();
    let app = gtk::Application::new(None::<&str>, gio::ApplicationFlags::NON_UNIQUE);
    let env = Env { root: root.clone(), bin, notes };
    // DESKTOP_SCENARIO (from the runner) runs only the scenarios whose name contains it.
    let only = std::env::var("DESKTOP_SCENARIO").unwrap_or_default();
    let scenarios: Vec<(&str, Box<dyn Fn()>)> = vec![
        ("layer_surfaces_and_workareas", Box::new(|| layer_surfaces_and_workareas(&env, &app))),
        ("visibility", Box::new(|| visibility(&app))),
        ("efficiency", Box::new(|| efficiency(&env, &app))),
        ("interaction", Box::new(|| interaction(&env, &app))),
        ("similar_names", Box::new(|| similar_names(&app))),
        ("programs", Box::new(|| programs(&env, &app))),
        ("stacked_icons", Box::new(|| stacked_icons(&app))),
        ("trash_icon", Box::new(|| trash_icon(&app))),
        ("dead_zones", Box::new(|| dead_zones(&app))),
        ("launcher_properties", Box::new(|| launcher_properties(&app))),
        ("icon_sizes", Box::new(|| icon_sizes(&app))),
        ("thumbnails", Box::new(|| thumbnails(&env, &app))),
        ("overlapping_outputs", Box::new(|| overlapping_outputs(&app))),
        ("slideshow", Box::new(|| slideshow(&env, &app))),
        ("files_dnd", Box::new(|| files_dnd(&app))),
    ];
    for (name, scenario) in &scenarios {
        if only.is_empty() || name.contains(only.as_str()) {
            scenario();
            println!("desktop_headless: {name} passed");
        }
    }
    println!("desktop_headless: all scenarios passed");
    let _ = std::fs::remove_dir_all(&root);
}

// ------------------------------------------------------------- slideshow

/// Issue #96: the drawn wallpaper changes by itself, Next Wallpaper works, a
/// restarted desktop goes on where it was, and a choice by hand ends it.
fn slideshow(env: &Env, app: &gtk::Application) {
    use tessel_shell::wallpaper_slideshow::{self as slides, SlideshowConfig};
    reset_desktop(&[]);
    let folder = env.root.join("slides");
    std::fs::create_dir_all(folder.join("more")).unwrap();
    for (name, color) in [("a.png", 0xc80000ffu32), ("b.png", 0x00c800ff), ("more/c.png", 0x0000c8ff)] {
        colored_png(&folder.join(name), 640, 360, color);
    }
    std::fs::write(folder.join("broken.png"), "not a picture").unwrap();
    let hand = env.root.join("hand.png");
    colored_png(&hand, 640, 360, 0xc8c800ff);
    let monitors = monitors_sorted();
    let names: Vec<String> = monitors.iter().map(|m| m.connector().unwrap().to_string()).collect();
    let probes: Vec<(i32, i32)> = monitors.iter().map(|m| { let g = m.geometry(); (g.x() + g.width() - 30, g.y() + g.height() - 30) }).collect();
    let drawn = |color: [u8; 3]| wait_until(|| probes.iter().all(|p| screen_pixel(*p) == color), 4.0);
    let (red, green, blue, yellow) = ([200, 0, 0], [0, 200, 0], [0, 0, 200], [200, 200, 0]);
    let saved = || serde_json::from_str::<Value>(&std::fs::read_to_string(config::config_file()).unwrap()).unwrap();
    // One display keeps its own placement and colour.
    std::fs::write(config::config_file(), json!({&names[1]: {"file_path": hand.to_str(), "mode": "Stretch", "color": "rgb(1,2,3)"}}).to_string()).unwrap();

    let desktops = Desktops::new(app);
    desktops.start();
    assert!(!desktops.slideshow_on(), "off without settings");
    settle(0.5);
    let settings = SlideshowConfig { enabled: true, folder: Some(folder.to_str().unwrap().into()), interval: 3600, ..Default::default() };
    slides::save(&slides::config_path(), &settings).unwrap();
    assert!(drawn(red), "turned on in Settings: the first picture on both displays");
    assert_eq!(saved()[&names[1]], json!({"file_path": folder.join("a.png"), "mode": "Stretch", "color": "rgb(1,2,3)"}));
    assert_eq!(desktops.textures.borrow_mut().len(), 1, "one texture for both displays, the old ones freed");
    // The real menu's action.
    let view = desktops.monitor_desktop(&names[0]).unwrap();
    assert!(menus::labels(&menus::background_model(false, desktops.slideshow_on()))[3].contains(&"Next Wallpaper".to_string()));
    // A real right click, then a real click on Next Wallpaper.
    // The pointer's positions count from the corner of the whole layout, which
    // an earlier scenario may have moved off 0,0.
    let whole = monitors[1..].iter().fold(monitors[0].geometry(), |all, m| all.union(&m.geometry()));
    let extent = (whole.width(), whole.height());
    let mut pointer = vptr::Pointer::new((extent.0 as u32, extent.1 as u32)).expect("virtual pointer");
    let origin = monitors[0].geometry();
    let mut click = |x: f64, y: f64, code: u32| {
        pointer.move_to((origin.x() - whole.x()) as f64 + x, (origin.y() - whole.y()) as f64 + y);
        settle(0.2);
        pointer.press(code, true);
        settle(0.1);
        pointer.press(code, false);
        settle(0.5);
    };
    click(500.0, 20.0, 0x111);
    shot("slideshow-menu");
    let entry = label_in(view.window.upcast_ref(), "Next Wallpaper").expect("in the open menu");
    let native = entry.native().unwrap();
    let popup = native.surface().unwrap().downcast::<gdk::Popup>().unwrap();
    let (dx, dy) = native.surface_transform();
    let at = entry.compute_point(&native, &gtk::graphene::Point::new(entry.width() as f32 / 2.0, entry.height() as f32 / 2.0)).unwrap();
    click(popup.position_x() as f64 + dx + at.x() as f64, popup.position_y() as f64 + dy + at.y() as f64, 0x110);
    assert!(drawn(green), "clicked in the menu");
    let next = || menus::background_actions(&view).lookup_action("next_wallpaper").unwrap().activate(None);
    next();
    assert!(drawn(blue), "the broken picture is skipped");
    assert!(env.notes.borrow().iter().all(|(s, _)| s != "Could not set the wallpaper"), "and says nothing");
    assert_eq!(desktops.textures.borrow_mut().len(), 1);
    // A short interval: the pictures change on their own.
    slides::update(&slides::config_path(), |c| c.interval = slides::MIN_INTERVAL).unwrap();
    assert!(wait_until(|| screen_pixel(probes[0]) == red, 8.0), "changed by the timer");
    slides::update(&slides::config_path(), |c| c.interval = 3600).unwrap();
    settle(0.5);
    let place = desktops.slideshow().unwrap().shown();
    drop(view);
    desktops.shutdown();
    settle(0.3);
    // The next shell shows the same picture, and goes on after it.
    let desktops = Desktops::new(app);
    desktops.start();
    settle(0.5);
    assert_eq!(desktops.slideshow().unwrap().shown(), place);
    assert!(drawn(red));
    desktops.slideshow().unwrap().next();
    assert!(drawn(green));
    // The wallpaper window: another colour keeps it on, a picture ends it.
    let view = desktops.monitor_desktop(&names[0]).unwrap();
    tessel_shell::desktop::settings::show_wallpaper_manager(&view);
    let window = desktops.wallpaper_window.borrow().clone().unwrap();
    let first = window.controls.iter().find(|c| c.key == names[0]).unwrap();
    first.color.set_rgba(&gdk::RGBA::parse("#445566").unwrap());
    let card = window.slideshow.clone();
    assert!(card.switch.is_active() && card.options.is_visible());
    desktops.slideshow().unwrap().next();
    assert!(drawn(blue));
    assert!(wait_until(|| first.chooser.label().unwrap() == "c.png", 4.0), "the window follows the slideshow");
    // Its own slideshow settings, as in Global Settings.
    card.interval.set_selected(5);
    assert_eq!(slides::load(&slides::config_path()).interval, 10_800);
    shot("wallpaper-window-slideshow-top");
    let scroll = card.card.ancestor(gtk::ScrolledWindow::static_type()).and_downcast::<gtk::ScrolledWindow>().unwrap();
    scroll.vadjustment().set_value(scroll.vadjustment().upper());
    settle(0.3);
    shot("wallpaper-window-slideshow");
    card.switch.set_active(false);
    assert!(wait_until(|| !desktops.slideshow_on(), 4.0), "turned off in the window");
    assert!(!card.options.is_visible());
    settle(0.3);
    shot("wallpaper-window-slideshow-off");
    card.switch.set_active(true);
    // Turned on, it goes on with the next picture.
    assert!(wait_until(|| desktops.slideshow_on(), 4.0) && drawn(red));
    desktops.slideshow().unwrap().next();
    assert!(drawn(green));
    desktops.slideshow().unwrap().next();
    assert!(drawn(blue));
    window.apply.emit_clicked();
    assert!(desktops.slideshow_on() && drawn(blue), "the window's older picture is not put back");
    first.selected_path.replace(Some(hand.to_str().unwrap().into()));
    window.apply.emit_clicked();
    assert!(!desktops.slideshow_on() && !slides::load(&slides::config_path()).enabled);
    assert!(wait_until(|| !card.switch.is_active(), 4.0), "the window shows that it is off");
    let pixels = || (screen_pixel(probes[0]), screen_pixel(probes[1]));
    assert!(wait_until(|| pixels() == (yellow, blue), 4.0), "{:?}, window {:?}, desktops {names:?}, saved {}", pixels(), window.controls.iter().map(|c| c.key.clone()).collect::<Vec<_>>(), saved());
    assert!(!menus::labels(&menus::background_model(false, desktops.slideshow_on()))[3].contains(&"Next Wallpaper".to_string()));
    window.window.close();
    drop(view);
    desktops.shutdown();
    std::fs::remove_file(slides::config_path()).unwrap();
    std::fs::remove_file(config::config_file()).unwrap();
    settle(0.3);
}

// ------------------------------------------------------------ thumbnails

fn colored_png(path: &Path, width: i32, height: i32, color: u32) {
    let pixbuf = gtk::gdk_pixbuf::Pixbuf::new(gtk::gdk_pixbuf::Colorspace::Rgb, false, 8, width, height).unwrap();
    pixbuf.fill(color);
    pixbuf.savev(path, "png", &[]).unwrap();
}

/// Issue #93: images and videos show their picture at every icon size and
/// scale, follow the file and Files' Show Previews, and stay ordinary icons
/// for selecting and dragging. The video's thumbnailer is a private one.
fn thumbnails(env: &Env, app: &gtk::Application) {
    use tessel_shell::desktop::icon_layout::IconSize;
    const RED: [u8; 3] = [0xe0, 0x20, 0x20];
    const GREEN: [u8; 3] = [0x20, 0xc0, 0x40];
    reset_desktop(&["notes.txt", "broken.png"]);
    let previews = tessel_shell::desktop::thumbnails::previews_file();
    assert!(previews.starts_with(&env.root));
    let _ = std::fs::remove_file(&previews);
    std::fs::create_dir_all(desktop().join("Folder.png")).unwrap();
    colored_png(&desktop().join("wide.png"), 800, 400, 0xe02020ff);
    colored_png(&desktop().join("tall.png"), 300, 600, 0x2040e0ff);
    let launcher = "[Desktop Entry]\nType=Application\nName=Tool\nExec=true\nIcon=utilities-terminal\n";
    std::fs::write(desktop().join("tool.desktop"), launcher).unwrap();
    // A real clip and ffmpeg where there is one, else a picture copied into place.
    let clip = desktop().join("clip.mp4");
    let frame = env.root.join("frame.png");
    colored_png(&frame, 640, 360, 0x20c040ff);
    let made = std::process::Command::new("ffmpeg").args(["-v", "error", "-y", "-f", "lavfi", "-i", "testsrc=size=640x360:rate=10:duration=1", "-pix_fmt", "yuv420p"]).arg(&clip).status().is_ok_and(|s| s.success());
    let command = if made { "exec ffmpeg -v error -y -i \"$1\" -frames:v 1 -vf scale=$3:-2 -c:v png -f image2 \"$2\"".to_owned() } else {
        std::fs::write(&clip, b"\0\0\0\x18ftypmp42\0\0\0\0mp42isom").unwrap();
        format!("exec cp '{}' \"$2\"", frame.display())
    };
    println!("thumbnails: video through {}", if made { "ffmpeg" } else { "a copied frame" });
    let log = env.root.join("thumbnailer.log");
    fake(&env.bin, "video-thumb", &format!("echo run >> '{}'\n{command}", log.display()));
    let data = tessel_core::paths::data_home().join("thumbnailers");
    assert!(data.starts_with(&env.root));
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(data.join("video.thumbnailer"), format!("[Thumbnailer Entry]\nExec={} %i %o %s\nMimeType=video/mp4;\n", env.bin.join("video-thumb").display())).unwrap();

    let desktops = Desktops::new(app);
    desktops.set_workarea_source(Some(Rc::new(Fixture::default())));
    desktops.start();
    let monitors = monitors_sorted();
    let conn = monitors[0].connector().unwrap().to_string();
    let first = || desktops.monitor_desktop(&conn).unwrap();
    let shown = |name: &str| first().item(name).and_then(|i| i.thumbnail()).map(|t| (t.width(), t.height()));
    assert!(wait_until(|| shown("wide.png").is_some() && shown("tall.png").is_some() && shown("clip.mp4").is_some(), 15.0),
        "{:?} {:?} {:?}", shown("wide.png"), shown("tall.png"), shown("clip.mp4"));
    assert_eq!((shown("wide.png"), shown("tall.png"), shown("clip.mp4")), (Some((64, 32)), Some((32, 64)), Some((64, 36))));
    settle(1.0);
    for name in ["notes.txt", "broken.png", "Folder.png", "tool.desktop"] {
        assert_eq!(shown(name), None, "{name}");
    }
    assert_eq!(first().item("tool.desktop").unwrap().image.icon_name().as_deref(), Some("utilities-terminal"));
    assert_eq!(first().item("Folder.png").unwrap().image.icon_name().as_deref(), Some("folder"));
    let video_runs = || std::fs::read_to_string(&log).map_or(0, |t| t.lines().count());
    assert_eq!(video_runs(), 1);
    let cache = tessel_core::paths::cache_home().join("thumbnails/normal");
    assert!(cache.starts_with(&env.root));
    assert_eq!(std::fs::read_dir(&cache).unwrap().count(), 1, "the video's entry, no temporary files");

    // On screen: the colour at the middle of the icon, none above the wide
    // picture (its shape is kept), in a slot as big as any other icon's.
    let near = |a: [u8; 3], b: [u8; 3]| a.iter().zip(b).all(|(a, b)| a.abs_diff(b) < 12);
    let pixel = |name: &str, dy: f64| {
        let view = first();
        let image = view.item(name).unwrap().image.clone();
        let (w, h) = (image.width() as f32, image.height() as f32);
        let at = image.compute_point(&view.window, &gtk::graphene::Point::new(w / 2.0, h / 2.0)).unwrap();
        screen_pixel((view.origin.0 as i32 + at.x() as i32, view.origin.1 as i32 + (at.y() as f64 + dy * h as f64) as i32))
    };
    settle(0.3);
    assert!(near(pixel("wide.png", 0.0), RED), "{:?}", pixel("wide.png", 0.0));
    assert!(!near(pixel("wide.png", -0.4), RED), "not stretched");
    let slot = |name: &str| { let i = first().item(name).unwrap().image.clone(); (i.width(), i.height()) };
    assert_eq!((slot("wide.png"), slot("tall.png"), slot("notes.txt")), ((64, 64), (64, 64), (64, 64)));
    shot("thumbs-medium");

    // Every icon size: the old picture stays until the sharper one is here.
    for (size, side) in [(IconSize::Large, 96), (IconSize::Small, 48), (IconSize::Medium, 64)] {
        desktops.set_icon_size(size).unwrap();
        assert!(shown("wide.png").is_some(), "never back to the type icon");
        assert!(wait_until(|| shown("wide.png") == Some((side, side / 2)) && shown("clip.mp4").is_some_and(|s| s.0 == side), 5.0), "{size:?} {:?}", shown("wide.png"));
        settle(0.3);
        assert_eq!(slot("wide.png"), (side, side));
        assert!(near(pixel("wide.png", 0.0), RED), "{size:?}");
        shot(&format!("thumbs-{}", size.key()));
    }
    assert_eq!(video_runs(), 1, "one entry serves every size");

    // Selecting and a refresh change nothing; a changed file gets its new picture.
    let item = first().item("wide.png").unwrap();
    first().set_selected_names(["wide.png".to_owned()]);
    desktops.workareas_changed();
    assert!(Rc::ptr_eq(&item, &first().item("wide.png").unwrap()) && item.highlight.has_css_class("selected") && shown("wide.png").is_some());
    colored_png(&desktop().join("wide.png"), 400, 400, 0x20c040ff);
    assert!(wait_until(|| shown("wide.png") == Some((64, 64)), 5.0), "follows the file: {:?}", shown("wide.png"));
    settle(0.3);
    assert!(near(pixel("wide.png", 0.0), GREEN));

    // A real drag: the icon moves, shows its picture on the way, the file stays.
    let extent = monitors.iter().fold((0, 0), |(w, h), m| { let g = m.geometry(); (w.max(g.x() + g.width()), h.max(g.y() + g.height())) });
    let mut pointer = vptr::Pointer::new((extent.0 as u32, extent.1 as u32)).expect("virtual pointer");
    let before = local_of(&first(), "wide.png");
    let from = icon_point(&first(), "wide.png");
    real_drag(&mut pointer, from, (640.0, 400.0), Some("thumbs-drag"));
    let after = local_of(&first(), "wide.png");
    assert!(after != before && after.0 > 400, "{before:?} -> {after:?}");
    assert!(desktop().join("wide.png").exists() && shown("wide.png").is_some());
    drop(pointer);

    // Files' Show Previews, live: off gives the type icons back.
    std::fs::create_dir_all(previews.parent().unwrap()).unwrap();
    let save = |text: &str| {
        let temp = previews.with_extension("tmp");
        std::fs::write(&temp, text).unwrap();
        std::fs::rename(&temp, &previews).unwrap();
    };
    save(r#"{"show_previews": false}"#);
    assert!(wait_until(|| shown("wide.png").is_none() && shown("clip.mp4").is_none(), 3.0), "off");
    assert!(first().item("wide.png").unwrap().image.gicon().is_some(), "the type icon is back");
    save(r#"{"show_previews": true}"#);
    assert!(wait_until(|| shown("wide.png").is_some() && shown("clip.mp4").is_some(), 5.0), "on");

    // Scale 2: twice the pixels, the same slot.
    let scale = |value: &str| assert!(std::process::Command::new("wlr-randr").args(["--output", &conn, "--scale", value]).status().unwrap().success());
    for (value, side) in [("2", 128), ("1.5", 128)] {
        scale(value);
        assert!(wait_until(|| shown("wide.png") == Some((side, side)), 8.0), "scale {value}: {:?}", shown("wide.png"));
        settle(0.5);
        assert_eq!(slot("wide.png"), (64, 64));
        shot(&format!("thumbs-scale-{value}"));
    }
    scale("1");
    assert!(wait_until(|| shown("wide.png") == Some((64, 64)), 8.0), "{:?}", shown("wide.png"));
    assert_eq!(video_runs(), 1);
    desktops.shutdown();
    assert_eq!(desktops.thumbnails.load().2, 0);
    settle(0.5);
    let _ = std::fs::remove_file(&previews);
}

// ------------------------------------------------- drag and drop with Files

/// A zwlr_virtual_pointer_v1 on the private compositor, through
/// libwayland-client itself (already linked by the shell): real button and
/// motion events, so the compositor runs real Wayland drag-and-drop.
mod vptr {
    use std::ffi::{c_char, c_int, c_void, CStr};
    use std::ptr::{null, null_mut};

    #[repr(C)]
    pub struct WlMessage { name: *const c_char, signature: *const c_char, types: *const *const WlInterface }
    #[repr(C)]
    pub struct WlInterface { name: *const c_char, version: c_int, method_count: c_int, methods: *const WlMessage, event_count: c_int, events: *const WlMessage }
    struct Shared<T>(T);
    unsafe impl<T> Sync for Shared<T> {}

    macro_rules! c { ($s:literal) => { concat!($s, "\0").as_ptr() as *const c_char } }
    static NO_TYPES: Shared<[*const WlInterface; 5]> = Shared([null(); 5]);
    static CREATE_TYPES: Shared<[*const WlInterface; 2]> = Shared([null(), &POINTER.0 as *const WlInterface]);
    static POINTER_REQUESTS: Shared<[WlMessage; 9]> = Shared([
        WlMessage { name: c!("motion"), signature: c!("uff"), types: NO_TYPES.0.as_ptr() },
        WlMessage { name: c!("motion_absolute"), signature: c!("uuuuu"), types: NO_TYPES.0.as_ptr() },
        WlMessage { name: c!("button"), signature: c!("uuu"), types: NO_TYPES.0.as_ptr() },
        WlMessage { name: c!("axis"), signature: c!("uuf"), types: NO_TYPES.0.as_ptr() },
        WlMessage { name: c!("frame"), signature: c!(""), types: NO_TYPES.0.as_ptr() },
        WlMessage { name: c!("axis_source"), signature: c!("u"), types: NO_TYPES.0.as_ptr() },
        WlMessage { name: c!("axis_stop"), signature: c!("uu"), types: NO_TYPES.0.as_ptr() },
        WlMessage { name: c!("axis_discrete"), signature: c!("uufi"), types: NO_TYPES.0.as_ptr() },
        WlMessage { name: c!("destroy"), signature: c!(""), types: NO_TYPES.0.as_ptr() },
    ]);
    static POINTER: Shared<WlInterface> = Shared(WlInterface { name: c!("zwlr_virtual_pointer_v1"), version: 1, method_count: 9, methods: &POINTER_REQUESTS.0 as *const WlMessage, event_count: 0, events: null() });
    static MANAGER_REQUESTS: Shared<[WlMessage; 2]> = Shared([
        WlMessage { name: c!("create_virtual_pointer"), signature: c!("?on"), types: &CREATE_TYPES.0 as *const *const WlInterface },
        WlMessage { name: c!("destroy"), signature: c!(""), types: NO_TYPES.0.as_ptr() },
    ]);
    static MANAGER: Shared<WlInterface> = Shared(WlInterface { name: c!("zwlr_virtual_pointer_manager_v1"), version: 1, method_count: 2, methods: &MANAGER_REQUESTS.0 as *const WlMessage, event_count: 0, events: null() });

    // Resolved from the libwayland-client the shell already links (its own
    // #[link] here would put it before gtk4-layer-shell, whose shim must come first).
    extern "C" {
        static wl_registry_interface: WlInterface;
        static wl_seat_interface: WlInterface;
        fn wl_display_connect(name: *const c_char) -> *mut c_void;
        fn wl_display_disconnect(display: *mut c_void);
        fn wl_display_roundtrip(display: *mut c_void) -> c_int;
        fn wl_display_flush(display: *mut c_void) -> c_int;
        fn wl_proxy_get_version(proxy: *mut c_void) -> u32;
        fn wl_proxy_add_listener(proxy: *mut c_void, implementation: *const c_void, data: *mut c_void) -> c_int;
        fn wl_proxy_marshal_flags(proxy: *mut c_void, opcode: u32, interface: *const WlInterface, version: u32, flags: u32, ...) -> *mut c_void;
    }

    #[derive(Default)]
    struct Globals { manager: Option<u32>, seat: Option<u32> }
    #[repr(C)]
    struct RegistryListener {
        global: unsafe extern "C" fn(*mut c_void, *mut c_void, u32, *const c_char, u32),
        global_remove: unsafe extern "C" fn(*mut c_void, *mut c_void, u32),
    }
    unsafe extern "C" fn global(data: *mut c_void, _: *mut c_void, name: u32, interface: *const c_char, _: u32) {
        let globals = &mut *(data as *mut Globals);
        match CStr::from_ptr(interface).to_bytes() {
            b"zwlr_virtual_pointer_manager_v1" => globals.manager = Some(name),
            b"wl_seat" if globals.seat.is_none() => globals.seat = Some(name),
            _ => {}
        }
    }
    unsafe extern "C" fn global_remove(_: *mut c_void, _: *mut c_void, _: u32) {}
    static LISTENER: RegistryListener = RegistryListener { global, global_remove };

    pub struct Pointer { display: *mut c_void, pointer: *mut c_void, extent: (u32, u32), time: u32 }

    impl Pointer {
        /// `extent`: the whole output layout, so absolute motion is in global pixels.
        pub fn new(extent: (u32, u32)) -> Result<Pointer, String> {
            unsafe {
                let display = wl_display_connect(null());
                if display.is_null() {
                    return Err("no Wayland display".into());
                }
                let registry = wl_proxy_marshal_flags(display, 1, &wl_registry_interface, wl_proxy_get_version(display), 0, null_mut::<c_void>());
                let mut globals = Box::new(Globals::default());
                wl_proxy_add_listener(registry, &LISTENER as *const RegistryListener as *const c_void, &mut *globals as *mut Globals as *mut c_void);
                wl_display_roundtrip(display);
                let (Some(manager), Some(seat)) = (globals.manager, globals.seat) else {
                    wl_display_disconnect(display);
                    return Err("no zwlr_virtual_pointer_manager_v1 or wl_seat".into());
                };
                let manager = wl_proxy_marshal_flags(registry, 0, &MANAGER.0, 1, 0, manager, MANAGER.0.name, 1u32, null_mut::<c_void>());
                let seat = wl_proxy_marshal_flags(registry, 0, &wl_seat_interface, 1, 0, seat, wl_seat_interface.name, 1u32, null_mut::<c_void>());
                let pointer = wl_proxy_marshal_flags(manager, 0, &POINTER.0, 1, 0, seat, null_mut::<c_void>());
                wl_display_roundtrip(display);
                Ok(Pointer { display, pointer, extent, time: 1 })
            }
        }

        fn tick(&mut self) -> u32 {
            self.time += 16;
            self.time
        }

        fn frame(&mut self) {
            unsafe {
                wl_proxy_marshal_flags(self.pointer, 4, null(), 1, 0);
                wl_display_flush(self.display);
            }
        }

        pub fn move_to(&mut self, x: f64, y: f64) {
            let t = self.tick();
            unsafe { wl_proxy_marshal_flags(self.pointer, 1, null(), 1, 0, t, x.max(0.0) as u32, y.max(0.0) as u32, self.extent.0, self.extent.1) };
            self.frame();
        }

        /// The left button.
        pub fn button(&mut self, pressed: bool) { self.press(0x110, pressed) }

        /// Any button, by its evdev code (0x111 is the right one).
        pub fn press(&mut self, code: u32, pressed: bool) {
            let t = self.tick();
            unsafe { wl_proxy_marshal_flags(self.pointer, 2, null(), 1, 0, t, code, pressed as u32) };
            self.frame();
        }
    }

    impl Drop for Pointer {
        fn drop(&mut self) {
            unsafe {
                wl_proxy_marshal_flags(self.pointer, 8, null(), 1, 1);
                wl_display_roundtrip(self.display);
                wl_display_disconnect(self.display);
            }
        }
    }
}

/// A real pointer drag between two global points, keeping the GLib loop running.
/// `hover`: a screenshot taken just before letting go.
fn real_drag(pointer: &mut vptr::Pointer, from: (f64, f64), to: (f64, f64), hover: Option<&str>) {
    pointer.move_to(from.0, from.1);
    settle(0.2);
    pointer.button(true);
    settle(0.2);
    for step in 1..=4 {
        pointer.move_to(from.0 + 4.0 * step as f64, from.1 + 3.0 * step as f64);
        settle(0.05);
    }
    let (sx, sy) = (from.0 + 16.0, from.1 + 12.0);
    for step in 1..=30 {
        let t = step as f64 / 30.0;
        pointer.move_to(sx + (to.0 - sx) * t, sy + (to.1 - sy) * t);
        settle(0.03);
    }
    settle(0.3);
    if let Some(name) = hover {
        shot(name);
    }
    pointer.button(false);
    settle(0.5);
}

fn shot(name: &str) {
    let dir = std::env::temp_dir().join("shots");
    let _ = std::fs::create_dir_all(&dir);
    let _ = std::process::Command::new("grim").arg(dir.join(format!("{name}.png"))).status();
}

/// The global centre of a desktop icon's picture.
fn icon_point(view: &DesktopView, name: &str) -> (f64, f64) {
    let (x, y) = view.item_position(name).unwrap();
    let item = view.item(name).unwrap();
    (view.origin.0 as f64 + x + item.widget.width() as f64 / 2.0, view.origin.1 as f64 + y + 32.0)
}

/// Desktop icons dragged into a Files window (another process) with a real
/// pointer: on the folder view and on a folder; and back from Files onto the
/// desktop. Files sits on the second output at (1300, 20), 1240x680 (the
/// runner's rc.xml).
fn files_dnd(app: &gtk::Application) {
    use tessel_shell::desktop::trash::{self, TRASH_KEY};
    let Some(files_bin) = std::env::var_os("TESSEL_FILES_BIN").filter(|b| Path::new(b).exists()) else {
        println!("desktop_headless: files_dnd skipped (no TESSEL_FILES_BIN)");
        return;
    };
    reset_desktop(&["shot.png", "second.png", "third.png", "junk.txt"]);
    let _ = std::fs::remove_file(config::config_file()); // Show Trash on: an icon is dragged onto it
    let bin = trash::home_trash();
    let _ = std::fs::remove_dir_all(&bin);
    let pictures = tessel_core::paths::home().join("Pictures");
    let _ = std::fs::remove_dir_all(&pictures);
    std::fs::create_dir_all(pictures.join("Album")).unwrap();
    std::fs::write(pictures.join("from-files.txt"), "from files").unwrap();
    let desktops = Desktops::new(app);
    desktops.set_workarea_source(Some(Rc::new(Fixture::default())));
    desktops.start();
    settle(0.3);
    let monitors = monitors_sorted();
    let left = desktops.monitor_desktop(&monitors[0].connector().unwrap()).unwrap();
    assert!(left.window.is_layer_window(), "the desktop is a layer surface");
    let extent = monitors.iter().fold((0, 0), |(w, h), m| {
        let g = m.geometry();
        (w.max(g.x() + g.width()), h.max(g.y() + g.height()))
    });
    let second = geometry(&monitors[1]);
    let at = |x: f64, y: f64| (second.0 as f64 + x, second.1 as f64 + y);
    let mut files = std::process::Command::new(&files_bin).arg(&pictures).spawn().expect("Files starts");
    settle(4.0);
    shot("dnd-0-start");
    let mut pointer = vptr::Pointer::new((extent.0 as u32, extent.1 as u32)).expect("virtual pointer");
    let mut results = Vec::new();

    // Onto the empty part of Files' folder view: the file moves to Pictures.
    real_drag(&mut pointer, icon_point(&left, "shot.png"), at(470.0, 500.0), Some("dnd-1-hover"));
    shot("dnd-1-view");
    let ok = wait_until(|| pictures.join("shot.png").exists() && !desktop().join("shot.png").exists(), 5.0);
    results.push(("desktop -> Files folder view moves", ok));
    settle(0.5);
    assert!(left.item("shot.png").is_none() || !ok, "the moved icon is gone");

    // Onto a folder in Files: moved into it.
    real_drag(&mut pointer, icon_point(&left, "second.png"), at(322.0, 160.0), None);
    shot("dnd-2-folder");
    let ok = wait_until(|| pictures.join("Album/second.png").exists() && !desktop().join("second.png").exists(), 5.0);
    results.push(("desktop -> Files folder moves into it", ok));

    // On the desktop itself: still a move of the icon, and the file stays.
    settle(0.5);
    let before = local_of(&left, "third.png");
    real_drag(&mut pointer, icon_point(&left, "third.png"), (640.0, 400.0), Some("dnd-2-hover-desktop"));
    settle(0.5);
    let after = left.item("third.png").map(|_| local_of(&left, "third.png"));
    results.push(("desktop icon moved on the desktop", after.is_some_and(|a| a != before && a.0 > 400) && desktop().join("third.png").exists()));
    println!("files_dnd: third.png {before:?} -> {after:?}");

    // Onto the desktop's Trash icon: trashed.
    real_drag(&mut pointer, icon_point(&left, "junk.txt"), icon_point(&left, TRASH_KEY), None);
    let ok = wait_until(|| !desktop().join("junk.txt").exists() && bin.join("files/junk.txt").exists(), 5.0);
    results.push(("desktop icon onto the Trash icon", ok));

    // From Files onto the desktop: the desktop asks Copy or Move; Move.
    settle(0.5);
    left.state.borrow_mut().dropped_files = None;
    real_drag(&mut pointer, at(483.0, 160.0), (700.0, 560.0), None);
    shot("dnd-3-to-desktop");
    let asked = wait_until(|| left.state.borrow().dropped_files.as_ref().is_some_and(|f| f.len() == 1), 3.0);
    if asked {
        left.handle_drop("move");
    }
    let ok = asked && wait_until(|| desktop().join("from-files.txt").exists() && !pictures.join("from-files.txt").exists(), 5.0);
    results.push(("Files -> desktop (Move Here)", ok));
    shot("dnd-4-end");

    for (what, ok) in &results {
        println!("files_dnd: {what}: {}", if *ok { "ok" } else { "FAILED" });
    }
    let _ = files.kill();
    let _ = files.wait();
    drop(pointer);
    desktops.shutdown();
    settle(0.1);
    let _ = std::fs::remove_dir_all(&bin);
    assert!(results.iter().all(|(_, ok)| *ok), "{results:?}");
}
