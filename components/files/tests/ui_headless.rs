#![allow(deprecated, clippy::type_complexity)]
//! Port of the Python Files GUI suite (test_files_ui.py, test_files_context.py,
//! test_files_browsing.py, test_files_navigation.py, test_files_monitor.py,
//! test_files_sorting.py, test_files_memory.py, test_files_thumbnails.py,
//! test_files_information.py, test_location_completion.py, test_files_launch.py,
//! test_file_dnd.py, test_git_refresh.py). Runs only inside the private nested
//! headless tessel-wc started by tests/run_headless.sh (own XDG_RUNTIME_DIR and
//! Wayland socket, private D-Bus without service activation, GIO_USE_VFS=local,
//! private HOME/XDG dirs); `wtype`/`wlrctl` drive that compositor's virtual
//! keyboard/pointer only. Every file operation happens below $TMPDIR (= $R/tmp).
//! Under plain `cargo test` it skips itself.

use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use serde_json::Value;
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;
use std::time::{Duration, Instant};
use tessel_files::bridge::{FilePreferences, GTKBookmarks};
use tessel_files::tile::{self, FileTile};
use tessel_files::{BrowserPane, FilesApplication, FilesWindow};

#[path = "support/vptr.rs"]
mod vptr;

type Outcome = Result<(), String>;
type Check = fn(&mut Fixture) -> Outcome;

macro_rules! ensure {
    ($cond:expr) => {
        if !$cond {
            return Err(format!("{}:{}: assertion failed: {}", file!(), line!(), stringify!($cond)));
        }
    };
    ($cond:expr, $($arg:tt)+) => {
        if !$cond {
            return Err(format!("{}:{}: {}", file!(), line!(), format!($($arg)+)));
        }
    };
}

macro_rules! ensure_eq {
    ($left:expr, $right:expr) => {{
        match (&$left, &$right) { (l, r) => if l != r {
            return Err(format!("{}:{}: {} != {}\n  left: {:?}\n right: {:?}", file!(), line!(), stringify!($left), stringify!($right), l, r));
        } }
    }};
}

// ------------------------------------------------------------------- helpers

fn settle(seconds: f64) {
    let end = Instant::now() + Duration::from_secs_f64(seconds);
    let context = glib::MainContext::default();
    while Instant::now() < end {
        while context.pending() {
            context.iteration(false);
        }
        std::thread::sleep(Duration::from_millis(3));
    }
}

fn wait_for(timeout: f64, mut predicate: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + Duration::from_secs_f64(timeout);
    while Instant::now() < end {
        settle(0.01);
        if predicate() {
            return true;
        }
    }
    predicate()
}

macro_rules! wait {
    ($pred:expr) => {
        if !wait_for(5.0, $pred) {
            return Err(format!("{}:{}: timed out waiting for {}", file!(), line!(), stringify!($pred)));
        }
    };
    ($timeout:expr, $pred:expr) => {
        if !wait_for($timeout, $pred) {
            return Err(format!("{}:{}: timed out waiting for {}", file!(), line!(), stringify!($pred)));
        }
    };
}

fn run(program: &str, args: &[&str]) -> Outcome {
    let status = Command::new(program).args(args).status().map_err(|e| format!("{program}: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("{program} {args:?} failed: {status}"))
    }
}

fn uri(path: &Path) -> String {
    gio::File::for_path(path).uri().to_string()
}

fn file(path: &Path) -> gio::File {
    gio::File::for_path(path)
}

fn names_of(model: &impl IsA<gio::ListModel>) -> Vec<String> {
    (0..model.n_items()).filter_map(|i| model.item(i).as_ref().and_then(tessel_files::pane::item_of)).map(|i| i.name()).collect()
}

fn write(path: &Path, text: &str) {
    std::fs::write(path, text).unwrap();
}

struct Fixture {
    app: FilesApplication,
    window: FilesWindow,
    root: PathBuf,
    source: PathBuf,
    target: PathBuf,
}

impl Fixture {
    fn pane(&self) -> BrowserPane {
        self.window.active_pane().expect("active pane")
    }

    fn names(&self) -> Vec<String> {
        names_of(&self.pane().sorted)
    }

    fn pane_names(pane: &BrowserPane) -> Vec<String> {
        names_of(&pane.sorted)
    }

    fn selected_names(&self) -> Vec<String> {
        self.pane().selected().iter().map(|i| i.name()).collect()
    }

    fn select(&self, name: &str) -> Outcome {
        let pane = self.pane();
        let selection = pane.selection();
        selection.unselect_all();
        for index in 0..pane.sorted.n_items() {
            if names_of(&pane.sorted)[index as usize] == name {
                selection.select_item(index, true);
                return Ok(());
            }
        }
        Err(format!("Could not select {name}; visible items: {:?}", self.names()))
    }

    fn loaded(&self) -> bool {
        !self.pane().loading()
    }

    fn job_idle(&self) -> bool {
        !self.window.job_running() && !self.pane().loading()
    }

    fn tile(&self, name: &str) -> Option<FileTile> {
        let pane = self.pane();
        let visible = pane.views.visible_child()?;
        tile::tile_for_uri(&visible, &uri(&self.source.join(name)))
    }

    fn popover_visible(&self) -> bool {
        self.window.popover.borrow().as_ref().is_some_and(|p| p.is_visible())
    }

    fn popover(&self) -> gtk::Popover {
        self.window.popover.borrow().clone().expect("context menu")
    }

    fn maximize(&self) -> Outcome {
        self.window.window.maximize();
        wait!(|| self.window.window.is_maximized());
        settle(0.1);
        Ok(())
    }

    /// A real compositor pointer click in the middle (or lower-right blank) of `widget`.
    fn pointer_click(&self, widget: &impl IsA<gtk::Widget>, button: &str, blank: bool) -> Outcome {
        self.maximize()?;
        let bounds = widget.compute_bounds(&self.window.window).ok_or("widget has no bounds")?;
        ensure!(bounds.width() > 0. && bounds.height() > 0.);
        let display = gdk::Display::default().unwrap();
        let surface = self.window.window.surface().ok_or("no surface")?;
        let geometry = display.monitor_at_surface(&surface).ok_or("no monitor")?.geometry();
        let local_x = if blank { bounds.width() - 30. } else { bounds.width() / 2. };
        let local_y = if blank { bounds.height() - 30. } else { bounds.height() / 2. };
        let x = geometry.x() as f32 + bounds.x() + local_x;
        let y = geometry.y() as f32 + bounds.y() + local_y;
        run("wlrctl", &["pointer", "move", "-100000", "-100000"])?;
        settle(0.05);
        run("wlrctl", &["pointer", "move", &(x as i32).to_string(), &(y as i32).to_string()])?;
        settle(0.05);
        run("wlrctl", &["pointer", "click", button])?;
        settle(0.05);
        Ok(())
    }

    fn right_click(&self, widget: &impl IsA<gtk::Widget>, blank: bool) -> Outcome {
        if let Some(popover) = self.window.popover.borrow().clone() {
            popover.popdown();
        }
        settle(0.05);
        let bounds = widget.compute_bounds(&self.window.window).ok_or("no bounds")?;
        ensure!(bounds.width() > 40. || !blank, "widget too narrow");
        self.pointer_click(widget, "right", blank)?;
        wait!(|| self.popover_visible());
        Ok(())
    }

    fn key(&self, name: &str) -> Outcome {
        run("wtype", &["-k", name])?;
        settle(0.05);
        Ok(())
    }

    /// `menu_actions()`: action → label of the open context menu.
    fn menu_actions(&self) -> Vec<(String, String)> {
        let popover = self.popover();
        let Some(menu) = popover.downcast_ref::<gtk::PopoverMenu>().and_then(|m| m.menu_model()) else { return Vec::new() };
        let mut actions = Vec::new();
        fn collect(model: &gio::MenuModel, actions: &mut Vec<(String, String)>) {
            for index in 0..model.n_items() {
                let action = model.item_attribute_value(index, "action", None).and_then(|v| v.str().map(str::to_string));
                let label = model.item_attribute_value(index, "label", None).and_then(|v| v.str().map(str::to_string));
                if let Some(action) = action {
                    actions.push((action, label.unwrap_or_default()));
                }
                for link in ["section", "submenu"] {
                    if let Some(child) = model.item_link(index, link) {
                        collect(&child, actions);
                    }
                }
            }
        }
        collect(&menu, &mut actions);
        actions
    }

    fn menu_action(&self, action: &str) -> Option<String> {
        self.menu_actions().into_iter().find(|(a, _)| a == action).map(|(_, l)| l)
    }

    fn activate(&self, detailed: &str) -> bool {
        self.popover().activate_action(detailed, None).is_ok()
    }

    /// Terminal launches recorded by the `launch_terminal` hook.
    fn terminal_hook(&self) -> Rc<RefCell<Vec<String>>> {
        let calls: Rc<RefCell<Vec<String>>> = Rc::default();
        let sink = calls.clone();
        *self.app.hooks.launch_terminal.borrow_mut() = Some(Rc::new(move |directory: &gio::File| {
            sink.borrow_mut().push(directory.path().map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|| directory.uri().to_string()));
            Ok(())
        }));
        calls
    }

    fn fixture_window(&mut self) -> Outcome {
        self.window = FilesWindow::new(&self.app);
        self.window.new_tab(Some(&file(&self.source)), None);
        self.window.window.present();
        wait!(|| self.loaded());
        Ok(())
    }

    fn browser_windows(&self) -> Vec<FilesWindow> {
        self.app.files_windows().into_iter().filter(|w| w.alive.get()).collect()
    }
}

fn private_root(name: &str) -> PathBuf {
    let directory = std::env::temp_dir().join(format!("files-ui-{name}"));
    let _ = std::fs::remove_dir_all(&directory);
    std::fs::create_dir_all(&directory).unwrap();
    directory
}

fn setup(app: &FilesApplication, name: &str) -> Fixture {
    let root = private_root(name);
    let (source, target) = (root.join("source"), root.join("target"));
    std::fs::create_dir_all(source.join("Documents")).unwrap();
    std::fs::create_dir_all(&target).unwrap();
    write(&source.join("Documents/nested.txt"), "deep needle\n");
    write(&source.join("Alpha.txt"), "alpha\n");
    write(&source.join("Beta.txt"), "beta\n");
    write(&source.join(".secret"), "hidden\n");
    app.set_preferences(FilePreferences::new(Some(root.join("prefs.json"))));
    app.set_bookmarks(GTKBookmarks::new(Some(root.join("bookmarks"))));
    app.set_operations(tessel_files_ops::operations::Operations::new());
    app.clipboard_files.borrow_mut().clear();
    *app.clipboard_provider.borrow_mut() = None;
    let window = FilesWindow::new(app);
    window.new_tab(Some(&file(&source)), None);
    window.window.present();
    let fixture = Fixture { app: app.clone(), window, root, source, target };
    wait_for(5.0, || fixture.loaded());
    settle(0.1);
    fixture
}

fn teardown(fixture: &Fixture) {
    fixture.app.operations().cancel_all();
    wait_for(5.0, || !fixture.window.job_running());
    let hooks = &fixture.app.hooks;
    *hooks.launch_terminal.borrow_mut() = None;
    *hooks.open_files.borrow_mut() = None;
    *hooks.confirm.borrow_mut() = None;
    *hooks.choose.borrow_mut() = None;
    *hooks.ask_keep_running.borrow_mut() = None;
    *hooks.action.borrow_mut() = None;
    *hooks.run_operation.borrow_mut() = None;
    *hooks.folder_index.borrow_mut() = None;
    *hooks.classify_delay.borrow_mut() = None;
    *hooks.spawner.borrow_mut() = None;
    *hooks.ownership.borrow_mut() = None;
    remove_fake_tessel_archive();
    for window in fixture.app.app.windows() {
        window.close();
    }
    settle(0.05);
    for window in fixture.app.app.windows() {
        window.destroy();
    }
    settle(0.05);
    let _ = std::fs::remove_dir_all(&fixture.root);
}

// ------------------------------------------------------------- test_files_ui

fn test_folder_views_hidden_files_selection_and_information(f: &mut Fixture) -> Outcome {
    ensure_eq!(f.names(), vec!["Documents", "Alpha.txt", "Beta.txt"]);
    ensure!(unsafe { f.window.window.data::<tessel_gtk::theme::WindowTheme>("tessel-files-theme") }.is_some());
    for mode in ["compact", "details", "icons"] {
        f.window.action(mode);
        wait!(|| f.loaded());
        ensure_eq!(f.pane().views.visible_child_name().unwrap().as_str(), mode);
        ensure_eq!(f.names().len(), 3);
    }
    f.window.action("select-all");
    ensure_eq!(f.pane().selected().len(), 3);
    f.window.action("invert-selection");
    ensure!(f.pane().selected().is_empty());
    f.window.action("hidden");
    wait!(|| f.loaded());
    ensure!(f.names().contains(&".secret".to_string()));
    f.select("Alpha.txt")?;
    ensure!(f.window.information.widget().is_visible());
    f.window.action("information");
    ensure!(!f.window.information.widget().is_visible());
    f.window.action("information");
    ensure!(f.window.information.widget().is_visible());
    ensure_eq!(f.window.information.title.text().as_str(), "Alpha.txt");
    ensure!(f.window.information.text.text().contains("Alpha.txt"));
    Ok(())
}

fn test_tabs_split_history_and_bookmark(f: &mut Fixture) -> Outcome {
    f.window.action("new-tab");
    ensure_eq!(f.window.pages().len(), 2);
    wait!(|| f.loaded());
    f.window.action("split");
    wait!(|| f.loaded());
    let page = f.window.current_page().unwrap();
    ensure!(Some(f.pane()) == page.right());
    f.pane().navigate(&file(&f.source.join("Documents")), true, None);
    wait!(|| f.loaded());
    ensure_eq!(f.names(), vec!["nested.txt"]);
    f.window.action("back");
    wait!(|| f.loaded());
    ensure_eq!(f.pane().current().path().unwrap(), f.source);
    f.window.action("forward");
    wait!(|| f.loaded());
    ensure_eq!(f.names(), vec!["nested.txt"]);
    f.window.action("bookmark");
    let list = f.app.bookmarks().borrow().list();
    ensure_eq!(list.len(), 1);
    ensure_eq!((list[0].uri.clone(), list[0].label.clone()), (uri(&f.source.join("Documents")), "Documents".to_string()));
    f.window.action("close-tab");
    ensure_eq!(f.window.pages().len(), 1);
    f.window.action("reopen-tab");
    ensure_eq!(f.window.pages().len(), 2);
    wait!(|| f.loaded());
    let right = f.window.current_page().unwrap().right().ok_or("split not reopened")?;
    ensure_eq!(right.current().path().unwrap(), f.source.join("Documents"));
    Ok(())
}

/// A host under Network is a shortcut (`network:///dnssd-…`) whose target
/// URI is the share (`smb://nas/`): opening it goes there, in the same tab,
/// and does not hand the shortcut to the default application, which only
/// opened Network again in a new tab (#102).
fn test_network_shortcut_opens_its_target(f: &mut Fixture) -> Outcome {
    let opened: Rc<RefCell<Vec<String>>> = Rc::default();
    let sink = opened.clone();
    *f.app.hooks.open_files.borrow_mut() = Some(Rc::new(move |file: &gio::File| sink.borrow_mut().push(file.uri().to_string())));
    let tabs = f.window.pages().len();
    let info = gio::FileInfo::new();
    info.set_name("dnssd-domain-NAS._smb._tcp");
    info.set_display_name("NAS");
    info.set_file_type(gio::FileType::Shortcut);
    info.set_attribute_string("standard::target-uri", &uri(&f.source.join("Documents")));
    let shortcut = gio::File::for_uri("network:///dnssd-domain-NAS._smb._tcp");
    f.pane().activate(Some(tessel_files_model::FileItem::new(&shortcut, &info)));
    wait!(|| f.pane().current().path().as_deref() == Some(f.source.join("Documents").as_path()) && f.loaded());
    ensure_eq!(f.names(), vec!["nested.txt"]);
    ensure_eq!(f.window.pages().len(), tabs);
    ensure!(opened.borrow().is_empty(), "the shortcut went to the default application: {:?}", opened.borrow());
    Ok(())
}

fn test_tab_close_button_closes_its_tab(f: &mut Fixture) -> Outcome {
    f.window.action("new-tab");
    wait!(|| f.loaded());
    let page = f.window.current_page().unwrap();
    let label = f.window.notebook.tab_label(&page.paned).unwrap();
    let close = label.last_child().and_downcast::<gtk::Button>().unwrap();
    ensure!(close.has_css_class("files-tab-close"));
    close.emit_clicked();
    ensure_eq!(f.window.pages().len(), 1);
    ensure!(!f.window.pages().contains(&page));
    Ok(())
}

fn test_filter_recursive_name_search_and_contents_search(f: &mut Fixture) -> Outcome {
    f.window.action("filter");
    f.pane().filter_entry.set_text("alpha");
    wait!(|| f.names() == vec!["Alpha.txt"]);
    f.pane().show_filter(false);
    wait!(|| f.names().len() == 3);
    f.window.action("search");
    let pane = f.pane();
    pane.search_entry.set_text("nested");
    pane.search();
    wait!(|| f.loaded());
    ensure_eq!(f.names(), vec!["nested.txt"]);
    pane.search_entry.set_text("needle");
    pane.contents_check.set_active(true);
    pane.search();
    wait!(|| f.loaded());
    ensure_eq!(f.names(), vec!["nested.txt"]);
    pane.stop_search();
    wait!(|| f.loaded());
    ensure_eq!(f.names(), vec!["Documents", "Alpha.txt", "Beta.txt"]);
    Ok(())
}

fn test_clipboard_copy_cut_paste_and_undo(f: &mut Fixture) -> Outcome {
    f.select("Alpha.txt")?;
    f.window.action("copy");
    ensure!(!f.app.clipboard_cut.get());
    f.pane().navigate(&file(&f.target), true, None);
    wait!(|| f.loaded());
    f.window.action("paste");
    wait!(|| f.job_idle() && f.target.join("Alpha.txt").exists());
    wait!(|| f.job_idle() && f.names().contains(&"Alpha.txt".to_string()));
    ensure_eq!(std::fs::read_to_string(f.target.join("Alpha.txt")).unwrap(), "alpha\n");
    ensure!(!f.window.jobs_button.widget().is_visible());
    f.window.action("undo");
    wait!(|| f.job_idle() && !f.target.join("Alpha.txt").exists());
    f.pane().navigate(&file(&f.source), true, None);
    wait!(|| f.loaded());
    f.select("Beta.txt")?;
    f.window.action("cut");
    ensure!(f.app.clipboard_cut.get());
    f.pane().navigate(&file(&f.target), true, None);
    wait!(|| f.loaded());
    f.window.action("paste");
    wait!(|| f.job_idle() && !f.source.join("Beta.txt").exists());
    ensure_eq!(std::fs::read_to_string(f.target.join("Beta.txt")).unwrap(), "beta\n");
    f.window.action("undo");
    wait!(|| f.job_idle() && f.source.join("Beta.txt").exists());
    ensure_eq!(std::fs::read_to_string(f.source.join("Beta.txt")).unwrap(), "beta\n");
    ensure!(!f.target.join("Beta.txt").exists());
    Ok(())
}

fn blocking_task(f: &Fixture, title: &str) -> Result<(Rc<tessel_files_widgets::jobs::JobEntry>, std::sync::Arc<std::sync::atomic::AtomicBool>), String> {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    let release = Arc::new(AtomicBool::new(false));
    let started = Arc::new(AtomicBool::new(false));
    let (r, s) = (release.clone(), started.clone());
    let entry = f.window.run_task(title, move |cancel| {
        s.store(true, Ordering::SeqCst);
        while !r.load(Ordering::SeqCst) && !cancel.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(10));
        }
        Ok(())
    });
    wait!(|| started.load(Ordering::SeqCst));
    Ok((entry, release))
}

fn test_jobs_run_concurrently_and_share_one_progress_popover(f: &mut Fixture) -> Outcome {
    use std::sync::atomic::Ordering;
    let (entry, release) = blocking_task(f, "Blocking task")?;
    ensure!(f.window.jobs_button.widget().is_visible());
    f.select("Alpha.txt")?;
    f.window.action("copy");
    f.pane().navigate(&file(&f.target), true, None);
    wait!(|| f.loaded());
    f.window.action("paste");
    wait!(|| f.target.join("Alpha.txt").exists());
    wait!(|| f.app.jobs.entries().len() == 1);
    let second = FilesWindow::new(&f.app);
    second.new_tab(Some(&file(&f.source)), None);
    second.window.present();
    ensure!(second.jobs_button.widget().is_visible());
    ensure_eq!(second.jobs_button.idents(), vec![entry.ident]);
    let (_, _, _, cancel) = second.jobs_button.row(entry.ident).unwrap();
    cancel.emit_clicked();
    wait!(|| f.app.jobs.entries().is_empty());
    ensure!(!f.window.jobs_button.widget().is_visible());
    ensure!(!second.jobs_button.widget().is_visible());
    release.store(true, Ordering::SeqCst);
    Ok(())
}

fn test_closing_window_keeps_jobs_running_and_notifies_when_done(f: &mut Fixture) -> Outcome {
    use std::sync::atomic::Ordering;
    let (entry, release) = blocking_task(f, "Long copy")?;
    let sent: Rc<RefCell<Vec<String>>> = Rc::default();
    let sink = sent.clone();
    f.app.jobs.set_notifier(Some(Rc::new(move |id: &str, _: &gio::Notification| sink.borrow_mut().push(id.to_string()))));
    *f.app.hooks.ask_keep_running.borrow_mut() = Some(Rc::new(|callback| callback(Some(tessel_files_widgets::jobs::KeepAnswer::Keep))));
    f.window.window.close();
    wait!(|| !f.window.alive.get());
    ensure!(f.app.jobs.entries().iter().any(|e| Rc::ptr_eq(e, &entry)));
    release.store(true, Ordering::SeqCst);
    wait!(|| f.app.jobs.entries().is_empty());
    f.app.jobs.set_notifier(None);
    ensure_eq!(*sent.borrow(), vec![format!("files-job-{}", entry.ident)]);
    Ok(())
}

fn test_closing_window_can_cancel_its_jobs(f: &mut Fixture) -> Outcome {
    use std::sync::atomic::Ordering;
    let (entry, release) = blocking_task(f, "Blocking task")?;
    *f.app.hooks.ask_keep_running.borrow_mut() = Some(Rc::new(|callback| callback(Some(tessel_files_widgets::jobs::KeepAnswer::Cancel))));
    f.window.window.close();
    wait!(|| f.app.jobs.entries().is_empty());
    ensure!(entry.cancelled.get());
    release.store(true, Ordering::SeqCst);
    Ok(())
}

fn test_ctrl_q_asks_once_about_running_jobs_then_closes(f: &mut Fixture) -> Outcome {
    use std::sync::atomic::Ordering;
    let menu = f.window.menu_button.borrow().clone().unwrap();
    ensure!(tessel_gtk::app_menu::has_menu_icon(&menu));
    ensure!(menu.is_primary());
    ensure_eq!(f.app.app.accels_for_action("app.quit").iter().map(|s| s.to_string()).collect::<Vec<_>>(), vec!["<Control>q"]);
    let (entry, release) = blocking_task(f, "Quit copy")?;
    let asked: Rc<RefCell<Vec<Box<dyn FnOnce(Option<tessel_files_widgets::jobs::KeepAnswer>)>>>> = Rc::default();
    let sink = asked.clone();
    *f.app.hooks.ask_keep_running.borrow_mut() = Some(Rc::new(move |callback| sink.borrow_mut().push(callback)));
    f.app.app.activate_action("quit", None);
    ensure_eq!(asked.borrow().len(), 1);
    ensure!(f.window.alive.get(), "the prompt runs before anything closes");
    let callback = asked.borrow_mut().pop().unwrap();
    callback(Some(tessel_files_widgets::jobs::KeepAnswer::Cancel));
    wait!(|| !f.window.alive.get());
    ensure!(asked.borrow().is_empty());
    ensure!(entry.cancelled.get());
    release.store(true, Ordering::SeqCst);
    Ok(())
}

// ------------------------------------------------------- keyboard shortcuts
// (GTK's accelerator functions need an initialized GTK, so these run here.)
use tessel_files::shortcuts::{all, capture, effective, normalize, Capture};
use serde_json::Map;
use std::collections::HashSet;

fn shortcut_map(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap()
}

