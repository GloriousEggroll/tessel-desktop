//! The printer manager, Add Printer, password dialog and tray popup driven
//! through their real widgets on `FakeBackend`. Runs only inside the private
//! nested headless tessel-wc of tests/run_headless.sh (own XDG_RUNTIME_DIR,
//! D-Bus, HOME and XDG dirs); under plain `cargo test` it skips itself. No
//! CUPS server is ever contacted: every backend here is a FakeBackend.
//!
//! `PRINTERS_SCREENSHOTS=<dir>` (optional) also saves one screenshot per main
//! view with `grim` inside the nested compositor (`PRINTERS_SCREENSHOT_TAG`
//! is appended to the file names, e.g. `light` / `dark`).

use gtk::prelude::*;
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tessel_printers::app::{Hooks, PrintersApp};
use tessel_printers::backend::*;
use tessel_printers::options::PrinterOptions;
use tessel_printers::settings::{self, TrayIcon};
use tessel_printers::testing::FakeBackend;
use tessel_printers::ui::{auth, Manager, Options};

// ------------------------------------------------------------------ helpers

fn settle(seconds: f64) {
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

fn wait_for(timeout: f64, mut condition: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + Duration::from_secs_f64(timeout);
    while Instant::now() < end {
        if condition() {
            return true;
        }
        settle(0.02);
    }
    condition()
}

fn wait(condition: impl FnMut() -> bool) -> bool { wait_for(5.0, condition) }

macro_rules! check {
    ($cond:expr) => { if !$cond { panic!("check failed: {}", stringify!($cond)); } };
    ($cond:expr, $($msg:tt)+) => { if !$cond { panic!("check failed: {}: {}", stringify!($cond), format!($($msg)+)); } };
}

fn descendants(widget: &gtk::Widget) -> Vec<gtk::Widget> {
    let mut out = Vec::new();
    let mut child = widget.first_child();
    while let Some(current) = child {
        out.push(current.clone());
        out.extend(descendants(&current));
        child = current.next_sibling();
    }
    out
}

/// Every label text, tooltip and window title of every toplevel.
fn visible_texts() -> Vec<String> {
    let toplevels = gtk::Window::toplevels();
    let mut out = Vec::new();
    for window in (0..toplevels.n_items()).filter_map(|i| toplevels.item(i).and_downcast::<gtk::Window>()) {
        out.extend(window.title().map(|t| t.to_string()));
        for widget in descendants(window.upcast_ref()) {
            out.extend(widget.tooltip_text().map(|t| t.to_string()));
            if let Some(label) = widget.downcast_ref::<gtk::Label>() {
                out.push(label.text().to_string());
            }
        }
    }
    out
}

fn has_call(fake: &FakeBackend, call: &str) -> bool { fake.calls().iter().any(|c| c == call) }

fn row_named(manager: &Manager, name: &str) -> tessel_printers::ui::manager::PrinterRow {
    manager.printer_rows.borrow().iter().find(|r| r.name == name).cloned().unwrap_or_else(|| panic!("no row {name}"))
}

fn select(manager: &Manager, name: &str) {
    let row = row_named(manager, name).row;
    manager.printer_list.select_row(Some(&row));
    settle(0.05);
    check!(manager.selected().as_deref() == Some(name));
}

fn job_row(manager: &Manager, id: i32) -> Option<tessel_printers::ui::manager::JobRow> {
    manager.queue.rows.borrow().iter().find(|r| r.job.id == id).cloned()
}

fn root() -> PathBuf { PathBuf::from(std::env::var("PRINTERS_TEST_ROOT").expect("PRINTERS_TEST_ROOT")) }

fn settings_path(name: &str) -> PathBuf { root().join(format!("settings-{name}/printers/settings.json")) }

/// A manager window on `backend`, shown and loaded.
fn manager_on(backend: Arc<dyn PrintBackend>, settings: &str) -> Rc<Manager> {
    let manager = Manager::new(Options { backend, settings_path: settings_path(settings), application: None });
    let window = manager.window.clone().unwrap();
    window.set_default_size(900, 1000);
    window.present();
    check!(wait(|| manager.store.loaded()), "first poll");
    settle(0.05);
    manager
}

fn close(manager: &Rc<Manager>) {
    if let Some(window) = &manager.window {
        window.close();
    }
    settle(0.05);
    check!(manager.closed());
}

/// Scroll the window holding `widget` so it is at the top (0), or to the end (1) / start (-1).
fn scroll_to(widget: &impl IsA<gtk::Widget>, at: f64) {
    let mut parent = widget.parent();
    while let Some(current) = parent.clone() {
        if let Some(scroll) = current.downcast_ref::<gtk::ScrolledWindow>() {
            let adjustment = scroll.vadjustment();
            let target = if at < 0.0 {
                0.0
            } else if at > 0.0 {
                adjustment.upper() - adjustment.page_size()
            } else {
                widget.compute_point(scroll, &gtk::graphene::Point::new(0.0, 0.0)).map(|p| p.y() as f64 + adjustment.value() - 8.0)
                    .unwrap_or(0.0)
            };
            adjustment.set_value(target.max(0.0));
            settle(0.1);
            return;
        }
        parent = current.parent();
    }
}

fn screenshot(name: &str) {
    let Some(directory) = std::env::var_os("PRINTERS_SCREENSHOTS") else { return };
    let tag = std::env::var("PRINTERS_SCREENSHOT_TAG").unwrap_or_default();
    let path = PathBuf::from(directory).join(format!("{name}{}{tag}.png", if tag.is_empty() { "" } else { "-" }));
    settle(0.6);
    let status = std::process::Command::new("grim").arg(&path).status();
    println!("     screenshot {} ({status:?})", path.display());
}

/// A FakeBackend whose calls first pass through `hook(method)` on the
/// worker thread (password prompts, blocking discovery).
struct Hooked {
    fake: Arc<FakeBackend>,
    hook: Box<dyn Fn(&str) -> Result<(), PrintError> + Send + Sync>,
}

impl PrintBackend for Hooked {
    fn server_available(&self) -> bool { self.fake.server_available() }
    fn printers(&self) -> Result<Vec<Printer>, PrintError> { (self.hook)("printers")?; self.fake.printers() }
    fn jobs(&self, which: WhichJobs, only_mine: bool) -> Result<Vec<Job>, PrintError> { (self.hook)("jobs")?; self.fake.jobs(which, only_mine) }
    fn cancel_job(&self, id: i32) -> Result<(), PrintError> { (self.hook)("cancel_job")?; self.fake.cancel_job(id) }
    fn hold_job(&self, id: i32) -> Result<(), PrintError> { (self.hook)("hold_job")?; self.fake.hold_job(id) }
    fn release_job(&self, id: i32) -> Result<(), PrintError> { (self.hook)("release_job")?; self.fake.release_job(id) }
    fn restart_job(&self, id: i32) -> Result<(), PrintError> { (self.hook)("restart_job")?; self.fake.restart_job(id) }
    fn move_job(&self, id: i32, printer: &str) -> Result<(), PrintError> { (self.hook)("move_job")?; self.fake.move_job(id, printer) }
    fn cancel_all_jobs(&self, printer: &str) -> Result<(), PrintError> { (self.hook)("cancel_all_jobs")?; self.fake.cancel_all_jobs(printer) }
    fn pause_printer(&self, name: &str) -> Result<(), PrintError> { (self.hook)("pause_printer")?; self.fake.pause_printer(name) }
    fn resume_printer(&self, name: &str) -> Result<(), PrintError> { (self.hook)("resume_printer")?; self.fake.resume_printer(name) }
    fn set_accepting(&self, name: &str, accepting: bool) -> Result<(), PrintError> { (self.hook)("set_accepting")?; self.fake.set_accepting(name, accepting) }
    fn set_default(&self, name: &str) -> Result<(), PrintError> { (self.hook)("set_default")?; self.fake.set_default(name) }
    fn set_shared(&self, name: &str, shared: bool) -> Result<(), PrintError> { (self.hook)("set_shared")?; self.fake.set_shared(name, shared) }
    fn set_details(&self, name: &str, description: &str, location: &str) -> Result<(), PrintError> {
        (self.hook)("set_details")?; self.fake.set_details(name, description, location)
    }
    fn delete_printer(&self, name: &str) -> Result<(), PrintError> { (self.hook)("delete_printer")?; self.fake.delete_printer(name) }
    fn add_printer(&self, request: &AddPrinter) -> Result<(), PrintError> { (self.hook)("add_printer")?; self.fake.add_printer(request) }
    fn devices(&self) -> Result<Vec<Device>, PrintError> { (self.hook)("devices")?; self.fake.devices() }
    fn drivers(&self, filter: &str) -> Result<Vec<Driver>, PrintError> { (self.hook)("drivers")?; self.fake.drivers(filter) }
    fn options(&self, name: &str) -> Result<PrinterOptions, PrintError> { (self.hook)("options")?; self.fake.options(name) }
    fn set_default_options(&self, name: &str, options: &[(String, String)]) -> Result<(), PrintError> {
        (self.hook)("set_default_options")?; self.fake.set_default_options(name, options)
    }
    fn print_test_page(&self, name: &str) -> Result<i32, PrintError> { (self.hook)("print_test_page")?; self.fake.print_test_page(name) }
}

fn demo() -> Arc<FakeBackend> { tessel_printers::demo::demo_backend() }

// -------------------------------------------------------------------- tests

fn test_printers_list_states_default_jobs_and_supplies() {
    let fake = demo();
    let manager = manager_on(fake.clone(), "list");
    check!(manager.stack.visible_child_name().as_deref() == Some("main"));
    let names: Vec<String> = manager.printer_rows.borrow().iter().map(|r| r.name.clone()).collect();
    check!(names == ["Office_LaserJet", "Photo", "Labels"], "{names:?}");
    let office = row_named(&manager, "Office_LaserJet");
    check!(office.title.text() == "Office LaserJet");
    check!(office.badge.is_visible() && office.badge.text() == "Default");
    check!(office.state.text() == "Printing “Quarterly report.pdf”", "{}", office.state.text());
    check!(office.count.text() == "2 jobs", "{}", office.count.text());
    check!(office.supplies.len() == 1 && office.supplies[0].value() == 62.0);
    check!(office.supplies[0].tooltip_text().as_deref() == Some("Black Toner: 62 %"));
    let photo = row_named(&manager, "Photo");
    check!(!photo.badge.is_visible() && photo.state.text() == "Ready" && photo.count.text() == "1 job");
    check!(photo.supplies.len() == 4);
    let labels = row_named(&manager, "Labels");
    check!(labels.state.text() == "Out of paper", "{}", labels.state.text());
    check!(labels.state.has_css_class("pr-attention"));
    check!(labels.count.text().is_empty());
    // The default printer is selected and its details are shown.
    check!(manager.selected().as_deref() == Some("Office_LaserJet"));
    check!(manager.details.root.is_visible() && manager.details.title.text() == "Office LaserJet");
    check!(manager.details.subtitle.text() == "HP LaserJet Pro M404n · Second floor");
    check!(!manager.details.make_default.is_visible(), "already the default");
    check!(manager.details.pause.label().as_deref() == Some("Pause"));
    check!(manager.details.queue_value.text() == "Office_LaserJet");
    check!(manager.details.connection_value.text() == "ipp://laserjet.local/ipp/print");
    check!(wait(|| manager.details.options_box.is_visible()));
    screenshot("manager");
    scroll_to(&manager.details.root, 0.0);
    screenshot("manager-details");
    scroll_to(&manager.details.root, 1.0);
    screenshot("manager-queue");
    scroll_to(&manager.details.root, -1.0);
    select(&manager, "Labels");
    check!(manager.details.pause.label().as_deref() == Some("Resume"));
    check!(manager.details.connection_value.text() == "smb://bob:•••@fileserver/labels");
    check!(!visible_texts().iter().any(|t| t.contains("hunter2")), "a device password is shown");
    check!(wait(|| !manager.details.options_box.is_visible()), "no options for a raw queue");
    // The queue shows every active job, oldest first.
    let ids: Vec<i32> = manager.queue.rows.borrow().iter().map(|r| r.job.id).collect();
    check!(ids == [1, 2, 3], "{ids:?}");
    close(&manager);
}

fn test_printer_actions_reach_the_backend_and_update_the_view() {
    let fake = demo();
    let manager = manager_on(fake.clone(), "actions");
    select(&manager, "Photo");
    check!(manager.details.make_default.is_visible());
    manager.details.make_default.emit_clicked();
    check!(wait(|| row_named(&manager, "Photo").badge.is_visible()), "default badge moves");
    check!(has_call(&fake, "set_default Photo"));
    check!(!row_named(&manager, "Office_LaserJet").badge.is_visible());
    check!(wait(|| !manager.details.make_default.is_visible()));
    manager.details.pause.emit_clicked();
    check!(wait(|| row_named(&manager, "Photo").state.text() == "Paused"));
    check!(has_call(&fake, "pause_printer Photo"));
    check!(manager.details.pause.label().as_deref() == Some("Resume"));
    manager.details.pause.emit_clicked();
    check!(wait(|| row_named(&manager, "Photo").state.text() == "Ready"));
    check!(has_call(&fake, "resume_printer Photo"));
    manager.details.accepting.set_active(false);
    check!(wait(|| row_named(&manager, "Photo").state.text() == "Ready · Not accepting jobs"));
    check!(has_call(&fake, "set_accepting Photo false"));
    check!(!manager.details.test_page.is_sensitive(), "a refusing queue takes no test page");
    manager.details.accepting.set_active(true);
    check!(wait(|| has_call(&fake, "set_accepting Photo true")));
    check!(wait(|| manager.details.test_page.is_sensitive()));
    manager.details.shared.set_active(true);
    check!(wait(|| has_call(&fake, "set_shared Photo true")));
    check!(wait(|| fake.printers().unwrap().iter().any(|p| p.name == "Photo" && p.shared)));
    let before = fake.jobs(WhichJobs::Active, false).unwrap().len();
    manager.details.test_page.emit_clicked();
    check!(wait(|| manager.message().as_deref() == Some("A test page was sent to Photo Printer.")), "{:?}", manager.message());
    check!(has_call(&fake, "print_test_page Photo"));
    check!(wait(|| manager.queue.rows.borrow().len() == before + 1));
    check!(manager.queue.rows.borrow().iter().any(|r| r.title.text() == "Test Page"));
    // Nothing ran on the main thread: every call went through the store.
    check!(!manager.store.busy());
    close(&manager);
}

fn test_remove_asks_for_confirmation() {
    let fake = demo();
    let manager = manager_on(fake.clone(), "remove");
    select(&manager, "Photo");
    manager.details.remove.emit_clicked();
    let confirm = manager.confirm.borrow().clone().expect("confirmation dialog");
    check!(wait(|| confirm.window.is_visible()));
    check!(confirm.message.text().contains("“Photo Printer”"), "{}", confirm.message.text());
    check!(confirm.window.is_modal() && confirm.window.transient_for() == manager.window);
    confirm.cancel.emit_clicked();
    settle(0.2);
    check!(!fake.calls().iter().any(|c| c.starts_with("delete_printer")));
    check!(manager.printer_rows.borrow().len() == 3);
    manager.details.remove.emit_clicked();
    let confirm = manager.confirm.borrow().clone().expect("confirmation dialog");
    confirm.accept.emit_clicked();
    check!(wait(|| manager.printer_rows.borrow().len() == 2));
    check!(has_call(&fake, "delete_printer Photo"));
    check!(manager.selected().as_deref() == Some("Office_LaserJet"), "selection falls back to the default");
    check!(manager.confirm.borrow().is_none());
    close(&manager);
}

fn test_details_are_applied_explicitly() {
    let fake = demo();
    let manager = manager_on(fake.clone(), "details");
    select(&manager, "Photo");
    let d = &manager.details;
    check!(d.description.text() == "Photo Printer" && d.location.text().is_empty());
    check!(!d.apply.is_sensitive());
    d.description.set_text("Front desk photo");
    d.location.set_text("Reception");
    check!(d.apply.is_sensitive());
    // A poll while editing keeps what was typed.
    let polls = manager.store.polls();
    manager.store.refresh();
    check!(wait(|| manager.store.polls() > polls));
    settle(0.3);
    check!(d.description.text() == "Front desk photo" && d.location.text() == "Reception");
    check!(!fake.calls().iter().any(|c| c.starts_with("set_details")), "nothing is applied before Apply");
    d.apply.emit_clicked();
    check!(wait(|| row_named(&manager, "Photo").title.text() == "Front desk photo"));
    check!(has_call(&fake, "set_details Photo \"Front desk photo\" \"Reception\""), "{:?}", fake.calls());
    check!(wait(|| !d.apply.is_sensitive()));
    check!(d.subtitle.text() == "Epson ET-2720 Series · Reception");
    close(&manager);
}

fn test_default_option_dropdowns_set_printer_defaults() {
    let fake = demo();
    let manager = manager_on(fake.clone(), "options");
    let d = &manager.details;
    check!(wait(|| d.options_box.is_visible()), "options are loaded on a worker");
    let rows: Vec<String> = d.option_rows.borrow().iter().map(|r| r.0.clone()).collect();
    check!(rows == ["media", "sides", "print-color-mode", "print-quality"], "{rows:?}");
    let media = d.option_rows.borrow()[0].clone();
    check!(media.1.selected() == 1, "A4 is the default");
    let model = media.1.model().and_downcast::<gtk::StringList>().unwrap();
    check!(model.string(0).as_deref() == Some("Letter") && model.string(1).as_deref() == Some("A4"));
    let sides = d.option_rows.borrow()[1].1.clone();
    sides.set_selected(1);
    check!(wait(|| has_call(&fake, "set_default_options Office_LaserJet sides=two-sided-long-edge")), "{:?}", fake.calls());
    check!(wait(|| fake.options("Office_LaserJet").unwrap().sides.default.as_deref() == Some("two-sided-long-edge")));
    // A refused change shows the error and the drop-down goes back.
    fake.fail("set_default_options", PrintError::NotPossible("printer is busy".into()));
    let quality = d.option_rows.borrow()[3].1.clone();
    check!(quality.selected() == 1);
    quality.set_selected(2);
    check!(wait(|| manager.message().as_deref() == Some("This cannot be done right now: printer is busy")), "{:?}", manager.message());
    check!(wait(|| d.option_rows.borrow()[3].1.selected() == 1), "reverted to the printer's default");
    fake.clear_failures();
    close(&manager);
}

fn test_queue_actions_views_and_cancel_all() {
    let fake = demo();
    let manager = manager_on(fake.clone(), "queue");
    let q = &manager.queue;
    // Job 2 is waiting: hold it, release it, move it.
    let pending = job_row(&manager, 2).unwrap();
    check!(pending.hold.is_some() && pending.release.is_none() && pending.cancel.is_some());
    check!(pending.move_targets.iter().map(|t| t.0.as_str()).collect::<Vec<_>>() == ["Photo", "Labels"]);
    pending.hold.unwrap().emit_clicked();
    check!(wait(|| job_row(&manager, 2).is_some_and(|r| r.release.is_some())));
    check!(has_call(&fake, "hold_job 2"));
    check!(job_row(&manager, 2).unwrap().state.text() == "On hold");
    job_row(&manager, 2).unwrap().release.unwrap().emit_clicked();
    check!(wait(|| job_row(&manager, 2).is_some_and(|r| r.hold.is_some())));
    check!(has_call(&fake, "release_job 2"));
    let photo_target = job_row(&manager, 2).unwrap().move_targets.into_iter().find(|t| t.0 == "Photo").unwrap().1;
    photo_target.emit_clicked();
    check!(wait(|| job_row(&manager, 2).is_some_and(|r| r.job.printer == "Photo")));
    check!(has_call(&fake, "move_job 2 Photo"));
    check!(job_row(&manager, 2).unwrap().detail.text().starts_with("Photo Printer · "));
    // Cancel the printing job.
    job_row(&manager, 1).unwrap().cancel.unwrap().emit_clicked();
    check!(wait(|| job_row(&manager, 1).is_none()));
    check!(has_call(&fake, "cancel_job 1"));
    // Completed view: finished jobs with Print Again.
    q.completed_toggle.set_active(true);
    check!(wait(|| job_row(&manager, 4).is_some()), "completed jobs are fetched");
    let done = job_row(&manager, 4).unwrap();
    check!(done.title.text() == "Invitation.odt" && done.state.text() == "Completed");
    check!(done.reprint.is_some() && done.cancel.is_none() && done.hold.is_none());
    check!(job_row(&manager, 1).is_some_and(|r| r.state.text() == "Cancelled"));
    done.reprint.unwrap().emit_clicked();
    check!(wait(|| has_call(&fake, "restart_job 4")));
    check!(wait(|| job_row(&manager, 4).is_none()), "reprinted job left the completed list");
    q.active_toggle.set_active(true);
    check!(wait(|| job_row(&manager, 4).is_some_and(|r| r.job.state == JobState::Pending)));
    // Filter to one printer and cancel everything there.
    check!(!q.cancel_all.is_visible());
    manager.set_queue_filter(Some("Photo"));
    check!(wait(|| manager.queue.rows.borrow().iter().all(|r| r.job.printer == "Photo")));
    check!(manager.queue.rows.borrow().len() == 3, "{}", manager.queue.rows.borrow().len());
    check!(q.cancel_all.is_visible());
    q.cancel_all.emit_clicked();
    check!(wait(|| q.empty.is_visible() && q.empty.text() == "No print jobs."));
    check!(has_call(&fake, "cancel_all_jobs Photo"));
    check!(!q.cancel_all.is_visible() && !q.list.is_visible());
    manager.set_queue_filter(None);
    check!(wait(|| manager.queue.rows.borrow().is_empty() && q.empty.is_visible()), "every remaining job was on Photo");
    close(&manager);
}

/// Discovery that blocks until the test releases it (CUPS-Get-Devices is slow).
fn gated(fake: Arc<FakeBackend>) -> (Arc<dyn PrintBackend>, Arc<Mutex<bool>>) {
    let open = Arc::new(Mutex::new(false));
    let gate = open.clone();
    let backend = Hooked { fake, hook: Box::new(move |method| {
        if method == "devices" {
            while !*gate.lock().unwrap() {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        Ok(())
    }) };
    (Arc::new(backend), open)
}

fn test_add_printer_driverless_driver_and_address() {
    let fake = demo();
    let (backend, open) = gated(fake.clone());
    let manager = manager_on(backend, "add");
    let dialog = manager.open_add();
    let a = dialog.0.clone();
    check!(wait(|| a.window.is_visible()));
    check!(a.window.is_modal() && a.window.transient_for() == manager.window);
    check!(dialog.searching() && a.search_status.text() == "Searching for printers…");
    check!(a.search_spinner.is_spinning() && !a.next.is_sensitive());
    // The main loop keeps running while discovery blocks a worker.
    let polls = manager.store.polls();
    manager.store.refresh();
    check!(wait(|| manager.store.polls() > polls));
    settle(0.2);
    check!(dialog.searching());
    *open.lock().unwrap() = true;
    check!(wait(|| !dialog.searching()));
    let uris: Vec<String> = dialog.device_rows().iter().map(|(_, d)| d.uri.clone()).collect();
    check!(uris == ["ipps://brother.local:443/ipp/print", "socket://192.168.1.40", "usb://Canon/PIXMA%20TS5050?serial=1"],
           "network first, generic entries hidden: {uris:?}");
    check!(a.search_status.text() == "Choose a printer.");
    screenshot("add-devices");
    // Driverless network printer.
    a.device_list.select_row(Some(&dialog.device_rows()[0].0));
    check!(a.next.is_sensitive());
    a.next.emit_clicked();
    check!(dialog.step() == "setup");
    check!(a.name.text() == "Brother_HL-L2350DW_series", "{}", a.name.text());
    check!(a.description.text() == "Brother HL-L2350DW");
    check!(a.driverless.is_visible() && a.driverless.is_active() && !a.driver_box.is_visible());
    check!(a.add.is_sensitive());
    a.name.set_text("bad name");
    check!(a.name_error.is_visible() && a.name_error.text().contains("may not contain spaces"), "{}", a.name_error.text());
    check!(!a.add.is_sensitive());
    a.name.set_text("office_laserjet");
    check!(a.name_error.text() == "A printer with this name already exists.", "{}", a.name_error.text());
    check!(!a.add.is_sensitive());
    a.name.set_text("");
    check!(!a.add.is_sensitive());
    a.name.set_text("Brother");
    check!(!a.name_error.is_visible() && a.add.is_sensitive());
    screenshot("add-setup");
    fake.fail_once("add_printer", PrintError::NotAuthorized);
    a.add.emit_clicked();
    check!(wait(|| a.error.is_visible()), "a refused add stays in the dialog");
    check!(a.error.text().starts_with("You are not allowed"), "{}", a.error.text());
    check!(!dialog.closed() && !dialog.adding());
    a.add.emit_clicked();
    check!(wait(|| dialog.closed()));
    check!(wait(|| manager.selected().as_deref() == Some("Brother")), "the new printer is selected: {:?}", manager.selected());
    check!(manager.details.title.text() == "Brother HL-L2350DW");
    let brother = fake.printers().unwrap().into_iter().find(|p| p.name == "Brother").unwrap();
    check!(brother.make_model == "IPP Everywhere" && brother.device_uri == "ipps://brother.local:443/ipp/print");
    check!(manager.message().as_deref() == Some("Brother was added."));

    // USB printer: driver list with the best match preselected.
    let dialog = manager.open_add();
    let a = dialog.0.clone();
    check!(wait(|| !dialog.searching() && dialog.device_rows().len() == 3));
    let canon = dialog.device_rows().into_iter().find(|(_, d)| d.uri.starts_with("usb:")).unwrap().0;
    a.device_list.select_row(Some(&canon));
    a.next.emit_clicked();
    check!(!a.driverless.is_visible() && a.choose_driver.is_active() && a.driver_box.is_visible());
    check!(wait(|| !dialog.drivers_loading() && !dialog.driver_rows().is_empty()));
    check!(has_call(&fake, "drivers Canon PIXMA TS5050"), "{:?}", fake.calls());
    check!(dialog.selected_driver().map(|d| d.ppd_name).as_deref() == Some("canon-ts5000.ppd"));
    check!(a.driver_status.text() == "The best match is selected.");
    a.driver_search.set_text("generic");
    settle(0.4);
    let shown: Vec<String> = dialog.driver_rows().iter().filter(|(r, _)| r.is_child_visible()).map(|(_, d)| d.make_model.clone()).collect();
    check!(shown == ["Canon IJ Generic"], "{shown:?}");
    a.driver_search.set_text("");
    a.show_all_drivers.emit_clicked();
    check!(wait(|| !dialog.drivers_loading() && dialog.driver_rows().len() == 4));
    check!(has_call(&fake, "drivers"));
    a.name.set_text("Canon");
    a.add.emit_clicked();
    check!(wait(|| dialog.closed()));
    check!(wait(|| manager.selected().as_deref() == Some("Canon")));
    check!(fake.printers().unwrap().iter().any(|p| p.name == "Canon" && p.make_model == "Canon PIXMA TS5050"));

    // A typed address, sent unchanged.
    let dialog = manager.open_add();
    let a = dialog.0.clone();
    check!(wait(|| !dialog.searching()));
    a.device_list.select_row(Some(&a.manual_row));
    check!(a.manual_revealer.reveals_child());
    a.manual_entry.set_text("ftp://printer");
    check!(!a.next.is_sensitive() && a.manual_error.is_visible());
    a.manual_entry.set_text("socket://10.0.0.9");
    check!(a.next.is_sensitive() && !a.manual_error.is_visible());
    a.next.emit_clicked();
    check!(a.name.text() == "10.0.0.9", "{}", a.name.text());
    check!(!a.driverless.is_visible());
    a.raw.set_active(true);
    check!(!a.driver_box.is_visible() && a.add.is_sensitive());
    a.name.set_text("Lab");
    a.add.emit_clicked();
    check!(wait(|| dialog.closed()));
    check!(wait(|| fake.printers().unwrap().iter().any(|p| p.name == "Lab" && p.device_uri == "socket://10.0.0.9"
                                                           && p.make_model == "Local Raw Printer")));

    // Cancel after choosing a device: nothing is added.
    let count = fake.printers().unwrap().len();
    fake.clear_calls();
    let dialog = manager.open_add();
    let a = dialog.0.clone();
    check!(wait(|| !dialog.searching()));
    a.device_list.select_row(Some(&dialog.device_rows()[1].0));
    a.next.emit_clicked();
    a.back.emit_clicked();
    check!(dialog.step() == "devices");
    a.next.emit_clicked();
    a.cancel.emit_clicked();
    check!(wait(|| dialog.closed() && !a.window.is_visible()));
    settle(0.2);
    check!(!fake.calls().iter().any(|c| c.starts_with("add_printer")), "{:?}", fake.calls());
    check!(fake.printers().unwrap().len() == count);
    // Closing while discovery runs drops its result.
    *open.lock().unwrap() = false;
    let dialog = manager.open_add();
    check!(wait(|| dialog.searching()));
    dialog.close();
    *open.lock().unwrap() = true;
    settle(0.3);
    check!(dialog.device_rows().is_empty());
    close(&manager);
}

fn test_operation_errors_are_shown_inline() {
    let fake = demo();
    let manager = manager_on(fake.clone(), "errors");
    check!(manager.message().is_none() && !manager.message_revealer.reveals_child());
    fake.fail("pause_printer", PrintError::Other("printer on fire".into()));
    manager.details.pause.emit_clicked();
    check!(wait(|| manager.message().is_some()));
    check!(manager.message().as_deref() == Some("The printing service reported an error: printer on fire"));
    check!(!manager.message_box.has_css_class("info"));
    manager.message_close.emit_clicked();
    check!(manager.message().is_none());
    fake.fail("cancel_job", PrintError::NotFound);
    job_row(&manager, 1).unwrap().cancel.unwrap().emit_clicked();
    check!(wait(|| manager.message().as_deref() == Some("The printer or print job no longer exists.")));
    fake.clear_failures();
    close(&manager);
}

fn test_server_unavailable_state_and_recovery() {
    let fake = demo();
    fake.set_available(false);
    let manager = manager_on(fake.clone(), "offline");
    check!(manager.stack.visible_child_name().as_deref() == Some("offline"));
    check!(manager.offline_title.text() == "The printing service is not running.");
    check!(!manager.add_button.is_sensitive());
    check!(manager.store.polling(), "keeps polling while the service is down");
    screenshot("manager-offline");
    fake.set_available(true);
    // The next timed poll (5 s while idle) finds it again.
    check!(wait_for(8.0, || manager.stack.visible_child_name().as_deref() == Some("main")), "recovers by polling");
    check!(manager.printer_rows.borrow().len() == 3 && manager.add_button.is_sensitive());
    fake.set_available(false);
    manager.store.refresh();
    check!(wait(|| manager.stack.visible_child_name().as_deref() == Some("offline")));
    fake.set_available(true);
    close(&manager);
}

fn test_password_dialog_answers_the_backend() {
    let fake = demo();
    let seen: Arc<Mutex<Vec<String>>> = Arc::default();
    let record = seen.clone();
    let authenticator = auth::dialog_authenticator();
    let backend = Hooked { fake: fake.clone(), hook: Box::new(move |method| {
        if !matches!(method, "pause_printer" | "resume_printer") {
            return Ok(());
        }
        let request = AuthRequest { prompt: "Password for alice on localhost? ".into(), resource: "/admin/".into(),
                                    username_hint: "alice".into(), attempt: 1 };
        match authenticator(&request) {
            None => Err(PrintError::Cancelled),
            Some(credentials) if credentials.password == "s3cret-pw" => {
                record.lock().unwrap().push(credentials.username);
                Ok(())
            }
            Some(_) => Err(PrintError::NotAuthorized),
        }
    }) };
    let manager = manager_on(Arc::new(backend), "auth");
    select(&manager, "Photo");
    manager.details.pause.emit_clicked();
    check!(wait(|| !auth::open_dialogs().is_empty()), "the dialog opens on the main loop");
    let dialog = auth::open_dialogs()[0].clone();
    check!(dialog.window.is_modal() && dialog.window.transient_for() == manager.window);
    check!(dialog.message.text() == "An administrator's name and password are needed to change printers.");
    check!(dialog.username.text() == "alice" && !dialog.retry.is_visible());
    dialog.password.set_text("s3cret-pw");
    screenshot("auth");
    check!(!visible_texts().iter().any(|t| t.contains("s3cret-pw")), "the password is shown in a label");
    dialog.accept.emit_clicked();
    check!(wait(|| row_named(&manager, "Photo").state.text() == "Paused"));
    check!(*seen.lock().unwrap() == ["alice"]);
    check!(has_call(&fake, "pause_printer Photo"));
    check!(auth::open_dialogs().is_empty() && dialog.password.text().is_empty(), "password cleared");
    // Cancel: the operation is cancelled and nothing changes.
    manager.details.pause.emit_clicked();
    check!(wait(|| !auth::open_dialogs().is_empty()));
    let dialog = auth::open_dialogs()[0].clone();
    dialog.username.set_text("");
    check!(!dialog.accept.is_sensitive(), "a name is needed");
    dialog.cancel.emit_clicked();
    check!(wait(|| manager.message().as_deref() == Some("Authentication was cancelled.")), "{:?}", manager.message());
    check!(!has_call(&fake, "resume_printer Photo"));
    check!(row_named(&manager, "Photo").state.text() == "Paused");
    // Escape also cancels.
    manager.details.pause.emit_clicked();
    check!(wait(|| !auth::open_dialogs().is_empty()));
    auth::open_dialogs()[0].window.close();
    check!(wait(|| manager.message().as_deref() == Some("Authentication was cancelled.") && !manager.store.busy()));
    check!(!visible_texts().iter().any(|t| t.contains("s3cret-pw")));
    close(&manager);
}

fn test_settings_block_persists_immediately() {
    let fake = demo();
    let path = settings_path("block");
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
    let manager = manager_on(fake.clone(), "block");
    check!(manager.tray_icon.selected() == 0 && manager.notify_finished.is_active() && manager.notify_problems.is_active());
    let model = manager.tray_icon.model().and_downcast::<gtk::StringList>().unwrap();
    check!(model.string(0).as_deref() == Some("When printing or attention is needed"));
    manager.tray_icon.set_selected(1);
    check!(settings::load_from(&path).tray_icon == TrayIcon::Always);
    manager.notify_finished.set_active(false);
    manager.notify_problems.set_active(false);
    let saved = settings::load_from(&path);
    check!(!saved.notify_finished && !saved.notify_problems && saved.tray_icon == TrayIcon::Always, "{saved:?}");
    manager.tray_icon.set_selected(2);
    check!(settings::load_from(&path).tray_icon == TrayIcon::Never);
    close(&manager);
    let again = manager_on(fake, "block");
    check!(again.tray_icon.selected() == 2 && !again.notify_finished.is_active() && !again.notify_problems.is_active());
    close(&again);
}

fn test_polling_follows_visibility() {
    let fake = demo();
    let manager = manager_on(fake.clone(), "polling");
    check!(manager.store.active() && manager.store.polling());
    let window = manager.window.clone().unwrap();
    window.set_visible(false);
    settle(0.1);
    check!(!manager.store.active(), "hidden: polling stops");
    check!(wait(|| !manager.store.polling()));
    let polls = manager.store.polls();
    settle(2.5);
    check!(manager.store.polls() == polls);
    window.present();
    check!(wait(|| manager.store.polls() > polls), "shown again: polls at once");
    close(&manager);
    check!(!manager.store.polling());
    let polls = manager.store.polls();
    settle(2.5);
    check!(manager.store.polls() == polls, "closed: no more polls");
}

fn test_popup_lists_jobs_cancels_and_opens_the_manager() {
    let fake = demo();
    let backend = fake.clone();
    let hooks = Hooks { backend: Rc::new(move || backend.clone() as Arc<dyn PrintBackend>), settings_path: settings_path("popup"),
                        event_log: None };
    let app = PrintersApp::new("org.tessel.Printers.UiTest", hooks);
    app.application().register(gio::Cancellable::NONE).expect("register on the private bus");
    app.toggle_popup("bottom", 76);
    let popup = app.popup().expect("popup");
    check!(wait(|| popup.window().is_mapped()), "popup shown");
    check!(popup.window().has_css_class("tray-popup"));
    check!(wait(|| popup.0.job_buttons.borrow().len() == 3));
    check!(popup.0.header.subtitle_label.text() == "Label Writer: Out of paper", "{}", popup.0.header.subtitle_label.text());
    check!(popup.0.printer_buttons.borrow().len() == 3 && !popup.0.jobs_empty.is_visible());
    let texts = visible_texts();
    check!(texts.iter().any(|t| t == "Quarterly report.pdf") && texts.iter().any(|t| t == "Office LaserJet · Printing"));
    screenshot("popup");
    let cancel = popup.0.job_buttons.borrow().iter().find(|(id, _)| *id == 2).unwrap().1.clone();
    cancel.emit_clicked();
    check!(wait(|| popup.0.job_buttons.borrow().len() == 2));
    check!(has_call(&fake, "cancel_job 2"));
    let pause = popup.0.printer_buttons.borrow().iter().find(|(n, _)| n == "Photo").unwrap().1.clone();
    check!(pause.label().as_deref() == Some("Pause"));
    pause.emit_clicked();
    check!(wait(|| has_call(&fake, "pause_printer Photo")));
    check!(wait(|| popup.0.printer_buttons.borrow().iter().any(|(n, b)| n == "Photo" && b.label().as_deref() == Some("Resume"))));
    // Clicking the tray icon again closes it (and stops its polling).
    app.toggle_popup("bottom", 76);
    check!(wait(|| app.popup().is_none()), "toggled off");
    check!(popup.store().closed() && !popup.store().polling());
    app.toggle_popup("top", 40);
    let popup = app.popup().expect("popup again");
    check!(wait(|| popup.window().is_mapped()));
    check!(popup.controller().edge() == "top" && popup.controller().offset() == 40);
    // No jobs: the empty line.
    fake.cancel_all_jobs("Office_LaserJet").unwrap();
    fake.cancel_all_jobs("Photo").unwrap();
    popup.store().refresh();
    check!(wait(|| popup.0.jobs_empty.is_visible() && popup.0.jobs_empty.text() == "No print jobs."));
    // Printer settings… opens the manager window in the same process.
    popup.0.settings_button.emit_clicked();
    let manager = app.manager().expect("manager window");
    check!(wait(|| manager.window.as_ref().unwrap().is_visible()));
    check!(wait(|| app.popup().is_none()), "the popup closes");
    check!(manager.window.as_ref().unwrap().application().as_ref() == Some(app.application()));
    app.show_manager();
    check!(Rc::ptr_eq(&app.manager().unwrap(), &manager), "presenting again reuses the window");
    manager.window.as_ref().unwrap().close();
    check!(wait(|| app.manager().is_none()));
    app.application().quit();
    settle(0.1);
}

/// The real binary on the private bus: one primary, later launches forwarded.
fn test_binary_is_single_instance_and_validates_arguments() {
    let binary = env!("CARGO_BIN_EXE_tessel-printers");
    if !std::path::Path::new(binary).exists() {
        panic!("{binary} is missing");
    }
    let log = root().join("events.log");
    let _ = std::fs::remove_file(&log);
    let command = |args: &[&str]| {
        let mut command = std::process::Command::new(binary);
        command.args(args).env("TESSEL_PRINTERS_FAKE", "1").env("TESSEL_PRINTERS_TEST_LOG", &log)
            .env("TESSEL_PRINTERS_UI_ISOLATED_TEST", "1");
        command
    };
    let events = || std::fs::read_to_string(&log).unwrap_or_default();
    let help = command(&["--help"]).output().unwrap();
    check!(help.status.code() == Some(0) && String::from_utf8_lossy(&help.stdout).contains("--popup-edge"));
    let bad = command(&["--popup", "--popup-edge", "middle"]).output().unwrap();
    check!(bad.status.code() == Some(2) && String::from_utf8_lossy(&bad.stderr).contains("invalid choice: 'middle'"));
    let mut primary = command(&["--settings"]).spawn().unwrap();
    let started = wait_for(10.0, || events().lines().any(|l| l == "manager"));
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        check!(started, "the primary shows the manager");
        let second = command(&["--popup", "--popup-edge", "top", "--popup-offset", "40"]).output().unwrap();
        check!(second.status.code() == Some(0));
        check!(wait_for(5.0, || events().lines().filter(|l| *l == "popup").count() == 1), "{}", events());
        let third = command(&[]).output().unwrap();
        check!(third.status.code() == Some(0));
        check!(wait_for(5.0, || events().lines().filter(|l| *l == "manager").count() == 2), "{}", events());
        check!(primary.try_wait().unwrap().is_none(), "the primary keeps running");
    }));
    // Only the process this test started is stopped.
    let _ = primary.kill();
    let _ = primary.wait();
    if let Err(error) = result {
        std::panic::resume_unwind(error);
    }
}

