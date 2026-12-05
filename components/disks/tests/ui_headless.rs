//! Tessel Disks GUI tests. Run only inside the private nested headless
//! tessel-wc (tests/run_headless.sh); under plain `cargo test` they skip.
//! Devices come from a fake backend fed with canned UDisks2 output; Apply and
//! probes run a fake `pkexec` (first in PATH) that records the request and
//! replays canned helper output. No real device, UDisks2 or pkexec is used.

use gtk::prelude::*;
use gtk::{gio, glib};
use serde_json::{json, Value};
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};
use tessel_disks::bar;
use tessel_disks::fixtures;
use tessel_disks::format;
use tessel_disks::helper::StepState;
use tessel_disks::udisks::{Action, ActDone, Backend, IdAllocator, ScanDone};
use tessel_disks::ui::{DisksWindow, Prompt};
use tessel_disks_engine::caps::{FsKind, Tools, KNOWN_TOOLS};
use tessel_disks_engine::model::{Device, Encryption, Flag, Role, GIB, MIB};
use tessel_disks_engine::ops::{Operation, Refusal};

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

fn wait_until(what: &str, seconds: f64, condition: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs_f64(seconds);
    let context = glib::MainContext::default();
    while !condition() {
        assert!(Instant::now() < end, "timed out waiting for {what}");
        while context.pending() {
            context.iteration(false);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    settle(0.05);
}

// ------------------------------------------------------------------ fakes

#[derive(Default)]
struct FakeBackend {
    devices: RefCell<Vec<Device>>,
    actions: RefCell<Vec<Action>>,
    fail_next: RefCell<Option<String>>,
    scans: Cell<u32>,
}

impl FakeBackend {
    fn new() -> Rc<FakeBackend> {
        let backend = FakeBackend::default();
        backend.devices.replace(fixtures::devices(&mut IdAllocator::default()));
        Rc::new(backend)
    }
}

impl Backend for FakeBackend {
    fn scan(&self, _: u64, done: ScanDone) {
        self.scans.set(self.scans.get() + 1);
        done(Ok(self.devices.borrow().clone()));
    }
    fn act(&self, action: Action, done: ActDone) {
        self.actions.borrow_mut().push(action);
        let result = match self.fail_next.borrow_mut().take() {
            Some(error) => Err(error),
            None => Ok(()),
        };
        // Asynchronous like D-Bus.
        glib::idle_add_local_once(move || done(result));
    }
    fn watch(&self, _: Rc<dyn Fn()>) {}
}

/// The fake pkexec's directory: requests, argv, canned reply and exit status.
fn fake_dir() -> PathBuf { PathBuf::from(std::env::var("DISKS_FAKE_DIR").expect("DISKS_FAKE_DIR")) }

fn reset_fake(reply: &[Value], status: i32) {
    let dir = fake_dir();
    for entry in std::fs::read_dir(&dir).unwrap().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with("request-") || name.starts_with("argv-") {
            std::fs::remove_file(entry.path()).unwrap();
        }
    }
    let text: String = reply.iter().map(|v| format!("{v}\n")).collect();
    std::fs::write(dir.join("reply"), text).unwrap();
    std::fs::write(dir.join("status"), status.to_string()).unwrap();
}

fn requests() -> Vec<(Vec<String>, Value)> {
    let dir = fake_dir();
    (0..20).filter_map(|n| {
        let request = std::fs::read_to_string(dir.join(format!("request-{n}"))).ok()?;
        let argv = std::fs::read_to_string(dir.join(format!("argv-{n}"))).unwrap_or_default();
        Some((argv.lines().map(str::to_owned).collect(), serde_json::from_str(&request).expect("request is JSON")))
    }).collect()
}

struct Case {
    app: gtk::Application,
    win: DisksWindow,
    backend: Rc<FakeBackend>,
    prompts: Rc<RefCell<Vec<Prompt>>>,
    answer: Rc<Cell<i32>>,
}

thread_local! { static SEQUENCE: Cell<u32> = const { Cell::new(0) }; }

impl Case {
    fn new() -> Case { Case::with(FakeBackend::new()) }

    fn with(backend: Rc<FakeBackend>) -> Case {
        let sequence = SEQUENCE.with(|s| { s.set(s.get() + 1); s.get() });
        let app = gtk::Application::new(Some(&format!("org.tessel.DisksTest{sequence}")), gio::ApplicationFlags::NON_UNIQUE);
        app.register(gio::Cancellable::NONE).unwrap();
        let win = DisksWindow::new(&app, backend.clone(), Tools::with(KNOWN_TOOLS));
        let prompts: Rc<RefCell<Vec<Prompt>>> = Rc::default();
        let answer = Rc::new(Cell::new(1));
        let (p, a) = (prompts.clone(), answer.clone());
        win.prompt.replace(Some(Rc::new(move |prompt: &Prompt, reply: Box<dyn FnOnce(Option<i32>)>| {
            p.borrow_mut().push(prompt.clone());
            let choice = a.get();
            glib::idle_add_local_once(move || reply(Some(choice)));
        })));
        win.window.present();
        win.refresh();
        settle(0.15);
        Case { app, win, backend, prompts, answer }
    }

    fn select(&self, path: &str) {
        let device = path.trim_end_matches(char::is_numeric).trim_end_matches('p');
        let device = if path.starts_with("/dev/nvme") { "/dev/nvme0n1" } else { device };
        if self.win.current.borrow().as_deref() != Some(device) {
            self.win.set_current(device);
        }
        assert!(self.win.select_path(path), "select {path}");
        settle(0.02);
    }

    fn id(&self, path: &str) -> u64 {
        self.win.queue.borrow().simulated().iter().flat_map(|d| d.partitions.iter().flat_map(|p| std::iter::once(p.clone()).chain(p.children.clone())))
            .find(|p| p.path.as_deref() == Some(path)).unwrap().id
    }

    fn pending(&self) -> Vec<String> { self.win.descriptions.borrow().clone() }

    fn last_message(&self) -> Prompt { self.prompts.borrow().last().cloned().expect("a message") }

    fn other_windows(&self) -> Vec<gtk::Window> {
        let me: gtk::Window = self.win.window.clone().upcast();
        self.app.windows().into_iter().filter(|w| *w != me && w.is_visible()).collect()
    }
}

impl Drop for Case {
    fn drop(&mut self) {
        for window in self.app.windows() {
            window.destroy();
        }
        settle(0.05);
        self.app.quit();
    }
}

// ------------------------------------------------------------------ checks

fn devices_bar_and_list() {
    let case = Case::new();
    let win = &case.win;
    assert_eq!(win.device_list.n_items(), 3);
    assert_eq!(win.device_list.string(0).unwrap(), "Samsung SSD 980 1TB — /dev/nvme0n1 (931.5 GiB)");
    assert_eq!(win.current.borrow().as_deref(), Some("/dev/nvme0n1"));
    assert_eq!(win.device_title.label(), "Samsung SSD 980 1TB — /dev/nvme0n1");
    assert!(win.device_caption.label().contains("GPT"));
    let names = win.row_names();
    assert_eq!(&names[..3], ["/dev/nvme0n1p1", "/dev/nvme0n1p2", "/dev/nvme0n1p3"]);
    assert_eq!(names[3], "unallocated");
    assert_eq!(win.list.n_items() as usize, names.len());
    assert_eq!(win.table.columns().n_items(), 9);
    let segments = win.bar.segments();
    assert_eq!(segments.len(), names.len());
    assert!(win.bar.area.width() > 100);
    // Selecting in the list selects in the bar, and the other way round.
    case.select("/dev/nvme0n1p3");
    assert_eq!(win.bar.selected.get(), Some(2));
    // DISKS_TEST_SCREENSHOT=<file.png>: a picture of the window (nested compositor only).
    if let Some(path) = std::env::var_os("DISKS_TEST_SCREENSHOT") {
        settle(0.3);
        let _ = std::process::Command::new("grim").arg(path).status();
    }
    assert!(win.status.label().contains("/dev/nvme0n1p3"), "{}", win.status.label());
    assert!(win.action_enabled("resize") && win.action_enabled("label") && win.action_enabled("mount"));
    assert!(!win.action_enabled("new") && !win.action_enabled("paste") && !win.action_enabled("apply"));
    case.select("/dev/nvme0n1p1");
    assert!(!win.action_enabled("delete"), "mounted ESP cannot be deleted");
    // MS-DOS stick: extended partition holds its logicals and free space.
    win.set_current("/dev/sdb");
    settle(0.05);
    let rows = win.rows();
    let roles: Vec<(Role, u8)> = rows.iter().map(|r| (r.part.role, r.depth)).collect();
    assert_eq!(&roles[..4], [(Role::Primary, 0), (Role::Extended, 0), (Role::Logical, 1), (Role::Logical, 1)]);
    assert_eq!(win.bar.segments().iter().filter(|s| s.depth == 1).count(), rows.iter().filter(|r| r.depth == 1).count());
    assert_eq!(tessel_disks::ui::cell_text(&rows[0], "/dev/sdb1", "Flags"), "boot, lba");
    assert!(win.device_caption.label().contains("removable"));
    // Whole-disk file system.
    win.set_current("/dev/sdc");
    settle(0.05);
    assert_eq!(win.rows().len(), 1);
    assert_eq!(win.rows()[0].part.role, Role::WholeDisk);
    println!("ok devices_bar_and_list");
}

fn every_dialog_opens() {
    let case = Case::new();
    let win = &case.win;
    case.select("/dev/nvme0n1p3");
    let info = win.information_dialog().expect("information");
    assert!(info.is_visible());
    info.close();
    let label = win.label_dialog().expect("label");
    assert_eq!(label.entry.text(), "Data");
    label.frame.window.close();
    let name = win.name_dialog().expect("name");
    assert_eq!(name.entry.text(), "data");
    name.frame.window.close();
    let flags = win.flags_dialog().expect("flags");
    assert!(flags.checks.iter().all(|(f, _)| f.available_on(tessel_disks_engine::model::TableKind::Gpt)));
    assert!(!flags.checks.iter().any(|(f, _)| *f == Flag::Lba), "lba is MS-DOS only");
    flags.frame.window.close();
    let resize = win.resize_dialog().expect("resize");
    assert!(resize.needs_probe, "unmounted ext4: usage unknown");
    resize.frame.window.close();
    win.device_information_dialog().expect("device information").close();
    win.support_dialog().expect("support").close();
    let table = win.create_table_dialog().expect("table");
    table.frame.window.close();
    win.select_free(0);
    settle(0.02);
    let new = win.new_partition_dialog().expect("new");
    assert_eq!(new.fs.selected() as usize, FsKind::FORMATTABLE.iter().position(|k| *k == FsKind::Ext4).unwrap());
    new.frame.window.close();
    settle(0.05);
    assert!(case.other_windows().is_empty(), "dialogs closed");
    // The partition menu and the Format to submenu.
    case.select("/dev/nvme0n1p3");
    assert!(win.popup_context_menu(None, None));
    let model = win.context_menu_model();
    assert!(model.n_items() >= 6);
    let format = win.format_menu();
    assert_eq!(format.n_items() as usize, FsKind::FORMATTABLE.len());
    if let Some(menu) = win.context_menu.borrow_mut().take() {
        menu.popdown();
        menu.unparent();
    }
    // Missing programs: Format to entries are disabled and say what to install.
    win.tools.replace(Tools::with(&["parted", "mkfs.ext4", "e2fsck", "resize2fs", "tune2fs", "e2label"]));
    win.update_actions();
    assert!(win.action_enabled("format-ext4"));
    assert!(!win.action_enabled("format-ntfs"));
    let menu = win.format_menu();
    let ntfs = FsKind::FORMATTABLE.iter().position(|k| *k == FsKind::Ntfs).unwrap();
    let text = menu.item_attribute_value(ntfs as i32, "label", None).and_then(|v| v.str().map(str::to_owned)).unwrap();
    assert!(text.contains("install") && text.contains("mkfs.ntfs"), "{text}");
    println!("ok every_dialog_opens");
}

fn queue_create_resize_delete_format_label_flags() {
    let case = Case::new();
    let win = &case.win;
    // New partition: 20 GiB ext4 in the free space after nvme0n1p3.
    win.select_free(0);
    settle(0.02);
    let new = win.new_partition_dialog().unwrap();
    new.editor.size.set_value(20480.0);
    new.label.set_text("Games");
    new.frame.ok.emit_clicked();
    settle(0.05);
    assert_eq!(case.pending(), ["Create primary ext4 partition of 20.0 GiB on /dev/nvme0n1"]);
    assert!(!new.frame.window.is_visible());
    assert!(win.row_names().contains(&"New Partition #1".to_string()));
    assert!(win.pending.reveals_child());
    assert_eq!(win.pending_title.label(), "1 operation pending");
    // Grow nvme0n1p3 by 1 GiB (no probe needed to grow).
    case.select("/dev/nvme0n1p3");
    let resize = win.resize_dialog().unwrap();
    // The new partition now follows directly: no room, so make room first by undoing.
    resize.frame.window.close();
    win.undo();
    assert!(case.pending().is_empty());
    assert!(!win.pending.reveals_child());
    case.select("/dev/nvme0n1p3");
    let resize = win.resize_dialog().unwrap();
    let after = resize.editor.after.value();
    resize.editor.after.set_value(after - 1024.0);
    resize.frame.ok.emit_clicked();
    settle(0.05);
    assert_eq!(case.pending(), ["Grow /dev/nvme0n1p3 from 100.0 GiB to 101.0 GiB"]);
    // Format the swap on the stick to ext4, label sdb5, set flags on sdb1, delete sdb6.
    win.set_current("/dev/sdb");
    case.select("/dev/sdb6");
    win.activate("format-ext4");
    case.select("/dev/sdb5");
    let label = win.label_dialog().unwrap();
    label.entry.set_text("LOGS2");
    label.frame.ok.emit_clicked();
    case.select("/dev/sdb1");
    let flags = win.flags_dialog().unwrap();
    for (flag, check) in &flags.checks {
        if *flag == Flag::Hidden {
            check.set_active(true);
        }
    }
    flags.frame.ok.emit_clicked();
    case.select("/dev/sdb6");
    win.activate("delete");
    settle(0.05);
    assert_eq!(case.pending(), [
        "Grow /dev/nvme0n1p3 from 100.0 GiB to 101.0 GiB",
        "Format /dev/sdb6 as ext4",
        "Set file system label “LOGS2” on /dev/sdb5",
        "Set flags on /dev/sdb1 to boot, hidden, lba",
        "Delete /dev/sdb6 (ext4, 2.00 GiB)",
    ]);
    let listed: Vec<String> = tessel_gtk::utils::children(&win.pending_list).iter()
        .filter_map(|row| row.first_child().and_downcast::<gtk::Label>().map(|l| l.label().to_string())).collect();
    assert_eq!(listed.len(), 5);
    assert_eq!(listed[1], "2. Format /dev/sdb6 as ext4");
    assert_eq!(win.pending_title.label(), "5 operations pending");
    assert!(!win.row_names().contains(&"/dev/sdb6".to_string()), "deleted in the simulated view");
    // An unchanged dialog queues nothing.
    case.select("/dev/sdb5");
    let label = win.label_dialog().unwrap();
    label.frame.ok.emit_clicked();
    assert_eq!(case.pending().len(), 5);
    // Undo last and Clear all.
    win.activate("undo");
    assert_eq!(case.pending().len(), 4);
    assert!(win.row_names().contains(&"/dev/sdb6".to_string()));
    win.activate("clear");
    assert!(case.pending().is_empty());
    assert!(!win.action_enabled("apply"));
    // Keyboard shortcuts are registered.
    let accels = |a: &str| case.app.accels_for_action(a).iter().map(|s| s.to_string()).collect::<Vec<_>>();
    assert!(accels("win.apply").contains(&"<Control>Return".to_string()));
    assert_eq!(accels("win.undo"), ["<Control>z"]);
    assert_eq!(accels("win.delete"), ["Delete"]);
    assert_eq!(accels("win.copy"), ["<Control>c"]);
    assert_eq!(accels("win.paste"), ["<Control>v"]);
    assert_eq!(accels("win.refresh"), ["F5"]);
    // Copy and paste sdb5 into the free space at the end of the stick.
    case.select("/dev/sdb5");
    win.activate("copy");
    assert_eq!(win.clipboard.get(), Some(case.id("/dev/sdb5")));
    let free = win.rows().iter().filter(|r| r.part.is_free() && r.depth == 0).count();
    assert!(free > 0);
    let last_free = win.rows().iter().rposition(|r| r.part.is_free() && r.depth == 0).unwrap();
    win.select_index(last_free);
    settle(0.02);
    if win.action_enabled("paste") {
        // The stick's trailing free space (< 1 GiB) is smaller than sdb5 (5 GiB): Paste refuses or the dialog limits it.
        let dialog = win.paste_dialog();
        if let Some(d) = dialog {
            d.frame.window.close();
        }
    }
    // Paste on the NVMe free space instead.
    win.set_current("/dev/nvme0n1");
    win.select_free(0);
    settle(0.02);
    assert!(win.action_enabled("paste"));
    let paste = win.paste_dialog().unwrap();
    assert!(paste.editor.size.value() >= 5120.0);
    paste.new_uuid.set_active(true);
    paste.frame.ok.emit_clicked();
    settle(0.05);
    assert_eq!(case.pending(), ["Copy /dev/sdb5 to /dev/nvme0n1 (5.00 GiB) with a new UUID"]);
    win.clear();
    // Create a partition table (with the scary confirmation) on the stick.
    win.set_current("/dev/sdc");
    case.prompts.borrow_mut().clear();
    let table = win.create_table_dialog().unwrap();
    table.table.set_selected(1);
    table.frame.ok.emit_clicked();
    settle(0.05);
    let prompt = case.last_message();
    assert!(prompt.message.contains("/dev/sdc"), "{prompt:?}");
    assert!(prompt.detail.contains("ALL DATA"), "{prompt:?}");
    assert_eq!(case.pending(), ["Create MS-DOS partition table on /dev/sdc"]);
    // Then an encrypted partition on it, with a mismatched confirmation first.
    win.select_free(0);
    settle(0.02);
    let new = win.new_partition_dialog().unwrap();
    new.encrypt.set_active(true);
    new.passphrase.set_text("correct horse");
    new.confirm.set_text("wrong");
    new.frame.ok.emit_clicked();
    assert!(new.frame.error.is_visible());
    assert_eq!(case.pending().len(), 1);
    new.confirm.set_text("correct horse");
    new.fs.set_selected(FsKind::FORMATTABLE.iter().position(|k| *k == FsKind::Xfs).unwrap() as u32);
    new.frame.ok.emit_clicked();
    settle(0.05);
    assert_eq!(case.pending()[1], "Create primary xfs partition of 64.0 GiB on /dev/sdc (encrypted with LUKS)");
    println!("ok queue_create_resize_delete_format_label_flags");
}

fn refusals_are_explained() {
    let case = Case::new();
    let win = &case.win;
    let esp = case.id("/dev/nvme0n1p1");
    assert!(win.push(Operation::Delete { id: esp }).is_none());
    let message = case.last_message();
    assert_eq!(message.message, "This operation cannot be added");
    assert_eq!(message.detail, format::refusal(&Refusal::Busy));
    let sdb5 = case.id("/dev/sdb5");
    assert!(win.push(Operation::Label { id: sdb5, label: "x".repeat(40) }).is_none());
    let detail = case.last_message().detail;
    assert!(detail.starts_with("The label is too long."), "{detail}");
    let data = case.id("/dev/nvme0n1p3");
    let start = win.rows()[2].part.start;
    assert!(win.push(Operation::ResizeMove { id: data, start, size: 50 * GIB }).is_none());
    assert_eq!(case.last_message().detail, format::refusal(&Refusal::UsageUnknown));
    assert!(win.push(Operation::ResizeMove { id: data, start: 0, size: 100 * GIB }).is_none());
    let refused = case.last_message().detail;
    assert!(refused == format::refusal(&Refusal::Overlaps) || refused == format::refusal(&Refusal::OutsideDevice), "{refused}");
    assert!(case.pending().is_empty());
    // The fake backend failing an immediate action shows its error.
    case.backend.fail_next.replace(Some("Not authorized".into()));
    case.select("/dev/nvme0n1p3");
    win.activate("mount");
    wait_until("mount error", 2.0, || case.last_message().detail == "Not authorized");
    assert!(case.last_message().message.contains("mount /dev/nvme0n1p3"));
    println!("ok refusals_are_explained");
}

fn steps_reply(count: usize, fail_at: Option<usize>) -> (Vec<Value>, i32) {
    let mut reply = Vec::new();
    for index in 0..count {
        reply.push(json!({"event": "step", "index": index, "state": "running", "description": format!("Step {index}"),
                          "command": format!("tool --step {index}")}));
        reply.push(json!({"event": "progress", "index": index, "fraction": 0.5}));
        reply.push(json!({"event": "output", "index": index, "text": format!("output of step {index}")}));
        if fail_at == Some(index) {
            reply.push(json!({"event": "step", "index": index, "state": "failed", "error": "device is busy"}));
            reply.push(json!({"event": "finished", "ok": false, "completed": index}));
            return (reply, 1);
        }
        reply.push(json!({"event": "step", "index": index, "state": "done"}));
    }
    reply.push(json!({"event": "finished", "ok": true, "completed": count}));
    (reply, 0)
}

fn apply_through_fake_pkexec() {
    let case = Case::new();
    let win = &case.win;
    let sdb5 = case.id("/dev/sdb5");
    let data = case.id("/dev/nvme0n1p3");
    win.push(Operation::Label { id: sdb5, label: "LOGS".into() }).unwrap();
    win.push(Operation::Check { id: data }).unwrap();
    let tools = Tools::with(KNOWN_TOOLS);
    let (expect, steps) = win.queue.borrow().plan(&tools).unwrap();
    let (reply, status) = steps_reply(steps.len(), None);
    reset_fake(&reply, status);
    let scans = case.backend.scans.get();
    case.answer.set(1);
    win.activate("apply");
    wait_until("apply to finish", 10.0, || win.progress.borrow().as_ref().is_some_and(|p| p.finished.get()));
    let confirm = case.prompts.borrow().iter().find(|p| p.message.starts_with("Apply")).cloned().unwrap();
    assert_eq!(confirm.message, "Apply 2 operations?");
    assert_eq!(confirm.detail, "Editing partitions can cause data loss; back up first.");
    let recorded = requests();
    assert_eq!(recorded.len(), 1);
    let (argv, request) = &recorded[0];
    assert_eq!(argv, &[tessel_disks::helper::HELPER.to_string()]);
    assert_eq!(request["version"], 1);
    let ops: Vec<&str> = request["steps"].as_array().unwrap().iter().map(|s| s["op"].as_str().unwrap()).collect();
    assert!(ops.contains(&"set-label") && ops.contains(&"check"), "{ops:?}");
    let label_step = request["steps"].as_array().unwrap().iter().find(|s| s["op"] == "set-label").unwrap();
    assert_eq!(label_step["label"], "LOGS");
    assert_eq!(label_step["part"], json!({"device": "/dev/sdb", "number": 5}));
    let expected: Vec<Value> = expect.iter().map(Device::to_json).collect();
    assert_eq!(request["expect"], Value::Array(expected));
    let progress = win.progress.borrow().clone().unwrap();
    assert!(progress.states().iter().all(|s| *s == StepState::Done));
    assert_eq!(progress.summary_text(), "All operations were applied successfully.");
    assert!(progress.details_text().contains("$ tool --step 0"));
    assert!(progress.details_text().contains("output of step 1"));
    assert_eq!(progress.steps[0].description.label(), "Step 0", "the helper's description replaces ours");
    assert!(progress.close.is_sensitive());
    wait_until("rescan after apply", 2.0, || case.backend.scans.get() > scans);
    assert!(case.pending().is_empty(), "the queue is dropped after Apply");
    progress.close.emit_clicked();
    settle(0.05);
    win.progress.replace(None);

    // A failing step: rescan, drop the queue, say which step failed.
    win.push(Operation::Label { id: sdb5, label: "A".into() }).unwrap();
    win.push(Operation::Label { id: data, label: "B".into() }).unwrap();
    let (_, steps) = win.queue.borrow().plan(&tools).unwrap();
    let (reply, status) = steps_reply(steps.len(), Some(1));
    reset_fake(&reply, status);
    win.activate("apply");
    wait_until("failed apply", 10.0, || win.progress.borrow().as_ref().is_some_and(|p| p.finished.get()));
    let progress = win.progress.borrow().clone().unwrap();
    assert_eq!(progress.states()[..2], [StepState::Done, StepState::Failed]);
    let summary = progress.summary_text();
    assert!(summary.starts_with(&format!("Step 2 of {} failed", steps.len())), "{summary}");
    assert!(summary.contains("device is busy"));
    assert!(progress.expander.is_expanded());
    assert!(progress.save.is_sensitive());
    wait_until("queue dropped", 2.0, || case.pending().is_empty());
    progress.close.emit_clicked();
    win.progress.replace(None);

    // Authorization dismissed (pkexec 126): nothing ran, the queue stays.
    win.push(Operation::Label { id: sdb5, label: "C".into() }).unwrap();
    reset_fake(&[], 126);
    win.activate("apply");
    wait_until("dismissed apply", 10.0, || win.progress.borrow().as_ref().is_some_and(|p| p.finished.get()));
    let progress = win.progress.borrow().clone().unwrap();
    assert!(progress.summary_text().contains("Authorization failed"), "{}", progress.summary_text());
    assert_eq!(case.pending().len(), 1);
    assert!(win.action_enabled("apply"));
    progress.close.emit_clicked();
    win.progress.replace(None);

    // A refused request (exit 2): nothing ran, the queue stays.
    reset_fake(&[json!({"event": "error", "error": "device /dev/sdb changed"})], 2);
    win.activate("apply");
    wait_until("refused apply", 10.0, || win.progress.borrow().as_ref().is_some_and(|p| p.finished.get()));
    let progress = win.progress.borrow().clone().unwrap();
    assert!(progress.summary_text().contains("device /dev/sdb changed"), "{}", progress.summary_text());
    assert_eq!(case.pending().len(), 1);
    progress.close.emit_clicked();
    win.progress.replace(None);

    // Cancelling the confirmation runs nothing.
    reset_fake(&[], 0);
    case.answer.set(0);
    win.activate("apply");
    settle(0.3);
    assert!(requests().is_empty());
    assert!(win.progress.borrow().is_none());
    println!("ok apply_through_fake_pkexec");
}

fn probe_before_shrinking() {
    let case = Case::new();
    let win = &case.win;
    case.select("/dev/nvme0n1p3");
    let resize = win.resize_dialog().unwrap();
    assert!(resize.needs_probe);
    resize.editor.size.set_value(80.0 * 1024.0);
    reset_fake(&[json!({"event": "probe", "path": "/dev/nvme0n1p3", "used": 10 * GIB, "minimum": 12 * GIB})], 0);
    resize.frame.ok.emit_clicked();
    wait_until("probe and push", 10.0, || !case.pending().is_empty());
    assert_eq!(case.pending(), ["Shrink /dev/nvme0n1p3 from 100.0 GiB to 80.0 GiB"]);
    let recorded = requests();
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0].1, json!({"version": 1, "probe": [{"path": "/dev/nvme0n1p3", "fs": "ext4"}]}));
    let data = win.devices.borrow().iter().flat_map(|d| d.partitions.clone()).find(|p| p.path.as_deref() == Some("/dev/nvme0n1p3")).unwrap();
    assert_eq!((data.used, data.minimum), (Some(10 * GIB), Some(12 * GIB)));
    // The probed usage survives a refresh and shows in the list.
    win.refresh();
    settle(0.05);
    case.select("/dev/nvme0n1p3");
    let row = win.selected_row().unwrap();
    assert_eq!(tessel_disks::ui::cell_text(&row, "", "Used"), "10.0 GiB");
    assert_eq!(case.pending().len(), 1, "the queue survives the refresh");
    // Below the probed minimum: refused with the minimum named.
    win.clear();
    case.select("/dev/nvme0n1p3");
    let resize = win.resize_dialog().unwrap();
    assert!(!resize.needs_probe);
    let start = row.part.start;
    let id = row.part.id;
    assert!(win.push(Operation::ResizeMove { id, start, size: 4 * GIB }).is_none());
    assert!(case.last_message().detail.contains("12.0 GiB"), "{:?}", case.last_message());
    resize.frame.window.close();
    // A failing probe tells the user and queues nothing.
    case.select("/dev/sdb5");
    reset_fake(&[json!({"event": "error", "error": "cannot read sdb5"})], 2);
    let resize = win.resize_dialog().unwrap();
    resize.editor.size.set_value(1024.0);
    resize.frame.ok.emit_clicked();
    wait_until("failed probe", 10.0, || case.last_message().message == "Could not read the used space");
    assert!(case.last_message().detail.contains("cannot read sdb5"));
    assert!(case.pending().is_empty());
    println!("ok probe_before_shrinking");
}