fn shortcut_of(effective: &[(&'static tessel_files::shortcuts::Shortcut, Vec<String>)], action: &str) -> Vec<String> {
    effective.iter().find(|(s, _)| s.action == action).map(|(_, a)| a.clone()).unwrap()
}

fn test_shortcut_every_action_is_a_window_action_listed_once_with_valid_defaults(_f: &mut Fixture) -> Outcome {
    let actions: Vec<&str> = tessel_files::window::ACTIONS.split_whitespace().collect();
    let mut seen = HashSet::new();
    for shortcut in all() {
        ensure!(actions.contains(&shortcut.action), "{}", shortcut.action);
        ensure!(seen.insert(shortcut.action), "{} twice", shortcut.action);
        for accel in shortcut.defaults {
            ensure!(normalize(accel).is_some(), "{accel}");
        }
    }
    // No two defaults share a key combination.
    let mut keys = HashSet::new();
    for accel in all().flat_map(|s| s.defaults.iter()) {
        ensure!(keys.insert(normalize(accel).unwrap()), "{accel} twice");
    }
    Ok(())
}

fn test_shortcut_defaults_apply_until_changed_and_a_reassigned_key_leaves_its_default_action(_f: &mut Fixture) -> Outcome {
    let defaults = effective(&Map::new());
    ensure_eq!(shortcut_of(&defaults, "new-tab"), ["<Control>t"]);
    ensure_eq!(shortcut_of(&defaults, "hidden"), ["<Control>h", "<Alt>period"]);
    ensure!(shortcut_of(&defaults, "open-terminal").is_empty());
    let changed = effective(&shortcut_map(serde_json::json!({"open-terminal": ["<Control>t"], "trash": [], "rename": ["F6", "bogus<<"]})));
    ensure_eq!(shortcut_of(&changed, "open-terminal"), ["<Control>t"]);
    ensure!(shortcut_of(&changed, "new-tab").is_empty(), "Ctrl+T moved to Open in terminal");
    ensure!(shortcut_of(&changed, "trash").is_empty());
    ensure_eq!(shortcut_of(&changed, "rename"), ["F6"]);
    ensure_eq!(shortcut_of(&changed, "copy"), ["<Control>c"]);
    Ok(())
}

fn test_shortcut_spellings_of_one_combination_are_the_same(_f: &mut Fixture) -> Outcome {
    ensure_eq!(normalize("<Primary>T"), normalize("<Control>t"));
    ensure_eq!(normalize("<Primary><Shift>n"), Some("<Shift><Control>n".to_string()));
    ensure_eq!(normalize("not a key"), None);
    ensure_eq!(normalize(""), None);
    Ok(())
}

fn test_shortcut_the_prompt_accepts_combinations_but_not_typing_or_moving_keys(_f: &mut Fixture) -> Outcome {
    let none = gdk::ModifierType::empty();
    let ctrl = gdk::ModifierType::CONTROL_MASK;
    ensure_eq!(capture(None, gdk::Key::Control_L, 37, ctrl), Capture::Wait);
    ensure_eq!(capture(None, gdk::Key::Escape, 9, none), Capture::Cancel);
    ensure_eq!(capture(None, gdk::Key::BackSpace, 22, none), Capture::Clear);
    ensure_eq!(capture(None, gdk::Key::e, 26, ctrl), Capture::Accel("<Control>e".into()));
    ensure_eq!(capture(None, gdk::Key::E, 26, ctrl | gdk::ModifierType::SHIFT_MASK), Capture::Accel("<Shift><Control>e".into()));
    // A Cyrillic layout still stores the Latin key at that position.
    let cyrillic_u = gdk::Key::from_name("Cyrillic_u").unwrap();
    ensure_eq!(capture(None, cyrillic_u, 26, ctrl), Capture::Accel("<Control>e".into()));
    ensure_eq!(capture(None, gdk::Key::F6, 72, none), Capture::Accel("F6".into()));
    ensure_eq!(capture(None, gdk::Key::Delete, 119, gdk::ModifierType::SHIFT_MASK), Capture::Accel("<Shift>Delete".into()));
    for key in [gdk::Key::e, gdk::Key::Down, gdk::Key::Return, gdk::Key::space, gdk::Key::Tab, gdk::Key::Home] {
        ensure!(matches!(capture(None, key, 0, none), Capture::Invalid(_)), "{key:?}");
    }
    ensure!(matches!(capture(None, gdk::Key::E, 26, gdk::ModifierType::SHIFT_MASK), Capture::Invalid(_)));
    ensure_eq!(capture(None, gdk::Key::Escape, 9, ctrl), Capture::Accel("<Control>Escape".into()));
    Ok(())
}

fn button_labelled(window: &gtk::Window, label: &str) -> Option<gtk::Button> {
    tile::descendants(window.upcast_ref()).into_iter().filter_map(|w| w.downcast::<gtk::Button>().ok())
        .find(|b| b.label().as_deref() == Some(label))
}

fn accels(f: &Fixture, action: &str) -> Vec<String> {
    f.app.app.accels_for_action(&format!("win.{action}")).iter().map(|s| s.to_string()).collect()
}

fn test_keyboard_shortcuts_can_be_changed_moved_and_reset_in_files_settings(f: &mut Fixture) -> Outcome {
    use tessel_files::shortcuts::{Capture, ShortcutEditor};
    ensure_eq!(accels(f, "new-tab"), vec!["<Control>t"]);
    ensure_eq!(accels(f, "hidden"), vec!["<Control>h", "<Alt>period"]);
    // Files Settings opens the editor.
    f.window.settings();
    wait!(|| find_window(f, "Files Settings").is_some());
    let settings = find_window(f, "Files Settings").unwrap();
    button_labelled(&settings, "Keyboard Shortcuts…").ok_or("no shortcuts button")?.emit_clicked();
    wait!(|| find_window(f, "Keyboard Shortcuts").is_some());
    find_window(f, "Keyboard Shortcuts").unwrap().destroy();
    let editor = ShortcutEditor::open(Some(&settings), &f.app.app, f.app.preferences());
    ensure_eq!(editor.shown("new-tab").unwrap(), "<Control>t");
    ensure_eq!(editor.shown("open-terminal").unwrap(), "");
    ensure!(!editor.reset_all_button().is_sensitive());
    // A typing key is refused and the prompt stays open.
    editor.ask("new-tab");
    ensure!(editor.prompt.borrow().is_some());
    editor.prompt_key(Capture::Invalid("refused".into()));
    ensure!(editor.prompt.borrow().is_some(), "prompt closed on an invalid key");
    editor.prompt_key(Capture::Cancel);
    ensure!(editor.prompt.borrow().is_none());
    ensure_eq!(accels(f, "new-tab"), vec!["<Control>t"]);
    // A free combination is used at once and saved.
    editor.ask("new-tab");
    editor.prompt_key(Capture::Accel("<Control>e".into()));
    ensure_eq!(accels(f, "new-tab"), vec!["<Control>e"]);
    ensure_eq!(editor.shown("new-tab").unwrap(), "<Control>e");
    ensure!(editor.reset_button("new-tab").unwrap().is_sensitive());
    ensure!(!editor.reset_button("new-window").unwrap().is_sensitive());
    ensure!(editor.reset_all_button().is_sensitive());
    if let Some(shot) = std::env::var_os("TESSEL_FILES_UI_SHOT").filter(|s| !s.is_empty()) {
        settle(0.4);
        let _ = std::process::Command::new("grim").arg(shot).status();
    }
    ensure_eq!(tessel_files::bridge::pget(&f.app.preferences(), "shortcuts"), serde_json::json!({"new-tab": ["<Control>e"]}));
    // The new shortcut works from the keyboard; the old one no longer does.
    // (The modal editor and Settings windows are hidden meanwhile.)
    editor.window.set_visible(false);
    settings.set_visible(false);
    f.window.window.present();
    settle(0.3);
    let tabs = f.window.pages().len();
    run("wtype", &["-M", "ctrl", "-k", "e", "-m", "ctrl"])?;
    wait!(|| f.window.pages().len() == tabs + 1);
    run("wtype", &["-M", "ctrl", "-k", "t", "-m", "ctrl"])?;
    settle(0.3);
    ensure_eq!(f.window.pages().len(), tabs + 1);
    settings.set_visible(true);
    editor.window.set_visible(true);
    // Taking a combination another action has asks first, then moves it.
    editor.ask("open-terminal");
    editor.prompt_key(Capture::Accel("<Control>c".into()));
    wait!(|| find_window(f, "Replace Shortcut?").is_some());
    let question = find_window(f, "Replace Shortcut?").unwrap();
    button_labelled(&question, "Replace").ok_or("no Replace button")?.emit_clicked();
    settle(0.1);
    ensure_eq!(accels(f, "open-terminal"), vec!["<Control>c"]);
    ensure!(accels(f, "copy").is_empty(), "Ctrl+C left Copy");
    // Resetting Copy takes Ctrl+C back.
    editor.reset_button("copy").unwrap().emit_clicked();
    ensure_eq!(accels(f, "copy"), vec!["<Control>c"]);
    ensure!(accels(f, "open-terminal").is_empty());
    // Backspace removes a shortcut.
    editor.ask("rename");
    editor.prompt_key(Capture::Clear);
    ensure!(accels(f, "rename").is_empty());
    ensure_eq!(editor.shown("rename").unwrap(), "");
    // Reset All brings every default back.
    editor.reset_all_button().emit_clicked();
    ensure_eq!(accels(f, "new-tab"), vec!["<Control>t"]);
    ensure_eq!(accels(f, "rename"), vec!["F2"]);
    ensure_eq!(tessel_files::bridge::pget(&f.app.preferences(), "shortcuts"), serde_json::json!({}));
    ensure!(!editor.reset_all_button().is_sensitive());
    editor.window.destroy();
    settings.destroy();
    Ok(())
}

fn find_window(f: &Fixture, title: &str) -> Option<gtk::Window> {
    f.app.app.windows().into_iter().find(|w| w.title().as_deref() == Some(title))
}

fn test_paste_folder_into_its_own_folder_asks_for_a_name(f: &mut Fixture) -> Outcome {
    f.select("Documents")?;
    f.window.action("copy");
    f.window.action("paste");
    wait!(|| find_window(f, "Paste Copy").is_some());
    let dialog = find_window(f, "Paste Copy").unwrap();
    let entry = tile::descendants(dialog.upcast_ref()).into_iter().find_map(|w| w.downcast::<gtk::Entry>().ok()).unwrap();
    ensure_eq!(entry.text().as_str(), "Documents (copy)");
    if let Some(shot) = std::env::var_os("TESSEL_FILES_UI_SHOT").filter(|s| !s.is_empty()) {
        settle(0.3);
        let _ = std::process::Command::new("grim").arg(shot).status();
    }
    entry.set_text("Documents backup");
    entry.emit_activate();
    wait!(|| f.job_idle() && f.source.join("Documents backup/nested.txt").exists());
    ensure_eq!(std::fs::read_to_string(f.source.join("Documents/nested.txt")).unwrap(), "deep needle\n");
    // Dismissing the prompt pastes nothing.
    f.window.action("paste");
    wait!(|| find_window(f, "Paste Copy").is_some());
    find_window(f, "Paste Copy").unwrap().close();
    wait!(|| f.job_idle());
    settle(0.05);
    ensure!(!f.source.join("Documents (copy)").exists());
    Ok(())
}

fn test_new_folder_dialog_accept_and_cancel(f: &mut Fixture) -> Outcome {
    f.window.action("new-folder");
    wait!(|| find_window(f, "New Folder").is_some());
    let dialog = find_window(f, "New Folder").unwrap();
    let entry = tile::descendants(dialog.upcast_ref()).into_iter().find_map(|w| w.downcast::<gtk::Entry>().ok()).unwrap();
    entry.set_text("Created from dialog");
    entry.emit_activate();
    wait!(|| f.job_idle() && f.source.join("Created from dialog").is_dir());
    f.window.action("new-file");
    wait!(|| find_window(f, "New Text File").is_some());
    find_window(f, "New Text File").unwrap().close();
    settle(0.05);
    ensure!(!f.source.join("Untitled.txt").exists());
    Ok(())
}

fn test_statusbar_and_single_click_preferences_apply_to_existing_views(f: &mut Fixture) -> Outcome {
    let prefs = f.app.preferences();
    tessel_files::bridge::pupdate(&prefs, tessel_files::bridge::map(&[("single_click", Value::Bool(true)), ("show_statusbar", Value::Bool(false))]))?;
    f.window.refresh_all();
    wait!(|| f.loaded());
    let pane = f.pane();
    ensure!(!pane.footer.is_visible());
    for view in [pane.icons.clone().upcast::<gtk::Widget>(), pane.compact.clone().upcast(), pane.details.clone().upcast()] {
        ensure!(BrowserPane::single_click(&view));
    }
    Ok(())
}

fn test_details_tree_expansion_selection_and_copy_nested_item(f: &mut Fixture) -> Outcome {
    f.window.action("details");
    wait!(|| f.loaded());
    let pane = f.pane();
    ensure!(pane.selection() == pane.tree_selection);
    let row = pane.tree.item(0).and_downcast::<gtk::TreeListRow>().unwrap();
    ensure_eq!(tessel_files::pane::item_of(row.upcast_ref()).unwrap().name(), "Documents");
    row.set_expanded(true);
    wait!(|| pane.tree.n_items() == 4);
    let nested = tessel_files::pane::item_of(&pane.tree.item(1).unwrap()).unwrap();
    ensure_eq!(nested.name(), "nested.txt");
    pane.selection().select_item(1, true);
    ensure_eq!(pane.selected()[0].file().path().unwrap(), f.source.join("Documents/nested.txt"));
    f.window.action("copy");
    pane.navigate(&file(&f.target), true, None);
    wait!(|| f.loaded());
    f.window.action("paste");
    wait!(|| f.job_idle() && f.target.join("nested.txt").exists());
    ensure_eq!(std::fs::read_to_string(f.target.join("nested.txt")).unwrap(), "deep needle\n");
    Ok(())
}

fn test_entry_shortcuts_do_not_copy_or_delete_selected_files(f: &mut Fixture) -> Outcome {
    f.select("Alpha.txt")?;
    f.window.action("location");
    let pane = f.pane();
    pane.location.set_text("editable text");
    pane.location.select_region(0, -1);
    pane.location.grab_focus();
    settle(0.1);
    run("wtype", &["-M", "ctrl", "-k", "c", "-m", "ctrl"])?;
    settle(0.1);
    ensure!(f.app.clipboard_files.borrow().is_empty(), "Ctrl+C in the location entry must copy text, not files");
    run("wtype", &["-k", "Delete"])?;
    settle(0.1);
    ensure_eq!(pane.location.text().as_str(), "");
    ensure!(f.source.join("Alpha.txt").exists(), "Delete in a text field must not trash files");
    Ok(())
}

fn test_file_context_copy_after_location_entry_focus(f: &mut Fixture) -> Outcome {
    f.maximize()?;
    f.window.action("location");
    let pane = f.pane();
    pane.location.set_text("text that must not be copied");
    pane.location.select_region(0, -1);
    pane.location.grab_focus();
    settle(0.1);
    ensure!(gtk::prelude::GtkWindowExt::focus(&f.window.window).is_some_and(|w| w.is::<gtk::Editable>() || w.is::<gtk::Text>()));
    let tile = f.tile("Alpha.txt").ok_or("no Alpha tile")?;
    f.pointer_click(&tile, "right", false)?;
    wait!(|| f.popover_visible());
    ensure!(!gtk::prelude::GtkWindowExt::focus(&f.window.window).is_some_and(|w| w.is::<gtk::Text>()));
    ensure_eq!(f.selected_names(), vec!["Alpha.txt"]);
    ensure!(f.activate("win.copy"));
    ensure_eq!(f.app.clipboard_files.borrow().iter().map(|f| f.path().unwrap()).collect::<Vec<_>>(), vec![f.source.join("Alpha.txt")]);
    f.popover().popdown();
    Ok(())
}

fn sidebar_button(f: &Fixture, location: &str) -> Option<gtk::Button> {
    tile::descendants(f.window.sidebar.upcast_ref()).into_iter().filter_map(|w| w.downcast::<gtk::Button>().ok())
        .find(|b| tile::location_uri(b).as_deref() == Some(location))
}

fn test_bookmarks_remove_only_from_context_menu(f: &mut Fixture) -> Outcome {
    let chosen = f.source.join("Documents");
    f.app.bookmarks().borrow().add(&uri(&chosen), "Saved Documents").map_err(|e| e.to_string())?;
    f.app.bookmarks().borrow().add(&uri(&f.target), "Keep this bookmark").map_err(|e| e.to_string())?;
    f.window.refresh_sidebar();
    let button = tile::descendants(f.window.sidebar.upcast_ref()).into_iter().filter_map(|w| w.downcast::<gtk::Button>().ok())
        .find(|b| b.tooltip_text().as_deref() == Some("Saved Documents")).unwrap();
    ensure!(button.next_sibling().is_none(), "Bookmarks must have no inline remove button");
    let before = f.pane().current().uri();
    let controllers = button.observe_controllers();
    let gesture = (0..controllers.n_items()).filter_map(|i| controllers.item(i).and_downcast::<gtk::GestureClick>())
        .find(|g| g.button() == 3).unwrap();
    gesture.emit_by_name::<()>("pressed", &[&1i32, &20f64, &10f64]);
    wait!(|| f.popover_visible());
    ensure_eq!(f.pane().current().uri(), before);
    f.popover().popdown();
    ensure_eq!(f.app.bookmarks().borrow().list().len(), 2);
    // Renaming changes the label only, and every sidebar follows (issue #80).
    f.window.bookmark_context_menu(button.upcast_ref(), &uri(&chosen), 20., 10.);
    ensure!(f.activate("bookmark.rename"));
    settle(0.1);
    let dialog = gtk::Window::list_toplevels().into_iter().filter_map(|w| w.downcast::<gtk::Window>().ok())
        .find(|w| w.title().as_deref() == Some("Rename Bookmark")).ok_or("no rename dialog")?;
    let entry = tile::descendants(dialog.upcast_ref()).into_iter().find_map(|w| w.downcast::<gtk::Entry>().ok()).ok_or("no entry")?;
    ensure_eq!(entry.text().as_str(), "Saved Documents");
    entry.set_text("  Work papers ");
    entry.emit_activate();
    settle(0.1);
    ensure_eq!(f.app.bookmarks().borrow().list().iter().map(|b| b.label.clone()).collect::<Vec<_>>(), ["Work papers", "Keep this bookmark"]);
    let button = tile::descendants(f.window.sidebar.upcast_ref()).into_iter().filter_map(|w| w.downcast::<gtk::Button>().ok())
        .find(|b| b.tooltip_text().as_deref() == Some("Work papers")).ok_or("the sidebar kept the old name")?;
    f.window.bookmark_context_menu(button.upcast_ref(), &uri(&chosen), 20., 10.);
    ensure!(f.activate("bookmark.remove"));
    settle(0.05);
    let list = f.app.bookmarks().borrow().list();
    ensure_eq!(list.iter().map(|b| (b.uri.clone(), b.label.clone())).collect::<Vec<_>>(), vec![(uri(&f.target), "Keep this bookmark".to_string())]);
    ensure!(chosen.join("nested.txt").is_file());
    Ok(())
}

/// Issue #103: a folder's menu bookmarks it, and no longer offers to once it is.
fn test_folder_menu_adds_bookmarks_until_they_are_bookmarked(f: &mut Fixture) -> Outcome {
    let (documents, projects) = (f.source.join("Documents"), f.source.join("Projects"));
    std::fs::create_dir(&projects).unwrap();
    f.pane().refresh();
    wait!(|| f.loaded() && f.names().iter().any(|n| n == "Projects"));
    f.right_click(&f.tile("Documents").ok_or("no tile")?, false)?;
    ensure_eq!(f.menu_action("win.bookmark-selected").as_deref(), Some("Add to Bookmarks"));
    ensure!(f.window.lookup_action("bookmark-selected").is_enabled());
    ensure!(f.activate("win.bookmark-selected"));
    settle(0.1);
    let pairs = |f: &Fixture| f.app.bookmarks().borrow().list().iter().map(|b| (b.uri.clone(), b.label.clone())).collect::<Vec<_>>();
    ensure_eq!(pairs(f), vec![(uri(&documents), "Documents".to_string())]);
    ensure!(sidebar_button(f, &uri(&documents)).is_some(), "the sidebar shows the new bookmark");
    ensure_eq!(f.pane().current().path().unwrap(), f.source.clone());
    f.right_click(&f.tile("Documents").ok_or("no tile")?, false)?;
    ensure!(f.menu_action("win.bookmark-selected").is_none(), "{:?}", f.menu_actions());
    f.right_click(&f.tile("Alpha.txt").ok_or("no tile")?, false)?;
    ensure!(f.menu_action("win.bookmark-selected").is_none());
    ensure!(!f.window.lookup_action("bookmark-selected").is_enabled());
    // Two folders, one of them bookmarked: the other is added once, after it.
    f.select("Documents")?;
    let index = f.names().iter().position(|n| n == "Projects").ok_or("no Projects")? as u32;
    f.pane().selection().select_item(index, false);
    ensure_eq!(f.selected_names().len(), 2);
    f.right_click(&f.tile("Projects").ok_or("no tile")?, false)?;
    ensure_eq!(f.selected_names().len(), 2);
    ensure!(f.activate("win.bookmark-selected"));
    settle(0.1);
    ensure_eq!(pairs(f), vec![(uri(&documents), "Documents".to_string()), (uri(&projects), "Projects".to_string())]);
    ensure!(sidebar_button(f, &uri(&projects)).is_some());
    f.right_click(&f.tile("Projects").ok_or("no tile")?, false)?;
    ensure!(f.menu_action("win.bookmark-selected").is_none());
    Ok(())
}

/// Issue #123: the line under a job's bar counts files and bytes of the
/// whole job, and shows a time left only once there is enough to go on.
fn test_job_progress_counts_the_whole_job_and_estimates_time_left(f: &mut Fixture) -> Outcome {
    use tessel_files::window::overall_progress;
    use tessel_files_ops::operations::Progress;
    use tessel_files_widgets::jobs::{Change, Eta};
    let (start, mut eta) = (Instant::now(), Eta::default());
    let counted = Progress { kind: "copy".into(), total_items: 1, files_done: 51, files_total: Some(5000), bytes_done: 1_000_000,
                             bytes_total: Some(100_000_000), current_bytes: 10, total_bytes: 20, ..Default::default() };
    let (fraction, status) = overall_progress(&counted, &mut eta, start);
    ensure_eq!(fraction, Some(0.01));
    ensure_eq!(status.replace('\u{a0}', " "), "51 of 5000 files · 1.0 MB of 100.0 MB done".to_string());
    ensure!(!status.contains("left"), "{status}");
    let later = Progress { files_done: 300, bytes_done: 5_000_000, ..counted.clone() };
    let (_, status) = overall_progress(&later, &mut eta, start + Duration::from_secs(4));
    ensure!(status.ends_with(" · About 2 minutes left"), "{status}");
    // Before the count: the top-level items, then the current file's bar.
    let early = Progress { kind: "copy".into(), completed_items: 1, total_items: 3, ..Default::default() };
    ensure_eq!(overall_progress(&early, &mut Eta::default(), start), (Some(1. / 3.), "1 of 3 items".to_string()));
    let single = Progress { kind: "copy".into(), total_items: 1, current_bytes: 5, total_bytes: 10, ..Default::default() };
    ensure_eq!(overall_progress(&single, &mut Eta::default(), start), (Some(0.5), String::new()));
    // A real copy of 1000 files shows its count in the jobs popover.
    let tree = f.source.join("Many");
    std::fs::create_dir(&tree).unwrap();
    for index in 0..1000 {
        write(&tree.join(format!("file{index}")), "0123456789");
    }
    let seen: Rc<RefCell<Vec<String>>> = Rc::default();
    let (record, button) = (seen.clone(), f.window.jobs_button.clone());
    let listener = f.app.jobs.subscribe(Rc::new(move |change, entry| {
        if change == Change::Progress {
            let label = button.status_label(entry.ident).map(|l| (l.text().replace('\u{a0}', " "), l.get_visible()));
            if let Some((text, visible)) = label.filter(|(t, _)| !t.is_empty()) {
                record.borrow_mut().push(format!("{text}|{visible}"));
            }
        }
    }));
    f.window.run_operation("copy", vec![file(&tree)], Some(file(&f.target))).ok_or("no job")?;
    wait!(30.0, || f.target.join("Many").is_dir() && !f.window.job_running());
    f.app.jobs.unsubscribe(listener);
    ensure_eq!(std::fs::read_dir(f.target.join("Many")).unwrap().count(), 1000);
    let seen = seen.borrow();
    ensure!(seen.iter().any(|s| s.starts_with("1000 of 1000 files · 10.0 kB of 10.0 kB done")), "{seen:?}");
    ensure!(seen.iter().all(|s| s.ends_with("|true")), "{seen:?}");
    Ok(())
}

// --------------------------------------------------------- test_files_context

fn test_directory_menu_opens_terminal_and_new_tab_for_clicked_folder(f: &mut Fixture) -> Outcome {
    let original = f.window.current_page().unwrap();
    f.select("Alpha.txt")?;
    f.right_click(&f.tile("Documents").ok_or("no tile")?, false)?;
    ensure_eq!(f.selected_names(), vec!["Documents"]);
    ensure_eq!(f.menu_action("win.open-new-tab").as_deref(), Some("Open in New Tab"));
    ensure_eq!(f.menu_action("win.open-terminal").as_deref(), Some("Open in Terminal"));
    ensure!(f.window.lookup_action("open-new-tab").is_enabled());
    ensure!(f.window.lookup_action("open-terminal").is_enabled());
    let calls = f.terminal_hook();
    ensure!(f.activate("win.open-terminal"));
    ensure_eq!(*calls.borrow(), vec![f.source.join("Documents").to_string_lossy().into_owned()]);
    ensure!(f.activate("win.open-new-tab"));
    wait!(|| f.window.pages().len() == 2 && f.loaded());
    ensure_eq!(f.pane().current().path().unwrap(), f.source.join("Documents"));
    ensure_eq!(original.left.current().path().unwrap(), f.source);
    Ok(())
}

fn test_regular_file_menu_excludes_directory_only_actions(f: &mut Fixture) -> Outcome {
    f.select("Documents")?;
    f.right_click(&f.tile("Alpha.txt").ok_or("no tile")?, false)?;
    ensure_eq!(f.selected_names(), vec!["Alpha.txt"]);
    ensure!(f.menu_action("win.open-new-tab").is_none());
    ensure!(f.menu_action("win.open-terminal").is_none());
    ensure!(!f.window.lookup_action("open-new-tab").is_enabled());
    ensure!(!f.window.lookup_action("open-terminal").is_enabled());
    Ok(())
}

fn assert_menu_unscrolled(f: &Fixture) -> Outcome {
    settle(0.3);
    let scroller = tile::descendants(f.popover().upcast_ref()).into_iter().find_map(|w| w.downcast::<gtk::ScrolledWindow>().ok())
        .ok_or("menu has no scroller")?;
    let adjustment = scroller.vadjustment();
    ensure!(adjustment.upper() <= adjustment.page_size() + 1., "menu scrolls: upper {} page {}", adjustment.upper(), adjustment.page_size());
    // The fix: parented to the window child, opening to the right.
    ensure!(f.popover().parent() == f.window.window.child());
    ensure_eq!(f.popover().position(), gtk::PositionType::Right);
    Ok(())
}

fn test_context_menus_show_every_item_without_scrolling(f: &mut Fixture) -> Outcome {
    f.right_click(&f.tile("Alpha.txt").ok_or("no tile")?, false)?;
    assert_menu_unscrolled(f)?;
    f.right_click(&f.pane().view_widget(None), true)?;
    assert_menu_unscrolled(f)?;
    Ok(())
}

fn test_dismissed_row_menu_is_released_before_navigation_and_mount_refresh(f: &mut Fixture) -> Outcome {
    for mode in ["details", "icons", "compact"] {
        f.pane().navigate(&file(&f.source), true, None);
        f.window.action(mode);
        wait!(|| f.loaded());
        f.right_click(&f.tile("Alpha.txt").ok_or("no tile")?, false)?;
        let menu = f.popover();
        menu.popdown();
        settle(0.2);
        f.pane().navigate(&file(&f.target), true, None);
        wait!(|| f.loaded());
        if let Some(monitor) = f.window.mount_monitor.borrow().clone() {
            monitor.emit_by_name::<()>("mounts-changed", &[]);
        }
        ensure!(f.window.popover.borrow().is_none(), "{mode}: menu retained");
        ensure!(menu.parent().is_none(), "{mode}: menu still parented");
    }
    Ok(())
}

fn test_visible_row_menu_is_released_when_its_anchor_disappears(f: &mut Fixture) -> Outcome {
    f.window.action("details");
    wait!(|| f.loaded());
    f.right_click(&f.tile("Alpha.txt").ok_or("no tile")?, false)?;
    let menu = f.popover();
    f.pane().navigate(&file(&f.target), true, None);
    wait!(|| f.loaded());
    ensure!(f.window.popover.borrow().is_none());
    ensure!(menu.parent().is_none());
    Ok(())
}

fn test_closed_tab_menu_does_not_leave_a_dangling_parent(f: &mut Fixture) -> Outcome {
    let page = f.window.new_tab(Some(&file(&f.source)), None);
    f.window.action("details");
    wait!(|| f.loaded());
    f.right_click(&f.tile("Alpha.txt").ok_or("no tile")?, false)?;
    f.popover().popdown();
    settle(0.2);
    f.window.close_tab(Some(&page));
    drop(page);
    settle(0.1);
    if let Some(monitor) = f.window.mount_monitor.borrow().clone() {
        monitor.emit_by_name::<()>("mounts-changed", &[]);
    }
    ensure!(f.window.popover.borrow().is_none());
    Ok(())
}

fn test_location_menu_is_released_after_escape_and_sidebar_refresh(f: &mut Fixture) -> Outcome {
    let home = sidebar_button(f, &uri(&tessel_core::paths::home())).ok_or("no Home place")?;
    f.right_click(&home, false)?;
    let menu = f.popover();
    f.key("Escape")?;
    wait!(|| f.window.popover.borrow().is_none());
    ensure!(menu.parent().is_none());
    if let Some(monitor) = f.window.mount_monitor.borrow().clone() {
        monitor.emit_by_name::<()>("mounts-changed", &[]);
    }
    Ok(())
}

fn test_menu_keyboard_activation_still_opens_a_folder_in_a_new_tab(f: &mut Fixture) -> Outcome {
    f.right_click(&f.tile("Documents").ok_or("no tile")?, false)?;
    let label = tile::descendants(f.popover().upcast_ref()).into_iter().filter_map(|w| w.downcast::<gtk::Label>().ok())
        .find(|l| l.text() == "Open in New Tab").ok_or("no item")?;
    let mut button: Option<gtk::Widget> = Some(label.upcast());
    while let Some(widget) = button.clone() {
        if widget.css_name() == "modelbutton" {
            break;
        }
        button = widget.parent();
    }
    let button = button.ok_or("no modelbutton")?;
    button.grab_focus();
    f.key("Return")?;
    wait!(|| f.window.pages().len() == 2 && f.loaded());
    ensure_eq!(f.pane().current().path().unwrap(), f.source.join("Documents"));
    wait!(|| f.window.popover.borrow().is_none());
    Ok(())
}

fn test_breadcrumb_context_targets_ancestor_instead_of_selection(f: &mut Fixture) -> Outcome {
    f.pane().navigate(&file(&f.source.join("Documents")), true, None);
    wait!(|| f.loaded());
    f.select("nested.txt")?;
    let button = tile::descendants(f.pane().breadcrumbs.upcast_ref()).into_iter().filter_map(|w| w.downcast::<gtk::Button>().ok())
        .find(|b| tile::location_uri(b).as_deref() == Some(uri(&f.source).as_str())).ok_or("no crumb")?;
    f.right_click(&button, false)?;
    ensure_eq!(f.menu_action("location.window").as_deref(), Some("Open in New Window"));
    let calls = f.terminal_hook();
    f.activate("location.terminal");
    ensure_eq!(*calls.borrow(), vec![f.source.to_string_lossy().into_owned()]);
    f.right_click(&button, false)?;
    f.activate("location.tab");
    wait!(|| f.window.pages().len() == 2 && f.loaded());
    ensure_eq!(f.pane().current().path().unwrap(), f.source);
    Ok(())
}

fn test_places_new_window_preserves_current_tab_and_bookmarks_keep_actions(f: &mut Fixture) -> Outcome {
    f.select("Alpha.txt")?;
    let original = f.window.current_page().unwrap();
    let home = sidebar_button(f, &uri(&tessel_core::paths::home())).ok_or("no Home")?;
    f.right_click(&home, false)?;
    ensure!(f.menu_action("location.tab").is_some());
    ensure!(f.menu_action("bookmark.remove").is_none());
    f.activate("location.window");
    wait!(|| f.browser_windows().len() == 2);
    let other = f.browser_windows().into_iter().find(|w| w != &f.window).unwrap();
    wait!(|| !other.active_pane().unwrap().loading());
    ensure_eq!(other.active_pane().unwrap().current().path().unwrap(), tessel_core::paths::home());
    ensure!(f.window.current_page().unwrap() == original);
    ensure_eq!(f.pane().current().path().unwrap(), f.source);
    other.window.close();
    f.window.window.present();
    settle(0.05);
    f.app.bookmarks().borrow().add(&uri(&f.target), "Target").map_err(|e| e.to_string())?;
    f.window.refresh_sidebar();
    let bookmark = sidebar_button(f, &uri(&f.target)).ok_or("no bookmark")?;
    f.right_click(&bookmark, false)?;
    ensure!(f.menu_action("bookmark.remove").is_some());
    let calls = f.terminal_hook();
    f.activate("location.terminal");
    ensure_eq!(*calls.borrow(), vec![f.target.to_string_lossy().into_owned()]);
    Ok(())
}

fn test_virtual_place_still_opens_tabs_but_cannot_be_a_terminal_directory(f: &mut Fixture) -> Outcome {
    let trash = sidebar_button(f, "trash:///").ok_or("no Trash place")?;
    f.right_click(&trash, false)?;
    let calls = f.terminal_hook();
    f.activate("location.terminal");
    ensure!(calls.borrow().is_empty());
    ensure!(f.menu_action("location.tab").is_some());
    Ok(())
}

fn test_trash_menu_requires_confirmation_before_emptying(f: &mut Fixture) -> Outcome {
    let trash = sidebar_button(f, "trash:///").ok_or("no Trash place")?;
    f.right_click(&trash, false)?;
    ensure_eq!(f.menu_action("location.empty-trash").as_deref(), Some("Empty Trash…"));
    let asked: Rc<RefCell<Vec<(String, Box<dyn FnOnce(bool)>)>>> = Rc::default();
    let sink = asked.clone();
    *f.app.hooks.confirm.borrow_mut() = Some(Rc::new(move |_, message, callback| sink.borrow_mut().push((message.to_string(), callback))));
    let operations = Rc::new(Cell::new(0));
    let o = operations.clone();
    *f.app.hooks.run_operation.borrow_mut() = Some(Rc::new(move |_, _, _| {
        o.set(o.get() + 1);
        None
    }));
    f.activate("location.empty-trash");
    ensure_eq!(asked.borrow().len(), 1);
    let (message, callback) = asked.borrow_mut().pop().unwrap();
    ensure!(message.contains("cannot be undone"));
    callback(false);
    settle(0.05);
    ensure_eq!(operations.get(), 0);
    Ok(())
}

fn test_blank_menu_clears_previous_selection_and_uses_current_directory_in_all_views(f: &mut Fixture) -> Outcome {
    for mode in ["icons", "compact", "details"] {
        if let Some(p) = f.window.popover.borrow().clone() {
            p.popdown();
        }
        settle(0.05);
        f.window.action(mode);
        wait!(|| f.loaded());
        f.select("Documents")?;
        let view = f.pane().views.visible_child().and_downcast::<gtk::ScrolledWindow>().and_then(|s| s.child()).ok_or("no view")?;
        f.right_click(&view, true)?;
        ensure!(f.pane().selected().is_empty(), "{mode}: selection kept");
        ensure_eq!(f.menu_action("win.open-terminal").as_deref(), Some("Open in Terminal"));
        ensure!(f.menu_action("win.open-new-tab").is_none());
        let calls = f.terminal_hook();
        ensure!(f.activate("win.open-terminal"));
        ensure_eq!(*calls.borrow(), vec![f.source.to_string_lossy().into_owned()]);
    }
    Ok(())
}

fn test_details_non_name_cell_targets_its_row_instead_of_blank_directory(f: &mut Fixture) -> Outcome {
    f.window.action("details");
    wait!(|| f.loaded());
    f.select("Alpha.txt")?;
    let mut cell: Option<gtk::Widget> = f.tile("Documents").map(|t| t.upcast());
    while let Some(widget) = cell.clone() {
        if widget.css_name() == "cell" {
            break;
        }
        cell = widget.parent();
    }
    let size_cell = cell.and_then(|c| c.next_sibling()).ok_or("no size cell")?;
    f.right_click(&size_cell, false)?;
    ensure_eq!(f.selected_names(), vec!["Documents"]);
    ensure_eq!(f.menu_action("win.open-terminal").as_deref(), Some("Open in Terminal"));
    let calls = f.terminal_hook();
    ensure!(f.activate("win.open-terminal"));
    ensure_eq!(*calls.borrow(), vec![f.source.join("Documents").to_string_lossy().into_owned()]);
    Ok(())
}

// -------------------------------------------------------- test_files_browsing

fn test_space_opens_quick_preview_that_steps_and_closes(f: &mut Fixture) -> Outcome {
    f.select("Alpha.txt")?;
    let pane = f.pane();
    let view = pane.view_widget(None);
    ensure!(pane.view_key_pressed(&view, gdk::Key::space, 65, gdk::ModifierType::empty()));
    let look = f.window.quicklook.borrow().clone().ok_or("no quick look")?;
    wait!(|| look.preview.widget().visible_child_name().as_deref() == Some("text"));
    ensure_eq!(look.heading.text().as_str(), "Alpha.txt");
    look.key_pressed(gdk::Key::Right, gdk::ModifierType::empty());
    ensure_eq!(f.selected_names(), vec!["Beta.txt"]);
    ensure_eq!(look.heading.text().as_str(), "Beta.txt");
    look.key_pressed(gdk::Key::space, gdk::ModifierType::empty());
    wait!(|| f.window.quicklook.borrow().is_none());
    // Space while typing a name belongs to type-ahead, never the preview.
    pane.set_type_prefix("my");
    ensure!(!pane.view_key_pressed(&view, gdk::Key::space, 65, gdk::ModifierType::empty()));
    ensure!(f.window.quicklook.borrow().is_none());
    Ok(())
}

fn test_arrow_key_without_selection_selects_first_item(f: &mut Fixture) -> Outcome {
    for mode in ["details", "icons", "compact", "columns"] {
        for key in [gdk::Key::Down, gdk::Key::Up, gdk::Key::Left, gdk::Key::Right] {
            f.window.action(mode);
            wait!(|| f.pane().views.visible_child_name().as_deref() == Some(mode) && f.loaded());
            let pane = f.pane();
            pane.selection().unselect_all();
            let view = pane.view_widget(None);
            ensure!(pane.view_key_pressed(&view, key, 0, gdk::ModifierType::empty()), "{mode} {key:?} not handled");
            ensure_eq!(pane.current().path().unwrap(), f.source);
            let first = names_of(&pane.selection())[0].clone();
            ensure_eq!(f.selected_names(), vec![first]);
        }
    }
    Ok(())
}

fn delete_selected(f: &Fixture) {
    *f.app.hooks.confirm.borrow_mut() = Some(Rc::new(|_, _, callback| callback(true)));
    f.window.action("delete");
    *f.app.hooks.confirm.borrow_mut() = None;
}

fn test_deleting_selects_the_item_before_the_deleted_items(f: &mut Fixture) -> Outcome {
    for name in ["Delta.txt", "Gamma.txt"] {
        write(&f.source.join(name), name);
    }
    f.pane().refresh();
    wait!(|| f.names().contains(&"Gamma.txt".to_string()) && f.loaded());
    f.select("Beta.txt")?;
    let delta = f.names().iter().position(|n| n == "Delta.txt").unwrap();
    f.pane().selection().select_item(delta as u32, false);
    delete_selected(f);
    wait!(|| !f.source.join("Delta.txt").exists() && f.selected_names() == vec!["Alpha.txt"]);
    settle(0.6);
    ensure_eq!(f.selected_names(), vec!["Alpha.txt"]);
    // Removing the first item selects whatever is now first.
    f.select("Documents")?;
    delete_selected(f);
    wait!(|| !f.source.join("Documents").exists() && f.selected_names() == vec!["Alpha.txt"]);
    Ok(())
}

fn test_trashing_selects_the_item_before_the_trashed_item(f: &mut Fixture) -> Outcome {
    // Trash runs only on the private XDG_DATA_HOME (same filesystem as TMPDIR).
    use std::os::unix::fs::MetadataExt;
    let data = tessel_core::paths::data_home();
    std::fs::create_dir_all(&data).unwrap();
    ensure!(data.starts_with(std::env::var("XDG_DATA_HOME").unwrap_or_default()) && data.to_string_lossy().contains("/cbt/"),
            "refusing to trash outside the private data home: {}", data.display());
    if std::fs::metadata(&data).unwrap().dev() != std::fs::metadata(&f.source).unwrap().dev() {
        println!("  (skipped: fixture and private data home on different filesystems)");
        return Ok(());
    }
    f.select("Beta.txt")?;
    f.window.action("trash");
    wait!(|| !f.source.join("Beta.txt").exists() && f.selected_names() == vec!["Alpha.txt"]);
    ensure!(data.join("Trash/files/Beta.txt").exists(), "not in the private trash");
    Ok(())
}

fn test_fuzzy_ranking_and_go_anywhere(f: &mut Fixture) -> Outcome {
    use tessel_files_model::goto;
    ensure!(goto::fuzzy_score("xyz", "Alpha.txt").is_none());
    ensure!(goto::fuzzy_score("alp", "Alpha.txt") > goto::fuzzy_score("apt", "Alpha.txt"));
    let nested = f.source.join("Documents/deep/deeper");
    std::fs::create_dir_all(&nested).unwrap();
    write(&nested.join("needle-notes.md"), "x");
    let mut index = goto::FolderIndex::new(&[f.source.clone()], false);
    ensure!(index.join(Duration::from_secs(5)));
    let paths: Vec<String> = index.entries().into_iter().map(|e| e.0).collect();
    ensure!(paths.contains(&nested.join("needle-notes.md").to_string_lossy().into_owned()));
    let slot = Rc::new(RefCell::new(Some(index)));
    let s = slot.clone();
    *f.app.hooks.folder_index.borrow_mut() = Some(Rc::new(move || s.borrow_mut().take().unwrap()));
    f.window.action("go-anywhere");
    let palette = f.window.goto.borrow().clone().ok_or("no palette")?;
    palette.entry.set_text("needle");
    wait!(|| palette.list.row_at_index(0).and_then(|r| palette.row_target(&r))
        .is_some_and(|(l, _)| l.basename().is_some_and(|b| b.to_string_lossy() == "needle-notes.md")));
    palette.entry.emit_activate();
    wait!(|| f.pane().current().path().as_deref() == Some(nested.as_path()) && f.loaded());
    wait!(|| f.selected_names() == vec!["needle-notes.md"]);
    ensure!(palette.closed.get());
    ensure!(palette.index.borrow().as_ref().is_none_or(|i| i.is_empty()));
    Ok(())
}

fn test_miller_columns_show_parents_current_and_selected_folder(f: &mut Fixture) -> Outcome {
    std::fs::create_dir_all(f.source.join("Documents/Inner")).unwrap();
    f.window.action("columns");
    wait!(|| f.pane().views.visible_child_name().as_deref() == Some("columns") && f.loaded());
    let pane = f.pane();
    let columns = pane.columns();
    ensure!(pane.view_widget(None) == *columns.current.upcast_ref::<gtk::Widget>());
    ensure!(columns.current.model().is_some_and(|m| m == *pane.flat_selection.upcast_ref::<gtk::SelectionModel>()));
    let parent = columns.parents().last().cloned().ok_or("no parent columns")?;
    ensure_eq!(parent.folder.path().unwrap(), f.source.parent().unwrap());
    wait!(|| parent.loaded.get());
    ensure_eq!(parent.selection.selected_item().and_downcast::<tessel_files_model::FileItem>().unwrap().name(), f.source.file_name().unwrap().to_string_lossy());
    f.select("Documents")?;
    wait!(|| columns.trail().is_some_and(|t| t.loaded.get()));
    ensure_eq!(columns.trail().unwrap().names(), vec!["Inner", "nested.txt"]);
    columns.trail().unwrap().selection.set_selected(1);
    wait!(|| pane.current().path().unwrap() == f.source.join("Documents") && f.loaded());
    wait!(|| f.selected_names() == vec!["nested.txt"]);
    ensure_eq!(columns.parents().last().unwrap().selection.selected_item().and_downcast::<tessel_files_model::FileItem>().unwrap().name(), "Documents");
    let current = columns.current.clone().upcast::<gtk::Widget>();
    ensure!(pane.view_key_pressed(&current, gdk::Key::Left, 113, gdk::ModifierType::empty()));
    wait!(|| pane.current().path().unwrap() == f.source && f.loaded());
    wait!(|| f.selected_names() == vec!["Documents"]);
    ensure!(pane.view_key_pressed(&current, gdk::Key::Right, 114, gdk::ModifierType::empty()));
    wait!(|| pane.current().path().unwrap() == f.source.join("Documents") && f.loaded());
    wait!(|| pane.selected().len() == 1);
    f.window.action("icons");
    wait!(|| pane.views.visible_child_name().as_deref() == Some("icons"));
    ensure!(columns.parents().is_empty() && columns.trail().is_none());
    Ok(())
}

fn test_folder_peek_lists_contents_without_navigating(f: &mut Fixture) -> Outcome {
    for index in 0..3 {
        write(&f.source.join(format!("Documents/file{index}.txt")), "x");
    }
    write(&f.source.join("Documents/.hidden"), "x");
    let pane = f.pane();
    let view = pane.view_widget(None);
    let folder = (0..pane.sorted.n_items()).filter_map(|i| pane.sorted.item(i).and_downcast::<tessel_files_model::FileItem>())
        .find(|i| i.name() == "Documents").unwrap();
    pane.peek_open(&view, &folder);
    wait!(|| pane.peek_popover().is_some());
    let labels: Vec<String> = tile::descendants(pane.peek_popover().unwrap().upcast_ref()).into_iter()
        .filter_map(|w| w.downcast::<gtk::Label>().ok()).map(|l| l.label().to_string()).collect();
    ensure_eq!(labels, vec!["Documents", "file0.txt", "file1.txt", "file2.txt", "nested.txt"]);
    ensure_eq!(pane.current().path().unwrap(), f.source);
    pane.peek_cancel();
    ensure!(pane.peek_popover().is_none());
    tessel_files::bridge::pset(&f.app.preferences(), "folder_peek", Value::Bool(false))?;
    pane.peek_schedule(&view, &folder);
    ensure!(!pane.peek_source_pending());
    Ok(())
}

fn test_vim_keys_and_shortcuts_by_key_position(f: &mut Fixture) -> Outcome {
    use tessel_files::keys::latin_keyval;
    let pane = f.pane();
    let view = pane.view_widget(None);
    let none = gdk::ModifierType::empty();
    let cyrillic_o = gdk::Key::from_name("Cyrillic_o").unwrap();
    ensure_eq!(latin_keyval(None, cyrillic_o, 44), gdk::Key::j);
    ensure_eq!(latin_keyval(None, gdk::Key::C, 54), gdk::Key::c);
    f.select("Alpha.txt")?;
    ensure!(!pane.view_key_pressed(&view, gdk::Key::j, 44, none));
    tessel_files::bridge::pset(&f.app.preferences(), "vim_keys", Value::Bool(true))?;
    ensure!(pane.view_key_pressed(&view, cyrillic_o, 44, none));
    ensure_eq!(f.selected_names(), vec!["Beta.txt"]);
    ensure!(pane.view_key_pressed(&view, gdk::Key::k, 45, none));
    ensure_eq!(f.selected_names(), vec!["Alpha.txt"]);
    ensure!(pane.view_key_pressed(&view, gdk::Key::h, 43, none));
    wait!(|| pane.current().path().unwrap() == f.source.parent().unwrap() && f.loaded());
    ensure!(pane.view_key_pressed(&view, gdk::Key::l, 46, none));
    wait!(|| pane.current().path().unwrap() == f.source && f.loaded());
    let actions: Rc<RefCell<Vec<String>>> = Rc::default();
    let sink = actions.clone();
    *f.app.hooks.action.borrow_mut() = Some(Rc::new(move |name| {
        sink.borrow_mut().push(name.to_string());
        true
    }));
    let cyrillic_es = gdk::Key::from_name("Cyrillic_es").unwrap();
    ensure!(f.window.layout_shortcut(cyrillic_es, 54, gdk::ModifierType::CONTROL_MASK));
    ensure!(!f.window.layout_shortcut(cyrillic_es, 54, none));
    ensure!(!f.window.layout_shortcut(gdk::Key::c, 54, gdk::ModifierType::CONTROL_MASK));
    *f.app.hooks.action.borrow_mut() = None;
    ensure_eq!(*actions.borrow(), vec!["copy"]);
    Ok(())
}

fn test_widened_name_column_shows_long_names(f: &mut Fixture) -> Outcome {
    let name = "a-rather-long-file-name-that-needs-more-than-forty-characters.txt";
    write(&f.source.join(name), "x");
    wait!(|| f.names().contains(&name.to_string()));
    f.window.action("details");
    wait!(|| f.loaded());
    f.window.window.set_default_size(1600, 700);
    f.pane().sort_column("name").unwrap().set_fixed_width(1000);
    let label = || tile::descendants(f.pane().details.upcast_ref()).into_iter().filter_map(|w| w.downcast::<gtk::Label>().ok())
        .find(|l| l.label() == name && l.is_mapped());
    wait!(|| label().is_some_and(|l| l.width() > 600));
    settle(0.05);
    ensure!(!label().unwrap().layout().is_ellipsized());
    Ok(())
}

fn test_text_and_binary_previews(f: &mut Fixture) -> Outcome {
    write(&f.source.join("script.py"), "def hello():\n    return 42\n");
    std::fs::write(f.source.join("blob.txt"), b"text\x00binary").unwrap();
    wait!(|| f.names().contains(&"script.py".to_string()) && f.names().contains(&"blob.txt".to_string()));
    let panel = f.window.information.clone();
    if !panel.widget().is_visible() {
        f.window.information_toggle.emit_clicked();
    }
    f.select("script.py")?;
    wait!(|| panel.preview.widget().visible_child_name().as_deref() == Some("text"));
    let buffer = panel.preview.buffer.clone();
    ensure_eq!(buffer.text(&buffer.start_iter(), &buffer.end_iter(), false).as_str(), "def hello():\n    return 42\n");
    ensure!(panel.rows().iter().any(|(k, v)| k == "Lines" && v == "2"));
    ensure!(panel.print_button.is_visible());
    f.select("blob.txt")?;
    wait!(|| panel.hint.text() == "This file contains binary data.");
    ensure!(!panel.print_button.is_visible());
    f.select("Documents")?;
    ensure_eq!(panel.preview.widget().visible_child_name().as_deref(), Some("placeholder"));
    Ok(())
}

// ---------------------------------------------------------------------- main

fn checks() -> Vec<(&'static str, Check)> {
    let mut list: Vec<(&'static str, Check)> = vec![
        ("test_folder_views_hidden_files_selection_and_information", test_folder_views_hidden_files_selection_and_information),
        ("test_tabs_split_history_and_bookmark", test_tabs_split_history_and_bookmark),
        ("test_folder_menu_adds_bookmarks_until_they_are_bookmarked", test_folder_menu_adds_bookmarks_until_they_are_bookmarked),
        ("test_job_progress_counts_the_whole_job_and_estimates_time_left", test_job_progress_counts_the_whole_job_and_estimates_time_left),
        ("test_tab_close_button_closes_its_tab", test_tab_close_button_closes_its_tab),
        ("test_network_shortcut_opens_its_target", test_network_shortcut_opens_its_target),
        ("test_filter_recursive_name_search_and_contents_search", test_filter_recursive_name_search_and_contents_search),
        ("test_clipboard_copy_cut_paste_and_undo", test_clipboard_copy_cut_paste_and_undo),
        ("test_jobs_run_concurrently_and_share_one_progress_popover", test_jobs_run_concurrently_and_share_one_progress_popover),
        ("test_closing_window_keeps_jobs_running_and_notifies_when_done", test_closing_window_keeps_jobs_running_and_notifies_when_done),
        ("test_closing_window_can_cancel_its_jobs", test_closing_window_can_cancel_its_jobs),
        ("test_ctrl_q_asks_once_about_running_jobs_then_closes", test_ctrl_q_asks_once_about_running_jobs_then_closes),
        ("test_paste_folder_into_its_own_folder_asks_for_a_name", test_paste_folder_into_its_own_folder_asks_for_a_name),
        ("test_new_folder_dialog_accept_and_cancel", test_new_folder_dialog_accept_and_cancel),
        ("test_statusbar_and_single_click_preferences_apply_to_existing_views", test_statusbar_and_single_click_preferences_apply_to_existing_views),
        ("test_details_tree_expansion_selection_and_copy_nested_item", test_details_tree_expansion_selection_and_copy_nested_item),
        ("test_entry_shortcuts_do_not_copy_or_delete_selected_files", test_entry_shortcuts_do_not_copy_or_delete_selected_files),
        ("test_file_context_copy_after_location_entry_focus", test_file_context_copy_after_location_entry_focus),
        ("test_bookmarks_remove_only_from_context_menu", test_bookmarks_remove_only_from_context_menu),
        ("test_directory_menu_opens_terminal_and_new_tab_for_clicked_folder", test_directory_menu_opens_terminal_and_new_tab_for_clicked_folder),
        ("test_regular_file_menu_excludes_directory_only_actions", test_regular_file_menu_excludes_directory_only_actions),
        ("test_context_menus_show_every_item_without_scrolling", test_context_menus_show_every_item_without_scrolling),
        ("test_dismissed_row_menu_is_released_before_navigation_and_mount_refresh", test_dismissed_row_menu_is_released_before_navigation_and_mount_refresh),
        ("test_visible_row_menu_is_released_when_its_anchor_disappears", test_visible_row_menu_is_released_when_its_anchor_disappears),
        ("test_closed_tab_menu_does_not_leave_a_dangling_parent", test_closed_tab_menu_does_not_leave_a_dangling_parent),
        ("test_location_menu_is_released_after_escape_and_sidebar_refresh", test_location_menu_is_released_after_escape_and_sidebar_refresh),
        ("test_menu_keyboard_activation_still_opens_a_folder_in_a_new_tab", test_menu_keyboard_activation_still_opens_a_folder_in_a_new_tab),
        ("test_breadcrumb_context_targets_ancestor_instead_of_selection", test_breadcrumb_context_targets_ancestor_instead_of_selection),
        ("test_places_new_window_preserves_current_tab_and_bookmarks_keep_actions", test_places_new_window_preserves_current_tab_and_bookmarks_keep_actions),
        ("test_virtual_place_still_opens_tabs_but_cannot_be_a_terminal_directory", test_virtual_place_still_opens_tabs_but_cannot_be_a_terminal_directory),
        ("test_trash_menu_requires_confirmation_before_emptying", test_trash_menu_requires_confirmation_before_emptying),
        ("test_blank_menu_clears_previous_selection_and_uses_current_directory_in_all_views", test_blank_menu_clears_previous_selection_and_uses_current_directory_in_all_views),
        ("test_details_non_name_cell_targets_its_row_instead_of_blank_directory", test_details_non_name_cell_targets_its_row_instead_of_blank_directory),
        ("test_space_opens_quick_preview_that_steps_and_closes", test_space_opens_quick_preview_that_steps_and_closes),
        ("test_arrow_key_without_selection_selects_first_item", test_arrow_key_without_selection_selects_first_item),
        ("test_deleting_selects_the_item_before_the_deleted_items", test_deleting_selects_the_item_before_the_deleted_items),
        ("test_trashing_selects_the_item_before_the_trashed_item", test_trashing_selects_the_item_before_the_trashed_item),
        ("test_fuzzy_ranking_and_go_anywhere", test_fuzzy_ranking_and_go_anywhere),
        ("test_shortcut_every_action_is_a_window_action_listed_once_with_valid_defaults", test_shortcut_every_action_is_a_window_action_listed_once_with_valid_defaults),
        ("test_shortcut_defaults_apply_until_changed_and_a_reassigned_key_leaves_its_default_action", test_shortcut_defaults_apply_until_changed_and_a_reassigned_key_leaves_its_default_action),
        ("test_shortcut_spellings_of_one_combination_are_the_same", test_shortcut_spellings_of_one_combination_are_the_same),
        ("test_shortcut_the_prompt_accepts_combinations_but_not_typing_or_moving_keys", test_shortcut_the_prompt_accepts_combinations_but_not_typing_or_moving_keys),
        ("test_keyboard_shortcuts_can_be_changed_moved_and_reset_in_files_settings", test_keyboard_shortcuts_can_be_changed_moved_and_reset_in_files_settings),
        ("test_miller_columns_show_parents_current_and_selected_folder", test_miller_columns_show_parents_current_and_selected_folder),
        ("test_folder_peek_lists_contents_without_navigating", test_folder_peek_lists_contents_without_navigating),
        ("test_vim_keys_and_shortcuts_by_key_position", test_vim_keys_and_shortcuts_by_key_position),
        ("test_widened_name_column_shows_long_names", test_widened_name_column_shows_long_names),
        ("test_text_and_binary_previews", test_text_and_binary_previews),
    ];
    list.extend(more_checks());
    list
}

fn main() {
    if std::env::var("TESSEL_FILES_UI_ISOLATED_TEST").as_deref() != Ok("1") {
        println!("ui_headless: skipped (run tests/run_headless.sh for the private compositor)");
        return;
    }
    // Belt and braces: never touch the live session.
    let runtime = std::env::var("XDG_RUNTIME_DIR").unwrap_or_default();
    let display = std::env::var("WAYLAND_DISPLAY").unwrap_or_default();
    if runtime == "/run/user/1000" || display.is_empty() || !std::env::temp_dir().to_string_lossy().contains("/cbt/") {
        eprintln!("ui_headless: refusing to run outside the private compositor");
        std::process::exit(1);
    }
    let filters: Vec<String> = std::env::args().skip(1).collect();
    tessel_core::i18n::initialize();
    gtk::init().expect("gtk");
    // A persistent virtual keyboard so the seat has one (Python: wtype -s 60000).
    let mut keyboard = Command::new("wtype").args(["-s", "600000"]).spawn().ok();
    let app = FilesApplication::new();
    app.app.register(None::<&gio::Cancellable>).expect("register org.tessel.Files on the private bus");
    assert!(!app.app.is_remote(), "the private test application became remote");
    let _hold = app.app.hold();
    let (mut failures, mut ran) = (0, 0);
    for (name, check) in checks() {
        if !filters.is_empty() && !filters.iter().any(|f| name.contains(f.as_str())) {
            continue;
        }
        ran += 1;
        let started = Instant::now();
        let mut fixture = setup(&app, &format!("{ran}"));
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| check(&mut fixture)));
        let outcome = match result {
            Ok(Ok(())) => "ok".to_string(),
            Ok(Err(error)) => {
                failures += 1;
                format!("FAILED: {error}")
            }
            Err(panic) => {
                failures += 1;
                format!("PANICKED: {:?}", panic.downcast_ref::<String>().cloned().or(panic.downcast_ref::<&str>().map(|s| s.to_string())))
            }
        };
        println!("test {name} ... {outcome} ({:.1}s)", started.elapsed().as_secs_f64());
        teardown(&fixture);
    }
    if let Some(child) = keyboard.as_mut() {
        let _ = child.kill();
        let _ = child.wait();
    }
    println!("ui_headless: {} passed, {failures} failed", ran - failures);
    std::process::exit(if failures == 0 { 0 } else { 1 });
}