// --------------------------------------------------------------------- main

type Test = (&'static str, fn());

const TESTS: &[Test] = &[
    ("printers_list_states_default_jobs_and_supplies", test_printers_list_states_default_jobs_and_supplies),
    ("printer_actions_reach_the_backend_and_update_the_view", test_printer_actions_reach_the_backend_and_update_the_view),
    ("remove_asks_for_confirmation", test_remove_asks_for_confirmation),
    ("details_are_applied_explicitly", test_details_are_applied_explicitly),
    ("default_option_dropdowns_set_printer_defaults", test_default_option_dropdowns_set_printer_defaults),
    ("queue_actions_views_and_cancel_all", test_queue_actions_views_and_cancel_all),
    ("add_printer_driverless_driver_and_address", test_add_printer_driverless_driver_and_address),
    ("operation_errors_are_shown_inline", test_operation_errors_are_shown_inline),
    ("server_unavailable_state_and_recovery", test_server_unavailable_state_and_recovery),
    ("password_dialog_answers_the_backend", test_password_dialog_answers_the_backend),
    ("settings_block_persists_immediately", test_settings_block_persists_immediately),
    ("polling_follows_visibility", test_polling_follows_visibility),
    ("popup_lists_jobs_cancels_and_opens_the_manager", test_popup_lists_jobs_cancels_and_opens_the_manager),
    ("binary_is_single_instance_and_validates_arguments", test_binary_is_single_instance_and_validates_arguments),
];

fn main() {
    if std::env::var("PRINTERS_UI_ISOLATED_TEST").as_deref() != Ok("1") {
        println!("ui_headless: skipped (run through components/printers/tests/run_headless.sh)");
        return;
    }
    let runtime = std::env::var("XDG_RUNTIME_DIR").unwrap_or_default();
    assert!(!runtime.is_empty() && runtime.trim_end_matches('/') != "/run/user/1000", "refusing to run on the live session");
    assert!(std::env::var_os("WAYLAND_DISPLAY").is_some(), "needs the nested compositor");
    tessel_core::i18n::initialize();
    gtk::init().expect("headless display");
    let filter: Vec<String> = std::env::args().skip(1).filter(|a| !a.starts_with('-')).collect();
    let failed: Rc<RefCell<Vec<String>>> = Rc::default();
    let mut passed = 0;
    for (name, test) in TESTS {
        if !filter.is_empty() && !filter.iter().any(|f| name.contains(f.as_str())) {
            continue;
        }
        match std::panic::catch_unwind(test) {
            Ok(()) => {
                passed += 1;
                println!("ok   {name}");
            }
            Err(error) => {
                let message = error.downcast_ref::<String>().cloned()
                    .or_else(|| error.downcast_ref::<&str>().map(|s| s.to_string())).unwrap_or_default();
                println!("FAIL {name}: {message}");
                failed.borrow_mut().push(name.to_string());
            }
        }
        // Leftover windows of a failed test must not leak into the next one.
        let toplevels = gtk::Window::toplevels();
        let windows: Vec<gtk::Window> = (0..toplevels.n_items()).filter_map(|i| toplevels.item(i).and_downcast::<gtk::Window>()).collect();
        for window in windows {
            window.destroy();
        }
        settle(0.1);
    }
    let failed = failed.borrow();
    println!("ui_headless: {passed} passed, {} failed {:?}", failed.len(), *failed);
    std::process::exit(if failed.is_empty() { 0 } else { 1 });
}