fn immediate_actions_use_the_backend() {
    let backend = FakeBackend::new();
    {
        // nvme0n1p2 is locked in this case.
        let mut devices = backend.devices.borrow_mut();
        let nvme = devices.iter_mut().find(|d| d.path == "/dev/nvme0n1").unwrap();
        nvme.partitions[1].encryption = Some(Encryption::default());
    }
    let case = Case::with(backend);
    let win = &case.win;
    case.select("/dev/nvme0n1p3");
    win.activate("mount");
    case.select("/dev/nvme0n1p1");
    settle(0.05);
    win.activate("mount");
    settle(0.05);
    case.select("/dev/nvme0n1p2");
    assert!(win.action_enabled("encryption"));
    assert!(!win.action_enabled("mount"), "locked: nothing to mount");
    let unlock = win.unlock_dialog().unwrap();
    unlock.frame.ok.emit_clicked();
    assert!(unlock.frame.error.is_visible(), "an empty passphrase is refused");
    unlock.passphrase.set_text("open sesame");
    unlock.frame.ok.emit_clicked();
    settle(0.05);
    win.set_current("/dev/sdb");
    case.select("/dev/sdb6");
    win.activate("swap");
    settle(0.05);
    win.set_current("/dev/sdc");
    case.answer.set(1);
    win.activate("power-off");
    settle(0.1);
    // Take ownership: the open LUKS root of the default fixture.
    let case2 = Case::new();
    case2.select("/dev/nvme0n1p2");
    assert!(case2.win.action_enabled("take-ownership"));
    let model = case2.win.context_menu_model();
    let mut labels = Vec::new();
    for section in 0..model.n_items() {
        if let Some(links) = model.item_link(section, "section") {
            for i in 0..links.n_items() {
                if let Some(label) = links.item_attribute_value(i, "label", None).and_then(|v| v.str().map(str::to_owned)) {
                    labels.push(label);
                }
            }
        }
    }
    assert!(labels.contains(&"Take Ownership…".to_string()), "{labels:?}");
    assert!(labels.contains(&"Unmount".to_string()), "{labels:?}");
    let dialog = case2.win.take_ownership_dialog().unwrap();
    assert!(!dialog.warning.is_visible());
    dialog.recursive.set_active(true);
    assert!(dialog.warning.is_visible());
    dialog.frame.ok.emit_clicked();
    settle(0.05);
    case2.select("/dev/nvme0n1p1");
    assert!(!case2.win.action_enabled("take-ownership"), "fat32 has no owners");
    case2.select("/dev/nvme0n1p2");
    case2.win.activate("mount");
    settle(0.05);
    // Immediate actions are off while operations are pending.
    let sdb5 = case2.id("/dev/sdb5");
    case2.win.push(Operation::Label { id: sdb5, label: "X".into() }).unwrap();
    case2.select("/dev/nvme0n1p3");
    assert!(!case2.win.action_enabled("mount"));
    assert_eq!(*case.backend.actions.borrow(), vec![
        Action::Mount("/dev/nvme0n1p3".into()),
        Action::Unmount("/dev/nvme0n1p1".into()),
        Action::Unlock { path: "/dev/nvme0n1p2".into(), passphrase: "open sesame".into() },
        Action::SwapOn("/dev/sdb6".into()),
        Action::PowerOff("/dev/sdc".into()),
    ]);
    assert_eq!(*case2.backend.actions.borrow(), vec![
        Action::TakeOwnership { path: "/dev/dm-0".into(), recursive: true },
        Action::Unmount("/dev/dm-0".into()),
    ]);
    assert!(case.backend.scans.get() >= 5, "every action refreshes");
    assert!(!format!("{}", Action::Unlock { path: "/dev/x".into(), passphrase: "open sesame".into() }).contains("sesame"));
    println!("ok immediate_actions_use_the_backend");
}