fn more_checks() -> Vec<(&'static str, Check)> {
    vec![
        ("test_context_menu_on_a_short_output_shows_every_item", test_context_menu_on_a_short_output_shows_every_item),
        ("test_git_status_labels_appear_and_refresh_is_throttled", test_git_status_labels_appear_and_refresh_is_throttled),
        ("test_tabs_only_appear_for_multiple_tabs_below_the_address_bar", test_tabs_only_appear_for_multiple_tabs_below_the_address_bar),
        ("test_address_aligns_with_file_area_at_two_sizes_and_when_split", test_address_aligns_with_file_area_at_two_sizes_and_when_split),
        ("test_new_tabs_open_next_to_the_active_tab", test_new_tabs_open_next_to_the_active_tab),
        ("test_tab_changes_show_the_selected_tabs_address", test_tab_changes_show_the_selected_tabs_address),
        ("test_split_pane_changes_keep_the_address_with_the_active_pane", test_split_pane_changes_keep_the_address_with_the_active_pane),
        ("test_blank_address_space_opens_edit_mode_and_enter_navigates", test_blank_address_space_opens_edit_mode_and_enter_navigates),
        ("test_escape_discards_an_edited_address_without_changing_selection", test_escape_discards_an_edited_address_without_changing_selection),
        ("test_always_editable_address_does_not_intercept_search_or_filter_escape", test_always_editable_address_does_not_intercept_search_or_filter_escape),
        ("test_home_breadcrumbs_are_short_and_click_without_entering_edit_mode", test_home_breadcrumbs_are_short_and_click_without_entering_edit_mode),
        ("test_busy_visible_log_updates_without_rebuilding_folder", test_busy_visible_log_updates_without_rebuilding_folder),
        ("test_create_rename_delete_updates_without_losing_other_selection", test_create_rename_delete_updates_without_losing_other_selection),
        ("test_hidden_writes_do_not_churn_visible_models", test_hidden_writes_do_not_churn_visible_models),
        ("test_unrelated_log_preserves_details_expansion_and_child_selection", test_unrelated_log_preserves_details_expansion_and_child_selection),
        ("test_navigation_drops_queued_changes_from_previous_folder", test_navigation_drops_queued_changes_from_previous_folder),
        ("test_desktop_entry_icon_appears_in_all_views_and_information", test_desktop_entry_icon_appears_in_all_views_and_information),
        ("test_header_sorts_root_and_expanded_children_with_same_policy", test_header_sorts_root_and_expanded_children_with_same_policy),
        ("test_folder_header_preferences_and_menu_stay_in_sync_after_navigation", test_folder_header_preferences_and_menu_stay_in_sync_after_navigation),
        ("test_only_displayed_layout_binds_rows", test_only_displayed_layout_binds_rows),
        ("test_hidden_tab_keeps_tree_selection_scroll_and_live_updates", test_hidden_tab_keeps_tree_selection_scroll_and_live_updates),
        ("test_navigation_reuses_factories_and_closed_tabs_release_objects", test_navigation_reuses_factories_and_closed_tabs_release_objects),
        ("test_reveal_in_hidden_tab_scrolls_on_return", test_reveal_in_hidden_tab_scrolls_on_return),
        ("test_split_panes_both_render_and_closed_split_is_released", test_split_panes_both_render_and_closed_split_is_released),
        ("test_jpg_jpeg_png_render_in_all_folder_views_and_information", test_jpg_jpeg_png_render_in_all_folder_views_and_information),
        ("test_large_visible_batch_does_not_drop_previews", test_large_visible_batch_does_not_drop_previews),
        ("test_broken_cached_thumbnail_falls_back_to_jpeg_original", test_broken_cached_thumbnail_falls_back_to_jpeg_original),
        ("test_invalid_cache_is_ignored_and_camera_orientation_is_respected", test_invalid_cache_is_ignored_and_camera_orientation_is_respected),
        ("test_scrolled_away_requests_cancel_without_decoding_backlog", test_scrolled_away_requests_cancel_without_decoding_backlog),
        ("test_corrupt_image_keeps_icon_and_does_not_cache_failed_decode", test_corrupt_image_keeps_icon_and_does_not_cache_failed_decode),
        ("test_missing_thumbnail_is_generated_by_a_registered_thumbnailer", test_missing_thumbnail_is_generated_by_a_registered_thumbnailer),
        ("test_split_opens_one_tab_with_two_distinct_folders", test_split_opens_one_tab_with_two_distinct_folders),
        ("test_reveal_scrolls_to_capture_in_all_presentations", test_reveal_scrolls_to_capture_in_all_presentations),
        ("test_reveal_groups_same_parent_without_losing_selected_items", test_reveal_groups_same_parent_without_losing_selected_items),
        ("test_split_reveal_keeps_independent_selections", test_split_reveal_keeps_independent_selections),
        ("test_async_classification_preserves_argument_order", test_async_classification_preserves_argument_order),
        ("test_real_secondary_invocations_reuse_primary_and_preserve_arguments", test_real_secondary_invocations_reuse_primary_and_preserve_arguments),
        ("test_dependency_check_does_not_open_a_window", test_dependency_check_does_not_open_a_window),
        ("test_home_shortcut_opens_home_instead_of_reusing_current_folder", test_home_shortcut_opens_home_instead_of_reusing_current_folder),
        ("test_external_sources_are_copy_only_and_choice_rules", test_external_sources_are_copy_only_and_choice_rules),
        ("test_internal_drags_move_unless_the_source_cannot_be_removed", test_internal_drags_move_unless_the_source_cannot_be_removed),
        ("test_desktop_icons_move_like_internal_drags", test_desktop_icons_move_like_internal_drags),
        ("test_external_drop_menu_runs_the_chosen_operation", test_external_drop_menu_runs_the_chosen_operation),
        ("test_item_press_suspends_rubberband_so_quick_drags_start", test_item_press_suspends_rubberband_so_quick_drags_start),
        ("test_ark_drop_negotiation_and_extraction_request", test_ark_drop_negotiation_and_extraction_request),
        ("test_hidden_prefix_offers_only_real_directories_including_symlinks", test_hidden_prefix_offers_only_real_directories_including_symlinks),
        ("test_tab_completes_a_path_and_arrow_enter_opens_a_child", test_tab_completes_a_path_and_arrow_enter_opens_a_child),
        ("test_mouse_selects_folder_without_losing_the_edited_address", test_mouse_selects_folder_without_losing_the_edited_address),
        ("test_fast_tab_waits_for_completion_instead_of_leaving_the_address", test_fast_tab_waits_for_completion_instead_of_leaving_the_address),
        ("test_escape_then_escape_dismisses_suggestions_then_the_editor", test_escape_then_escape_dismisses_suggestions_then_the_editor),
        ("test_relative_paths_and_uri_escaping_navigate_to_the_suggested_folder", test_relative_paths_and_uri_escaping_navigate_to_the_suggested_folder),
        ("test_stale_lookup_invalid_path_and_tab_switch_never_restore_old_suggestions", test_stale_lookup_invalid_path_and_tab_switch_never_restore_old_suggestions),
        ("test_both_panes_and_preview_width_restore_after_reopening", test_both_panes_and_preview_width_restore_after_reopening),
        ("test_selection_title_follows_folder_and_multi_selection", test_selection_title_follows_folder_and_multi_selection),
        ("test_archive_service_menus_follow_the_selection", test_archive_service_menus_follow_the_selection),
        ("test_without_tessel_archive_the_internal_archive_items_remain", test_without_tessel_archive_the_internal_archive_items_remain),
        ("test_archive_service_actions_run_tessel_archive_and_the_folder_updates", test_archive_service_actions_run_tessel_archive_and_the_folder_updates),
        ("test_archive_service_submenus_screenshot", test_archive_service_submenus_screenshot),
        ("test_places_pane_keeps_its_layout_when_disk_space_arrives_and_on_unchanged_refreshes",
         test_places_pane_keeps_its_layout_when_disk_space_arrives_and_on_unchanged_refreshes),
        ("test_programs_run_appimages_ask_and_scripts_offer_run_or_open", test_programs_run_appimages_ask_and_scripts_offer_run_or_open),
        ("test_root_owned_linux_drive_is_taken_automatically", test_root_owned_linux_drive_is_taken_automatically),
        ("test_recoloured_folder_icons_reach_an_open_window", test_recoloured_folder_icons_reach_an_open_window),
        ("test_folders_open_in_new_windows", test_folders_open_in_new_windows),
        ("test_files_dropped_on_places_bookmarks_trash_and_breadcrumbs", test_files_dropped_on_places_bookmarks_trash_and_breadcrumbs),
        ("test_mouse_back_and_forward_buttons_navigate_the_pane_under_the_pointer", test_mouse_back_and_forward_buttons_navigate_the_pane_under_the_pointer),
        ("test_ctrl_scroll_zooms_icons_only", test_ctrl_scroll_zooms_icons_only),
        ("test_blank_space_between_icons_belongs_to_the_folder", test_blank_space_between_icons_belongs_to_the_folder),
    ]
}

