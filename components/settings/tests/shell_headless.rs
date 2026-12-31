//! Private-compositor coverage of navigation, lifecycle, search and the
//! shared header (port of test_global_ui.py), plus byte/ordering parity of
//! the search index with Python. Run only through tests/run_headless.sh
//! (tests/headless.sh); outside it this binary refuses to run.
use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;
use std::time::{Duration, Instant};

use tessel_settings::gs_base::style::{self, footer, page_header, symbolic_icon, unify_header, align_page_gutter, HeaderIcon, PAGE_MARGIN};
use tessel_settings::gs_base::{tags, Host, SettingsPage};
use tessel_settings::window::{GlobalSettingsWindow, PageFactory, SECTIONS};
use gtk::prelude::*;
use gtk::{gdk, gio, glib};

fn test_app() -> gtk::Application {
    static SEQUENCE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = SEQUENCE.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    gtk::Application::new(Some(&format!("org.tessel.TestSearch{n}")), gio::ApplicationFlags::NON_UNIQUE)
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

type Events = Rc<RefCell<Vec<(String, String)>>>;

struct Fixture {
    app: gtk::Application,
    window: GlobalSettingsWindow,
    events: Events,
    blocked: Rc<RefCell<HashSet<String>>>,
    controls: Rc<RefCell<std::collections::HashMap<String, gtk::Switch>>>,
}

fn count(events: &Events, kind: &str, section: &str) -> usize {
    events.borrow().iter().filter(|(k, s)| k == kind && s == section).count()
}

fn lifecycle(page: SettingsPage, events: &Events, blocked: &Rc<RefCell<HashSet<String>>>, section: &str) -> SettingsPage {
    let (e1, e2, e3, b) = (events.clone(), events.clone(), events.clone(), blocked.clone());
    let (s1, s2, s3, s4) = (section.to_owned(), section.to_owned(), section.to_owned(), section.to_owned());
    page.with_close(move || e1.borrow_mut().push(("close".into(), s1.clone())))
        .with_activate(move || e2.borrow_mut().push(("activate".into(), s2.clone())))
        .with_deactivate(move || e3.borrow_mut().push(("deactivate".into(), s3.clone())))
        .with_can_close(move || !b.borrow().contains(&s4))
}

fn fixture(search_pages: bool) -> Fixture {
    let app = test_app();
    app.register(gio::Cancellable::NONE).unwrap();
    let events: Events = Rc::default();
    let blocked: Rc<RefCell<HashSet<String>>> = Rc::default();
    let controls: Rc<RefCell<std::collections::HashMap<String, gtk::Switch>>> = Rc::default();
    let (e, b, c) = (events.clone(), blocked.clone(), controls.clone());
    let factory: PageFactory = Rc::new(move |section: &str, _host: &Host| {
        e.borrow_mut().push(("create".into(), section.into()));
        if !search_pages {
            return Ok(lifecycle(SettingsPage::new(gtk::Label::new(Some(section))), &e, &b, section));
        }
        let content = gtk::Box::new(gtk::Orientation::Vertical, 16);
        content.append(&gtk::Label::new(Some(section)));
        content.append(&gtk::Box::builder().height_request(900).build());
        let label = gtk::Label::builder().label(if section == "notifications" { "Do Not Disturb" } else { "Location" })
            .xalign(0.0).build();
        let control = gtk::Switch::builder().halign(gtk::Align::Start).build();
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        row.append(&label);
        row.append(&control);
        content.append(&row);
        let scroll = gtk::ScrolledWindow::builder().vexpand(true).hexpand(true).build();
        scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        scroll.set_child(Some(&content));
        let page = lifecycle(SettingsPage::new(scroll), &e, &b, section);
        page.add_target("dnd_switch", &control);
        page.add_target("location", &control);
        c.borrow_mut().insert(section.to_owned(), control);
        Ok(page)
    });
    let window = GlobalSettingsWindow::new(&app, Some(factory));
    window.show_section("audio").unwrap();
    window.window.present();
    settle(0.05);
    Fixture { app, window, events, blocked, controls }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.window.cleanup();
        self.window.window.destroy();
        self.app.quit();
        settle(0.02);
    }
}

fn search(f: &Fixture, text: &str) {
    f.window.search.grab_focus();
    f.window.set_search(text);
    settle(0.35);
}

fn rows(f: &Fixture) -> Vec<gtk::ListBoxRow> {
    let mut out = Vec::new();
    let mut child = f.window.search_results.first_child();
    while let Some(item) = child {
        child = item.next_sibling();
        out.push(item.downcast().unwrap());
    }
    out
}

fn row_setting(f: &Fixture, row: &gtk::ListBoxRow) -> (&'static str, &'static str) {
    let index: usize = tags::get_str(row, "setting").unwrap().parse().unwrap();
    let s = &f.window.search_index.items[index];
    (s.section, s.key)
}

fn sections_are_lazy_reused_and_cleaned_once() {
    let f = fixture(false);
    assert_eq!(*f.events.borrow(), vec![("create".to_string(), "audio".to_string()), ("activate".into(), "audio".into())]);
    assert_eq!(f.window.rows.borrow().len(), SECTIONS.len());
    for section in ["audio", "language", "audio"] {
        f.window.show_section(section).unwrap();
    }
    assert_eq!(count(&f.events, "create", "audio"), 1);
    assert_eq!(count(&f.events, "deactivate", "audio"), 1);
    assert_eq!(f.window.stack.visible_child_name().as_deref(), Some("audio"));
    f.window.window.close();
    assert!(f.window.closed.get());
    assert_eq!(count(&f.events, "close", "audio"), 1);
    assert_eq!(count(&f.events, "close", "language"), 1);
}

fn inflight_language_apply_prevents_close_and_returns_to_language() {
    let f = fixture(false);
    f.window.show_section("language").unwrap();
    f.blocked.borrow_mut().insert("language".into());
    f.window.show_section("audio").unwrap();
    f.window.window.close();
    assert!(!f.window.closed.get());
    assert_eq!(f.window.current_section().as_deref(), Some("language"));
    f.blocked.borrow_mut().clear();
    f.window.window.close();
    assert!(f.window.closed.get());
}

fn brightness_links_open_displays_without_a_duplicate_sidebar_page() {
    let f = fixture(false);
    assert!(!SECTIONS.iter().any(|s| s.0 == "brightness"));
    assert!(!f.window.rows.borrow().contains_key("brightness"));
    assert!(f.window.rows.borrow().contains_key("displays"));
    let args = tessel_settings::cli::parse(&["--section".into(), "brightness".into()]).unwrap();
    assert_eq!(args.section.as_deref(), Some("displays"));
    f.window.show_section("brightness").unwrap();
    assert_eq!(f.window.current_section().as_deref(), Some("displays"));
    assert_eq!(count(&f.events, "create", "displays"), 1);
    f.window.show_section("displays").unwrap();
    assert_eq!(count(&f.events, "create", "displays"), 1);
    assert!(f.window.show_section("nope").is_err());
}