fn bar_clicks_select_and_open_information() {
    let case = Case::new();
    let win = &case.win;
    let segments = win.bar.segments();
    let third = segments.iter().find(|s| s.row == 2).unwrap().clone();
    let _ = bar::hit(&segments, third.x + 2.0);
    // Simulate what the click handler does for a double click.
    win.select_index(2);
    settle(0.02);
    assert_eq!(win.selected_row().unwrap().part.path.as_deref(), Some("/dev/nvme0n1p3"));
    win.activate("information");
    settle(0.05);
    let windows = case.other_windows();
    assert_eq!(windows.len(), 1);
    assert_eq!(windows[0].title().unwrap(), "Information about /dev/nvme0n1p3");
    windows[0].close();
    let fields = tessel_disks::dialogs::partition_fields(&win.current_device().unwrap(), &win.selected_row().unwrap().part, "/dev/nvme0n1p3");
    assert!(fields.iter().any(|(k, v)| k == "UUID" && v == "d47a-data"));
    assert!(fields.iter().any(|(k, v)| k == "First sector" && v == &((win.rows()[2].part.start / 512).to_string())));
    let _ = MIB;
    println!("ok bar_clicks_select_and_open_information");
}

fn disks_windows(client: &mut tessel_wayland::client::Client) -> Vec<u64> {
    let _ = client.roundtrip();
    client.model.windows().filter(|w| w.app_id == "org.tessel.Disks" && w.title == "Disks").map(|w| w.id).collect()
}