/// The colour in the middle of an icon as it is drawn now.
fn icon_color(f: &Fixture, image: &gtk::Image) -> Option<[u8; 3]> {
    let (width, height) = (image.width(), image.height());
    let snapshot = gtk::Snapshot::new();
    gtk::WidgetPaintable::new(Some(image)).snapshot(&snapshot, width as f64, height as f64);
    let texture = f.window.window.renderer()?.render_texture(snapshot.to_node()?, None);
    let stride = texture.width() as usize * 4;
    let mut data = vec![0u8; stride * texture.height() as usize];
    texture.download(&mut data, stride);
    // B8G8R8A8, premultiplied.
    let at = texture.height() as usize / 2 * stride + texture.width() as usize / 2 * 4;
    Some([data[at + 2], data[at + 1], data[at]])
}

/// Issue #92: the dock recolours folder icons inside the theme that is in use. This does
/// what its Papirus publisher does: a private mirror linked into the user's icon directory
/// (which may not exist yet), other folder links, then the time of the theme's directory.
fn test_recoloured_folder_icons_reach_an_open_window(f: &mut Fixture) -> Outcome {
    let data = glib::user_data_dir();
    ensure!(data.to_string_lossy().contains("/cbt/"), "not the private data directory");
    let theme = gtk::IconTheme::for_display(&gdk::Display::default().unwrap()).theme_name().to_string();
    let (icons, mirrors) = (data.join("icons"), data.join("tessel/dock/papirus-icons"));
    ensure!(!icons.exists(), "a fresh account has no icon directory");
    for index in 0..150 {
        std::fs::create_dir(f.source.join(format!("Folder {index:03}"))).unwrap();
    }
    wait!(|| f.names().len() >= 150);
    f.select("Folder 080")?;
    let pane = f.pane();
    let index = f.names().iter().position(|n| n == "Folder 080").unwrap() as u32;
    pane.icons.scroll_to(index, gtk::ListScrollFlags::NONE, None);
    wait!(|| f.tile("Folder 080").is_some_and(|t| t.is_mapped()));
    settle(0.5);
    let picture = f.tile("Folder 080").and_then(|t| t.picture()).ok_or("no icon")?;
    let scroll = pane.icons.ancestor(gtk::ScrolledWindow::static_type()).and_downcast::<gtk::ScrolledWindow>().ok_or("no scroll")?;
    let position = scroll.vadjustment().value();
    ensure!(position > 0., "the folder must be scrolled");
    let (red, green, blue) = ([255, 0, 0], [0, 128, 0], [0, 0, 255]);
    ensure!(icon_color(f, &picture).is_some_and(|c| ![red, green, blue].contains(&c)));

    let build = |name: &str, color: &str| {
        let places = mirrors.join(name).join("64x64/places");
        std::fs::create_dir_all(&places).unwrap();
        write(&mirrors.join(name).join("index.theme"), "[Icon Theme]\nName=Mirror\nDirectories=64x64/places\n\n\
              [64x64/places]\nSize=64\nContext=Places\nType=Scalable\nMinSize=8\nMaxSize=512\n");
        for (color, fill) in [("red", "#ff0000"), ("green", "#008000"), ("blue", "#0000ff")] {
            write(&places.join(format!("folder-{color}.svg")), &format!("<svg xmlns=\"http://www.w3.org/2000/svg\" \
                  width=\"64\" height=\"64\"><rect width=\"64\" height=\"64\" fill=\"{fill}\"/></svg>"));
        }
        for link in ["folder.svg", "inode-directory.svg"] {
            std::os::unix::fs::symlink(format!("folder-{color}.svg"), places.join(link)).unwrap();
        }
    };
    let result = (|| -> Outcome {
        // The first recolouring creates the mirror and its link.
        build("mirror", "red");
        std::fs::create_dir_all(&icons).unwrap();
        std::os::unix::fs::symlink(mirrors.join("mirror"), icons.join(&theme)).unwrap();
        ensure!(wait_for(8.0, || icon_color(f, &picture) == Some(red)), "first: {:?}", icon_color(f, &picture));
        // Another wallpaper: only links deep inside change, and then the directory's time.
        let places = mirrors.join("mirror/64x64/places");
        for link in ["folder.svg", "inode-directory.svg"] {
            std::fs::remove_file(places.join(link)).unwrap();
            std::os::unix::fs::symlink("folder-green.svg", places.join(link)).unwrap();
        }
        std::fs::File::open(mirrors.join("mirror")).unwrap().set_modified(std::time::SystemTime::now()).unwrap();
        ensure!(wait_for(8.0, || icon_color(f, &picture) == Some(green)), "second: {:?}", icon_color(f, &picture));
        // An updated system theme: the dock replaces the whole mirror.
        build(".new", "blue");
        std::fs::rename(mirrors.join("mirror"), mirrors.join(".old")).unwrap();
        std::fs::rename(mirrors.join(".new"), mirrors.join("mirror")).unwrap();
        std::fs::remove_dir_all(mirrors.join(".old")).unwrap();
        ensure!(wait_for(8.0, || icon_color(f, &picture) == Some(blue)), "third: {:?}", icon_color(f, &picture));
        ensure_eq!(scroll.vadjustment().value(), position);
        ensure_eq!(f.selected_names(), ["Folder 080"]);
        ensure!(f.tile("Folder 080").and_then(|t| t.picture()).as_ref() == Some(&picture), "the tile was rebuilt");
        Ok(())
    })();
    let _ = std::fs::remove_dir_all(&icons);
    let _ = std::fs::remove_dir_all(&mirrors);
    settle(0.5);
    result
}

/// Regression for the scrolled-menu bug: on an output too short for the menu
/// below *or* above the pointer, GTK used to shrink it into a scrolled list.
fn test_context_menu_on_a_short_output_shows_every_item(f: &mut Fixture) -> Outcome {
    let display = gdk::Display::default().unwrap();
    let monitor = display.monitors().item(0).and_downcast::<gdk::Monitor>().ok_or("no monitor")?;
    let connector = monitor.connector().ok_or("no connector")?.to_string();
    let original = monitor.geometry();
    run("wlr-randr", &["--output", &connector, "--custom-mode", "1280x560"])?;
    let result = (|| -> Outcome {
        wait!(|| monitor.geometry().height() == 560);
        f.window.window.unmaximize();
        settle(0.2);
        f.right_click(&f.tile("Alpha.txt").ok_or("no tile")?, false)?;
        let (_, natural, _, _) = f.popover().measure(gtk::Orientation::Vertical, -1);
        ensure!(natural > 280, "menu too short to exercise the bug: {natural}");
        assert_menu_unscrolled(f)
    })();
    let _ = run("wlr-randr", &["--output", &connector, "--custom-mode", &format!("{}x{}", original.width(), original.height())]);
    wait_for(3.0, || monitor.geometry().height() == original.height());
    result
}

// ------------------------------------------------------ test_files_navigation

fn test_tabs_only_appear_for_multiple_tabs_below_the_address_bar(f: &mut Fixture) -> Outcome {
    ensure_eq!(f.window.notebook.n_pages(), 1);
    ensure!(!f.window.notebook.shows_tabs());
    ensure!(!f.window.notebook.shows_border());
    let first = f.window.current_page().unwrap();
    f.window.new_tab(Some(&file(&f.target)), None);
    wait!(|| f.loaded());
    settle(0.1);
    ensure!(f.window.notebook.shows_tabs());
    let address = f.pane().location_box.compute_bounds(&f.window.window).ok_or("no address bounds")?;
    let tab = f.window.notebook.tab_label(&f.window.current_page().unwrap().paned).unwrap();
    let tab_bounds = tab.compute_bounds(&f.window.window).ok_or("no tab bounds")?;
    ensure!(tab_bounds.height() > 0.);
    ensure!(address.y() + address.height() <= tab_bounds.y() + 1.);
    f.window.action("close-tab");
    wait!(|| f.window.current_page().unwrap() == first);
    ensure!(!f.window.notebook.shows_tabs());
    ensure!(f.pane().location_box.parent() == Some(f.window.location_host.clone().upcast()));
    Ok(())
}

fn test_address_aligns_with_file_area_at_two_sizes_and_when_split(f: &mut Fixture) -> Outcome {
    ensure!(f.window.sidebar_scroll.is_visible());
    let mut widths = Vec::new();
    for width in [950, 1200] {
        f.window.window.set_default_size(width, 650);
        wait!(|| (f.window.window.width() - width).abs() <= 2);
        settle(0.1);
        widths.push(f.window.window.width());
        let address = f.pane().location_box.compute_bounds(&f.window.window).unwrap();
        let content = f.window.notebook.compute_bounds(&f.window.window).unwrap();
        ensure!((address.x() - content.x()).abs() <= 1., "{width}: address {} content {}", address.x(), content.x());
    }
    ensure!(widths[1] > widths[0]);
    f.window.action("split");
    wait!(|| f.loaded());
    settle(0.1);
    let address = f.pane().location_box.compute_bounds(&f.window.window).unwrap();
    let content = f.window.notebook.compute_bounds(&f.window.window).unwrap();
    ensure!((address.x() - content.x()).abs() <= 1.);
    Ok(())
}

fn tab_uris(window: &FilesWindow) -> Vec<String> {
    window.pages().iter().map(|p| p.left.current().uri().to_string()).collect()
}

fn test_new_tabs_open_next_to_the_active_tab(f: &mut Fixture) -> Outcome {
    let first = f.window.current_page().unwrap();
    let middle = f.window.new_tab(Some(&file(&f.target)), None);
    let last = f.window.new_tab(Some(&file(&f.source.join("Documents"))), None);
    ensure!(f.window.pages() == vec![first.clone(), middle.clone(), last.clone()]);
    f.window.notebook.set_current_page(Some(1));
    settle(0.05);
    let plus = tile::descendants(f.window.window.upcast_ref()).into_iter().filter_map(|w| w.downcast::<gtk::Button>().ok())
        .find(|b| b.tooltip_text().as_deref() == Some("New tab")).unwrap();
    f.pointer_click(&plus, "left", false)?;
    let added = f.window.current_page().unwrap();
    ensure!(f.window.pages() == vec![first.clone(), middle.clone(), added.clone(), last.clone()]);
    ensure_eq!(added.left.current().path().unwrap(), f.target);
    ensure!(f.window.active_pane() == Some(added.left.clone()));
    f.window.notebook.set_current_page(Some(0));
    f.window.action("new-tab");
    let shortcut = f.window.current_page().unwrap();
    ensure!(f.window.pages() == vec![first.clone(), shortcut.clone(), middle.clone(), added.clone(), last.clone()]);
    let folder = f.window.new_tab(Some(&file(&f.source.join("Documents"))), None);
    ensure!(f.window.pages() == vec![first.clone(), shortcut.clone(), folder.clone(), middle.clone(), added.clone(), last.clone()]);
    let expected: Vec<Value> = tab_uris(&f.window).into_iter().map(Value::String).collect();
    wait!(|| tessel_files::bridge::pget(&f.app.preferences(), "tabs") == Value::Array(expected.clone()));
    f.window.close_tab(Some(&folder));
    let expected = tab_uris(&f.window);
    f.window.notebook.set_current_page(Some(2));
    f.window.window.close();
    tessel_files::bridge::pset(&f.app.preferences(), "restore_session", Value::Bool(true))?;
    f.app.session_restored.set(false);
    f.window = f.app.open_locations(Vec::new(), true, false, false);
    ensure_eq!(tab_uris(&f.window), expected);
    ensure_eq!(f.window.notebook.current_page(), Some(2));
    // Launchers name a folder: saved tabs still return, an open folder is reused.
    f.window.notebook.set_current_page(Some(0));
    f.window.window.close();
    ensure!(!f.app.session_restored.get());
    f.window = f.app.open_locations(vec![file(&f.target)], false, false, false);
    wait!(|| !f.window.pages().is_empty() && f.window.current_page().unwrap().left.current().path().unwrap() == f.target);
    ensure_eq!(tab_uris(&f.window), expected);
    f.window.window.close();
    let nested = f.source.join("Documents/deeper");
    std::fs::create_dir(&nested).unwrap();
    f.window = f.app.open_locations(vec![file(&nested)], false, false, false);
    wait!(|| f.window.pages().len() == expected.len() + 1);
    ensure_eq!(f.window.current_page().unwrap().left.current().path().unwrap(), nested);
    let current = f.window.current_page().unwrap();
    let others: Vec<String> = f.window.pages().into_iter().filter(|p| *p != current).map(|p| p.left.current().uri().to_string()).collect();
    ensure_eq!(others, expected);
    Ok(())
}

fn test_tab_changes_show_the_selected_tabs_address(f: &mut Fixture) -> Outcome {
    let first = f.window.current_page().unwrap();
    f.window.new_tab(Some(&file(&f.target)), None);
    wait!(|| f.loaded());
    let second = f.window.current_page().unwrap();
    let host: gtk::Widget = f.window.location_host.clone().upcast();
    ensure!(second.left.location_box.parent() == Some(host.clone()));
    ensure!(first.left.location_box.parent().is_none());
    ensure_eq!(f.pane().location.text().as_str(), f.target.to_string_lossy());
    f.window.notebook.set_current_page(Some(0));
    settle(0.05);
    ensure!(f.pane() == first.left);
    ensure!(first.left.location_box.parent() == Some(host));
    ensure!(second.left.location_box.parent().is_none());
    ensure_eq!(f.pane().location.text().as_str(), f.source.to_string_lossy());
    f.window.action("location");
    ensure_eq!(first.left.location_stack.visible_child_name().as_deref(), Some("entry"));
    ensure_eq!(second.left.location_stack.visible_child_name().as_deref(), Some("breadcrumbs"));
    Ok(())
}

fn test_split_pane_changes_keep_the_address_with_the_active_pane(f: &mut Fixture) -> Outcome {
    f.window.action("split");
    let page = f.window.current_page().unwrap();
    let right = page.right().unwrap();
    wait!(|| !right.loading());
    right.navigate(&file(&f.target), true, None);
    wait!(|| !right.loading());
    let host: gtk::Widget = f.window.location_host.clone().upcast();
    ensure!(f.pane() == right);
    ensure!(right.location_box.parent() == Some(host.clone()));
    ensure_eq!(f.pane().location.text().as_str(), f.target.to_string_lossy());
    f.window.set_active_pane(&page.left);
    ensure!(page.left.location_box.parent() == Some(host.clone()));
    ensure!(right.location_box.parent().is_none());
    ensure_eq!(f.pane().location.text().as_str(), f.source.to_string_lossy());
    f.window.set_active_pane(&right);
    f.window.action("split");
    ensure!(page.right().is_none());
    ensure!(f.pane() == page.left);
    ensure!(page.left.location_box.parent() == Some(host));
    Ok(())
}

fn test_blank_address_space_opens_edit_mode_and_enter_navigates(f: &mut Fixture) -> Outcome {
    let destination = f.target.join("Folder with spaces ");
    std::fs::create_dir(&destination).unwrap();
    ensure_eq!(f.pane().location_stack.visible_child_name().as_deref(), Some("breadcrumbs"));
    f.pointer_click(&f.pane().location_blank, "left", false)?;
    ensure_eq!(f.pane().location_stack.visible_child_name().as_deref(), Some("entry"));
    ensure!(gtk::prelude::GtkWindowExt::focus(&f.window.window).is_some_and(|w| w.is::<gtk::Text>()));
    f.pane().location.set_text(&destination.to_string_lossy());
    f.key("Return")?;
    wait!(|| f.loaded() && f.pane().current().path().unwrap() == destination);
    ensure_eq!(f.pane().location_stack.visible_child_name().as_deref(), Some("breadcrumbs"));
    Ok(())
}

fn test_escape_discards_an_edited_address_without_changing_selection(f: &mut Fixture) -> Outcome {
    f.select("Alpha.txt")?;
    f.window.action("location");
    f.pane().location.set_text("/an/unsubmitted/location");
    f.pane().location.grab_focus();
    settle(0.05);
    f.key("Escape")?;
    wait!(|| f.pane().location_stack.visible_child_name().as_deref() == Some("breadcrumbs"));
    ensure_eq!(f.pane().current().path().unwrap(), f.source);
    ensure_eq!(f.pane().location.text().as_str(), f.source.to_string_lossy());
    ensure_eq!(f.selected_names(), vec!["Alpha.txt"]);
    Ok(())
}

fn test_always_editable_address_does_not_intercept_search_or_filter_escape(f: &mut Fixture) -> Outcome {
    tessel_files::bridge::pset(&f.app.preferences(), "location_editable", Value::Bool(true))?;
    f.pane().refresh();
    wait!(|| f.loaded());
    ensure_eq!(f.pane().location_stack.visible_child_name().as_deref(), Some("entry"));
    for action in ["search", "filter"] {
        f.window.action(action);
        let widget: gtk::Widget = if action == "search" { f.pane().search_box.clone().upcast() } else { f.pane().filter_entry.clone().upcast() };
        ensure!(widget.is_visible());
        f.pane().views.visible_child().and_downcast::<gtk::ScrolledWindow>().unwrap().child().unwrap().grab_focus();
        settle(0.05);
        ensure!(!gtk::prelude::GtkWindowExt::focus(&f.window.window).is_some_and(|w| w.is::<gtk::Text>()));
        f.key("Escape")?;
        wait!(|| !widget.is_visible() && f.loaded());
        ensure_eq!(f.pane().location_stack.visible_child_name().as_deref(), Some("entry"));
    }
    Ok(())
}

fn test_home_breadcrumbs_are_short_and_click_without_entering_edit_mode(f: &mut Fixture) -> Outcome {
    let videos = tessel_core::paths::home().join("Videos");
    let clips = videos.join("Clips");
    std::fs::create_dir_all(&clips).unwrap();
    f.pane().navigate(&file(&clips), true, None);
    wait!(|| f.loaded());
    let buttons: Vec<gtk::Button> = tile::descendants(f.pane().breadcrumbs.upcast_ref()).into_iter().filter_map(|w| w.downcast::<gtk::Button>().ok()).collect();
    ensure_eq!(buttons.iter().map(|b| b.label().unwrap().to_string()).collect::<Vec<_>>(), vec!["Home", "Videos", "Clips"]);
    f.pointer_click(&buttons[1], "left", false)?;
    wait!(|| f.loaded() && f.pane().current().path().unwrap() == videos);
    ensure_eq!(f.pane().location_stack.visible_child_name().as_deref(), Some("breadcrumbs"));
    ensure!(!gtk::prelude::GtkWindowExt::focus(&f.window.window).is_some_and(|w| w.is::<gtk::Text>()));
    let _ = std::fs::remove_dir_all(&videos);
    Ok(())
}

// --------------------------------------------------------- test_files_monitor

fn store_item(pane: &BrowserPane, name: &str) -> Option<tessel_files_model::FileItem> {
    (0..pane.store.n_items()).filter_map(|i| pane.store.item(i).and_downcast::<tessel_files_model::FileItem>()).find(|i| i.name() == name)
}

fn append_line(path: &Path, text: &str) {
    use std::io::Write;
    let mut stream = std::fs::OpenOptions::new().append(true).open(path).unwrap();
    writeln!(stream, "{text}").unwrap();
}

fn prepare_log(f: &Fixture) -> Result<PathBuf, String> {
    let path = f.source.join("steam-4162040.log");
    write(&path, "initial line\n");
    let pane = f.pane();
    wait!(|| store_item(&pane, "steam-4162040.log").is_some());
    settle(0.35);
    Ok(path)
}

fn test_busy_visible_log_updates_without_rebuilding_folder(f: &mut Fixture) -> Outcome {
    let path = prepare_log(f)?;
    let pane = f.pane();
    f.select("Alpha.txt")?;
    let alpha = store_item(&pane, "Alpha.txt").unwrap();
    let documents = store_item(&pane, "Documents").unwrap();
    let initial = store_item(&pane, "steam-4162040.log").unwrap().size();
    let factories = (pane.icons.factory(), pane.compact.factory());
    let empty: Rc<Cell<bool>> = Rc::default();
    let e = empty.clone();
    let handler = pane.store.connect_items_changed(move |store, _, _, _| if store.n_items() == 0 { e.set(true) });
    let (navigations, refreshes) = (pane.navigate_calls(), pane.refresh_calls());
    for index in 0..5 {
        append_line(&path, &format!("frame {index}: continuous game log output"));
        settle(0.32);
    }
    let size = std::fs::metadata(&path).unwrap().len();
    wait!(|| store_item(&pane, "steam-4162040.log").is_some_and(|i| i.size() == size));
    pane.store.disconnect(handler);
    ensure_eq!((pane.navigate_calls(), pane.refresh_calls()), (navigations, refreshes));
    ensure!(store_item(&pane, "steam-4162040.log").unwrap().size() > initial);
    ensure!(store_item(&pane, "Alpha.txt").unwrap() == alpha);
    ensure!(store_item(&pane, "Documents").unwrap() == documents);
    ensure!((pane.icons.factory(), pane.compact.factory()) == factories);
    ensure!(!empty.get(), "A log write emptied the visible file model");
    ensure_eq!(f.selected_names(), vec!["Alpha.txt"]);
    ensure!(!pane.loading() && !pane.spinner.is_spinning());
    Ok(())
}

fn test_create_rename_delete_updates_without_losing_other_selection(f: &mut Fixture) -> Outcome {
    let pane = f.pane();
    f.select("Alpha.txt")?;
    let alpha = store_item(&pane, "Alpha.txt").unwrap();
    let (created, renamed) = (f.source.join("Created.txt"), f.source.join("Renamed.txt"));
    let (navigations, refreshes) = (pane.navigate_calls(), pane.refresh_calls());
    write(&created, "new file\n");
    wait!(|| f.names().contains(&"Created.txt".to_string()));
    std::fs::rename(&created, &renamed).unwrap();
    wait!(|| !f.names().contains(&"Created.txt".to_string()) && f.names().contains(&"Renamed.txt".to_string()));
    std::fs::remove_file(&renamed).unwrap();
    wait!(|| !f.names().contains(&"Renamed.txt".to_string()));
    ensure_eq!((pane.navigate_calls(), pane.refresh_calls()), (navigations, refreshes));
    ensure!(store_item(&pane, "Alpha.txt").unwrap() == alpha);
    ensure_eq!(f.selected_names(), vec!["Alpha.txt"]);
    ensure_eq!(f.names(), vec!["Documents", "Alpha.txt", "Beta.txt"]);
    Ok(())
}

fn test_hidden_writes_do_not_churn_visible_models(f: &mut Fixture) -> Outcome {
    let pane = f.pane();
    ensure!(!pane.option_bool("show_hidden"));
    f.select("Beta.txt")?;
    settle(0.35);
    let original: Vec<glib::Object> = (0..pane.sorted.n_items()).filter_map(|i| pane.sorted.item(i)).collect();
    let changed: Rc<Cell<u32>> = Rc::default();
    let c = changed.clone();
    let handler = pane.sorted.connect_items_changed(move |_, _, _, _| c.set(c.get() + 1));
    let navigations = pane.navigate_calls();
    for index in 0..4 {
        append_line(&f.source.join(".secret"), &format!("private background update {index}"));
        settle(0.32);
    }
    settle(0.4);
    pane.sorted.disconnect(handler);
    ensure_eq!(pane.navigate_calls(), navigations);
    ensure_eq!(changed.get(), 0);
    ensure!((0..pane.sorted.n_items()).filter_map(|i| pane.sorted.item(i)).collect::<Vec<_>>() == original);
    ensure_eq!(f.selected_names(), vec!["Beta.txt"]);
    Ok(())
}

fn test_unrelated_log_preserves_details_expansion_and_child_selection(f: &mut Fixture) -> Outcome {
    let path = prepare_log(f)?;
    f.window.action("details");
    let pane = f.pane();
    wait!(|| !pane.loading());
    let directory = pane.tree.item(0).and_downcast::<gtk::TreeListRow>().unwrap();
    directory.set_expanded(true);
    wait!(|| pane.tree.n_items() == 5);
    pane.selection().select_item(1, true);
    ensure_eq!(f.selected_names(), vec!["nested.txt"]);
    settle(0.35);
    let navigations = pane.navigate_calls();
    for index in 0..4 {
        append_line(&path, &format!("detail-view update {index}"));
        settle(0.32);
    }
    let size = std::fs::metadata(&path).unwrap().len();
    wait!(|| store_item(&pane, "steam-4162040.log").is_some_and(|i| i.size() == size));
    ensure_eq!(pane.navigate_calls(), navigations);
    ensure!(pane.tree.item(0).and_downcast::<gtk::TreeListRow>().unwrap() == directory);
    ensure!(directory.is_expanded());
    ensure_eq!(pane.tree.n_items(), 5);
    ensure_eq!(f.selected_names(), vec!["nested.txt"]);
    Ok(())
}

fn test_navigation_drops_queued_changes_from_previous_folder(f: &mut Fixture) -> Outcome {
    let path = prepare_log(f)?;
    let pane = f.pane();
    write(&f.target.join("Only-target.txt"), "new location\n");
    for index in 0..12 {
        write(&f.source.join(format!("Old-{index}.txt")), &index.to_string());
        append_line(&path, &format!("old-folder pending update {index}"));
    }
    pane.navigate(&file(&f.target), true, None);
    wait!(|| !pane.loading() && f.names() == vec!["Only-target.txt"]);
    settle(0.7);
    ensure_eq!(f.names(), vec!["Only-target.txt"]);
    ensure_eq!(pane.current().uri().to_string(), uri(&f.target));
    write(&f.target.join("Cancelled.txt"), "queued before close\n");
    pane.close();
    let snapshot: Vec<glib::Object> = (0..pane.store.n_items()).filter_map(|i| pane.store.item(i)).collect();
    settle(0.5);
    ensure!((0..pane.store.n_items()).filter_map(|i| pane.store.item(i)).collect::<Vec<_>>() == snapshot);
    Ok(())
}

fn test_desktop_entry_icon_appears_in_all_views_and_information(f: &mut Fixture) -> Outcome {
    let desktop = f.source.join("Terminal.desktop");
    write(&desktop, "[Desktop Entry]\nType=Application\nName=Terminal\nIcon=utilities-terminal\nExec=false\n");
    let pane = f.pane();
    wait!(|| store_item(&pane, "Terminal.desktop").is_some());
    for mode in ["icons", "compact", "details"] {
        f.window.action(mode);
        wait!(|| f.loaded());
        let view: gtk::Widget = match mode {
            "icons" => pane.icons.clone().upcast(),
            "compact" => pane.compact.clone().upcast(),
            _ => pane.details.clone().upcast(),
        };
        let first_icon = || tile::tile_for_uri(&view, &uri(&desktop)).and_then(|t| t.picture()).and_then(|p| p.gicon())
            .and_downcast::<gio::ThemedIcon>().map(|i| i.names()[0].to_string());
        wait!(|| first_icon().as_deref() == Some("utilities-terminal"));
    }
    if !f.window.information.widget().is_visible() {
        f.window.action("information");
    }
    f.select("Terminal.desktop")?;
    let icon = f.window.information.icon.gicon().and_downcast::<gio::ThemedIcon>().map(|i| i.names()[0].to_string());
    ensure_eq!(icon.as_deref(), Some("utilities-terminal"));
    Ok(())
}