fn failed_section_does_not_prevent_other_pages_and_can_retry() {
    let app = test_app();
    app.register(gio::Cancellable::NONE).unwrap();
    let fail = Rc::new(std::cell::Cell::new(true));
    let events: Events = Rc::default();
    let (fl, e) = (fail.clone(), events.clone());
    let factory: PageFactory = Rc::new(move |section: &str, _| {
        if fl.get() {
            return Err("Backend unavailable".into());
        }
        e.borrow_mut().push(("create".into(), section.into()));
        Ok(SettingsPage::new(gtk::Label::new(Some(section))))
    });
    let window = GlobalSettingsWindow::new(&app, Some(factory));
    window.show_section("network").unwrap();
    assert_eq!(window.current_section().as_deref(), Some("network"));
    let page = window.page("network").unwrap();
    let state = page.error_state.borrow().clone().unwrap();
    assert!(state.has_css_class("settings-error"));
    fail.set(false);
    // error_state is the empty-state box; its last child is the button.
    let button = state.last_child().unwrap().downcast::<gtk::Button>().unwrap();
    button.emit_clicked();
    assert_eq!(count(&events, "create", "network"), 1);
    window.show_section("audio").unwrap();
    assert_eq!(window.current_section().as_deref(), Some("audio"));
    window.cleanup();
    window.window.destroy();
}

fn search_is_lazy_and_restores_page_lifecycle() {
    let f = fixture(true);
    assert_eq!(f.events.borrow().len(), 2);
    search(&f, "maximum charge");
    assert_eq!(row_setting(&f, &rows(&f)[0]), ("battery", "charge"));
    search(&f, "temperature");
    assert!(rows(&f).iter().any(|r| row_setting(&f, r).0 == "weather"));
    assert_eq!(f.window.stack.visible_child_name().as_deref(), Some("__search__"));
    assert_eq!(f.events.borrow().iter().filter(|e| e.0 == "create").count(), 1);
    assert_eq!(count(&f.events, "deactivate", "audio"), 1);
    search(&f, "");
    assert_eq!(f.window.stack.visible_child_name().as_deref(), Some("audio"));
    assert_eq!(count(&f.events, "activate", "audio"), 2);
}

fn activating_match_opens_and_scrolls_to_control_without_changing_it() {
    let f = fixture(true);
    search(&f, "Do Not Disturb");
    assert_eq!(f.window.search_summary.text().as_str(), format!("{} result{}", rows(&f).len(), if rows(&f).len() == 1 { "" } else { "s" }));
    f.window.search.emit_by_name::<()>("activate", &[]);
    settle(0.3);
    assert_eq!(f.window.current_section().as_deref(), Some("notifications"));
    assert_eq!(f.window.search.text(), "");
    let control = f.controls.borrow()["notifications"].clone();
    assert!(!control.is_active(), "Finding a setting must not change its value");
    assert_eq!(gtk::prelude::GtkWindowExt::focus(&f.window.window).as_ref(), Some(control.upcast_ref::<gtk::Widget>()));
    assert!(control.has_css_class("settings-search-target"));
    let scroll = f.window.page("notifications").unwrap().widget.clone().downcast::<gtk::ScrolledWindow>().unwrap();
    assert!(scroll.vadjustment().value() > 100.0, "{}", scroll.vadjustment().value());
    assert_eq!(count(&f.events, "create", "notifications"), 1);
    search(&f, "Do Not Disturb");
    let first = rows(&f)[0].clone();
    f.window.search_results.emit_by_name::<()>("row-activated", &[&first]);
    settle(0.15);
    assert_eq!(count(&f.events, "create", "notifications"), 1);
}

fn weather_uses_explicit_search_target() {
    let f = fixture(true);
    search(&f, "weather location");
    let row = rows(&f).into_iter().find(|r| row_setting(&f, r).1 == "location").unwrap();
    f.window.search_results.emit_by_name::<()>("row-activated", &[&row]);
    settle(0.2);
    assert_eq!(f.window.current_section().as_deref(), Some("weather"));
    assert!(f.controls.borrow()["weather"].has_css_class("settings-search-target"));
}

/// `--section weather --key location` (what the panel's search runs for a
/// settings result): the page opens with that setting pointed out, and an
/// unknown key just opens the page.
fn show_setting_opens_the_page_at_the_setting() {
    let f = fixture(true);
    f.window.show_setting("weather", "location");
    settle(0.3);
    assert_eq!(f.window.current_section().as_deref(), Some("weather"));
    assert!(f.controls.borrow()["weather"].has_css_class("settings-search-target"));
    f.window.show_setting("audio", "no-such-setting");
    settle(0.2);
    assert_eq!(f.window.current_section().as_deref(), Some("audio"));
}

fn no_match_and_escape_do_not_close_window_or_launch_a_page() {
    let f = fixture(true);
    search(&f, "fixture-no-such-setting-zxy");
    assert!(rows(&f).is_empty());
    assert!(f.window.search_empty.is_visible());
    f.window.search.emit_by_name::<()>("activate", &[]);
    assert_eq!(f.window.current_section().as_deref(), Some("audio"));
    assert!(f.window.key(gdk::Key::Escape, gdk::ModifierType::empty()));
    assert!(!f.window.closed.get());
    assert_eq!(f.window.stack.visible_child_name().as_deref(), Some("audio"));
    assert_eq!(f.window.search.text(), "");
}