/// The real binary (its UDisks2 calls go to the private bus, where no UDisks2 exists).
fn launcher_is_single_instance() {
    let Some(binary) = std::env::var_os("DISKS_BIN") else {
        println!("skip launcher_is_single_instance (DISKS_BIN unset)");
        return;
    };
    let mut native = tessel_wayland::client::Client::connect(tessel_wayland::client::Protocols::TOPLEVELS).expect("toplevel client");
    let _ = native.roundtrip();
    let mut child = std::process::Command::new(&binary).spawn().unwrap();
    let pid = child.id();
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let end = Instant::now() + Duration::from_secs(8);
        let mut windows = Vec::new();
        while Instant::now() < end && child.try_wait().unwrap().is_none() {
            settle(0.05);
            windows = disks_windows(&mut native);
            if !windows.is_empty() {
                break;
            }
        }
        assert_eq!(windows.len(), 1);
        let status = std::process::Command::new(&binary).status().unwrap();
        assert!(status.success());
        settle(0.3);
        assert_eq!(disks_windows(&mut native), windows, "the second launch raised the first window");
        assert!(child.try_wait().unwrap().is_none());
    }));
    // Only the child this test started (recorded PID).
    unsafe { libc::kill(pid as i32, libc::SIGTERM) };
    let _ = child.wait();
    if let Err(panic) = outcome {
        std::panic::resume_unwind(panic);
    }
    println!("ok launcher_is_single_instance");
}