// --------------------------------------------------------- test_files_sorting

fn sorting_fixture(f: &mut Fixture) -> Outcome {
    let folder = f.source.join("Folder");
    std::fs::create_dir_all(folder.join("Nested folder")).unwrap();
    write(&folder.join("File2.txt"), "22");
    write(&folder.join("File10.txt"), "0123456789");
    write(&f.source.join("Alpha.txt"), "12345678");
    write(&f.source.join("Beta.txt"), "b");
    std::fs::remove_dir_all(f.source.join("Documents")).unwrap();
    tessel_files::bridge::pupdate(&f.app.preferences(), tessel_files::bridge::map(&[("view", Value::String("details".into())), ("restore_session", Value::Bool(false))]))?;
    f.window.window.close();
    f.fixture_window()
}

fn folder_children(f: &Fixture) -> Result<(gtk::TreeListRow, gio::ListModel), String> {
    let pane = f.pane();
    let row = (0..pane.tree.n_items()).filter_map(|i| pane.tree.item(i).and_downcast::<gtk::TreeListRow>())
        .find(|r| tessel_files::pane::item_of(r.upcast_ref()).is_some_and(|i| i.name() == "Folder")).ok_or("no Folder row")?;
    row.set_expanded(true);
    wait!(|| row.children().is_some_and(|c| c.n_items() == 3));
    let children = row.children().unwrap();
    Ok((row, children))
}

fn header(f: &Fixture, key: &str, descending: bool) {
    let pane = f.pane();
    pane.details.sort_by_column(pane.sort_column(key).as_ref(), if descending { gtk::SortType::Descending } else { gtk::SortType::Ascending });
    settle(0.02);
}

fn test_header_sorts_root_and_expanded_children_with_same_policy(f: &mut Fixture) -> Outcome {
    sorting_fixture(f)?;
    let (row, children) = folder_children(f)?;
    header(f, "size", true);
    ensure_eq!(f.names(), vec!["Folder", "Alpha.txt", "Beta.txt"]);
    ensure_eq!(names_of(&children), vec!["Nested folder", "File10.txt", "File2.txt"]);
    let pane = f.pane();
    ensure!(pane.sorted.sorter() == Some(pane.sorter.clone().upcast()));
    ensure!(children.downcast_ref::<gtk::SortListModel>().and_then(|m| m.sorter()) == Some(pane.sorter.clone().upcast()));
    ensure!(row.is_expanded());
    ensure_eq!(tessel_files::bridge::pget(&f.app.preferences(), "sort"), Value::String("size".into()));
    ensure_eq!(tessel_files::bridge::pget(&f.app.preferences(), "descending"), Value::Bool(true));
    header(f, "name", false);
    ensure_eq!(names_of(&children), vec!["Nested folder", "File2.txt", "File10.txt"]);
    tessel_files::bridge::pupdate(&f.app.preferences(), tessel_files::bridge::map(&[("natural_sort", Value::Bool(false)), ("folders_first", Value::Bool(false))]))?;
    pane.refresh();
    wait!(|| f.loaded());
    let (_, children) = folder_children(f)?;
    ensure_eq!(f.names(), vec!["Alpha.txt", "Beta.txt", "Folder"]);
    ensure_eq!(names_of(&children), vec!["File10.txt", "File2.txt", "Nested folder"]);
    Ok(())
}

fn test_folder_header_preferences_and_menu_stay_in_sync_after_navigation(f: &mut Fixture) -> Outcome {
    sorting_fixture(f)?;
    let other = f.root.join("other");
    std::fs::create_dir_all(&other).unwrap();
    let prefs = f.app.preferences();
    tessel_files::bridge::pset(&prefs, "remember_folders", Value::Bool(true))?;
    header(f, "size", true);
    let options = tessel_files::bridge::pfolder_options(&prefs, &uri(&f.source));
    ensure_eq!((options["sort"].clone(), options["descending"].clone()), (Value::String("size".into()), Value::Bool(true)));
    ensure_eq!((tessel_files::bridge::pget(&prefs, "sort"), tessel_files::bridge::pget(&prefs, "descending")), (Value::String("name".into()), Value::Bool(false)));
    let pane = f.pane();
    pane.refresh();
    wait!(|| f.loaded());
    let sorter = pane.details.sorter().and_downcast::<gtk::ColumnViewSorter>().unwrap();
    ensure!(sorter.primary_sort_column() == pane.sort_column("size"));
    ensure_eq!(sorter.primary_sort_order(), gtk::SortType::Descending);
    pane.navigate(&file(&other), true, None);
    wait!(|| f.loaded());
    ensure!(sorter.primary_sort_column() == pane.sort_column("name"));
    ensure_eq!(sorter.primary_sort_order(), gtk::SortType::Ascending);
    pane.navigate(&file(&f.source), true, None);
    wait!(|| f.loaded());
    ensure!(sorter.primary_sort_column() == pane.sort_column("size"));
    f.window.option("sort", Value::String("name".into()));
    wait!(|| f.loaded());
    ensure!(sorter.primary_sort_column() == pane.sort_column("name"));
    ensure_eq!(sorter.primary_sort_order(), gtk::SortType::Descending);
    let (_, children) = folder_children(f)?;
    ensure_eq!(names_of(&children), vec!["Nested folder", "File10.txt", "File2.txt"]);
    Ok(())
}

// ---------------------------------------------------------- test_files_memory

fn view_bound(view: &gtk::Widget) -> bool {
    tile::descendants(view).iter().any(|w| w.downcast_ref::<FileTile>().is_some_and(|t| t.bound_uri().is_some()))
}

fn test_only_displayed_layout_binds_rows(f: &mut Fixture) -> Outcome {
    for mode in ["icons", "compact", "details", "icons"] {
        f.window.action(mode);
        wait!(|| f.loaded());
        settle(0.05);
        let pane = f.pane();
        for (name, view) in [("icons", pane.icons.clone().upcast::<gtk::Widget>()), ("compact", pane.compact.clone().upcast()), ("details", pane.details.clone().upcast())] {
            let model = BrowserPane::single_click(&view); // touch
            let _ = model;
            let has_model = match name {
                "icons" => pane.icons.model().is_some(),
                "compact" => pane.compact.model().is_some(),
                _ => pane.details.model().is_some(),
            };
            if name == mode {
                ensure!(has_model, "{mode}: displayed view has no model");
                ensure!(view_bound(&view), "{mode}: no bound rows");
            } else {
                ensure!(!has_model, "{mode}: hidden {name} keeps its model");
                ensure!(!view_bound(&view), "{mode}: hidden {name} keeps rows");
            }
        }
    }
    Ok(())
}

fn test_hidden_tab_keeps_tree_selection_scroll_and_live_updates(f: &mut Fixture) -> Outcome {
    for index in 0..180 {
        write(&f.source.join(format!("file-{index:03}.txt")), "fixture");
    }
    f.window.action("details");
    wait!(|| f.loaded() && f.names().len() >= 183);
    let pane = f.pane();
    pane.tree.item(0).and_downcast::<gtk::TreeListRow>().unwrap().set_expanded(true);
    wait!(|| names_of(&pane.tree).contains(&"nested.txt".to_string()));
    let selected = names_of(&pane.tree).iter().position(|n| n == "file-130.txt").unwrap() as u32;
    pane.selection().select_item(selected, true);
    settle(0.15);
    let adjustment = pane.views.visible_child().and_downcast::<gtk::ScrolledWindow>().unwrap().vadjustment();
    adjustment.set_value(500.);
    settle(0.1);
    let position = adjustment.value();
    ensure!(position > 100.);
    let other = f.window.new_tab(Some(&file(&f.target)), None);
    wait!(|| f.loaded());
    ensure!(pane.icons.model().is_none() && pane.compact.model().is_none() && pane.details.model().is_none());
    write(&f.source.join("zzz-created-while-hidden.txt"), "live update");
    wait!(|| Fixture::pane_names(&pane).contains(&"zzz-created-while-hidden.txt".to_string()));
    f.window.notebook.set_current_page(Some(0));
    wait!(|| pane.widget().is_mapped() && pane.state.borrow().scroll_restore.is_none());
    ensure!(pane.tree.item(0).and_downcast::<gtk::TreeListRow>().unwrap().is_expanded());
    ensure_eq!(pane.selected().iter().map(|i| i.name()).collect::<Vec<_>>(), vec!["file-130.txt"]);
    ensure!((adjustment.value() - position).abs() <= 2., "scroll {} vs {position}", adjustment.value());
    f.window.close_tab(Some(&other));
    Ok(())
}

fn test_navigation_reuses_factories_and_closed_tabs_release_objects(f: &mut Fixture) -> Outcome {
    let page = f.window.new_tab(Some(&file(&f.source)), None);
    wait!(|| f.loaded());
    let pane = page.left.clone();
    let original = (pane.icons.factory(), pane.compact.factory());
    for directory in [&f.target, &f.source, &f.target, &f.source] {
        pane.navigate(&file(directory), true, None);
        wait!(|| !pane.loading());
        ensure!((pane.icons.factory(), pane.compact.factory()) == original);
    }
    drop(original);
    let page_ref = Rc::downgrade(&page.0);
    let pane_ref = Rc::downgrade(&pane.0);
    let rows: Vec<glib::WeakRef<FileTile>> = tile::descendants(pane.views.upcast_ref()).into_iter()
        .filter_map(|w| w.downcast::<FileTile>().ok()).filter(|t| t.bound_uri().is_some()).map(|t| t.downgrade()).collect();
    ensure!(!rows.is_empty());
    f.window.close_tab(Some(&page));
    drop(page);
    drop(pane);
    settle(0.2);
    ensure!(page_ref.upgrade().is_none(), "closed tab retained");
    ensure!(pane_ref.upgrade().is_none(), "closed pane retained");
    ensure!(rows.iter().all(|r| r.upgrade().is_none()), "file row retained");
    Ok(())
}

fn test_reveal_in_hidden_tab_scrolls_on_return(f: &mut Fixture) -> Outcome {
    for index in 0..180 {
        write(&f.source.join(format!("file-{index:03}.txt")), "fixture");
    }
    f.window.action("details");
    wait!(|| f.loaded() && f.names().len() >= 183);
    let pane = f.pane();
    f.window.new_tab(Some(&file(&f.target)), None);
    wait!(|| f.loaded());
    pane.navigate(&file(&f.source), true, Some(vec![uri(&f.source.join("file-179.txt"))]));
    wait!(|| !pane.loading());
    ensure!(pane.state.borrow().reveal_selection);
    f.window.notebook.set_current_page(Some(0));
    wait!(|| !pane.state.borrow().reveal_selection);
    settle(0.2);
    ensure_eq!(pane.selected().iter().map(|i| i.name()).collect::<Vec<_>>(), vec!["file-179.txt"]);
    let adjustment = pane.views.visible_child().and_downcast::<gtk::ScrolledWindow>().unwrap().vadjustment();
    ensure!(adjustment.value() > 100.);
    Ok(())
}

fn test_split_panes_both_render_and_closed_split_is_released(f: &mut Fixture) -> Outcome {
    let page = f.window.current_page().unwrap();
    page.set_split(true, Some(&file(&f.source)));
    let right = page.right().unwrap();
    wait!(|| !right.loading());
    settle(0.1);
    ensure!(page.left.icons.model().is_some());
    ensure!(right.icons.model().is_some());
    let weak = Rc::downgrade(&right.0);
    drop(right);
    page.set_split(false, None);
    settle(0.2);
    ensure!(weak.upgrade().is_none(), "closed split pane retained");
    Ok(())
}

// ------------------------------------------------------ test_files_thumbnails

/// A JPEG/PNG fixture (Pillow in Python); `orientation` adds an EXIF APP1 segment.
fn make_image(path: &Path, width: i32, height: i32, orientation: Option<u16>) -> tessel_files_model::FileItem {
    let pixbuf = gtk::gdk_pixbuf::Pixbuf::new(gtk::gdk_pixbuf::Colorspace::Rgb, false, 8, width, height).unwrap();
    pixbuf.fill(0xbe4628ff);
    let png = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("png"));
    let bytes = pixbuf.save_to_bufferv(if png { "png" } else { "jpeg" }, &[]).unwrap();
    let bytes = match orientation {
        Some(value) if !png => {
            // TIFF little endian, IFD0 with one Orientation (0x0112) entry.
            let mut tiff = b"II*\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0".to_vec();
            tiff.extend_from_slice(&value.to_le_bytes());
            tiff.extend_from_slice(&[0, 0, 0, 0, 0, 0]);
            let mut app1 = b"Exif\0\0".to_vec();
            app1.extend_from_slice(&tiff);
            let mut out = vec![0xff, 0xd8, 0xff, 0xe1];
            out.extend_from_slice(&((app1.len() + 2) as u16).to_be_bytes());
            out.extend_from_slice(&app1);
            out.extend_from_slice(&bytes[2..]);
            out
        }
        _ => bytes,
    };
    std::fs::write(path, bytes).unwrap();
    tessel_files_model::FileItem::query(&file(path), None::<&gio::Cancellable>).unwrap()
}

fn test_jpg_jpeg_png_render_in_all_folder_views_and_information(f: &mut Fixture) -> Outcome {
    let items: Vec<_> = ["photo.jpg", "photo.JPEG", "graphic.png"].iter().map(|n| make_image(&f.source.join(n), 320, 180, None)).collect();
    let pane = f.pane();
    wait!(|| pane.store.n_items() >= 6);
    let uris: Vec<String> = items.iter().map(|i| i.uri()).collect();
    for view in ["icons", "compact", "details"] {
        f.window.action(view);
        wait!(|| {
            let visible = f.pane().views.visible_child().unwrap();
            let tiles: Vec<FileTile> = tile::descendants(&visible).into_iter().filter_map(|w| w.downcast::<FileTile>().ok())
                .filter(|t| t.bound_uri().is_some_and(|u| uris.contains(&u))).collect();
            tiles.len() == uris.len() && tiles.iter().all(|t| t.picture().and_then(|p| p.paintable()).is_some_and(|p| p.is::<gdk::Texture>()))
        });
    }
    if !f.window.information.widget().is_visible() {
        f.window.action("information");
    }
    f.select("photo.jpg")?;
    wait!(|| f.window.information.picture.paintable().is_some_and(|p| p.is::<gdk::Texture>()));
    Ok(())
}

fn collect_textures() -> (Rc<RefCell<Vec<Option<gdk::Texture>>>>, tessel_files::thumbnails::Notify) {
    let results: Rc<RefCell<Vec<Option<gdk::Texture>>>> = Rc::default();
    let sink = results.clone();
    (results, Rc::new(move |texture| sink.borrow_mut().push(texture)))
}

fn test_large_visible_batch_does_not_drop_previews(f: &mut Fixture) -> Outcome {
    let service = tessel_files::thumbnails::Thumbnails::new();
    let (results, notify) = collect_textures();
    let mut cancels = Vec::new();
    for index in 0..40 {
        let item = make_image(&f.source.join(format!("photo-{index:02}.jpg")), 320, 180, None);
        cancels.push(service.request(&item, 64, notify.clone()));
    }
    wait!(10.0, || results.borrow().len() == 40);
    ensure!(results.borrow().iter().all(Option::is_some));
    service.close();
    Ok(())
}

fn test_broken_cached_thumbnail_falls_back_to_jpeg_original(f: &mut Fixture) -> Outcome {
    let service = tessel_files::thumbnails::Thumbnails::new();
    let (results, notify) = collect_textures();
    let item = make_image(&f.source.join("recover.jpg"), 320, 180, None);
    let broken = f.root.join("broken-cache.png");
    std::fs::write(&broken, b"incomplete cached thumbnail").unwrap();
    let key = tessel_files::thumbnails::Key { uri: item.uri(), paths: vec![], size: 64, modified: item.modified(), usec: 0, nsec: 0, bytes: item.size() };
    let paths = vec![broken.to_string_lossy().into_owned(), item.path().unwrap().to_string_lossy().into_owned()];
    let _cancel = service.request_key(tessel_files::thumbnails::Key { paths: paths.clone(), ..key }, paths, 64, notify);
    wait!(|| !results.borrow().is_empty());
    ensure!(results.borrow()[0].is_some());
    service.close();
    Ok(())
}

fn test_invalid_cache_is_ignored_and_camera_orientation_is_respected(f: &mut Fixture) -> Outcome {
    let service = tessel_files::thumbnails::Thumbnails::new();
    let (results, notify) = collect_textures();
    // thumbnail_valid=False: only the original is a candidate (Thumbnails.request).
    let item = make_image(&f.source.join("portrait.jpeg"), 320, 180, Some(6));
    ensure!(!item.thumbnail_valid() || item.thumbnail_path().is_none());
    let _cancel = service.request(&item, 64, notify);
    wait!(|| !results.borrow().is_empty());
    let texture = results.borrow()[0].clone().ok_or("no texture")?;
    ensure_eq!((texture.width(), texture.height()), (36, 64));
    service.close();
    Ok(())
}

fn test_scrolled_away_requests_cancel_without_decoding_backlog(f: &mut Fixture) -> Outcome {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::Arc;
    let service = tessel_files::thumbnails::Thumbnails::new();
    let release = Arc::new(AtomicBool::new(false));
    let calls = Arc::new(AtomicUsize::new(0));
    let (r, c) = (release.clone(), calls.clone());
    service.set_decoder(Some(Arc::new(move |paths: &[String], size: i32| {
        c.fetch_add(1, Ordering::SeqCst);
        let end = Instant::now() + Duration::from_secs(5);
        while !r.load(Ordering::SeqCst) && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(5));
        }
        tessel_files::thumbnails::decode(paths, size)
    })));
    let (results, notify) = collect_textures();
    let items: Vec<_> = (0..30).map(|i| make_image(&f.source.join(format!("cancel-{i:02}.jpg")), 320, 180, None)).collect();
    let mut handles: Vec<_> = items.iter().map(|item| service.request(item, 64, notify.clone())).collect();
    ensure_eq!(service.running_len(), 2);
    for handle in handles.drain(2..).flatten() {
        handle.cancel();
    }
    ensure_eq!(service.queued_len(), 0);
    release.store(true, Ordering::SeqCst);
    wait!(|| service.running_len() == 0);
    settle(0.1);
    ensure_eq!(results.borrow().len(), 2);
    ensure_eq!(calls.load(Ordering::SeqCst), 2);
    ensure!(results.borrow().iter().all(Option::is_some));
    service.close();
    Ok(())
}

fn test_corrupt_image_keeps_icon_and_does_not_cache_failed_decode(f: &mut Fixture) -> Outcome {
    let service = tessel_files::thumbnails::Thumbnails::new();
    let (results, notify) = collect_textures();
    let path = f.source.join("corrupt.jpg");
    std::fs::write(&path, b"not a JPEG image").unwrap();
    let item = tessel_files_model::FileItem::query(&file(&path), None::<&gio::Cancellable>).unwrap();
    let _cancel = service.request(&item, 64, notify);
    wait!(|| !results.borrow().is_empty());
    ensure!(results.borrow().len() == 1 && results.borrow()[0].is_none());
    ensure_eq!(service.cache_len(), 0);
    let pane = f.pane();
    wait!(|| tile::tile_for_uri(pane.icons.upcast_ref(), &item.uri()).is_some());
    let tile = tile::tile_for_uri(pane.icons.upcast_ref(), &item.uri()).unwrap();
    ensure!(tile.picture().unwrap().gicon().is_some());
    service.close();
    Ok(())
}

/// Issue #63: a file without a cached thumbnail gets one from its registered
/// thumbnailer (a fake script in the private $XDG_DATA_HOME/thumbnailers), the
/// icon is replaced, the PNG carries Thumb::URI/MTime; a failing thumbnailer
/// leaves a fail marker and is not run again for the same file.
fn test_missing_thumbnail_is_generated_by_a_registered_thumbnailer(f: &mut Fixture) -> Outcome {
    use std::os::unix::fs::PermissionsExt;
    let data_home = PathBuf::from(std::env::var("XDG_DATA_HOME").map_err(|_| "XDG_DATA_HOME unset")?);
    let cache = PathBuf::from(std::env::var("XDG_CACHE_HOME").map_err(|_| "XDG_CACHE_HOME unset")?).join("thumbnails");
    ensure!(data_home.starts_with("/run/user/1000/cbt/") && cache.starts_with("/run/user/1000/cbt/"), "private XDG dirs only");
    let fixed = f.root.join("fixed-thumbnail.png");
    let pixbuf = gtk::gdk_pixbuf::Pixbuf::new(gtk::gdk_pixbuf::Colorspace::Rgb, false, 8, 96, 48).unwrap();
    pixbuf.fill(0x2a7f62ff);
    pixbuf.savev(&fixed, "png", &[]).unwrap();
    let (good_log, bad_log) = (f.root.join("good-calls.log"), f.root.join("bad-calls.log"));
    let good = f.root.join("fake-thumbnailer");
    let bad = f.root.join("failing-thumbnailer");
    std::fs::write(&good, format!("#!/bin/sh\necho \"$@\" >> '{}'\ncp '{}' \"$2\"\n", good_log.display(), fixed.display())).unwrap();
    std::fs::write(&bad, format!("#!/bin/sh\necho \"$@\" >> '{}'\nexit 1\n", bad_log.display())).unwrap();
    for script in [&good, &bad] {
        std::fs::set_permissions(script, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let dir = data_home.join("thumbnailers");
    std::fs::create_dir_all(&dir).unwrap();
    write(&dir.join("tessel-ui-test.thumbnailer"), &format!("[Thumbnailer Entry]\nTryExec={0}\nExec={0} %i %o %s\nMimeType=text/csv;\n", good.display()));
    write(&dir.join("tessel-ui-test-fail.thumbnailer"), &format!("[Thumbnailer Entry]\nExec={} %i %o %s\nMimeType=text/tab-separated-values;\n", bad.display()));
    let cleanup = |dir: &Path| {
        let _ = std::fs::remove_file(dir.join("tessel-ui-test.thumbnailer"));
        let _ = std::fs::remove_file(dir.join("tessel-ui-test-fail.thumbnailer"));
    };
    let result = (|| -> Outcome {
        let csv = f.source.join("table.csv");
        let tsv = f.source.join("table.tsv");
        write(&csv, "a,b\n1,2\n");
        write(&tsv, "a\tb\n1\t2\n");
        let (csv_uri, tsv_uri) = (uri(&csv), uri(&tsv));
        let item = tessel_files_model::FileItem::query(&file(&csv), None::<&gio::Cancellable>).unwrap();
        ensure_eq!(item.content_type(), "text/csv");
        ensure!(!item.thumbnail_valid(), "no thumbnail before the test");
        f.window.action("icons");
        let pane = f.pane();
        let texture_of = |u: &str| tile::tile_for_uri(pane.icons.upcast_ref(), u)
            .and_then(|t| t.picture()).and_then(|p| p.paintable()).and_then(|p| p.downcast::<gdk::Texture>().ok());
        wait!(15.0, || texture_of(&csv_uri).is_some());
        let texture = texture_of(&csv_uri).unwrap();
        let size = pane.option_int("icon_size", 64) as i32;
        ensure_eq!((texture.width(), texture.height()), (size, size / 2));
        let md5 = |u: &str| glib::compute_checksum_for_string(glib::ChecksumType::Md5, u).unwrap().to_string();
        let thumbnail = cache.join("normal").join(format!("{}.png", md5(&csv_uri)));
        let saved = gtk::gdk_pixbuf::Pixbuf::from_file(&thumbnail).map_err(|e| format!("{}: {e}", thumbnail.display()))?;
        ensure_eq!(saved.option("tEXt::Thumb::URI").map(|s| s.to_string()), Some(csv_uri.clone()));
        ensure_eq!(saved.option("tEXt::Thumb::MTime").map(|s| s.to_string()), Some(item.modified().to_string()));
        let calls = std::fs::read_to_string(&good_log).unwrap_or_default();
        ensure_eq!(calls.lines().count(), 1);
        ensure!(calls.starts_with(&format!("{} ", csv.display())) && calls.trim_end().ends_with(" 128"), "{calls}");
        // The failing thumbnailer ran once, left a marker and the file keeps its icon.
        let marker = cache.join("fail/tessel-files").join(format!("{}.png", md5(&tsv_uri)));
        wait!(15.0, || marker.exists());
        settle(0.3);
        ensure!(texture_of(&tsv_uri).is_none());
        ensure!(tile::tile_for_uri(pane.icons.upcast_ref(), &tsv_uri).and_then(|t| t.picture()).and_then(|p| p.gicon()).is_some());
        // Rebinding every row (another view and back) neither retries the failure nor reruns the good one.
        f.window.action("compact");
        settle(0.5);
        f.window.action("icons");
        wait!(|| texture_of(&csv_uri).is_some());
        settle(0.5);
        ensure_eq!(std::fs::read_to_string(&bad_log).unwrap_or_default().lines().count(), 1);
        ensure_eq!(std::fs::read_to_string(&good_log).unwrap_or_default().lines().count(), 1);
        ensure_eq!(f.app.thumbnails.generating_len(), 0);
        Ok(())
    })();
    cleanup(&dir);
    result
}

// --------------------------------------------------------- test_files_launch

struct LaunchDirs {
    left: PathBuf,
    right: PathBuf,
    third: PathBuf,
    alpha: PathBuf,
    beta: PathBuf,
    other: PathBuf,
}

fn launch_dirs(f: &mut Fixture) -> Result<LaunchDirs, String> {
    let dirs = LaunchDirs {
        left: f.root.join("Left folder with spaces"), right: f.root.join("Right folder"), third: f.root.join("Third folder"),
        alpha: f.root.join("Left folder with spaces/Alpha note.txt"), beta: f.root.join("Left folder with spaces/Beta note.txt"),
        other: f.root.join("Right folder/Different folder.txt"),
    };
    for folder in [&dirs.left, &dirs.right, &dirs.third] {
        std::fs::create_dir_all(folder).unwrap();
    }
    for path in [&dirs.alpha, &dirs.beta, &dirs.other] {
        write(path, "Read-only launch fixture\n");
    }
    tessel_files::bridge::pset(&f.app.preferences(), "restore_session", Value::Bool(false))?;
    // The launch tests start without a browser window.
    f.window.window.close();
    settle(0.05);
    Ok(dirs)
}

fn window_loaded(window: &FilesWindow, count: usize) -> bool {
    window.pages().len() == count && window.pages().iter().all(|p| p.panes().iter().all(|pane| !pane.loading()))
}

fn selected_uris(pane: &BrowserPane) -> std::collections::BTreeSet<String> {
    pane.selected().iter().map(|i| i.uri()).collect()
}

fn test_split_opens_one_tab_with_two_distinct_folders(f: &mut Fixture) -> Outcome {
    let d = launch_dirs(f)?;
    let window = f.app.open_locations(vec![file(&d.left), file(&d.right)], true, false, true);
    wait!(|| window_loaded(&window, 1));
    let page = window.pages()[0].clone();
    ensure_eq!(page.left.current().path().unwrap(), d.left);
    ensure_eq!(page.right().ok_or("no split")?.current().path().unwrap(), d.right);
    ensure_eq!(f.browser_windows().len(), 1);
    Ok(())
}

fn test_reveal_scrolls_to_capture_in_all_presentations(f: &mut Fixture) -> Outcome {
    let d = launch_dirs(f)?;
    for index in 0..260 {
        write(&d.left.join(format!("A file {index:04}.txt")), "fixture");
    }
    for (mode, suffix) in [("icons", ".png"), ("compact", ".mp4"), ("details", ".mkv")] {
        let target = d.left.join(format!("ZZZ capture{suffix}"));
        std::fs::write(&target, b"fixture").unwrap();
        tessel_files::bridge::pset_folder_options(&f.app.preferences(), &uri(&d.left), tessel_files::bridge::map(&[("view", Value::String(mode.into()))]))?;
        let window = f.app.open_locations(vec![file(&target)], true, true, false);
        wait!(|| window_loaded(&window, 1));
        let pane = window.active_pane().unwrap();
        ensure_eq!(selected_uris(&pane), [uri(&target)].into_iter().collect());
        let scroll = pane.views.visible_child().and_downcast::<gtk::ScrolledWindow>().unwrap();
        wait!(|| scroll.vadjustment().value() > 0.);
        window.window.close();
        settle(0.05);
    }
    Ok(())
}

fn test_reveal_groups_same_parent_without_losing_selected_items(f: &mut Fixture) -> Outcome {
    let d = launch_dirs(f)?;
    let window = f.app.open_locations(vec![file(&d.alpha), file(&d.other), file(&d.beta)], true, true, false);
    wait!(|| window_loaded(&window, 2));
    let pages = window.pages();
    ensure_eq!(pages.iter().map(|p| p.left.current().path().unwrap()).collect::<Vec<_>>(), vec![d.left.clone(), d.right.clone()]);
    ensure_eq!(selected_uris(&pages[0].left), [uri(&d.alpha), uri(&d.beta)].into_iter().collect());
    ensure_eq!(selected_uris(&pages[1].left), [uri(&d.other)].into_iter().collect());
    Ok(())
}

fn test_split_reveal_keeps_independent_selections(f: &mut Fixture) -> Outcome {
    let d = launch_dirs(f)?;
    let window = f.app.open_locations(vec![file(&d.alpha), file(&d.other)], true, true, true);
    wait!(|| window_loaded(&window, 1));
    let page = window.pages()[0].clone();
    ensure_eq!(selected_uris(&page.left), [uri(&d.alpha)].into_iter().collect());
    ensure_eq!(selected_uris(&page.right().unwrap()), [uri(&d.other)].into_iter().collect());
    Ok(())
}

fn test_async_classification_preserves_argument_order(f: &mut Fixture) -> Outcome {
    let d = launch_dirs(f)?;
    let delays = vec![(d.left.clone(), 180u64), (d.right.clone(), 80), (d.third.clone(), 5)];
    let arrivals: Rc<RefCell<Vec<PathBuf>>> = Rc::default();
    let sink = arrivals.clone();
    *f.app.hooks.classify_delay.borrow_mut() = Some(Rc::new(move |location: &gio::File| {
        let path = location.path().unwrap();
        let delay = delays.iter().find(|(p, _)| *p == path).map(|(_, d)| *d).unwrap_or(0);
        let (sink, path2) = (sink.clone(), path.clone());
        glib::timeout_add_local_once(Duration::from_millis(delay), move || sink.borrow_mut().push(path2));
        delay
    }));
    let window = f.app.open_locations(vec![file(&d.left), file(&d.right), file(&d.third)], true, false, false);
    wait!(|| window_loaded(&window, 3));
    ensure_eq!(*arrivals.borrow(), vec![d.third.clone(), d.right.clone(), d.left.clone()]);
    ensure_eq!(window.pages().iter().map(|p| p.left.current().path().unwrap()).collect::<Vec<_>>(), vec![d.left, d.right, d.third]);
    Ok(())
}

/// Run the real `tessel-files` binary as a secondary instance on the private bus.
fn invoke(f: &Fixture, args: &[&str]) -> Result<String, String> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_tessel-files")).args(args).current_dir(&f.root)
        .stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped())
        .spawn().map_err(|e| e.to_string())?;
    let end = Instant::now() + Duration::from_secs(6);
    loop {
        settle(0.01);
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            let output = child.wait_with_output().map_err(|e| e.to_string())?;
            ensure!(status.success(), "tessel-files {args:?}: {}", String::from_utf8_lossy(&output.stderr));
            return Ok(String::from_utf8_lossy(&output.stdout).into_owned());
        }
        if Instant::now() > end {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("tessel-files {args:?} timed out"));
        }
    }
}