fn pages_share_one_header_and_sidebar_icons_are_symbolic() {
    let f = fixture(true);
    for row in f.window.rows.borrow().values() {
        let picture = row.child().unwrap().first_child().unwrap().downcast::<gtk::Image>().unwrap();
        let gicon = picture.gicon().unwrap();
        let names: Vec<String> = gicon.downcast_ref::<gio::ThemedIcon>().unwrap().names().iter().map(|n| n.to_string()).collect();
        let symbolic: Vec<&String> = names.iter().filter(|n| n.ends_with("-symbolic")).collect();
        assert!(!symbolic.is_empty(), "{names:?}");
        assert_eq!(names[..symbolic.len()].iter().collect::<Vec<_>>(), symbolic);
    }
    let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let heading = gtk::Box::new(gtk::Orientation::Horizontal, 18);
    let tile = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    tile.add_css_class("settings-tile");
    tile.append(&gtk::Image::from_icon_name("view-reveal-symbolic"));
    heading.append(&tile);
    let titles = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let title = gtk::Label::new(Some("Keep Awake"));
    title.add_css_class("title");
    let subtitle = gtk::Label::new(Some("Detail"));
    subtitle.add_css_class("subtitle");
    subtitle.add_css_class("muted");
    titles.append(&title);
    titles.append(&subtitle);
    heading.append(&titles);
    body.append(&heading);
    assert_eq!(unify_header(&body, None).as_ref(), Some(heading.upcast_ref::<gtk::Widget>()));
    assert_eq!(title.css_classes().iter().map(|c| c.to_string()).collect::<Vec<_>>(), vec!["gs-page-title"]);
    assert!(subtitle.has_css_class("gs-page-subtitle"));
    assert!(tile.has_css_class("gs-page-icon"));
    assert!(!tile.has_css_class("settings-tile"));
    assert_eq!(tile.first_child().unwrap().downcast::<gtk::Image>().unwrap().pixel_size(), 24);
    let page = gtk::Box::new(gtk::Orientation::Vertical, 0);
    for (text, css) in [("Notifications", "notification-heading"), ("Lead", "muted")] {
        let l = gtk::Label::new(Some(text));
        l.add_css_class(css);
        page.append(&l);
    }
    page.append(&gtk::Switch::new());
    let later = gtk::Label::new(Some("Applications"));
    later.add_css_class("muted");
    page.append(&later);
    let header = unify_header(&page, Some(HeaderIcon::Name("preferences-system-notifications-symbolic"))).unwrap();
    assert_eq!(header.parent().as_ref(), Some(page.upcast_ref::<gtk::Widget>()));
    assert_eq!(page.first_child().as_ref(), Some(&header));
    assert!(header.first_child().unwrap().is::<gtk::Image>());
    assert!(!later.has_css_class("gs-page-subtitle"));
    let status = gtk::Label::new(None);
    let connected = Rc::new(std::cell::Cell::new(false));
    let c = connected.clone();
    footer(&status, Some(Rc::new(move || c.get())));
    status.add_css_class("error");
    assert!(!status.has_css_class("error"), "not running is not shown as an error");
    connected.set(true);
    status.add_css_class("error");
    assert!(status.has_css_class("error"));
    assert!(status.has_css_class("gs-footer"));
    let shared = page_header("Title", Some("Subtitle"), Some("help-about-symbolic"));
    assert_eq!(shared.title.css_classes().iter().map(|c| c.to_string()).collect::<Vec<_>>(), vec!["gs-page-title"]);
    let breeze = std::path::Path::new("/usr/share/icons/breeze/actions/16/help-about-symbolic.svg");
    if breeze.is_file() {
        let ring = gtk::Image::from_gicon(&gio::FileIcon::new(&gio::File::for_path(breeze)));
        ring.set_pixel_size(24);
        style::symbolic_image(&ring); // re-resolves through symbolic names; the optical class follows the file
    }
    assert!(!symbolic_icon("help-about-symbolic", 16).has_css_class(style::OPTICAL_SCALE_CLASS));
    // A watched image that a page updates later, with a name the icon theme has
    // no symbolic file for (Breeze-based themes): the update must settle.
    let live = gtk::Image::from_icon_name("battery-good-symbolic");
    let updates = Rc::new(std::cell::Cell::new(0u32));
    let seen = updates.clone();
    // Connected first: a restarted emission starts again from this handler.
    live.connect_notify_local(Some("gicon"), move |_, _| {
        seen.set(seen.get() + 1);
        if seen.get() > 100 {
            eprintln!("symbolic_image keeps rewriting a themed icon");
            std::process::abort();
        }
    });
    style::symbolic_image(&live);
    updates.set(0);
    live.set_from_gicon(&gio::ThemedIcon::from_names(&["gs-test-missing-symbolic", "gs-test-missing"]));
    assert!(updates.get() >= 1);
    let themed = live.gicon().and_then(|icon| icon.downcast::<gio::ThemedIcon>().ok()).expect("themed icon kept");
    assert_eq!(themed.names().first().map(|name| name.to_string()).as_deref(), Some("gs-test-missing-symbolic"));
    let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let content = gtk::Box::builder().orientation(gtk::Orientation::Vertical).margin_start(20).margin_end(20).build();
    root.append(&content);
    let heading = gtk::Box::new(gtk::Orientation::Horizontal, 18);
    let tile = gtk::Image::from_icon_name("battery-good-symbolic");
    heading.append(&tile);
    let l = gtk::Label::new(Some("Battery"));
    l.add_css_class("title");
    heading.append(&l);
    content.append(&heading);
    let header = unify_header(&root, None);
    assert_eq!(align_page_gutter(&root, header.as_ref()), PAGE_MARGIN - 20);
    assert_eq!((content.margin_start(), content.margin_end()), (PAGE_MARGIN, PAGE_MARGIN));
    assert_eq!(align_page_gutter(&root, header.as_ref()), 0);
    tile.set_pixel_size(32);
    assert_eq!(tile.pixel_size(), 24);
    assert_eq!(shared.subtitle.unwrap().css_classes().iter().map(|c| c.to_string()).collect::<Vec<_>>(), vec!["gs-page-subtitle"]);
}

fn async_page_errors_use_the_shared_error_state() {
    let f = fixture(false);
    f.window.show_section("displays").unwrap();
    settle(0.05);
    let page = f.window.show_page_error("displays", "tessel-displays is not running.", Some("Displays are unavailable"),
                                        "dialog-warning-symbolic").unwrap();
    assert!(Rc::ptr_eq(&f.window.page("displays").unwrap(), &page));
    let state = page.error_state.borrow().clone().unwrap();
    assert!(state.has_css_class("gs-empty-state"));
    assert!(page.widget.first_child().unwrap().has_css_class("gs-page-header"));
    let title = state.first_child().unwrap().next_sibling().unwrap().downcast::<gtk::Label>().unwrap();
    assert_eq!(title.text(), "Displays are unavailable");
    assert!(f.events.borrow().contains(&("close".into(), "displays".into())));
    assert_eq!(f.window.stack.visible_child_name().as_deref(), Some("displays"));
    state.last_child().unwrap().downcast::<gtk::Button>().unwrap().emit_clicked();
    assert_eq!(count(&f.events, "create", "displays"), 2);
}

fn search_preserves_busy_page_close_guard() {
    let f = fixture(true);
    f.window.show_section("language").unwrap();
    f.blocked.borrow_mut().insert("language".into());
    search(&f, "volume");
    f.window.window.close();
    assert!(!f.window.closed.get());
    assert_eq!(f.window.current_section().as_deref(), Some("language"));
    assert_eq!(f.window.stack.visible_child_name().as_deref(), Some("language"));
    assert_eq!(f.window.search.text(), "");
    f.blocked.borrow_mut().clear();
    f.window.window.close();
    assert!(f.window.closed.get());
    assert_eq!(count(&f.events, "close", "language"), 1);
}

fn audio_result_reveals_nested_audio_page() {
    let app = test_app();
    app.register(gio::Cancellable::NONE).unwrap();
    let navigation = gtk::ListBox::new();
    let stack = gtk::Stack::new();
    for (key, title) in [("playback", "Playback"), ("inputs", "Input Devices")] {
        let row = gtk::ListBoxRow::new();
        tags::set_str(&row, tags::PAGE_NAME, key);
        row.set_child(Some(&gtk::Label::new(Some(title))));
        navigation.append(&row);
        stack.add_named(&gtk::Label::new(Some(title)), Some(key));
    }
    let s = stack.clone();
    navigation.connect_row_selected(move |_, row| {
        if let Some(row) = row {
            s.set_visible_child_name(&tags::get_str(row, tags::PAGE_NAME).unwrap());
        }
    });
    let root = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    root.append(&navigation);
    root.append(&stack);
    let r = root.clone();
    let window = GlobalSettingsWindow::new(&app, Some(Rc::new(move |_: &str, _: &Host| Ok(SettingsPage::new(r.clone())))));
    window.show_section("audio").unwrap();
    navigation.select_row(navigation.row_at_index(0).as_ref());
    window.window.present();
    settle(0.05);
    window.search.grab_focus();
    window.set_search("Input Devices");
    settle(0.35);
    window.search.emit_by_name::<()>("activate", &[]);
    settle(0.2);
    assert_eq!(window.current_section().as_deref(), Some("audio"));
    assert_eq!(stack.visible_child_name().as_deref(), Some("inputs"));
    assert_eq!(tags::get_str(&navigation.selected_row().unwrap(), tags::PAGE_NAME).as_deref(), Some("inputs"));
    window.cleanup();
    window.window.destroy();
}