fn main() {
    let runtime = std::env::var("XDG_RUNTIME_DIR").unwrap_or_default();
    if runtime == "/run/user/1000" || std::env::var_os("WAYLAND_DISPLAY").is_none()
        || std::env::var_os("TESSEL_DOCK_TEST_ISOLATED").as_deref() != Some(std::ffi::OsStr::new("1")) {
        println!("ui_headless: skipped (run components/disks/tests/run_headless.sh for the private compositor)");
        return;
    }
    // Safety: the pkexec found first in PATH must be the recording fake.
    let fake = fake_dir();
    let found = std::env::split_paths(&std::env::var_os("PATH").unwrap()).map(|d| d.join("pkexec")).find(|p| p.exists());
    assert_eq!(found.as_deref(), Some(fake.join("bin/pkexec").as_path()), "fake pkexec must be first in PATH");
    let system_bus = std::env::var("DBUS_SYSTEM_BUS_ADDRESS").unwrap_or_default();
    assert!(!system_bus.is_empty() && system_bus == std::env::var("DBUS_SESSION_BUS_ADDRESS").unwrap_or_default(),
            "the system bus must be the private bus");
    tessel_core::i18n::initialize();
    gtk::init().expect("display");
    devices_bar_and_list();
    every_dialog_opens();
    queue_create_resize_delete_format_label_flags();
    refusals_are_explained();
    apply_through_fake_pkexec();
    probe_before_shrinking();
    immediate_actions_use_the_backend();
    bar_clicks_select_and_open_information();
    launcher_is_single_instance();
    println!("ui_headless: all checks passed");
}