fn test_real_secondary_invocations_reuse_primary_and_preserve_arguments(f: &mut Fixture) -> Outcome {
    let d = launch_dirs(f)?;
    invoke(f, &["--new-window", &d.left.to_string_lossy()])?;
    wait!(|| f.browser_windows().len() == 1 && window_loaded(&f.browser_windows()[0], 1));
    let original = f.browser_windows()[0].clone();
    ensure_eq!(original.pages()[0].left.current().path().unwrap(), d.left);
    // Relative arguments resolve from the invoking process's cwd.
    invoke(f, &["--select", "Left folder with spaces/Alpha note.txt", "Left folder with spaces/Beta note.txt"])?;
    wait!(|| window_loaded(&original, 2));
    ensure_eq!(f.browser_windows().len(), 1);
    ensure_eq!(selected_uris(&original.pages()[1].left), [uri(&d.alpha), uri(&d.beta)].into_iter().collect());
    invoke(f, &["--new-window", "--split", &d.right.to_string_lossy(), &d.third.to_string_lossy()])?;
    wait!(|| f.browser_windows().len() == 2 && f.browser_windows().iter().filter(|w| **w != original).all(|w| window_loaded(w, 1)));
    let second = f.browser_windows().into_iter().find(|w| *w != original).unwrap();
    ensure_eq!(second.pages()[0].left.current().path().unwrap(), d.right);
    ensure_eq!(second.pages()[0].right().unwrap().current().path().unwrap(), d.third);
    ensure!(!f.app.app.is_remote());
    Ok(())
}

fn test_dependency_check_does_not_open_a_window(f: &mut Fixture) -> Outcome {
    launch_dirs(f)?;
    let status: Value = serde_json::from_str(&invoke(f, &["--check"])?).map_err(|e| e.to_string())?;
    ensure_eq!(status["ready"], Value::Bool(true));
    ensure_eq!(status["gtk"], Value::from(4));
    ensure_eq!(status["kde_components"], Value::Bool(false));
    ensure_eq!(status["embedded_terminal"], Value::Bool(false));
    ensure!(f.browser_windows().is_empty());
    Ok(())
}

fn test_home_shortcut_opens_home_instead_of_reusing_current_folder(f: &mut Fixture) -> Outcome {
    let d = launch_dirs(f)?;
    invoke(f, &["--new-window", &d.left.to_string_lossy()])?;
    wait!(|| f.browser_windows().len() == 1 && window_loaded(&f.browser_windows()[0], 1));
    let window = f.browser_windows()[0].clone();
    invoke(f, &["--home"])?;
    wait!(|| window_loaded(&window, 2));
    ensure_eq!(window.current_page().unwrap().left.current().path().unwrap(), tessel_core::paths::home());
    Ok(())
}

// ------------------------------------------------------------ test_file_dnd

fn test_external_sources_are_copy_only_and_choice_rules(_f: &mut Fixture) -> Outcome {
    use tessel_files::pane::{drop_acceptable, drop_actions, external_drop_choice, internal_drag_action, internal_drop_choice, internal_drop_kind};
    let (copy, mv, link) = (gdk::DragAction::COPY, gdk::DragAction::MOVE, gdk::DragAction::LINK);
    ensure_eq!(drop_actions(false), copy);
    ensure!(drop_acceptable(copy | mv, drop_actions(false), true, false, false));
    ensure!(!drop_acceptable(mv, drop_actions(false), true, false, false));
    ensure!(!drop_acceptable(copy | mv, drop_actions(false), true, true, false));
    ensure!(!drop_acceptable(copy, drop_actions(false), false, false, false));
    // An archive manager's extraction drag also offers a file list: the extraction target takes it.
    ensure!(!drop_acceptable(copy, drop_actions(false), true, false, true));
    ensure_eq!(drop_actions(true), copy | mv | link);
    for (action, name) in [(copy, "copy"), (mv, "move"), (link, "link")] {
        ensure_eq!(internal_drop_kind(action), name);
    }
    let (shift, control) = (gdk::ModifierType::SHIFT_MASK, gdk::ModifierType::CONTROL_MASK);
    let none = gdk::ModifierType::empty();
    ensure_eq!(external_drop_choice(copy | mv, none), "ask");
    ensure_eq!(external_drop_choice(copy | mv, shift), "move");
    ensure_eq!(external_drop_choice(copy | mv, control), "copy");
    ensure_eq!(external_drop_choice(copy | mv, shift | control), "link");
    ensure_eq!(external_drop_choice(copy, none), "copy");
    ensure_eq!(external_drop_choice(copy, shift), "copy");
    // Inside Files a plain drag moves; Ctrl copies, Shift moves, both link.
    for (keys, kind, action) in [(none, "default", mv), (control, "copy", copy), (shift, "move", mv), (shift | control, "link", link)] {
        ensure_eq!(internal_drop_choice(keys), kind);
        ensure_eq!(internal_drag_action(keys), action);
    }
    Ok(())
}

fn test_internal_drags_move_unless_the_source_cannot_be_removed(f: &mut Fixture) -> Outcome {
    let calls: Rc<RefCell<Vec<(String, Vec<String>, Option<String>)>>> = Rc::default();
    let sink = calls.clone();
    *f.app.hooks.run_operation.borrow_mut() = Some(Rc::new(move |kind, files, destination| {
        let names = files.iter().filter_map(|f| f.basename()).map(|n| n.to_string_lossy().into_owned()).collect();
        sink.borrow_mut().push((kind.to_string(), names, destination.and_then(|d| d.path()).map(|p| p.to_string_lossy().into_owned())));
        Some(Rc::new(tessel_files_widgets::jobs::JobEntry::new(0, "Fake", None, None)))
    }));
    let pane = f.pane();
    let both = gdk::DragAction::COPY | gdk::DragAction::MOVE | gdk::DragAction::LINK;
    let none = gdk::ModifierType::empty();
    let documents = store_item(&pane, "Documents").unwrap();
    let target = Some(f.source.join("Documents").to_string_lossy().into_owned());
    let alpha = file(&f.source.join("Alpha.txt"));
    // GTK reports Copy for a plain drag; Files moves.
    ensure!(pane.drop_files(Some(&documents), vec![alpha.clone()], Some(gdk::DragAction::COPY), both, none, None, 0., 0.));
    ensure_eq!(calls.borrow().last().unwrap().clone(), ("move".to_string(), vec!["Alpha.txt".to_string()], target.clone()));
    ensure!(pane.drop_files(Some(&documents), vec![alpha.clone()], Some(gdk::DragAction::COPY), both, gdk::ModifierType::CONTROL_MASK, None, 0., 0.));
    ensure_eq!(calls.borrow().last().unwrap().0, "copy");
    // Dropped back into the folder it is in: nothing happens.
    let count = calls.borrow().len();
    ensure!(!pane.drop_files(None, vec![alpha.clone()], Some(gdk::DragAction::COPY), both, none, None, 0., 0.));
    ensure!(!pane.drop_files(None, vec![alpha.clone()], Some(gdk::DragAction::MOVE), both, gdk::ModifierType::SHIFT_MASK, None, 0., 0.));
    ensure_eq!(calls.borrow().len(), count);
    // An item that cannot be removed from its folder is copied, the rest moved.
    let locked = f.root.join("read-only");
    std::fs::create_dir_all(&locked).map_err(|e| e.to_string())?;
    std::fs::write(locked.join("kept.txt"), b"x").map_err(|e| e.to_string())?;
    std::fs::set_permissions(&locked, std::os::unix::fs::PermissionsExt::from_mode(0o555)).map_err(|e| e.to_string())?;
    let dropped = pane.drop_files(Some(&documents), vec![file(&locked.join("kept.txt")), alpha], Some(gdk::DragAction::COPY), both, none, None, 0., 0.);
    std::fs::set_permissions(&locked, std::os::unix::fs::PermissionsExt::from_mode(0o755)).map_err(|e| e.to_string())?;
    ensure!(dropped);
    let last: Vec<_> = calls.borrow()[calls.borrow().len() - 2..].to_vec();
    ensure_eq!(last, vec![("move".to_string(), vec!["Alpha.txt".to_string()], target.clone()),
                          ("copy".to_string(), vec!["kept.txt".to_string()], target)]);
    Ok(())
}

/// Icons dragged from the Tessel desktop (#67): moved like Files' own items,
/// copied from another file system.
fn test_desktop_icons_move_like_internal_drags(f: &mut Fixture) -> Outcome {
    use tessel_files::pane::same_filesystem;
    let calls: Rc<RefCell<Vec<(String, Vec<String>, Option<String>)>>> = Rc::default();
    let sink = calls.clone();
    *f.app.hooks.run_operation.borrow_mut() = Some(Rc::new(move |kind, files, destination| {
        let names = files.iter().filter_map(|f| f.basename()).map(|n| n.to_string_lossy().into_owned()).collect();
        sink.borrow_mut().push((kind.to_string(), names, destination.and_then(|d| d.path()).map(|p| p.to_string_lossy().into_owned())));
        Some(Rc::new(tessel_files_widgets::jobs::JobEntry::new(0, "Fake", None, None)))
    }));
    let pane = f.pane();
    let none = gdk::ModifierType::empty();
    let documents = store_item(&pane, "Documents").unwrap();
    let target = Some(f.source.join("Documents").to_string_lossy().into_owned());
    let alpha = file(&f.source.join("Alpha.txt"));
    // No key: moved, no menu.
    ensure!(pane.drop_desktop_files(Some(&documents), vec![alpha.clone()], none));
    ensure_eq!(calls.borrow().last().unwrap().clone(), ("move".to_string(), vec!["Alpha.txt".to_string()], target.clone()));
    ensure!(pane.drop_desktop_files(Some(&documents), vec![alpha.clone()], gdk::ModifierType::CONTROL_MASK));
    ensure_eq!(calls.borrow().last().unwrap().0, "copy");
    // Onto the folder it is in, or onto a file: nothing.
    let count = calls.borrow().len();
    ensure!(!pane.drop_desktop_files(None, vec![alpha.clone()], none));
    let row = store_item(&pane, "Alpha.txt").unwrap();
    ensure!(!pane.drop_desktop_files(Some(&row), vec![alpha.clone()], none));
    ensure_eq!(calls.borrow().len(), count);
    // From another file system: copied, as file managers do.
    ensure!(same_filesystem(&alpha, &file(&f.source)));
    let elsewhere = file(&std::env::current_exe().map_err(|e| e.to_string())?);
    if !same_filesystem(&elsewhere, &file(&f.source)) {
        ensure!(pane.drop_desktop_files(Some(&documents), vec![elsewhere, alpha], none));
        let last: Vec<_> = calls.borrow()[calls.borrow().len() - 2..].iter().map(|c| c.0.clone()).collect();
        ensure_eq!(last, vec!["move".to_string(), "copy".to_string()]);
    }
    Ok(())
}

fn test_external_drop_menu_runs_the_chosen_operation(f: &mut Fixture) -> Outcome {
    let calls: Rc<RefCell<Vec<(String, Option<String>)>>> = Rc::default();
    let sink = calls.clone();
    *f.app.hooks.run_operation.borrow_mut() = Some(Rc::new(move |kind, _files, destination| {
        sink.borrow_mut().push((kind.to_string(), destination.and_then(|d| d.path()).map(|p| p.to_string_lossy().into_owned())));
        Some(Rc::new(tessel_files_widgets::jobs::JobEntry::new(0, "Fake", None, None)))
    }));
    let pane = f.pane();
    let both = gdk::DragAction::COPY | gdk::DragAction::MOVE;
    let view = pane.view_widget(None);
    let files = vec![file(&f.root.join("private-source"))];
    // A job is running elsewhere: drops are still accepted.
    ensure!(pane.drop_files(None, files.clone(), None, both, gdk::ModifierType::empty(), Some(view.clone()), 4., 4.));
    ensure!(calls.borrow().is_empty());
    tessel_files::pane::last_drop_menu().unwrap().choose(Some("move"));
    wait!(|| !calls.borrow().is_empty());
    ensure_eq!(calls.borrow()[0].clone(), ("move".to_string(), Some(f.source.to_string_lossy().into_owned())));
    ensure!(pane.drop_files(None, files.clone(), None, both, gdk::ModifierType::empty(), Some(view.clone()), 4., 4.));
    let menu = tessel_files::pane::last_drop_menu().unwrap();
    menu.choose(None);
    wait!(|| menu.popover.parent().is_none());
    ensure_eq!(calls.borrow().len(), 1);
    ensure!(pane.drop_files(None, files.clone(), None, both, gdk::ModifierType::SHIFT_MASK | gdk::ModifierType::CONTROL_MASK, Some(view), 4., 4.));
    ensure_eq!(calls.borrow().last().unwrap().0, "link");
    // A regular file row refuses drops; internal drops use the drag's action.
    let alpha = store_item(&pane, "Alpha.txt").unwrap();
    ensure!(!pane.drop_files(Some(&alpha), files.clone(), Some(gdk::DragAction::MOVE), both, gdk::ModifierType::empty(), None, 0., 0.));
    let documents = store_item(&pane, "Documents").unwrap();
    pane.drop_files(Some(&documents), files, Some(gdk::DragAction::MOVE), both, gdk::ModifierType::empty(), None, 0., 0.);
    ensure_eq!(calls.borrow().last().unwrap().clone(), ("move".to_string(), Some(f.source.join("Documents").to_string_lossy().into_owned())));
    Ok(())
}

fn test_item_press_suspends_rubberband_so_quick_drags_start(f: &mut Fixture) -> Outcome {
    let pane = f.pane();
    let tile = f.tile("Alpha.txt").ok_or("no tile")?;
    let controllers = tile.observe_controllers();
    let primary = (0..controllers.n_items()).filter_map(|i| controllers.item(i).and_downcast::<gtk::GestureClick>())
        .find(|g| g.button() == 1).ok_or("no primary gesture")?;
    for ending in ["released", "stopped"] {
        primary.emit_by_name::<()>("pressed", &[&1i32, &0f64, &0f64]);
        ensure!(!pane.icons.enables_rubberband() && !pane.compact.enables_rubberband() && !pane.details.enables_rubberband());
        if ending == "released" {
            primary.emit_by_name::<()>("released", &[&1i32, &0f64, &0f64]);
        } else {
            primary.emit_by_name::<()>("stopped", &[]);
        }
        ensure!(pane.icons.enables_rubberband() && pane.compact.enables_rubberband() && pane.details.enables_rubberband());
    }
    Ok(())
}

struct FakeDrop {
    values: std::collections::HashMap<&'static str, Vec<u8>>,
    finished: Rc<RefCell<Vec<gdk::DragAction>>>,
}

impl tessel_files::ark_drop::DropSource for FakeDrop {
    fn read(&self, mime: &'static str, _cancel: &gio::Cancellable, done: Box<dyn FnOnce(Result<(gio::InputStream, String), glib::Error>)>) {
        let bytes = glib::Bytes::from_owned(self.values[mime].clone());
        glib::idle_add_local_once(move || done(Ok((gio::MemoryInputStream::from_bytes(&bytes).upcast(), mime.to_string()))));
    }
    fn finish(&self, action: gdk::DragAction) {
        self.finished.borrow_mut().push(action);
    }
}

fn ark_request(values: Vec<(&'static str, Vec<u8>)>, destination: &str) -> Result<(Vec<gdk::DragAction>, Vec<String>), String> {
    let finished: Rc<RefCell<Vec<gdk::DragAction>>> = Rc::default();
    let errors: Rc<RefCell<Vec<String>>> = Rc::default();
    let sink = errors.clone();
    let drop = FakeDrop { values: values.into_iter().collect(), finished: finished.clone() };
    let request = tessel_files::ark_drop::ExtractionDrop::new(Rc::new(drop), file(Path::new(destination)), Rc::new(move |e| sink.borrow_mut().push(e)));
    if !wait_for(3.0, || !finished.borrow().is_empty()) {
        request.finish(false, "");
        return Err("Ark drop did not complete".into());
    }
    let result = (finished.borrow().clone(), errors.borrow().clone());
    Ok(result)
}

fn test_ark_drop_negotiation_and_extraction_request(_f: &mut Fixture) -> Outcome {
    use tessel_files::ark_drop::{OBJECT, SERVICE};
    let bus = gio::bus_get_sync(gio::BusType::Session, None::<&gio::Cancellable>).map_err(|e| e.to_string())?;
    let info = gio::DBusNodeInfo::for_xml("<node><interface name='org.kde.ark.DndExtract'><method name='extractSelectedFilesTo'>\
        <arg name='destination' type='s' direction='in'/></method></interface></node>").unwrap();
    let calls: Rc<RefCell<Vec<String>>> = Rc::default();
    let sink = calls.clone();
    let registration = bus.register_object("/DndExtract/1", &info.lookup_interface("org.kde.ark.DndExtract").unwrap())
        .method_call(move |_, _, _, _, method, parameters, invocation| {
            sink.borrow_mut().push(format!("{method} {}", parameters.child_value(0).str().unwrap_or_default()));
            invocation.return_value(None);
        }).build().map_err(|e| e.to_string())?;
    let unique = bus.unique_name().unwrap().to_string();
    let result = ark_request(vec![(SERVICE, unique.into_bytes()), (OBJECT, b"/DndExtract/1".to_vec())], "/private/archive destination");
    let _ = bus.unregister_object(registration);
    let (finished, errors) = result?;
    ensure_eq!(finished, vec![gdk::DragAction::COPY]);
    ensure!(errors.is_empty(), "{errors:?}");
    ensure_eq!(*calls.borrow(), vec!["extractSelectedFilesTo /private/archive destination"]);
    for (service, path) in [(b"org.unrelated.Service".to_vec(), b"/DndExtract/1".to_vec()), (b":1.123".to_vec(), b"/Other/Path".to_vec()),
                            (vec![b'x'; 5000], b"/DndExtract/1".to_vec())] {
        let (finished, errors) = ark_request(vec![(SERVICE, service), (OBJECT, path)], "/private/x")?;
        ensure_eq!(finished, vec![gdk::DragAction::empty()]);
        ensure_eq!(errors.len(), 1);
    }
    Ok(())
}

// -------------------------------------------------- test_location_completion

fn enter(f: &Fixture, text: &str) {
    f.window.action("location");
    f.pane().location.set_text(text);
    f.pane().location.set_position(-1);
}

fn suggestions(f: &Fixture) -> Result<Vec<String>, String> {
    let completion = f.pane().location_completion();
    wait!(|| !completion.items.borrow().is_empty());
    settle(0.08);
    let items = completion.items.borrow().clone();
    Ok(items)
}

fn completion_focused(f: &Fixture) -> bool {
    gtk::prelude::GtkWindowExt::focus(&f.window.window).is_some_and(|w| w == *f.pane().location.upcast_ref::<gtk::Widget>() || w.is_ancestor(&f.pane().location))
}

fn test_hidden_prefix_offers_only_real_directories_including_symlinks(f: &mut Fixture) -> Outcome {
    std::fs::create_dir(f.source.join(".steam")).unwrap();
    std::os::unix::fs::symlink(&f.target, f.source.join(".steam library")).unwrap();
    write(&f.source.join(".steps.txt"), "not a directory");
    std::os::unix::fs::symlink(f.source.join("absent"), f.source.join(".steam-broken")).unwrap();
    std::fs::create_dir(f.source.join(".something")).unwrap();
    ensure!(!f.pane().option_bool("show_hidden"));
    enter(f, &format!("{}/.ste", f.source.display()));
    ensure_eq!(suggestions(f)?, vec![format!("{}/.steam/", f.source.display()), format!("{}/.steam library/", f.source.display())]);
    ensure!(completion_focused(f), "Suggestions must not steal typing focus");
    Ok(())
}

fn test_tab_completes_a_path_and_arrow_enter_opens_a_child(f: &mut Fixture) -> Outcome {
    std::fs::create_dir_all(f.source.join(".steam/Games")).unwrap();
    std::fs::create_dir(f.source.join(".steam-library")).unwrap();
    enter(f, &format!("{}/.ste", f.source.display()));
    suggestions(f)?;
    f.key("Tab")?;
    ensure_eq!(f.pane().location.text().to_string(), format!("{}/.steam/", f.source.display()));
    ensure_eq!(f.pane().current().path().unwrap(), f.source);
    ensure_eq!(suggestions(f)?, vec![format!("{}/.steam/Games/", f.source.display())]);
    f.key("Down")?;
    f.key("Return")?;
    wait!(|| f.loaded() && f.pane().current().path().unwrap() == f.source.join(".steam/Games"));
    ensure!(!f.pane().location_completion().popover.is_visible());
    Ok(())
}

fn test_mouse_selects_folder_without_losing_the_edited_address(f: &mut Fixture) -> Outcome {
    let destination = f.source.join("Folder with spaces");
    std::fs::create_dir(&destination).unwrap();
    f.maximize()?;
    enter(f, &format!("{}/Folder w", f.source.display()));
    suggestions(f)?;
    let row = f.pane().location_completion().rows.row_at_index(0).unwrap();
    f.pointer_click(&row, "left", false)?;
    wait!(|| f.loaded() && f.pane().current().path().unwrap() == destination);
    ensure_eq!(f.pane().location_stack.visible_child_name().as_deref(), Some("breadcrumbs"));
    Ok(())
}

fn test_fast_tab_waits_for_completion_instead_of_leaving_the_address(f: &mut Fixture) -> Outcome {
    enter(f, "Doc");
    ensure!(f.pane().location_completion().items.borrow().is_empty());
    f.key("Tab")?;
    wait!(|| f.pane().location.text() == "Documents/");
    ensure!(completion_focused(f));
    ensure_eq!(f.pane().current().path().unwrap(), f.source);
    Ok(())
}

fn test_escape_then_escape_dismisses_suggestions_then_the_editor(f: &mut Fixture) -> Outcome {
    enter(f, &format!("{}/Doc", f.source.display()));
    suggestions(f)?;
    f.key("Escape")?;
    ensure!(!f.pane().location_completion().popover.is_visible());
    ensure_eq!(f.pane().location.text().to_string(), format!("{}/Doc", f.source.display()));
    ensure_eq!(f.pane().location_stack.visible_child_name().as_deref(), Some("entry"));
    f.key("Escape")?;
    ensure_eq!(f.pane().location_stack.visible_child_name().as_deref(), Some("breadcrumbs"));
    ensure_eq!(f.pane().current().path().unwrap(), f.source);
    Ok(())
}

fn test_relative_paths_and_uri_escaping_navigate_to_the_suggested_folder(f: &mut Fixture) -> Outcome {
    use tessel_files_model::completion::{folder_query, location_file};
    let name = "My folder #1";
    let destination = f.source.join(name);
    std::fs::create_dir(&destination).unwrap();
    enter(f, "My f");
    ensure_eq!(suggestions(f)?, vec![format!("{name}/")]);
    f.key("Down")?;
    f.key("Return")?;
    wait!(|| f.loaded() && f.pane().current().path().unwrap() == destination);
    f.pane().navigate(&file(&f.source), true, None);
    wait!(|| f.loaded());
    enter(f, &format!("{}/My%20f", uri(&f.source)));
    ensure_eq!(suggestions(f)?, vec![format!("{}/", uri(&destination))]);
    f.key("Tab")?;
    f.key("Return")?;
    wait!(|| f.loaded() && f.pane().current().path().unwrap() == destination);
    let query = folder_query("~/Doc", &f.pane().current()).ok_or("no query")?;
    ensure_eq!(query.parent.path().unwrap(), tessel_core::paths::home());
    ensure_eq!(query.complete("Documents"), "~/Documents/");
    ensure_eq!(location_file("../Documents", &f.pane().current()).path().unwrap(), f.source.join("Documents"));
    ensure!(folder_query("smb://server", &f.pane().current()).is_none());
    Ok(())
}

fn test_stale_lookup_invalid_path_and_tab_switch_never_restore_old_suggestions(f: &mut Fixture) -> Outcome {
    enter(f, &format!("{}/Doc", f.source.display()));
    settle(0.3);
    f.pane().location.set_text(&format!("{}/absent/Doc", f.source.display()));
    settle(0.3);
    let completion = f.pane().location_completion();
    ensure!(completion.items.borrow().is_empty());
    ensure!(!completion.popover.is_visible());
    enter(f, &format!("{}/Doc", f.source.display()));
    suggestions(f)?;
    let old = f.pane().location_completion();
    f.window.new_tab(Some(&file(&f.target)), None);
    wait!(|| f.loaded());
    ensure!(!old.popover.is_visible());
    ensure!(old.items.borrow().is_empty());
    Ok(())
}

// --------------------------------------------- test_files_information (window)

fn show_preview(f: &Fixture) -> Outcome {
    if !f.window.information.widget().is_visible() {
        f.window.information_toggle.emit_clicked();
    }
    ensure!(f.window.information.widget().is_visible());
    ensure!(f.window.information_toggle.is_active());
    Ok(())
}

fn test_both_panes_and_preview_width_restore_after_reopening(f: &mut Fixture) -> Outcome {
    show_preview(f)?;
    settle(0.15);
    let split = f.window.content_split.clone();
    split.set_position(split.width() - 420 - 1); // the thin 1 px divider
    settle(0.4);
    let width = tessel_files::bridge::pget(&f.app.preferences(), "information_width").as_i64().unwrap_or(0);
    ensure!((width - 420).abs() <= 3, "saved width {width}");
    f.window.sidebar_toggle.emit_clicked();
    ensure!(!f.window.sidebar_scroll.is_visible());
    ensure!(!f.window.sidebar_toggle.is_active());
    f.window.information.collapse.emit_clicked();
    ensure!(!f.window.information.widget().is_visible());
    f.window.window.close();
    let prefs = FilePreferences::new(Some(f.root.join("prefs.json")));
    ensure_eq!(prefs.get("show_sidebar"), Value::Bool(false));
    ensure_eq!(prefs.get("show_information"), Value::Bool(false));
    f.app.set_preferences(prefs);
    f.fixture_window()?;
    ensure!(!f.window.sidebar_scroll.is_visible());
    ensure!(!f.window.information.widget().is_visible());
    f.window.sidebar_toggle.emit_clicked();
    show_preview(f)?;
    settle(0.3);
    ensure!((f.window.information.widget().width() - 420).abs() <= 3, "width {}", f.window.information.widget().width());
    f.window.window.close();
    f.app.set_preferences(FilePreferences::new(Some(f.root.join("prefs.json"))));
    f.fixture_window()?;
    settle(0.3);
    ensure!(f.window.sidebar_scroll.is_visible());
    ensure!(f.window.information.widget().is_visible());
    ensure!((f.window.information.widget().width() - 420).abs() <= 3, "width {}", f.window.information.widget().width());
    Ok(())
}

fn test_selection_title_follows_folder_and_multi_selection(f: &mut Fixture) -> Outcome {
    show_preview(f)?;
    let panel = f.window.information.clone();
    f.select("Alpha.txt")?;
    ensure_eq!(panel.title.text().as_str(), "Alpha.txt");
    f.pane().selection().unselect_all();
    ensure_eq!(panel.title.text().as_str(), f.source.file_name().unwrap().to_string_lossy());
    f.window.action("select-all");
    ensure!(panel.title.text().contains("items"));
    ensure_eq!(panel.rows().iter().map(|(k, _)| k.clone()).collect::<Vec<_>>(), vec!["Total size"]);
    Ok(())
}

// ---------------------------------------------------------- test_git_refresh

fn test_git_status_labels_appear_and_refresh_is_throttled(f: &mut Fixture) -> Outcome {
    if tessel_core::shell::which("git").is_none() {
        println!("  (skipped: git not installed)");
        return Ok(());
    }
    let git = |args: &[&str]| Command::new("git").arg("-C").arg(&f.source).args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1").env("GIT_CONFIG_GLOBAL", "/dev/null").output().map(|o| o.status.success()).unwrap_or(false);
    ensure!(git(&["init", "-q"]));
    ensure!(git(&["-c", "user.name=t", "-c", "user.email=t@example.invalid", "add", "Alpha.txt"]));
    ensure!(git(&["-c", "user.name=t", "-c", "user.email=t@example.invalid", "commit", "-q", "-m", "x"]));
    let pane = f.pane();
    pane.refresh();
    wait!(|| f.loaded());
    wait!(|| !pane.git_status().is_empty());
    ensure!(pane.git_column().unwrap().is_visible());
    let beta = pane.git_status().get(&f.source.join("Beta.txt").to_string_lossy().into_owned()).cloned();
    ensure!(beta.is_some(), "untracked file has no label: {:?}", pane.git_status());
    // A burst of writes schedules at most one refresh, ≥ 2 s after the last run.
    let factories = pane.icons.factory();
    write(&f.source.join("Alpha.txt"), "changed\n");
    let alpha = f.source.join("Alpha.txt").to_string_lossy().into_owned();
    wait!(6.0, || pane.git_status().get(&alpha).is_some());
    ensure!(pane.icons.factory() == factories);
    Ok(())
}

// ------------------------------------------ archive service menus (tessel-archive)

/// $R (the run's private root): TMPDIR is $R/tmp.
fn run_root() -> PathBuf {
    std::env::temp_dir().parent().unwrap().to_path_buf()
}

fn fake_tessel_archive() -> PathBuf {
    run_root().join("bin/tessel-archive")
}

fn tessel_archive_log() -> PathBuf {
    std::env::temp_dir().join("tessel-archive.log")
}

/// Install `$R/bin/tessel-archive`, which records its cwd and argv and, unless a
/// dialog was asked for, creates something where the real one would.
fn install_fake_tessel_archive() {
    let script = format!(r#"#!/bin/sh
{{ printf 'cwd=%s\n' "$PWD"; for a in "$0" "$@"; do printf 'arg=%s\n' "$a"; done; printf 'end\n'; }} >> "{log}"
dest=$PWD; prev=; ext=
for a in "$@"; do
  [ "$prev" = --destination ] && dest=$a
  [ "$prev" = --autofilename ] && ext=$a
  prev=$a
done
case " $* " in *" --dialog "*) exit 0;; esac
if [ -n "$ext" ]; then : > "$dest/Made by fake.$ext"; else mkdir -p "$dest/Extracted by fake"; fi
"#, log = tessel_archive_log().display());
    std::fs::write(fake_tessel_archive(), script).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(fake_tessel_archive(), std::fs::Permissions::from_mode(0o755)).unwrap();
    let _ = std::fs::remove_file(tessel_archive_log());
    tessel_files::service_menu::forget_archive_manager();
}

fn remove_fake_tessel_archive() {
    let _ = std::fs::remove_file(fake_tessel_archive());
    tessel_files::service_menu::forget_archive_manager();
}

/// Completed (cwd, argv) records of the fake.
fn tessel_archive_calls() -> Vec<(String, Vec<String>)> {
    let text = std::fs::read_to_string(tessel_archive_log()).unwrap_or_default();
    let (mut calls, mut cwd, mut argv) = (Vec::new(), String::new(), Vec::new());
    for line in text.lines() {
        if let Some(value) = line.strip_prefix("cwd=") {
            cwd = value.to_owned();
            argv.clear();
        } else if let Some(value) = line.strip_prefix("arg=") {
            argv.push(value.to_owned());
        } else if line == "end" {
            calls.push((std::mem::take(&mut cwd), std::mem::take(&mut argv)));
        }
    }
    calls
}

/// Stands in for systemd-run: records its argv, then runs the real
/// `tessel-files --launch-helper …` part after `--` (the helper spawns the fake
/// `tessel-archive` detached, as inside the app service).
struct HelperSpawner {
    commands: Rc<RefCell<Vec<Vec<String>>>>,
}

impl tessel_dock::core::spawn::Spawner for HelperSpawner {
    fn spawn(&self, argv: &[String], _environment: Option<&[(String, String)]>, on_finish: tessel_dock::core::spawn::FinishFn) -> Result<(), glib::Error> {
        self.commands.borrow_mut().push(argv.to_vec());
        let start = argv.iter().position(|a| a == "--").map(|i| i + 1).unwrap_or(argv.len());
        let helper = &argv[start..];
        let output = Command::new(env!("CARGO_BIN_EXE_tessel-files")).args(&helper[1.min(helper.len())..]).output();
        glib::idle_add_local_once(move || match output {
            Ok(output) => on_finish(Ok((output.status.success(), String::from_utf8_lossy(&output.stderr).into_owned()))),
            Err(error) => on_finish(Err(glib::Error::new(gio::IOErrorEnum::Failed, &error.to_string()))),
        });
        Ok(())
    }
}

fn archive_fixture(f: &Fixture) -> Outcome {
    tessel_files_ops::tools::create_archive(&[f.source.join("Alpha.txt")], &f.source.join("Pack.zip"), None, None).map_err(|e| e.to_string())?;
    tessel_files_ops::tools::create_archive(&[f.source.join("Beta.txt")], &f.source.join("Bundle.tar.gz"), None, None).map_err(|e| e.to_string())?;
    wait!(|| f.names().contains(&"Pack.zip".to_string()) && f.names().contains(&"Bundle.tar.gz".to_string()));
    Ok(())
}

fn select_names(f: &Fixture, names: &[&str]) -> Outcome {
    let pane = f.pane();
    let selection = pane.selection();
    selection.unselect_all();
    let visible = f.names();
    for name in names {
        let index = visible.iter().position(|n| n == name).ok_or(format!("no {name} in {visible:?}"))?;
        selection.select_item(index as u32, false);
    }
    ensure_eq!(f.selected_names().len(), names.len());
    Ok(())
}

/// Open the selection's context menu (no pointer: keeps a multi-selection).
fn open_selection_menu(f: &Fixture) -> Outcome {
    let name = f.selected_names().first().cloned().ok_or("nothing selected")?;
    let anchor = f.tile(&name).ok_or("no tile")?;
    f.window.context_menu(&f.pane(), anchor.upcast_ref(), 5., 5.);
    wait!(|| f.popover_visible());
    Ok(())
}

const EXTRACT_ACTIONS: [&str; 3] = ["win.archive-extract-here", "win.archive-extract-to", "win.archive-extract-subfolder"];
const COMPRESS_ACTIONS: [&str; 3] = ["win.archive-compress-tar-gz", "win.archive-compress-zip", "win.archive-compress-to"];

fn has_all(f: &Fixture, actions: &[&str]) -> bool {
    actions.iter().all(|a| f.menu_action(a).is_some())
}

fn has_none(f: &Fixture, actions: &[&str]) -> bool {
    actions.iter().all(|a| f.menu_action(a).is_none())
}

/// The submenu titled `title` in the open context menu, as (action, label)s.
fn submenu_items(f: &Fixture, title: &str) -> Option<Vec<(String, String)>> {
    let popover = f.popover();
    let menu = popover.downcast_ref::<gtk::PopoverMenu>()?.menu_model()?;
    fn find(model: &gio::MenuModel, title: &str) -> Option<gio::MenuModel> {
        for index in 0..model.n_items() {
            let label = model.item_attribute_value(index, "label", None).and_then(|v| v.str().map(str::to_string));
            if let Some(sub) = model.item_link(index, "submenu") {
                if label.as_deref() == Some(title) {
                    return Some(sub);
                }
            }
            if let Some(section) = model.item_link(index, "section") {
                if let Some(found) = find(&section, title) {
                    return Some(found);
                }
            }
        }
        None
    }
    let sub = find(&menu, title)?;
    Some((0..sub.n_items()).map(|i| {
        let get = |key: &str| sub.item_attribute_value(i, key, None).and_then(|v| v.str().map(str::to_string)).unwrap_or_default();
        (get("action"), get("label"))
    }).collect())
}

fn pairs(items: &[(&str, &str)]) -> Vec<(String, String)> {
    items.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
}

fn test_archive_service_menus_follow_the_selection(f: &mut Fixture) -> Outcome {
    archive_fixture(f)?;
    install_fake_tessel_archive();
    // One archive: Extract and Compress submenus replace Compress…/Extract….
    select_names(f, &["Pack.zip"])?;
    open_selection_menu(f)?;
    ensure!(has_all(f, &EXTRACT_ACTIONS) && has_all(f, &COMPRESS_ACTIONS), "{:?}", f.menu_actions());
    ensure!(f.menu_action("win.compress").is_none() && f.menu_action("win.extract").is_none());
    ensure!(f.menu_action("win.browse-archive").is_some());
    ensure_eq!(submenu_items(f, "Extract").unwrap(), pairs(&[
        ("win.archive-extract-here", "Extract archive here"),
        ("win.archive-extract-to", "Extract archive to…"),
        ("win.archive-extract-subfolder", "Extract archive here, autodetect subfolder")]));
    ensure_eq!(submenu_items(f, "Compress").unwrap(), pairs(&[
        ("win.archive-compress-tar-gz", "Here (as TAR.GZ)"),
        ("win.archive-compress-zip", "Here (as ZIP)"),
        ("win.archive-compress-to", "Compress to…")]));
    // Two archives: still extractable together.
    select_names(f, &["Pack.zip", "Bundle.tar.gz"])?;
    open_selection_menu(f)?;
    ensure!(has_all(f, &EXTRACT_ACTIONS) && has_all(f, &COMPRESS_ACTIONS));
    // Not an archive, a folder, or a mixed selection: Compress only.
    for names in [&["Alpha.txt"][..], &["Documents"][..], &["Pack.zip", "Alpha.txt"][..]] {
        select_names(f, names)?;
        open_selection_menu(f)?;
        ensure!(has_none(f, &EXTRACT_ACTIONS) && has_all(f, &COMPRESS_ACTIONS), "{names:?}: {:?}", f.menu_actions());
        ensure!(submenu_items(f, "Extract").is_none());
        ensure!(f.menu_action("win.compress").is_none() && f.menu_action("win.extract").is_none());
    }
    // A read-only folder disables only the "here" actions (Ark).
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&f.source, std::fs::Permissions::from_mode(0o555)).unwrap();
    select_names(f, &["Pack.zip"])?;
    open_selection_menu(f)?;
    let states: Vec<bool> = ["archive-extract-here", "archive-extract-to", "archive-extract-subfolder", "archive-compress-tar-gz",
                             "archive-compress-zip", "archive-compress-to"].into_iter().map(|n| f.window.lookup_action(n).is_enabled()).collect();
    std::fs::set_permissions(&f.source, std::fs::Permissions::from_mode(0o755)).unwrap();
    ensure_eq!(states, vec![false, true, false, false, false, true]);
    remove_fake_tessel_archive();
    Ok(())
}