/// SingletonTests: a second launch is forwarded to this primary (private bus)
/// and routes its --section into the existing window; --quit is refused
/// while a page is busy; --shortcuts toggles the overview.
fn repeated_launch_focuses_and_routes_section_in_existing_window() {
    use tessel_settings::app::{GlobalSettingsApplication, WindowFactory, APPLICATION_ID};
    let blocked = Rc::new(std::cell::Cell::new(false));
    let b = blocked.clone();
    let factory: WindowFactory = Rc::new(move |app: &gtk::Application| {
        let b = b.clone();
        GlobalSettingsWindow::new(app, Some(Rc::new(move |key: &str, _: &Host| {
            let b = b.clone();
            let page = SettingsPage::new(gtk::Label::new(Some(key)));
            if key == "language" {
                page.set_can_close(move || !b.get());
            }
            Ok(page)
        })))
    });
    let app = GlobalSettingsApplication::new(APPLICATION_ID, Some(factory), None);
    app.app.register(gio::Cancellable::NONE).unwrap();
    let hold = app.app.hold();
    app.show(Some("language"));
    settle(0.05);
    let window = app.window.borrow().clone().unwrap();
    let binary = env!("CARGO_BIN_EXE_tessel-settings");
    let run = |args: &[&str]| -> (i32, String, String) {
        let mut child = std::process::Command::new(binary).args(args)
            .stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn().unwrap();
        for _ in 0..200 {
            settle(0.03);
            if child.try_wait().unwrap().is_some() {
                break;
            }
        }
        let out = child.wait_with_output().unwrap();
        (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).into(), String::from_utf8_lossy(&out.stderr).into())
    };
    for (args, section) in [(&[][..], "language"), (&["--section", "audio"][..], "audio"), (&["--sec", "brightness"][..], "displays")] {
        let (code, _out, err) = run(args);
        assert_eq!(code, 0, "{err}");
        assert!(Rc::ptr_eq(&app.window.borrow().clone().unwrap().0, &window.0));
        assert_eq!(window.current_section().as_deref(), Some(section));
    }
    let (code, _, err) = run(&["--section", "bogus"]);
    assert_eq!(code, 2);
    assert!(err.contains("invalid choice: 'bogus'"), "{err}");
    let (code, _, _) = run(&["--shortcuts"]);
    assert_eq!(code, 0);
    assert!(app.cheat_sheet.borrow().as_ref().is_some_and(|s| !s.closed()));
    let (code, _, _) = run(&["--shortcuts"]);
    assert_eq!(code, 0);
    settle(0.05);
    assert!(app.cheat_sheet.borrow().as_ref().is_some_and(|s| s.closed()));
    window.show_section("language").unwrap();
    blocked.set(true);
    let (code, _, err) = run(&["--quit"]);
    assert_eq!((code, err.as_str()), (1, "A settings operation is still in progress.\n"));
    assert!(!window.closed.get());
    blocked.set(false);
    let (code, _, _) = run(&["--quit"]);
    assert_eq!(code, 0);
    assert!(window.closed.get());
    drop(hold);
    settle(0.05);
}

/// CombinedPagesTests with the real page crates: every section builds in one
/// window (private bus, fake HOME, no daemons), gets the shared header, and
/// closing releases everything. Error pages are allowed only where a
/// resident service is required and absent.
#[cfg(feature = "pages")]
fn every_real_section_builds_in_one_window() {
    let app = test_app();
    app.register(gio::Cancellable::NONE).unwrap();
    let window = GlobalSettingsWindow::new(&app, None);
    window.window.present();
    let mut errors = Vec::new();
    for (key, ..) in SECTIONS {
        window.show_section(key).unwrap();
        settle(0.25);
        let page = window.page(key).unwrap();
        assert_eq!(page.widget.root().as_ref(), Some(window.window.upcast_ref::<gtk::Root>()), "{key}");
        if page.error_state.borrow().is_some() {
            errors.push(key.to_string());
        }
        let title = style::find_title(&page.widget, 9).unwrap_or_else(|| panic!("{key}: no title"));
        let mut header = title.parent();
        while let Some(h) = header.clone() {
            if h.has_css_class("gs-page-header") { break; }
            header = h.parent();
        }
        assert!(header.is_some(), "{key}: no shared header");
    }
    println!("     error pages: {errors:?}");
    window.window.close();
    settle(0.3);
    assert!(window.closed.get());
}

/// Startup Apps is a sidebar section after Default Apps in SECTIONS, opens with
/// the shared header, is found by its words, and opening it writes nothing.
#[cfg(feature = "pages")]
fn startup_apps_section_is_in_the_sidebar_and_opens() {
    let keys: Vec<&str> = SECTIONS.iter().map(|s| s.0).collect();
    let at = keys.iter().position(|k| *k == "autostart").expect("autostart section");
    assert_eq!(keys[at - 1], "defaultapps");
    let app = test_app();
    app.register(gio::Cancellable::NONE).unwrap();
    let window = GlobalSettingsWindow::new(&app, None);
    window.window.present();
    let row = window.rows.borrow().get("autostart").cloned().expect("sidebar row");
    let mut labels = Vec::new();
    let mut stack = vec![row.clone().upcast::<gtk::Widget>()];
    while let Some(widget) = stack.pop() {
        if let Some(label) = widget.downcast_ref::<gtk::Label>() {
            labels.push(label.text().to_string());
        }
        let mut child = widget.first_child();
        while let Some(next) = child {
            child = next.next_sibling();
            stack.push(next);
        }
    }
    assert!(labels.iter().any(|l| l == "Startup Apps"), "{labels:?}");
    let config = std::path::PathBuf::from(std::env::var("XDG_CONFIG_HOME").unwrap()).join("autostart");
    window.show_section("autostart").unwrap();
    settle(0.4);
    let page = window.page("autostart").unwrap();
    assert!(page.error_state.borrow().is_none());
    assert_eq!(style::find_title(&page.widget, 9).map(|t| t.text().to_string()).as_deref(), Some("Startup Apps"));
    for query in ["autostart", "startup", "login apps"] {
        assert!(window.search_index.search(query).iter().any(|s| s.section == "autostart"), "{query}");
    }
    assert!(!config.exists(), "opening the page wrote {}", config.display());
    window.window.close();
    settle(0.3);
}