fn test_without_tessel_archive_the_internal_archive_items_remain(f: &mut Fixture) -> Outcome {
    archive_fixture(f)?;
    remove_fake_tessel_archive();
    // Hide any real tessel-archive as well, for this check only: on PATH, and
    // installed Tessel programs, by searching only the (now empty) fake directory.
    let original = std::env::var("PATH").unwrap_or_default();
    let filtered: Vec<&str> = original.split(':').filter(|d| !Path::new(d).join("tessel-archive").exists()).collect();
    std::env::set_var("PATH", filtered.join(":"));
    std::env::set_var("TESSEL_PROGRAM_DIR", fake_tessel_archive().parent().unwrap());
    let result = (|| -> Outcome {
        select_names(f, &["Pack.zip"])?;
        open_selection_menu(f)?;
        ensure_eq!(f.menu_action("win.compress").as_deref(), Some("Compress…"));
        ensure_eq!(f.menu_action("win.extract").as_deref(), Some("Extract…"));
        ensure!(f.menu_action("win.browse-archive").is_some());
        ensure!(has_none(f, &EXTRACT_ACTIONS) && has_none(f, &COMPRESS_ACTIONS));
        ensure!(submenu_items(f, "Extract").is_none() && submenu_items(f, "Compress").is_none());
        select_names(f, &["Pack.zip", "Alpha.txt"])?;
        open_selection_menu(f)?;
        ensure!(f.menu_action("win.compress").is_some() && f.menu_action("win.extract").is_none());
        Ok(())
    })();
    std::env::set_var("PATH", original);
    std::env::remove_var("TESSEL_PROGRAM_DIR");
    tessel_files::service_menu::forget_archive_manager();
    result
}

fn test_archive_service_actions_run_tessel_archive_and_the_folder_updates(f: &mut Fixture) -> Outcome {
    archive_fixture(f)?;
    install_fake_tessel_archive();
    // Only the fake counts as installed, so an installed tessel-archive is not run instead.
    std::env::set_var("TESSEL_PROGRAM_DIR", fake_tessel_archive().parent().unwrap());
    let result = (|| -> Outcome {
        let commands: Rc<RefCell<Vec<Vec<String>>>> = Rc::default();
        *f.app.hooks.spawner.borrow_mut() = Some(Rc::new(HelperSpawner { commands: commands.clone() }));
        let program = fake_tessel_archive().to_string_lossy().into_owned();
        let here = f.source.to_string_lossy().into_owned();
        let cases: [(&[&str], &str, &[&str], Option<&str>); 6] = [
            (&["Pack.zip", "Bundle.tar.gz"], "win.archive-extract-here", &["--batch", "--destination", "<here>"], Some("Extracted by fake")),
            (&["Pack.zip"], "win.archive-extract-to", &["--batch", "--dialog"], None),
            (&["Bundle.tar.gz"], "win.archive-extract-subfolder", &["--batch", "--autosubfolder", "--destination", "<here>"], None),
            (&["Alpha.txt", "Documents"], "win.archive-compress-tar-gz", &["--add", "--changetofirstpath", "--autofilename", "tar.gz"],
             Some("Made by fake.tar.gz")),
            (&["Beta.txt"], "win.archive-compress-zip", &["--add", "--changetofirstpath", "--autofilename", "zip"], Some("Made by fake.zip")),
            (&["Pack.zip", "Beta.txt"], "win.archive-compress-to", &["--add", "--changetofirstpath", "--dialog"], None),
        ];
        for (index, (names, action, flags, created)) in cases.into_iter().enumerate() {
            select_names(f, names)?;
            let mut expected = vec![program.clone()];
            expected.extend(flags.iter().map(|a| if *a == "<here>" { here.clone() } else { a.to_string() }));
            // Selected paths, in view order.
            expected.extend(f.selected_names().iter().map(|n| f.source.join(n).to_string_lossy().into_owned()));
            open_selection_menu(f)?;
            ensure!(f.activate(action), "{action} did not activate");
            wait!(|| tessel_archive_calls().len() == index + 1);
            let (cwd, argv) = tessel_archive_calls().pop().unwrap();
            ensure_eq!(cwd, here);
            ensure_eq!(argv, expected);
            let command = commands.borrow().last().cloned().unwrap();
            for flag in ["--user", "--collect", "--service-type=forking", "--launch-helper", "--program"] {
                ensure!(command.iter().any(|a| a == flag), "{flag} missing from {command:?}");
            }
            ensure!(!command.iter().any(|a| a == "--scope" || a == "sh"));
            if let Some(created) = created {
                // The folder monitor shows the new item without a reload.
                wait!(|| f.names().iter().any(|n| n == created));
            }
            settle(0.05);
            ensure!(!f.window.error_row.get_visible(), "error: {}", f.window.error_label.text());
        }
        ensure_eq!(commands.borrow().len(), 6);
        Ok(())
    })();
    std::env::remove_var("TESSEL_PROGRAM_DIR");
    remove_fake_tessel_archive();
    result
}

/// Click the context-menu item labelled `title` with the real pointer.
fn click_menu_item(f: &Fixture, title: &str) -> Outcome {
    let label = tile::descendants(f.popover().upcast_ref()).into_iter()
        .find(|w| w.is_visible() && w.downcast_ref::<gtk::Label>().is_some_and(|l| l.text() == title))
        .ok_or(format!("no {title} item"))?;
    let button = label.parent().ok_or("no button")?;
    f.pointer_click(&button, "left", false)?;
    settle(0.3);
    Ok(())
}

fn test_archive_service_submenus_screenshot(f: &mut Fixture) -> Outcome {
    archive_fixture(f)?;
    install_fake_tessel_archive();
    let shot = std::env::var("TESSEL_FILES_UI_SHOT").ok().filter(|s| !s.is_empty());
    for (title, first) in [("Extract", "Extract archive here"), ("Compress", "Here (as ZIP)")] {
        f.select("Pack.zip")?;
        f.right_click(&f.tile("Pack.zip").ok_or("no tile")?, false)?;
        click_menu_item(f, title)?;
        let visible: Vec<String> = tile::descendants(f.popover().upcast_ref()).into_iter()
            .filter(|w| w.is_visible()).filter_map(|w| w.downcast::<gtk::Label>().ok()).map(|l| l.text().to_string()).collect();
        ensure!(visible.iter().any(|t| t == first), "{title} submenu not shown: {visible:?}");
        if let Some(shot) = &shot {
            let _ = Command::new("grim").arg(format!("{shot}.{}.png", title.to_lowercase())).status();
        }
        if let Some(popover) = f.window.popover.borrow().clone() {
            popover.popdown();
        }
        settle(0.1);
    }
    remove_fake_tessel_archive();
    Ok(())
}


// ------------------------------------------------------------- Places pane

fn sidebar_children(w: &FilesWindow) -> Vec<gtk::Widget> {
    let mut children = Vec::new();
    let mut child = w.sidebar.first_child();
    while let Some(widget) = child {
        child = widget.next_sibling();
        children.push(widget);
    }
    children
}

/// The pane's width and each row's (y, height) as laid out.
fn sidebar_layout(w: &FilesWindow) -> (i32, Vec<(i32, i32)>) {
    let rows = sidebar_children(w).iter().filter_map(|c| c.compute_bounds(&w.sidebar))
        .map(|b| (b.y().round() as i32, b.height().round() as i32)).collect();
    (w.sidebar_scroll.width(), rows)
}

/// The same, measured without a layout pass (nothing has to be drawn yet).
fn sidebar_measured(w: &FilesWindow) -> (i32, Vec<i32>) {
    let (width, _, _, _) = w.sidebar.measure(gtk::Orientation::Horizontal, -1);
    let heights = sidebar_children(w).iter().map(|c| c.measure(gtk::Orientation::Vertical, width).0).collect();
    (width, heights)
}

fn usage_texts(w: &FilesWindow) -> Vec<String> {
    w.disk_usage.borrow().iter().map(|u| u.detail.text().to_string()).collect()
}

fn showing_placeholder(w: &FilesWindow) -> bool {
    usage_texts(w).iter().any(|t| t.starts_with("Checking space"))
}

/// Regression: the Places pane jumped (wider, rows lower) as each disk's space arrived, and
/// again whenever a mount signal rebuilt every row with "Checking space…".
fn test_places_pane_keeps_its_layout_when_disk_space_arrives_and_on_unchanged_refreshes(f: &mut Fixture) -> Outcome {
    tessel_files_widgets::devices::forget_last_capacities();
    let w = FilesWindow::new(&f.app);
    let result = (|| -> Outcome {
        w.new_tab(Some(&file(&f.source)), None);
        ensure!(!w.disk_usage.borrow().is_empty(), "no disk rows (local_disks: {:?})",
                tessel_files_model::devices::local_disks().iter().map(|d| d.path.clone()).collect::<Vec<_>>());
        // Every reply is still pending: answer them by hand and compare before and after.
        ensure!(showing_placeholder(&w));
        let before = sidebar_measured(&w);
        for usage in w.disk_usage.borrow().iter() {
            let token = usage.pending().ok_or("no query running")?;
            usage.finished(&token, Some((8_000_000_000_000, 1_100_000_000_000, 6_900_000_000_000)));
        }
        ensure!(!showing_placeholder(&w), "{:?}", usage_texts(&w));
        ensure_eq!(sidebar_measured(&w), before);
        // Drawn frames from the first one on: one width and one set of row positions.
        tessel_files_widgets::devices::forget_last_capacities();
        w.window.close();
        Ok(())
    })();
    settle(0.1);
    result?;
    let w = FilesWindow::new(&f.app);
    let frames: Rc<RefCell<Vec<(i32, Vec<(i32, i32)>)>>> = Rc::default();
    let (sink, weak) = (frames.clone(), w.downgrade());
    w.window.add_tick_callback(move |_, _| {
        let Some(w) = weak.upgrade().map(FilesWindow) else { return glib::ControlFlow::Break };
        let layout = sidebar_layout(&w);
        if layout.0 > 0 && layout.1.iter().all(|r| r.1 > 0) && sink.borrow().last() != Some(&layout) {
            sink.borrow_mut().push(layout);
        }
        glib::ControlFlow::Continue
    });
    let result = (|| -> Outcome {
        w.new_tab(Some(&file(&f.source)), None);
        w.window.present();
        wait!(|| w.disk_usage.borrow().iter().all(|u| u.pending().is_none()));
        settle(0.3);
        ensure!(!showing_placeholder(&w), "{:?}", usage_texts(&w));
        ensure_eq!(frames.borrow().len(), 1);
        let settled = frames.borrow()[0].clone();
        // Unchanged state: no rebuild, by call or by a burst of mount signals.
        let rows = sidebar_children(&w);
        w.refresh_sidebar();
        ensure!(!showing_placeholder(&w));
        ensure!(sidebar_children(&w) == rows, "an unchanged refresh rebuilt the rows");
        let monitor = w.mount_monitor.borrow().clone();
        if let Some(monitor) = &monitor {
            for _ in 0..6 {
                monitor.emit_by_name::<()>("mounts-changed", &[]);
            }
        }
        settle(0.4);
        ensure!(!showing_placeholder(&w));
        ensure!(sidebar_children(&w) == rows, "mount signals rebuilt an unchanged pane");
        ensure_eq!(*frames.borrow(), vec![settled.clone()]);
        // A real change still rebuilds at once, and the disk rows keep their numbers.
        let disks = usage_texts(&w);
        f.app.bookmarks().borrow().add(&uri(&f.target), "Pane bookmark").map_err(|e| e.to_string())?;
        w.refresh_sidebar();
        ensure!(sidebar_children(&w) != rows);
        ensure!(sidebar_button_in(&w, &uri(&f.target)).is_some(), "bookmark row missing");
        ensure_eq!(usage_texts(&w), disks);
        settle(0.3);
        let last = frames.borrow().last().cloned().ok_or("no frame")?;
        ensure_eq!(last.0, settled.0);
        // A signal burst after a change: one rebuild shortly after.
        f.app.bookmarks().borrow().add(&uri(&f.source), "Second bookmark").map_err(|e| e.to_string())?;
        if let Some(monitor) = &monitor {
            for _ in 0..6 {
                monitor.emit_by_name::<()>("mounts-changed", &[]);
            }
            wait!(|| sidebar_button_in(&w, &uri(&f.source)).is_some());
            let rebuilt = sidebar_children(&w);
            settle(0.4);
            ensure!(sidebar_children(&w) == rebuilt, "the burst rebuilt more than once");
            ensure!(!showing_placeholder(&w));
        }
        if let Some(shot) = std::env::var("TESSEL_FILES_UI_SHOT").ok().filter(|s| !s.is_empty()) {
            f.app.bookmarks().borrow().remove(&uri(&f.source)).map_err(|e| e.to_string())?;
            f.app.bookmarks().borrow().remove(&uri(&f.target)).map_err(|e| e.to_string())?;
            w.refresh_sidebar();
            sidebar_shot(&w, &format!("{shot}.sidebar.png"))?;
        }
        Ok(())
    })();
    w.window.close();
    settle(0.1);
    result
}

fn sidebar_button_in(w: &FilesWindow, location: &str) -> Option<gtk::Button> {
    tile::descendants(w.sidebar.upcast_ref()).into_iter().filter_map(|b| b.downcast::<gtk::Button>().ok())
        .find(|b| tile::location_uri(b).as_deref() == Some(location))
}

/// Grab the settled Places pane of a maximized window (output scale 1).
fn sidebar_shot(w: &FilesWindow, path: &str) -> Outcome {
    w.window.maximize();
    wait!(|| w.window.is_maximized());
    settle(1.0);
    let bounds = w.sidebar_scroll.compute_bounds(&w.window).ok_or("no sidebar bounds")?;
    let full = format!("{path}.full.png");
    run("grim", &[&full])?;
    let crop = format!("{}x{}+{}+{}", bounds.width().round(), bounds.height().round(), bounds.x().round(), bounds.y().round());
    run("magick", &[&full, "-crop", &crop, "+repage", path])?;
    let _ = std::fs::remove_file(&full);
    Ok(())
}

type Question = (String, String, Vec<String>, Box<dyn FnOnce(Option<usize>)>);

/// Issue #25: opening a program runs it (an AppImage that may not run yet
/// asks first), an executable script asks Run / Run in Terminal / Open, and
/// everything else still opens with its application. One question at a time;
/// the fake spawner records the app services and never runs anything.
fn test_programs_run_appimages_ask_and_scripts_offer_run_or_open(f: &mut Fixture) -> Outcome {
    use std::os::unix::fs::PermissionsExt;
    let make = |name: &str, content: &[u8], mode: u32| -> PathBuf {
        let path = f.source.join(name);
        std::fs::write(&path, content).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
        path
    };
    let mode = |path: &Path| std::fs::metadata(path).map(|m| m.permissions().mode() & 0o777).unwrap_or(0);
    let mut elf = b"\x7fELF\x02\x01\x01\x00".to_vec();
    elf.resize(256, 0);
    let mut appimage = elf.clone();
    appimage[8..11].copy_from_slice(b"AI\x02");
    let tool = make("tool", &elf, 0o755);
    let game = make("Game.AppImage", &appimage, 0o644);
    let script = make("run me.sh", b"#!/bin/sh\nexit 0\n", 0o755);
    let plain = make("plain.sh", b"#!/bin/sh\nexit 0\n", 0o644);
    let notes = f.source.join("Alpha.txt");
    let library = make("library.so", &elf, 0o644);
    let spawner = tessel_dock::core::spawn::FakeSpawner::new();
    *f.app.hooks.spawner.borrow_mut() = Some(Rc::new(spawner.clone()));
    let opened: Rc<RefCell<Vec<String>>> = Rc::default();
    let sink = opened.clone();
    *f.app.hooks.open_files.borrow_mut() = Some(Rc::new(move |file: &gio::File| sink.borrow_mut().push(file.uri().to_string())));
    let questions: Rc<RefCell<Vec<Question>>> = Rc::default();
    let sink = questions.clone();
    *f.app.hooks.choose.borrow_mut() = Some(Rc::new(move |title: &str, message: &str, buttons: &[String], answer: Box<dyn FnOnce(Option<usize>)>| {
        sink.borrow_mut().push((title.to_owned(), message.to_owned(), buttons.to_vec(), answer));
    }));
    let next = || -> Result<Question, String> {
        let mut list = questions.borrow_mut();
        ensure_eq!(list.len(), 1);
        Ok(list.remove(0))
    };
    let here = f.source.to_string_lossy().into_owned();
    let path_of = |p: &Path| p.to_string_lossy().into_owned();
    let program_service = |argv: &[String], program: &Path| -> Outcome {
        ensure!(argv.iter().any(|a| a == "--service-type=forking") && argv.iter().any(|a| a == "--user"), "{argv:?}");
        ensure_eq!(argv[argv.len() - 3..], ["--program".to_owned(), here.clone(), path_of(program)]);
        ensure!(!argv.iter().any(|a| a == "sh" || a == "-c"), "{argv:?}");
        Ok(())
    };

    f.window.open_files(vec![file(&tool), file(&game), file(&script), file(&plain), file(&notes), file(&library)]);
    ensure_eq!(spawner.count(), 1);
    program_service(&spawner.last_argv(), &tool)?;
    ensure_eq!(*opened.borrow(), vec![uri(&plain), uri(&notes), uri(&library)]);
    // The AppImage is asked about first; the script waits for its answer.
    let (_, message, buttons, answer) = next()?;
    ensure_eq!(message, "Game.AppImage is a program that is not allowed to run yet. Allow it to run and start it?");
    ensure_eq!(buttons, vec!["Cancel", "Allow and Run"]);
    answer(Some(1));
    ensure_eq!(mode(&game), 0o755);
    ensure_eq!(spawner.count(), 2);
    program_service(&spawner.last_argv(), &game)?;
    let (_, message, buttons, answer) = next()?;
    ensure!(message.starts_with("run me.sh is an executable script."), "{message}");
    ensure_eq!(buttons, vec!["Cancel", "Open", "Run in Terminal", "Run"]);
    answer(Some(2));
    ensure_eq!(spawner.count(), 3);
    let argv = spawner.last_argv();
    let terminal = argv.iter().position(|a| a == "--terminal").ok_or(format!("no terminal: {argv:?}"))?;
    ensure_eq!(argv[terminal + 1], here);
    ensure_eq!(argv.last().cloned(), Some(path_of(&script)));
    ensure!(argv[terminal + 2].ends_with("xdg-terminal-exec") && argv[terminal + 3] == format!("--dir={here}"), "{argv:?}");
    ensure!(questions.borrow().is_empty());

    // Run, Open, Cancel and closing the question.
    f.window.open_files(vec![file(&script)]);
    (next()?.3)(Some(3));
    ensure_eq!(spawner.count(), 4);
    program_service(&spawner.last_argv(), &script)?;
    f.window.open_files(vec![file(&script)]);
    (next()?.3)(Some(1));
    ensure_eq!(opened.borrow().last().cloned(), Some(uri(&script)));
    f.window.open_files(vec![file(&script)]);
    (next()?.3)(None);
    std::fs::set_permissions(&game, std::fs::Permissions::from_mode(0o640)).unwrap();
    f.window.open_files(vec![file(&game)]);
    (next()?.3)(Some(0));
    ensure_eq!(mode(&game), 0o640);
    ensure_eq!(spawner.count(), 4);
    ensure_eq!(opened.borrow().len(), 4);
    // Allowing gives execute only where reading is allowed.
    f.window.open_files(vec![file(&game)]);
    (next()?.3)(Some(1));
    ensure_eq!(mode(&game), 0o750);
    ensure_eq!(spawner.count(), 5);
    // Folders and desktop entries keep their handling.
    std::fs::set_permissions(f.source.join("Documents"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let entry = make("app.desktop", b"#!/usr/bin/env xdg-open\n[Desktop Entry]\nType=Application\nName=App\nExec=true\n", 0o755);
    f.window.open_files(vec![file(&entry)]);
    ensure_eq!(opened.borrow().last().cloned(), Some(uri(&entry)));
    ensure!(questions.borrow().is_empty() && spawner.count() == 5);
    Ok(())
}

// ------------------------------------------------------------ take ownership

use tessel_files::ownership::{DriveFilesystem, MountEntry, OwnershipBackend, OwnershipError};

/// Stands in for /proc/self/mountinfo, access(2), stat(2) and UDisks2:
/// nothing real is looked up, authorized or chowned. Folders are real (under
/// the fixture root); their owners are whatever `owners` says.
#[derive(Default)]
struct FakeOwnership {
    mounts: RefCell<Vec<MountEntry>>,
    writable: RefCell<Vec<PathBuf>>,
    owners: RefCell<Vec<(PathBuf, u32)>>,
    media: RefCell<Vec<PathBuf>>,
    known: RefCell<Vec<(PathBuf, DriveFilesystem)>>,
    lookups: Cell<u32>,
    calls: RefCell<Vec<(String, bool)>>,
    result: RefCell<Option<Result<(), OwnershipError>>>,
}

impl OwnershipBackend for FakeOwnership {
    fn mounts(&self) -> Vec<MountEntry> {
        self.mounts.borrow().clone()
    }
    fn writable(&self, path: &Path) -> bool {
        self.writable.borrow().iter().any(|p| p == path)
    }
    fn owner_uid(&self, path: &Path) -> Option<u32> {
        self.owners.borrow().iter().find(|(p, _)| p == path).map(|(_, uid)| *uid)
    }
    fn is_dir(&self, path: &Path) -> bool {
        path.is_dir()
    }
    fn media_folder(&self, mount_point: &Path) -> bool {
        // The fixture's drives stand in for /run/media/<user>/<name>; "Fstab" for a /mnt mount.
        self.media.borrow().iter().any(|p| p == mount_point)
    }
    fn find_filesystem(&self, mount_point: &Path, done: Box<dyn FnOnce(Option<DriveFilesystem>)>) {
        self.lookups.set(self.lookups.get() + 1);
        let found = self.known.borrow().iter().find(|(p, _)| p == mount_point).map(|(_, fs)| fs.clone());
        glib::idle_add_local_once(move || done(found));
    }
    fn take_ownership(&self, filesystem: &DriveFilesystem, recursive: bool, done: Box<dyn FnOnce(Result<(), OwnershipError>)>) {
        self.calls.borrow_mut().push((filesystem.object_path.clone(), recursive));
        let result = self.result.borrow().clone().unwrap_or(Ok(()));
        if result.is_ok() {
            // What the chown achieves: the top folder becomes the user's and writable.
            let point = self.known.borrow().iter().find(|(_, fs)| fs == filesystem).map(|(p, _)| p.clone());
            if let Some(point) = point {
                self.owners.borrow_mut().retain(|(p, _)| *p != point);
                self.owners.borrow_mut().push((point.clone(), 1000));
                self.writable.borrow_mut().push(point);
            }
        }
        glib::idle_add_local_once(move || done(result));
    }
}

fn test_root_owned_linux_drive_is_taken_automatically(f: &mut Fixture) -> Outcome {
    let fake = Rc::new(FakeOwnership::default());
    let drives = [("Data", "ext4", false, 0), ("Mine", "ext4", false, 1000), ("System", "btrfs", false, 0), ("Stick", "vfat", false, 0),
                  ("Backup", "ext4", true, 0), ("Open", "btrfs", false, 0), ("Unknown", "xfs", false, 0), ("Busy", "ext4", false, 0),
                  ("Dismissed", "xfs", false, 0), ("Fstab", "ext4", false, 0)];
    for (id, (name, fs_type, read_only, uid)) in drives.into_iter().enumerate() {
        let point = f.root.join(name);
        std::fs::create_dir_all(point.join("inside")).unwrap();
        fake.mounts.borrow_mut().push(MountEntry::new(&point, fs_type, &format!("/dev/fake-{name}"), read_only).with_id(100 + id as u64));
        fake.owners.borrow_mut().push((point.clone(), uid));
        if name != "Fstab" {
            fake.media.borrow_mut().push(point.clone());
        }
        if name != "Unknown" {
            fake.known.borrow_mut().push((point, DriveFilesystem { object_path: format!("/org/freedesktop/UDisks2/block_devices/{name}"),
                                                                   label: String::new() }));
        }
    }
    // An installed system on a drive: root-owned on purpose.
    for dir in ["etc", "usr", "home"] {
        std::fs::create_dir_all(f.root.join("System").join(dir)).unwrap();
    }
    fake.writable.borrow_mut().push(f.root.join("Open"));
    *f.app.hooks.ownership.borrow_mut() = Some(fake.clone());
    let pane = f.pane();
    let go = |name: &str| {
        pane.navigate(&file(&f.root.join(name)), true, None);
        settle(0.1);
    };
    let call = |name: &str| (format!("/org/freedesktop/UDisks2/block_devices/{name}"), false);
    let no_button = |pane: &BrowserPane| tile::descendants(pane.ownership_bar.upcast_ref()).iter().all(|w| !w.is::<gtk::Button>());
    ensure!(no_button(&pane));
    // A root-owned ext4 drive: its top folder is taken (not recursively) and the folder reloads, no bar.
    let refreshes = pane.refresh_calls();
    go("Data");
    wait!(|| fake.calls.borrow().len() == 1 && pane.refresh_calls() > refreshes);
    ensure_eq!(fake.calls.borrow().clone(), vec![call("Data")]);
    ensure_eq!(fake.lookups.get(), 1);
    wait!(|| f.loaded());
    settle(0.2);
    ensure!(!pane.ownership_bar.is_visible());
    ensure!(f.names().contains(&"inside".to_string()));
    // Around the drive, and back, even if it were still root's: never again.
    let data = f.root.join("Data");
    fake.writable.borrow_mut().retain(|p| *p != data);
    fake.owners.borrow_mut().retain(|(p, _)| *p != data);
    fake.owners.borrow_mut().push((data, 0));
    for name in ["Data/inside", "Data", "source", "Data/inside", "Data"] {
        go(name);
    }
    pane.back();
    settle(0.1);
    pane.up();
    settle(0.2);
    ensure_eq!(fake.calls.borrow().len(), 1);
    ensure_eq!(fake.lookups.get(), 1);
    ensure!(!pane.ownership_bar.is_visible());
    // Another user's drive, an installed system, vfat, read-only, writable, outside any mount: not even looked up.
    for name in ["Mine", "Mine/inside", "System", "System/usr", "Stick", "Backup/inside", "Open", "Fstab", "Fstab/inside", "source"] {
        go(name);
        ensure!(!pane.ownership_bar.is_visible(), "bar shown for {name}");
    }
    ensure_eq!(fake.lookups.get(), 1);
    ensure_eq!(fake.calls.borrow().len(), 1);
    // A drive UDisks2 does not know: looked up once, nothing called.
    go("Unknown");
    go("Unknown/inside");
    go("Unknown");
    ensure_eq!(fake.lookups.get(), 2);
    ensure_eq!(fake.calls.borrow().len(), 1);
    ensure!(!pane.ownership_bar.is_visible());
    // A failure: the error in the bar, no button; it stays on the drive and goes when the pane leaves it.
    *fake.result.borrow_mut() = Some(Err(OwnershipError::Failed("Error changing ownership of /dev/fake-Busy: Device is busy".into())));
    go("Busy");
    wait!(|| pane.ownership_bar.is_visible());
    ensure_eq!(fake.calls.borrow().last().cloned(), Some(call("Busy")));
    ensure_eq!(pane.ownership_label.text().as_str(),
               "Could not take ownership of the drive: Error changing ownership of /dev/fake-Busy: Device is busy");
    ensure!(pane.ownership_bar.is_drawable());
    ensure!(no_button(&pane));
    go("Busy/inside");
    ensure!(pane.ownership_bar.is_visible());
    go("source");
    ensure!(!pane.ownership_bar.is_visible());
    go("Busy");
    ensure!(!pane.ownership_bar.is_visible());
    ensure_eq!(fake.calls.borrow().len(), 2);
    // A dismissed authorization: nothing shown, never asked again.
    *fake.result.borrow_mut() = Some(Err(OwnershipError::Cancelled));
    go("Dismissed");
    wait!(|| fake.calls.borrow().len() == 3);
    settle(0.2);
    ensure_eq!(fake.calls.borrow().last().cloned(), Some(call("Dismissed")));
    ensure!(!pane.ownership_bar.is_visible());
    for name in ["Dismissed/inside", "source", "Dismissed"] {
        go(name);
    }
    ensure_eq!(fake.calls.borrow().len(), 3);
    ensure!(!pane.ownership_bar.is_visible());
    // The same drive mounted again (a new mount ID): a new attempt.
    *fake.result.borrow_mut() = Some(Ok(()));
    {
        let mut mounts = fake.mounts.borrow_mut();
        let data = mounts.iter_mut().find(|m| m.mount_point == f.root.join("Data")).unwrap();
        data.mount_id = 200;
    }
    go("Data");
    wait!(|| fake.calls.borrow().len() == 4);
    ensure_eq!(fake.calls.borrow().last().cloned(), Some(call("Data")));
    settle(0.2);
    ensure!(!pane.ownership_bar.is_visible());
    Ok(())
}

// ---------------------------------------------------- issue #75: real pointer

fn test_folders_open_in_new_windows(f: &mut Fixture) -> Outcome {
    // Earlier checks may have left a window with a job behind.
    let before = f.browser_windows();
    let added = |f: &Fixture| -> Vec<FilesWindow> { f.browser_windows().into_iter().filter(|w| !before.contains(w)).collect() };
    std::fs::create_dir(f.source.join("Other")).map_err(|e| e.to_string())?;
    f.window.action("refresh");
    wait!(|| f.loaded() && f.names().len() == 4);
    f.select("Alpha.txt")?;
    ensure!(!f.window.lookup_action("open-new-window").is_enabled());
    f.select("Documents")?;
    let tile = f.tile("Documents").ok_or("no tile")?;
    f.right_click(&tile, false)?;
    ensure_eq!(f.menu_action("win.open-new-window").as_deref(), Some("Open in New Window"));
    f.popover().popdown();
    settle(0.1);
    let selection = f.pane().selection();
    selection.select_item(1, false);
    ensure_eq!(f.selected_names(), ["Documents", "Other"]);
    f.window.action("open-new-window");
    settle(0.3);
    println!("  windows before: {}, after: {}", before.len(), f.browser_windows().len());
    let mut opened: Vec<PathBuf> = added(f).iter().filter_map(|w| w.active_pane()?.current().path()).collect();
    opened.sort();
    ensure_eq!(opened, vec![f.source.join("Documents"), f.source.join("Other")]);
    ensure_eq!(f.window.pages().len(), 1);
    ensure_eq!(f.pane().current().path().unwrap(), f.source);
    // Never more windows than the limit at once.
    for window in added(f) {
        window.window.close();
    }
    for index in 0..12 {
        std::fs::create_dir(f.source.join(format!("many-{index:02}"))).map_err(|e| e.to_string())?;
    }
    std::fs::remove_file(f.source.join("Alpha.txt")).map_err(|e| e.to_string())?;
    std::fs::remove_file(f.source.join("Beta.txt")).map_err(|e| e.to_string())?;
    f.window.action("refresh");
    wait!(|| f.loaded() && f.names().len() == 14);
    f.window.action("select-all");
    f.window.action("open-new-window");
    settle(0.5);
    ensure_eq!(added(f).len(), 10);
    Ok(())
}

impl Fixture {
    /// A point of `widget` (fractions of its size) on the private output; the window is maximized there.
    fn point(&self, widget: &impl IsA<gtk::Widget>, fx: f64, fy: f64) -> Result<(f64, f64), String> {
        let bounds = widget.compute_bounds(&self.window.window).ok_or("widget has no bounds")?;
        ensure_point(bounds.width() > 0. && bounds.height() > 0.)?;
        Ok((bounds.x() as f64 + bounds.width() as f64 * fx, bounds.y() as f64 + bounds.height() as f64 * fy))
    }
}

fn ensure_point(good: bool) -> Outcome {
    if good { Ok(()) } else { Err("widget is not laid out".into()) }
}

fn real_pointer() -> Result<vptr::Pointer, String> {
    let monitor = gdk::Display::default().unwrap().monitors().item(0).and_downcast::<gdk::Monitor>().ok_or("no monitor")?;
    vptr::Pointer::new((monitor.geometry().width() as u32, monitor.geometry().height() as u32))
}

fn press_at(pointer: &mut vptr::Pointer, at: (f64, f64), code: u32) {
    pointer.move_to(at.0, at.1);
    settle(0.1);
    pointer.press(code, true);
    settle(0.03);
    pointer.press(code, false);
    settle(0.2);
}

const LEFT: u32 = 0x110;
const RIGHT: u32 = 0x111;
const MIDDLE: u32 = 0x112;
const SIDE: u32 = 0x113;
const EXTRA: u32 = 0x114;

/// Press at `from`, move to `to`, and let go there. `hovering` runs just before letting go.
fn real_drag(pointer: &mut vptr::Pointer, from: (f64, f64), to: (f64, f64), hovering: impl FnOnce() -> Outcome) -> Outcome {
    pointer.move_to(from.0, from.1);
    settle(0.2);
    pointer.button(true);
    settle(0.2);
    for step in 1..=4 {
        pointer.move_to(from.0 + 4.0 * step as f64, from.1 + 3.0 * step as f64);
        settle(0.04);
    }
    let start = (from.0 + 16.0, from.1 + 12.0);
    for step in 1..=20 {
        let t = step as f64 / 20.0;
        pointer.move_to(start.0 + (to.0 - start.0) * t, start.1 + (to.1 - start.1) * t);
        settle(0.02);
    }
    settle(0.3);
    let outcome = hovering();
    pointer.button(false);
    settle(0.5);
    outcome
}

/// A screenshot when TESSEL_FILES_UI_SHOT is set.
fn shoot(name: &str) {
    if let Some(shot) = std::env::var("TESSEL_FILES_UI_SHOT").ok().filter(|s| !s.is_empty()) {
        let _ = run("grim", &[&format!("{shot}.{name}.png")]);
    }
}

type Operation = (String, Vec<String>, Option<String>);

fn record_operations(f: &Fixture) -> Rc<RefCell<Vec<Operation>>> {
    let calls: Rc<RefCell<Vec<Operation>>> = Rc::default();
    let sink = calls.clone();
    *f.app.hooks.run_operation.borrow_mut() = Some(Rc::new(move |kind, files, destination| {
        let names = files.iter().filter_map(|f| f.basename()).map(|n| n.to_string_lossy().into_owned()).collect();
        sink.borrow_mut().push((kind.to_string(), names, destination.map(|d| d.uri().to_string())));
        Some(Rc::new(tessel_files_widgets::jobs::JobEntry::new(0, "Fake", None, None)))
    }));
    calls
}

fn dropping(widget: &impl IsA<gtk::Widget>) -> bool {
    widget.state_flags().contains(gtk::StateFlags::DROP_ACTIVE)
}

fn test_files_dropped_on_places_bookmarks_trash_and_breadcrumbs(f: &mut Fixture) -> Outcome {
    f.app.bookmarks().borrow().add(&uri(&f.target), "Target").map_err(|e| e.to_string())?;
    bridge_set(f, "search_saved", serde_json::json!([{"name": "Saved", "uri": uri(&f.root), "query": "x", "contents": false}]))?;
    f.window.refresh_sidebar();
    f.maximize()?;
    settle(0.3);
    let mut pointer = real_pointer()?;
    let calls = record_operations(f);
    let alpha = f.point(&f.tile("Alpha.txt").ok_or("no tile")?, 0.5, 0.4)?;
    let bookmark = sidebar_button(f, &uri(&f.target)).ok_or("no bookmark")?;
    let last = |calls: &Rc<RefCell<Vec<Operation>>>| calls.borrow().last().cloned();
    let names = vec!["Alpha.txt".to_string()];

    let over = f.point(&bookmark, 0.5, 0.5)?;
    real_drag(&mut pointer, alpha, over, || {
        shoot("drop-bookmark");
        ensure!(dropping(&bookmark), "no hover highlight");
        Ok(())
    })?;
    ensure!(!dropping(&bookmark));
    ensure_eq!(last(&calls), Some(("move".to_string(), names.clone(), Some(uri(&f.target)))));

    // Ctrl copies, as on a folder.
    let mut control = Command::new("wtype").args(["-M", "ctrl", "-s", "3000", "-m", "ctrl"]).spawn().map_err(|e| e.to_string())?;
    let dragged = real_drag(&mut pointer, alpha, over, || Ok(()));
    let _ = control.wait();
    dragged?;
    settle(0.2);
    ensure_eq!(last(&calls), Some(("copy".to_string(), names.clone(), Some(uri(&f.target)))));

    // Trash: trashed, whatever the keys, and never moved to trash:///.
    let trash = sidebar_button(f, "trash:///").ok_or("no Trash")?;
    let over_trash = f.point(&trash, 0.5, 0.5)?;
    real_drag(&mut pointer, alpha, over_trash, || {
        ensure!(dropping(&trash), "no hover highlight on Trash");
        Ok(())
    })?;
    ensure_eq!(last(&calls), Some(("trash".to_string(), names.clone(), None)));

    // Rows that cannot take files.
    let count = calls.borrow().len();
    let network = sidebar_button(f, "network:///").ok_or("no Network")?;
    let saved = tile::descendants(f.window.sidebar.upcast_ref()).into_iter().filter_map(|w| w.downcast::<gtk::Button>().ok())
        .find(|b| b.tooltip_text().as_deref() == Some("Saved")).ok_or("no saved search")?;
    for button in [&network, &saved] {
        let has_target = {
            let controllers = button.observe_controllers();
            (0..controllers.n_items()).any(|i| controllers.item(i).and_downcast::<gtk::DropTarget>().is_some())
        };
        ensure!(!has_target, "{:?} takes drops", button.tooltip_text());
    }
    let to = f.point(&network, 0.5, 0.5)?;
    real_drag(&mut pointer, alpha, to, || Ok(()))?;
    ensure_eq!(calls.borrow().len(), count);

    // Breadcrumbs: the parent takes it, the folder it already is in does nothing.
    let crumb = |location: &Path| tile::descendants(f.pane().breadcrumbs.upcast_ref()).into_iter().filter_map(|w| w.downcast::<gtk::Button>().ok())
        .find(|b| tile::location_uri(b) == Some(uri(location)));
    let parent = f.point(&crumb(&f.root).ok_or("no crumb")?, 0.5, 0.5)?;
    real_drag(&mut pointer, alpha, parent, || Ok(()))?;
    ensure_eq!(last(&calls), Some(("move".to_string(), names.clone(), Some(uri(&f.root)))));
    let count = calls.borrow().len();
    let here = f.point(&crumb(&f.source).ok_or("no crumb")?, 0.5, 0.5)?;
    real_drag(&mut pointer, alpha, here, || Ok(()))?;
    ensure_eq!(calls.borrow().len(), count);

    // For real: one file moved to the bookmark, one trashed.
    *f.app.hooks.run_operation.borrow_mut() = None;
    real_drag(&mut pointer, alpha, over, || Ok(()))?;
    wait!(|| f.target.join("Alpha.txt").is_file() && !f.source.join("Alpha.txt").exists());
    wait!(|| f.job_idle() && f.tile("Alpha.txt").is_none());
    settle(0.3);
    let beta = f.point(&f.tile("Beta.txt").ok_or("no tile")?, 0.5, 0.4)?;
    let bookmark = sidebar_button(f, "trash:///").ok_or("no Trash")?;
    let over_trash = f.point(&bookmark, 0.5, 0.5)?;
    real_drag(&mut pointer, beta, over_trash, || Ok(()))?;
    wait!(|| !f.source.join("Beta.txt").exists());
    ensure!(glib::user_data_dir().join("Trash/files/Beta.txt").is_file(), "not in the trash");
    Ok(())
}

fn bridge_set(f: &Fixture, key: &str, value: Value) -> Outcome {
    tessel_files::bridge::pset(&f.app.preferences(), key, value)
}

fn test_mouse_back_and_forward_buttons_navigate_the_pane_under_the_pointer(f: &mut Fixture) -> Outcome {
    f.maximize()?;
    let mut pointer = real_pointer()?;
    let documents = f.source.join("Documents");
    let at = |pane: &BrowserPane, path: &Path| pane.current().path().as_deref() == Some(path) && !pane.loading();
    for mode in ["icons", "compact", "details", "columns"] {
        f.window.action(mode);
        wait!(|| f.loaded());
        let pane = f.pane();
        pane.navigate(&file(&documents), true, None);
        wait!(|| at(&pane, &documents));
        settle(0.1);
        let over = f.point(pane.widget(), 0.6, 0.6)?;
        press_at(&mut pointer, over, SIDE);
        wait!(|| at(&pane, &f.source));
        press_at(&mut pointer, over, EXTRA);
        wait!(|| at(&pane, &documents));
        // Over an item as well.
        press_at(&mut pointer, over, SIDE);
        wait!(|| at(&pane, &f.source));
        settle(0.2);
        let item = f.point(&f.tile("Alpha.txt").ok_or("no tile")?, 0.5, 0.5)?;
        press_at(&mut pointer, item, EXTRA);
        wait!(|| at(&pane, &documents));
        press_at(&mut pointer, over, SIDE);
        wait!(|| at(&pane, &f.source));
    }
    // Split view: the pane under the pointer, not the active one.
    f.window.action("icons");
    wait!(|| f.loaded());
    f.window.action("split");
    let page = f.window.current_page().unwrap();
    let (left, right) = (page.left.clone(), page.right().ok_or("no split")?);
    wait!(|| !left.loading() && !right.loading());
    for pane in [&left, &right] {
        pane.navigate(&file(&documents), true, None);
    }
    wait!(|| at(&left, &documents) && at(&right, &documents));
    f.window.set_active_pane(&left);
    settle(0.2);
    let over = f.point(right.widget(), 0.5, 0.6)?;
    press_at(&mut pointer, over, SIDE);
    wait!(|| !at(&right, &documents) && !right.loading());
    ensure!(at(&left, &documents), "the other pane went back");
    ensure!(f.pane() == right);
    // Over the Places pane: the active pane.
    let places = f.point(&f.window.sidebar_scroll, 0.5, 0.3)?;
    press_at(&mut pointer, places, EXTRA);
    wait!(|| at(&right, &documents));
    ensure!(at(&left, &documents));
    Ok(())
}

fn test_ctrl_scroll_zooms_icons_only(f: &mut Fixture) -> Outcome {
    for index in 0..80 {
        write(&f.source.join(format!("file-{index:02}.txt")), "x");
    }
    f.window.action("refresh");
    wait!(|| f.loaded() && f.names().len() == 83);
    f.maximize()?;
    settle(0.3);
    let mut pointer = real_pointer()?;
    let pane = f.pane();
    let over = f.point(pane.widget(), 0.5, 0.5)?;
    pointer.move_to(over.0, over.1);
    settle(0.1);
    let size = || pane.option_int("icon_size", 64);
    let scroll = pane.views.visible_child().and_downcast::<gtk::ScrolledWindow>().ok_or("no scroll")?;
    // Plain scrolling scrolls.
    pointer.scroll(15., 1);
    settle(0.5);
    ensure_eq!(size(), 64);
    ensure!(scroll.vadjustment().value() > 0.);
    pointer.scroll(-15., -1);
    settle(0.5);
    let mut control = Command::new("wtype").args(["-M", "ctrl", "-s", "30000", "-m", "ctrl"]).spawn().map_err(|e| e.to_string())?;
    let result = (|| -> Outcome {
        settle(0.3);
        pointer.scroll(-15., -1);
        wait!(|| size() == 80 && f.loaded());
        pointer.scroll(-15., -1);
        wait!(|| size() == 96 && f.loaded());
        settle(0.2);
        shoot("zoomed");
        for expected in [80, 64, 48, 32] {
            pointer.scroll(15., 1);
            wait!(|| size() == expected && f.loaded());
        }
        // At the smallest size nothing is reloaded.
        let calls = pane.refresh_calls();
        pointer.scroll(15., 1);
        settle(0.2);
        ensure_eq!((size(), pane.refresh_calls()), (32, calls));
        // Touchpad: small movements add up to one step.
        for _ in 0..4 {
            pointer.scroll(-4., 0);
            settle(0.05);
        }
        ensure_eq!(size(), 32);
        for _ in 0..8 {
            pointer.scroll(-4., 0);
            settle(0.05);
        }
        wait!(|| size() == 48 && f.loaded());
        ensure_eq!(scroll.vadjustment().value(), 0.);
        // Lists have one icon size: nothing changes.
        for mode in ["compact", "details", "columns"] {
            f.window.action(mode);
            wait!(|| f.loaded());
            settle(0.1);
            let calls = pane.refresh_calls();
            pointer.scroll(-15., -1);
            settle(0.2);
            ensure!((size(), pane.refresh_calls()) == (48, calls), "{mode}");
        }
        Ok(())
    })();
    let _ = control.kill();
    let _ = control.wait();
    let _ = run("wtype", &["-m", "ctrl"]);
    settle(0.2);
    result
}

fn test_blank_space_between_icons_belongs_to_the_folder(f: &mut Fixture) -> Outcome {
    std::fs::create_dir(f.source.join("Pictures")).map_err(|e| e.to_string())?;
    write(&f.source.join("a very long file name that needs two lines.txt"), "x");
    for index in 0..30 {
        write(&f.source.join(format!("zz-{index}.txt")), "x");
    }
    f.window.action("refresh");
    wait!(|| f.loaded() && f.names().len() == 35);
    f.window.action("information"); // six columns
    f.maximize()?;
    settle(0.5);
    let pane = f.pane();
    let mut pointer = real_pointer()?;
    let bounds = |name: &str| -> Result<(f64, f64, f64, f64), String> {
        let cell = f.tile(name).and_then(|t| t.parent()).ok_or(format!("no tile {name}"))?;
        let b = cell.compute_bounds(&f.window.window).ok_or("no bounds")?;
        Ok((b.x() as f64, b.y() as f64, b.width() as f64, b.height() as f64))
    };
    for name in ["Documents", "Pictures", "a very long file name that needs two lines.txt", "Alpha.txt", "Beta.txt", "zz-0.txt"] {
        println!("  {name}: {:?}", bounds(name)?);
    }
    let first_row = f.names().iter().filter(|n| bounds(n).ok().map(|b| b.1) == bounds("Documents").ok().map(|b| b.1)).count();
    println!("  columns: {first_row}");
    let center = |name: &str| bounds(name).map(|b| (b.0 + b.2 / 2., b.1 + 30.));
    f.window.action("select-all");
    settle(0.3);
    shoot("selected");
    pane.selection().unselect_all();
    f.select("Alpha.txt")?;
    settle(0.2);
    shoot("one-selected");
    // 12 px from the edge of Alpha's cell, next to its icon.
    let (alpha, beta) = (center("Alpha.txt")?, center("Beta.txt")?);
    ensure_eq!(alpha.1, beta.1);
    let blank = (alpha.0 + (beta.0 - alpha.0) / 2. - 12., alpha.1);
    press_at(&mut pointer, blank, RIGHT);
    wait!(|| f.popover_visible());
    ensure!(f.menu_action("win.new-folder").is_some(), "the menu of the item, not of the folder");
    ensure!(pane.selected().is_empty());
    f.popover().popdown();
    settle(0.3);
    // A click there clears the selection; Ctrl keeps it.
    f.select("Alpha.txt")?;
    press_at(&mut pointer, blank, LEFT);
    ensure_eq!(f.selected_names(), Vec::<String>::new());
    // A press there starts a rubberband.
    real_drag(&mut pointer, blank, (beta.0 + 10., beta.1 + 10.), || {
        shoot("rubberband");
        Ok(())
    })?;
    ensure!(f.selected_names().contains(&"Beta.txt".to_string()), "{:?}", f.selected_names());
    // The icon and the name are the item.
    press_at(&mut pointer, alpha, LEFT);
    ensure_eq!(f.selected_names(), ["Alpha.txt"]);
    let label = f.tile("Beta.txt").and_then(|t| t.label()).ok_or("no label")?;
    let on_label = f.point(&label, 0.5, 0.5)?;
    press_at(&mut pointer, on_label, RIGHT);
    wait!(|| f.popover_visible());
    ensure_eq!(f.selected_names(), ["Beta.txt"]);
    ensure!(f.menu_action("win.rename").is_some());
    f.popover().popdown();
    settle(0.3);
    // Every pixel of the highlight is the item's, up to its edge.
    let (x, y, _, _) = bounds("Beta.txt")?;
    pane.selection().unselect_all();
    press_at(&mut pointer, (x + 2., y + 20.), RIGHT);
    wait!(|| f.popover_visible());
    ensure_eq!(f.selected_names(), ["Beta.txt"]);
    f.popover().popdown();
    settle(0.3);
    // Keyboard: arrows still walk the grid.
    press_at(&mut pointer, alpha, LEFT);
    f.key("Right")?;
    ensure_eq!(f.selected_names(), ["Beta.txt"]);
    // Drag an item onto a folder; middle click and double click on it.
    let calls = record_operations(f);
    let documents = center("Documents")?;
    real_drag(&mut pointer, alpha, documents, || {
        shoot("drop-folder");
        Ok(())
    })?;
    ensure_eq!(calls.borrow().last().cloned(), Some(("move".to_string(), vec!["Alpha.txt".to_string()], Some(uri(&f.source.join("Documents"))))));
    press_at(&mut pointer, documents, MIDDLE);
    wait!(|| f.window.pages().len() == 2);
    f.window.close_tab(None);
    settle(0.3);
    wait!(|| f.loaded());
    let documents = center("Documents")?;
    // Peek over a folder.
    pointer.move_to(documents.0, documents.1);
    wait!(|| f.pane().peek_popover().is_some());
    pointer.move_to(documents.0, documents.1);
    for _ in 0..2 {
        pointer.press(LEFT, true);
        pointer.press(LEFT, false);
        settle(0.05);
    }
    wait!(|| f.pane().current().path().as_deref() == Some(f.source.join("Documents").as_path()));
    Ok(())
}