/// Issue #127: rc.xml as tessel-configure-session writes it, with the area
/// capture moved to Super+Shift+S and window tiling on (Super+W parks, and
/// Super+Shift+Left swaps tiles instead of moving to the previous monitor).
#[cfg(feature = "pages")]
fn info_rc(area_key: &str) -> String {
    format!(r#"<?xml version="1.0"?>
<labwc_config>
  <keyboard>
    <default/>
    <keybind key="A-Tab"><action name="Execute" command="/usr/bin/tessel-shell-cli switch-window"/></keybind>
    <keybind key="A-S-Tab"><action name="Execute" command="/usr/bin/tessel-shell-cli switch-window --reverse"/></keybind>
    <keybind key="Super_L" onRelease="yes"><action name="Execute" command="/usr/bin/tessel-dock --menu-hotkey"/></keybind>
    <keybind key="A-F9"><action name="Execute"><command>/usr/bin/tessel-capture --toggle-recording</command></action></keybind>
    <keybind key="Print"><action name="Execute"><command>/usr/bin/tessel-capture --capture screen</command></action></keybind>
    <keybind key="{area_key}"><action name="Execute"><command>/usr/bin/tessel-capture --capture area</command></action></keybind>
    <keybind key="S-Print"><action name="Execute"><command>/usr/bin/tessel-capture --capture window</command></action></keybind>
    <keybind key="A-Print"><action name="Execute"><command>/usr/bin/tessel-capture --capture workspace</command></action></keybind>
    <!-- Tessel keybindings begin: generated by tessel-configure-session. -->
    <keybind key="W-l"><action name="Execute" command="/usr/bin/tessel-shell-lock"/></keybind>
    <keybind key="W-C-Right"><action name="GoToDesktop" to="right"/></keybind>
    <keybind key="C-A-Left"><action name="GoToDesktop" to="left"/></keybind>
    <keybind key="W-1"><action name="GoToDesktop" to="1"/></keybind>
    <keybind key="W-S-1"><action name="SendToDesktop" to="1"/></keybind>
    <keybind key="W-S-w"><action name="Execute" command="/usr/bin/tessel-shell-cli show-activities"/></keybind>
    <keybind key="W-S-Left"><action name="MoveToOutput" direction="previous"/></keybind>
    <keybind key="W-S-Right"><action name="MoveToOutput" direction="next"/></keybind>
    <keybind key="W-S-t"><action name="Execute" command="/usr/bin/tessel-action snap-editor"/></keybind>
    <!-- Tessel keybindings end -->
    <!-- Tessel Tiling keyboard begin -->
    <keybind key="W-t"><action name="Tiling" command="float"/></keybind>
    <keybind key="W-w"><action name="Tiling" command="park"/></keybind>
    <keybind key="W-S-Left"><action name="Tiling" command="swap l"/></keybind>
    <!-- Tessel Tiling keyboard end -->
  </keyboard>
</labwc_config>
"#)
}

#[cfg(feature = "pages")]
fn popover_texts(popover: &gtk::Popover) -> (Vec<String>, Vec<String>) {
    // (every label's text, every key as "Ctrl + Print Screen")
    let (mut labels, mut keys) = (Vec::new(), Vec::new());
    let mut stack: Vec<gtk::Widget> = popover.child().into_iter().collect();
    while let Some(widget) = stack.pop() {
        if widget.has_css_class("gs-info-keys") {
            let mut caps = Vec::new();
            let mut cap = widget.first_child();
            while let Some(c) = cap {
                caps.push(c.downcast_ref::<gtk::Label>().map(|l| l.text().to_string()).unwrap_or_default());
                cap = c.next_sibling();
            }
            keys.push(caps.join(" + "));
            continue;
        }
        if let Some(label) = widget.downcast_ref::<gtk::Label>() {
            labels.push(label.text().to_string());
        }
        let mut child = widget.last_child();
        while let Some(c) = child {
            child = c.prev_sibling();
            stack.push(c);
        }
    }
    (labels, keys)
}

/// Issue #127: every page group with an info button opens a popover with what
/// the feature does and its keys as rc.xml has them now (a rebind shows at
/// once, a key tiling takes says so), and "Change shortcuts…" opens Keyboard
/// Shortcuts.
#[cfg(feature = "pages")]
fn info_buttons_show_current_shortcuts_and_open_keyboard_shortcuts() {
    use tessel_settings::gs_base::info::{self, FEATURES};
    use tessel_settings::gs_system::shortcuts_model::{default_keybinds_from, ShortcutStore, Shortcuts};
    let root = std::path::PathBuf::from(std::env::var("GS_ROOT").unwrap()).join("info127");
    std::fs::create_dir_all(&root).unwrap();
    let rc = root.join("rc.xml");
    std::fs::write(&rc, info_rc("W-S-s")).unwrap();
    let fallback = || default_keybinds_from(std::path::Path::new("/nonexistent/rc.xml.all"));
    let (path, dirs) = (rc.clone(), (root.join("tiling-state"), root.join("tiling-config")));
    tessel_settings::gs_system::shortcut_info::install_store(Rc::new(move || {
        let mut store = ShortcutStore::new(Some(&path), Some(Rc::new(|_| {})));
        store.defaults = Some(fallback());
        store.tiling_dirs = Some(dirs.clone());
        Box::new(store) as Box<dyn Shortcuts>
    }), Rc::new(fallback));
    let app = test_app();
    app.register(gio::Cancellable::NONE).unwrap();
    let window = GlobalSettingsWindow::new(&app, None);
    window.window.present();
    // (feature, a shortcut it lists, its key, the note beside the key)
    let expected: &[(&str, Option<(&str, &str, &str)>)] = &[
        ("capture", Some(("Capture an area", "Super + Shift + S", ""))),
        ("workspaces", Some(("Switch to workspace 1", "Super + 1", ""))),
        ("tiling", Some(("Toggle this window between tiled and floating", "Super + T", ""))),
        ("snap", Some(("Open the snap layout editor", "Super + Shift + T", ""))),
        ("switcher", Some(("Show all open windows (Activities)", "Super + Shift + W", ""))),
        ("app-menu", Some(("Open the application menu", "Left Super", ""))),
        ("lock", Some(("Lock screen", "Super + L", ""))),
        ("find-pointer", None),
        ("mouse-buttons", None),
        ("gestures", None),
    ];
    let mut seen = Vec::new();
    // Screenshots of two popovers, only in the private session (tests/headless.sh) and with grim.
    let runtime = std::env::var("XDG_RUNTIME_DIR").unwrap_or_default();
    let shots = std::path::Path::new("/usr/bin/grim").exists() && runtime != "/run/user/1000"
        && runtime.starts_with(std::env::var("GS_ROOT").unwrap().as_str());
    for (section, feature) in FEATURES {
        window.show_section(section).unwrap();
        settle(0.4);
        let page = window.page(section).unwrap();
        if feature.key == "gestures" {
            // The gestures card is on the Touchpad settings.
            let controls = page.controller::<tessel_settings::gs_system::input_page::InputControls>().expect("input controls");
            let index = controls.profiles.borrow().iter().position(|(name, _, _)| name == "touchpad").expect("touchpad profile");
            controls.selector.set_selected(index as u32);
            settle(0.3);
        }
        let buttons = info::info_buttons(&page.widget);
        let Some(button) = buttons.iter().find(|b| tags::get_str(*b, "info-feature").as_deref() == Some(feature.key)) else {
            panic!("{section}: no info button for {} (found {:?})", feature.key,
                   buttons.iter().map(|b| tags::get_str(b, "info-feature")).collect::<Vec<_>>());
        };
        assert_eq!(button.tooltip_text().as_deref(), Some("About this feature"));
        assert_eq!(button.icon_name().as_deref(), Some("help-about-symbolic"));
        assert!(button.has_css_class("flat"));
        assert!(button.is_drawable(), "{}: button not shown", feature.key);
        // As a user would: scrolled into view (the page scrolls to the focused widget), then clicked.
        button.grab_focus();
        settle(0.2);
        button.popup();
        settle(0.3);
        let popover = button.popover().unwrap();
        assert!(popover.is_visible(), "{}", feature.key);
        let (labels, keys) = popover_texts(&popover);
        assert!(labels.iter().any(|l| l == feature.title), "{}: {labels:?}", feature.key);
        assert!(labels.iter().any(|l| l == feature.description), "{}: {labels:?}", feature.key);
        let (_, check) = expected.iter().find(|(k, _)| *k == feature.key).unwrap();
        if let Some((id, key, note)) = check {
            assert!(labels.iter().any(|l| l == id), "{}: {labels:?}", feature.key);
            assert!(keys.iter().any(|k| k == key), "{}: {key} not in {keys:?}", feature.key);
            if !note.is_empty() {
                assert!(labels.iter().any(|l| l == note), "{}: {labels:?}", feature.key);
            }
        } else {
            assert!(keys.is_empty(), "{}: {keys:?}", feature.key);
        }
        if shots && (feature.key == "capture" || feature.key == "switcher") {
            settle(0.3);
            let shot = root.join(format!("info-{}.png", feature.key));
            let status = std::process::Command::new("/usr/bin/grim").arg(&shot).status();
            println!("     screenshot {}: {:?}", shot.display(), status.map(|s| s.success()));
        }
        if feature.key == "capture" {
            // Rebound on Keyboard Shortcuts while the page is open: the next opening shows the new key.
            popover.popdown();
            settle(0.1);
            std::fs::write(&rc, info_rc("C-A-s")).unwrap();
            button.popup();
            settle(0.3);
            let (_, keys) = popover_texts(&popover);
            assert!(keys.iter().any(|k| k == "Ctrl + Alt + S") && !keys.iter().any(|k| k == "Super + Shift + S"), "{keys:?}");
        }
        // "Change shortcuts…" opens Keyboard Shortcuts.
        let mut link = None;
        let mut stack: Vec<gtk::Widget> = popover.child().into_iter().collect();
        while let Some(widget) = stack.pop() {
            if let Some(l) = widget.downcast_ref::<gtk::LinkButton>() {
                link = Some(l.clone());
            }
            let mut child = widget.first_child();
            while let Some(c) = child {
                child = c.next_sibling();
                stack.push(c);
            }
        }
        let link = link.unwrap_or_else(|| panic!("{}: no link", feature.key));
        assert_eq!(link.label().as_deref(), Some("Change shortcuts…"));
        link.emit_by_name::<bool>("activate-link", &[]);
        settle(0.5);
        assert!(!popover.is_visible(), "{}: popover still open", feature.key);
        assert_eq!(window.current_section().as_deref(), Some("shortcuts"), "{}", feature.key);
        seen.push(feature.key);
    }
    println!("     info buttons checked: {seen:?}");
    window.window.close();
    settle(0.3);
}

/// The full-screen snap layout editor of the Desktop Behavior page, if open.
#[cfg(feature = "pages")]
fn snap_editor(window: &GlobalSettingsWindow) -> Option<(gtk::Window, gtk::Button)> {
    let page = window.page("behavior")?;
    let dock = page.controller::<tessel_settings::gs_desktop::dock::DockPage>()?;
    dock.extra_controls()?.snap_layouts.screen_editor().map(|(editor, _, done)| (editor, done))
}

#[cfg(feature = "pages")]
fn monitor_of(window: &gtk::Window) -> Option<String> {
    let surface = window.surface()?;
    WidgetExt::display(window).monitor_at_surface(&surface)?.connector().map(|c| c.to_string())
}

#[cfg(feature = "pages")]
fn wait_until(seconds: f64, condition: impl Fn() -> bool) -> bool {
    let end = Instant::now() + Duration::from_secs_f64(seconds);
    while Instant::now() < end {
        if condition() {
            return true;
        }
        settle(0.05);
    }
    condition()
}

/// Issue #114: `tessel-settings --snap-editor[=CONNECTOR]` (Super+Shift+T)
/// opens the full-screen snap layout editor on that screen, or on the one
/// under the pointer. Not running: Settings stays hidden and Done closes it
/// too. Running: it goes to Desktop Behavior under the editor and stays.
/// Needs OUTPUTS=2 and wtype.
#[cfg(feature = "pages")]
fn snap_editor_opens_full_screen_on_the_requested_or_pointer_screen() {
    use tessel_settings::app::GlobalSettingsApplication;
    let display = gdk::Display::default().unwrap();
    assert!(display.monitors().n_items() >= 2, "run with OUTPUTS=2");
    let app = GlobalSettingsApplication::new("org.tessel.TestSnapEditor", None, None);
    app.app.register(gio::Cancellable::NONE).unwrap();
    let hold = app.app.hold();
    let run = |args: &[&str]| app.command_line(&args.iter().map(|a| a.to_string()).collect::<Vec<_>>(), None);
    let opened_on = |window: &GlobalSettingsWindow, connector: &str| wait_until(4.0, || {
        snap_editor(window).is_some_and(|(editor, _)| editor.is_visible() && editor.is_fullscreen()
                                        && monitor_of(&editor).as_deref() == Some(connector))
    });

    // Not running: the editor alone, on HEADLESS-2; Done closes Settings too.
    assert_eq!(run(&["--snap-editor=HEADLESS-2"]), 0);
    let window = app.window.borrow().clone().expect("a Settings window");
    assert!(opened_on(&window, "HEADLESS-2"), "editor on {:?}", snap_editor(&window).and_then(|(e, _)| monitor_of(&e)));
    assert!(!window.window.is_visible(), "Settings is shown behind the editor");
    assert_eq!(window.current_section().as_deref(), Some("behavior"));
    let (editor, done) = snap_editor(&window).unwrap();
    assert_eq!(editor.transient_for(), None);
    done.emit_clicked();
    assert!(wait_until(2.0, || window.closed.get()), "Settings stays after Done");

    // Running and shown: Desktop Behavior under the editor on HEADLESS-1; Escape keeps Settings open.
    app.show(Some("audio"));
    settle(0.3);
    let window = app.window.borrow().clone().unwrap();
    assert_eq!(run(&["--snap-editor", "HEADLESS-1"]), 0);
    assert!(opened_on(&window, "HEADLESS-1"), "editor on {:?}", snap_editor(&window).and_then(|(e, _)| monitor_of(&e)));
    assert_eq!(window.current_section().as_deref(), Some("behavior"));
    let (editor, _) = snap_editor(&window).unwrap();
    assert_eq!(editor.transient_for().as_ref(), Some(window.window.upcast_ref::<gtk::Window>()));
    // Escape, as the editor's key handler does: it closes the editor window.
    editor.close();
    settle(0.4);
    assert!(snap_editor(&window).is_none());
    assert!(!window.closed.get() && window.window.is_visible(), "Settings closed with the editor");
    assert_eq!(window.current_section().as_deref(), Some("behavior"));
    window.window.close();
    assert!(wait_until(2.0, || window.closed.get()));

    // No screen named: the one under the pointer. F12/F11 warp the pointer onto the screen on the
    // right/left (tessel-wc may place HEADLESS-2 left of HEADLESS-1).
    let monitors = display.monitors();
    let mut placed: Vec<(i32, String)> = (0..monitors.n_items()).filter_map(|i| monitors.item(i).and_downcast::<gdk::Monitor>())
        .filter_map(|m| m.connector().map(|c| (m.geometry().x(), c.to_string()))).collect();
    placed.sort();
    let (left, right) = (placed[0].1.clone(), placed[placed.len() - 1].1.clone());
    assert_ne!(left, right, "{placed:?}");
    let root = std::env::var("GS_ROOT").unwrap();
    let runtime = std::env::var("XDG_RUNTIME_DIR").unwrap_or_default();
    assert!(runtime.starts_with(&root), "not the private session");
    let rc = std::path::Path::new(&root).join("cfg/rc.xml");
    std::fs::write(&rc, r#"<?xml version="1.0"?>
<labwc_config>
  <keyboard>
    <keybind key="F12"><action name="WarpCursor" to="output" x="1500" y="300"/></keybind>
    <keybind key="F11"><action name="WarpCursor" to="output" x="-2000" y="300"/></keybind>
  </keyboard>
</labwc_config>
"#).unwrap();
    assert!(std::process::Command::new("/usr/bin/tessel-wc").arg("--reconfigure").status().unwrap().success());
    settle(0.8);
    let key = |name: &str| assert!(std::process::Command::new("wtype").args(["-k", name]).status().unwrap().success(), "wtype {name}");
    for (warp, args, connector) in [("F12", &["--snap-editor"][..], right.as_str()), ("F11", &["--snap-editor=bogus"][..], left.as_str()),
                                    ("F12", &["--snap-editor="][..], right.as_str())] {
        key(warp);
        settle(0.3);

        assert_eq!(run(args), 0);
        let window = app.window.borrow().clone().unwrap();
        assert!(opened_on(&window, connector), "{args:?}: editor on {:?}", snap_editor(&window).and_then(|(e, _)| monitor_of(&e)));
        assert!(!window.window.is_visible());
        snap_editor(&window).unwrap().0.close();
        assert!(wait_until(2.0, || window.closed.get()), "{args:?}: Settings stays after the editor closed");
    }
    drop(hold);
    settle(0.1);
}

fn sidebar_row(f: &Fixture, section: &str) -> gtk::ListBoxRow {
    f.window.rows.borrow()[section].clone()
}

fn sidebar_section(f: &Fixture) -> Option<String> {
    f.window.navigation.selected_row().and_then(|row| tags::get_str(&row, "section"))
}

/// Search, open a result, Back: the same results with the query, scroll
/// position and selection; Forward: the page again.
fn back_returns_from_a_result_to_the_search_results() {
    let f = fixture(true);
    assert!(!f.window.back_button.is_sensitive() && !f.window.forward_button.is_sensitive());
    assert_eq!(f.window.back_button.icon_name().as_deref(), Some("go-previous-symbolic"));
    assert_eq!(f.window.forward_button.icon_name().as_deref(), Some("go-next-symbolic"));
    assert_eq!(f.window.back_button.tooltip_text().as_deref(), Some("Back"));
    assert_eq!(f.window.forward_button.tooltip_text().as_deref(), Some("Forward"));
    search(&f, "screen");
    let results = rows(&f);
    assert!(results.len() > 10, "{} results", results.len());
    assert!(f.window.back_button.is_sensitive() && !f.window.forward_button.is_sensitive());
    let adjustment = f.window.search_scroll.vadjustment();
    let room = adjustment.upper() - adjustment.page_size();
    assert!(room > 60.0, "results do not scroll: {room}");
    let wanted = (room / 2.0).floor();
    adjustment.set_value(wanted);
    let pick = (results.len() / 2..results.len()).find(|i| row_setting(&f, &results[*i]).0 != "audio").expect("a result off Audio");
    let row = results[pick].clone();
    let (section, _) = row_setting(&f, &row);
    f.window.search_results.select_row(Some(&row));
    f.window.search_results.emit_by_name::<()>("row-activated", &[&row]);
    settle(0.3);
    assert_eq!(f.window.current_section().as_deref(), Some(section));
    assert_eq!(f.window.stack.visible_child_name().as_deref(), Some(section));
    assert_eq!(f.window.search.text(), "");
    assert!(f.window.back_button.is_sensitive() && !f.window.forward_button.is_sensitive());

    f.window.back_button.emit_clicked();
    settle(0.4);
    assert!(f.window.search_active());
    assert_eq!(f.window.stack.visible_child_name().as_deref(), Some("__search__"));
    assert_eq!(f.window.search.text(), "screen");
    assert_eq!(rows(&f).len(), results.len());
    assert_eq!(f.window.search_results.selected_row().map(|r| r.index()), Some(pick as i32));
    let value = f.window.search_scroll.vadjustment().value();
    assert!((value - wanted).abs() < 1.0, "scroll {value}, wanted {wanted}");
    assert!(f.window.back_button.is_sensitive() && f.window.forward_button.is_sensitive());
    // The page under the results is deactivated again, as for a typed search.
    assert_eq!(count(&f.events, "deactivate", section), 1);

    assert!(f.window.navigation_key(gdk::Key::Right, gdk::ModifierType::ALT_MASK));
    settle(0.3);
    assert!(!f.window.search_active());
    assert_eq!(f.window.current_section().as_deref(), Some(section));
    assert_eq!(f.window.stack.visible_child_name().as_deref(), Some(section));
    assert_eq!(sidebar_section(&f).as_deref(), Some(section));
    assert_eq!(f.window.search.text(), "");
    assert!(!f.window.forward_button.is_sensitive());
    assert_eq!(count(&f.events, "create", section), 1);

    // Back twice: the results, then the page the search started on.
    f.window.go_back();
    settle(0.2);
    assert_eq!(f.window.search.text(), "screen");
    assert!(f.window.navigation_key(gdk::Key::Left, gdk::ModifierType::ALT_MASK));
    settle(0.2);
    assert!(!f.window.search_active());
    assert_eq!(f.window.current_section().as_deref(), Some("audio"));
    assert_eq!(f.window.stack.visible_child_name().as_deref(), Some("audio"));
    assert_eq!(sidebar_section(&f).as_deref(), Some("audio"));
    assert_eq!(f.window.search.text(), "");
    assert!(!f.window.back_button.is_sensitive() && f.window.forward_button.is_sensitive());
    // Plain Left, and Ctrl+Alt+Left, are not Back.
    assert!(!f.window.navigation_key(gdk::Key::Left, gdk::ModifierType::empty()));
    assert!(!f.window.navigation_key(gdk::Key::Left, gdk::ModifierType::ALT_MASK | gdk::ModifierType::CONTROL_MASK));
}

/// Sidebar pages are in the history, the sidebar follows Back and Forward,
/// a new page after Back drops what was ahead, and a cleared search leaves
/// no entry.
fn sidebar_pages_are_in_the_history_and_forward_is_dropped() {
    let f = fixture(false);
    for section in ["network", "power", "weather"] {
        f.window.navigation.select_row(Some(&sidebar_row(&f, section)));
    }
    assert_eq!(f.window.current_section().as_deref(), Some("weather"));
    f.window.go_back();
    assert_eq!(f.window.current_section().as_deref(), Some("power"));
    assert_eq!(sidebar_section(&f).as_deref(), Some("power"));
    f.window.go_back();
    assert_eq!(f.window.current_section().as_deref(), Some("network"));
    assert_eq!(f.window.stack.visible_child_name().as_deref(), Some("network"));
    assert!(f.window.can_go_back() && f.window.can_go_forward());
    // Forward is dropped by going somewhere new.
    f.window.navigation.select_row(Some(&sidebar_row(&f, "language")));
    assert!(!f.window.can_go_forward() && !f.window.forward_button.is_sensitive());
    f.window.go_back();
    assert_eq!(f.window.current_section().as_deref(), Some("network"));
    f.window.go_back();
    assert_eq!(f.window.current_section().as_deref(), Some("audio"));
    assert!(!f.window.back_button.is_sensitive());
    f.window.go_back();
    assert_eq!(f.window.current_section().as_deref(), Some("audio"));
    f.window.go_forward();
    f.window.go_forward();
    assert_eq!(f.window.current_section().as_deref(), Some("language"));
    assert!(!f.window.forward_button.is_sensitive());
    // Showing the shown page again adds nothing.
    f.window.show_section("language").unwrap();
    f.window.go_back();
    assert_eq!(f.window.current_section().as_deref(), Some("network"));
    f.window.go_forward();
    // A search cleared with Escape leaves no entry.
    search(&f, "volume");
    assert!(f.window.key(gdk::Key::Escape, gdk::ModifierType::empty()));
    assert_eq!(f.window.stack.visible_child_name().as_deref(), Some("language"));
    f.window.go_back();
    assert_eq!(f.window.current_section().as_deref(), Some("network"));
    // Back to results, then Escape: the result page ahead is dropped.
    f.window.go_forward();
    search(&f, "volume");
    let first = rows(&f)[0].clone();
    let (section, _) = row_setting(&f, &first);
    f.window.search_results.emit_by_name::<()>("row-activated", &[&first]);
    settle(0.1);
    assert_eq!(f.window.current_section().as_deref(), Some(section));
    f.window.go_back();
    assert!(f.window.search_active());
    assert!(f.window.can_go_forward());
    assert!(f.window.key(gdk::Key::Escape, gdk::ModifierType::empty()));
    assert!(!f.window.can_go_forward());
    assert_eq!(f.window.current_section().as_deref(), Some(section));
    // Deep links (--section) are visits too.
    f.window.show_setting("weather", "location");
    settle(0.1);
    assert_eq!(f.window.current_section().as_deref(), Some("weather"));
    f.window.go_back();
    assert_eq!(f.window.current_section().as_deref(), Some(section));
}

/// Real Alt+Left / Alt+Right through the compositor, with a page's control
/// focused (the spotlight focuses it), reach the window's history.
fn alt_arrow_keys_go_back_and_forward() {
    // A keyboard on the seat (wtype -s keeps its virtual keyboard), so the window gets keyboard focus.
    let mut keyboard = std::process::Command::new("wtype").args(["-s", "20000"]).spawn()
        .expect("wtype (target/gest/tools) on PATH");
    settle(0.3);
    let f = fixture(true);
    search(&f, "Do Not Disturb");
    f.window.search.emit_by_name::<()>("activate", &[]);
    settle(0.4);
    assert_eq!(f.window.current_section().as_deref(), Some("notifications"));
    let control = f.controls.borrow()["notifications"].clone();
    assert_eq!(gtk::prelude::GtkWindowExt::focus(&f.window.window).as_ref(), Some(control.upcast_ref::<gtk::Widget>()));
    let keys = |key: &str| assert!(std::process::Command::new("wtype").args(["-M", "alt", "-k", key, "-m", "alt"]).status()
        .expect("wtype (target/gest/tools) on PATH").success(), "wtype alt+{key}");
    // Keyboard focus from the compositor, for the keys below.
    let end = Instant::now() + Duration::from_secs(3);
    while !f.window.window.is_active() && Instant::now() < end {
        settle(0.05);
    }
    assert!(f.window.window.is_active(), "the window never got keyboard focus");
    keys("Left");
    settle(0.4);
    assert!(f.window.search_active(), "Alt+Left did not go back to the results");
    assert_eq!(f.window.search.text(), "Do Not Disturb");
    assert!(!control.is_active(), "Alt+Left must not toggle the focused control");
    keys("Right");
    settle(0.4);
    assert!(!f.window.search_active());
    assert_eq!(f.window.stack.visible_child_name().as_deref(), Some("notifications"));
    drop(f);
    let _ = keyboard.kill();
    let _ = keyboard.wait();
}

fn main() {
    if std::env::var("GS_HEADLESS").as_deref() != Ok("1") {
        eprintln!("shell_headless: run through tests/run_headless.sh (private compositor only); skipping");
        return;
    }
    tessel_core::i18n::initialize();
    gtk::init().expect("gtk");
    let filter: Vec<String> = std::env::args().skip(1).filter(|a| !a.starts_with('-')).collect();
    let checks: &[(&str, fn())] = &[
        ("sections_are_lazy_reused_and_cleaned_once", sections_are_lazy_reused_and_cleaned_once),
        ("inflight_language_apply_prevents_close_and_returns_to_language", inflight_language_apply_prevents_close_and_returns_to_language),
        ("brightness_links_open_displays_without_a_duplicate_sidebar_page", brightness_links_open_displays_without_a_duplicate_sidebar_page),
        ("failed_section_does_not_prevent_other_pages_and_can_retry", failed_section_does_not_prevent_other_pages_and_can_retry),
        ("search_is_lazy_and_restores_page_lifecycle", search_is_lazy_and_restores_page_lifecycle),
        ("activating_match_opens_and_scrolls_to_control_without_changing_it", activating_match_opens_and_scrolls_to_control_without_changing_it),
        ("weather_uses_explicit_search_target", weather_uses_explicit_search_target),
        ("show_setting_opens_the_page_at_the_setting", show_setting_opens_the_page_at_the_setting),
        ("no_match_and_escape_do_not_close_window_or_launch_a_page", no_match_and_escape_do_not_close_window_or_launch_a_page),
        ("pages_share_one_header_and_sidebar_icons_are_symbolic", pages_share_one_header_and_sidebar_icons_are_symbolic),
        ("async_page_errors_use_the_shared_error_state", async_page_errors_use_the_shared_error_state),
        ("search_preserves_busy_page_close_guard", search_preserves_busy_page_close_guard),
        ("audio_result_reveals_nested_audio_page", audio_result_reveals_nested_audio_page),
        ("repeated_launch_focuses_and_routes_section_in_existing_window", repeated_launch_focuses_and_routes_section_in_existing_window),
        ("back_returns_from_a_result_to_the_search_results", back_returns_from_a_result_to_the_search_results),
        ("sidebar_pages_are_in_the_history_and_forward_is_dropped", sidebar_pages_are_in_the_history_and_forward_is_dropped),
        ("alt_arrow_keys_go_back_and_forward", alt_arrow_keys_go_back_and_forward),
        #[cfg(feature = "pages")]
        ("startup_apps_section_is_in_the_sidebar_and_opens", startup_apps_section_is_in_the_sidebar_and_opens),
        #[cfg(feature = "pages")]
        ("every_real_section_builds_in_one_window", every_real_section_builds_in_one_window),
        #[cfg(feature = "pages")]
        ("info_buttons_show_current_shortcuts_and_open_keyboard_shortcuts", info_buttons_show_current_shortcuts_and_open_keyboard_shortcuts),
        #[cfg(feature = "pages")]
        ("snap_editor_opens_full_screen_on_the_requested_or_pointer_screen", snap_editor_opens_full_screen_on_the_requested_or_pointer_screen),
    ];
    let mut failed = 0;
    for (name, check) in checks {
        if !filter.is_empty() && !filter.iter().any(|f| name.contains(f.as_str())) {
            continue;
        }
        match std::panic::catch_unwind(*check) {
            Ok(()) => println!("ok   {name}"),
            Err(error) => {
                failed += 1;
                let message = error.downcast_ref::<String>().cloned()
                    .or_else(|| error.downcast_ref::<&str>().map(|s| s.to_string())).unwrap_or_default();
                println!("FAIL {name}: {message}");
            }
        }
    }
    println!("{} checks, {failed} failed", checks.len());
    std::process::exit(if failed == 0 { 0 } else { 1 });
}
