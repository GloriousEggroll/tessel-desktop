//! The main window: device selector, device bar, partition list, toolbar,
//! pending-operations panel and status line. Dialogs are in `dialogs.rs`,
//! Apply's progress window in `progress.rs`.

use crate::bar::{self, DeviceBar, Row};
use crate::format::{self, DASH};
use crate::helper;
use crate::udisks::{Action, Backend};
use gtk::prelude::*;
use gtk::{gdk, gio, glib, pango};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use tessel_core::tr;
use tessel_disks_engine::caps::{support, FsKind, Tools};
use tessel_disks_engine::model::{Device, Role, TableKind};
use tessel_disks_engine::ops::{Operation, Queue, Refusal};
use tessel_gtk::app_menu::{install_app_menu, AboutDetails, MenuTarget, Shortcut, ShortcutSection};
use tessel_gtk::utils::{accessible, add_css, headerbar};

pub const STYLE: &str = r#"
window.tessel-disks { font-size: 10pt; }
.disks-toolbar { padding: 10px 16px 2px; }
.disks-toolbar button, .disks-toolbar menubutton > button { border-radius: 9999px; padding: 4px 12px; }
.disks-card { margin: 6px 16px; padding: 12px 14px; border-radius: 12px; border: 1px solid alpha(currentColor,.14); }
.disks-device-title { font-size: 12pt; font-weight: 600; }
.disks-caption { font-size: 9pt; opacity: .75; }
.disks-list-card { margin: 6px 16px; border-radius: 12px; border: 1px solid alpha(currentColor,.14); }
.disks-pending { margin: 4px 16px 6px; padding: 10px 14px; border-radius: 12px; border: 1px solid alpha(currentColor,.14); }
.disks-pending-title { font-weight: 600; }
.disks-pending row { padding: 3px 0; }
.disks-status { padding: 4px 20px 10px; font-size: 9pt; }
.disks-dialog button { border-radius: 9999px; padding: 4px 14px; }
.disks-dialog .disks-field-label { opacity: .8; }
.disks-warning { color: #dc6a73; font-weight: 600; }
.disks-error { color: #dc6a73; }
.disks-mono { font-family: monospace; font-size: 9pt; }
.disks-step-command { font-family: monospace; font-size: 9pt; opacity: .75; }
columnview { background: transparent; }
columnview cell { padding: 6px 10px; }
columnview header button { padding: 8px 10px; font-weight: 650; }
"#;

pub const COLUMNS: [&str; 9] = ["Partition", "Name", "File System", "Mount Point", "Label", "Size", "Used", "Unused", "Flags"];

/// Every window action. `format-<id>` actions are added per formattable kind.
pub const ACTIONS: &[&str] = &["new", "delete", "resize", "copy", "paste", "encryption", "mount", "swap", "name", "flags", "check", "label",
    "new-uuid", "information", "probe", "undo", "apply", "clear", "refresh", "create-table", "device-info", "fs-support", "power-off",
    "take-ownership"];

pub fn shortcuts() -> Vec<ShortcutSection> {
    vec![
        ("Partitions".into(), vec![
            Shortcut::new("Delete", "Delete the selected partition"),
            Shortcut::new("<Control>c", "Copy the selected partition"),
            Shortcut::new("<Control>v", "Paste into the selected free space"),
            Shortcut::any(&["Menu", "<Shift>F10"], "Open the partition menu"),
            Shortcut::new("Return", "Show partition information"),
        ]),
        ("Operations".into(), vec![
            Shortcut::new("<Control>z", "Undo the last operation"),
            Shortcut::new("<Control>Return", "Apply all operations"),
            Shortcut::new("F5", "Refresh devices"),
        ]),
    ]
}

/// A question or message (an `AlertDialog` unless a test hook answers it).
#[derive(Clone, Debug, PartialEq)]
pub struct Prompt {
    pub message: String,
    pub detail: String,
    pub buttons: Vec<String>,
}

/// `(prompt, answer)`: `answer(Some(index))`, `None` when dismissed.
pub type PromptHook = Rc<dyn Fn(&Prompt, Box<dyn FnOnce(Option<i32>)>)>;

/// Which row is selected, kept across refreshes.
#[derive(Clone, Debug, PartialEq)]
pub enum RowKey {
    Part(u64),
    Free { start: u64, depth: u8 },
}

impl RowKey {
    pub fn of(row: &Row) -> RowKey {
        if row.part.is_free() { RowKey::Free { start: row.part.start, depth: row.depth } } else { RowKey::Part(row.part.id) }
    }
}

pub struct Inner {
    pub window: gtk::ApplicationWindow,
    pub header: gtk::HeaderBar,
    pub device_list: gtk::StringList,
    pub device_choice: gtk::DropDown,
    pub apply_button: gtk::Button,
    pub undo_button: gtk::Button,
    pub refresh_button: gtk::Button,
    pub toolbar: gtk::Box,
    pub format_button: gtk::MenuButton,
    pub device_title: gtk::Label,
    pub device_caption: gtk::Label,
    pub bar: DeviceBar,
    pub list: gtk::StringList,
    pub selection: gtk::SingleSelection,
    pub table: gtk::ColumnView,
    pub pending: gtk::Revealer,
    pub pending_title: gtk::Label,
    pub pending_list: gtk::ListBox,
    pub status: gtk::Label,
    pub actions: HashMap<String, gio::SimpleAction>,
    pub menu_button: RefCell<Option<gtk::MenuButton>>,
    pub context_menu: RefCell<Option<gtk::PopoverMenu>>,

    pub backend: Rc<dyn Backend>,
    pub tools: RefCell<Tools>,
    /// The last scan (with probed usage merged in).
    pub devices: RefCell<Vec<Device>>,
    pub queue: RefCell<Queue>,
    /// Path of the shown device.
    pub current: RefCell<Option<String>>,
    pub selected: RefCell<Option<RowKey>>,
    pub clipboard: Cell<Option<u64>>,
    /// Probed usage by (path, start, size): `(used, minimum)`.
    pub probed: RefCell<HashMap<(String, u64, u64), (Option<u64>, Option<u64>)>>,
    pub descriptions: RefCell<Vec<String>>,
    pub new_numbers: RefCell<HashMap<u64, usize>>,
    pub prompt: RefCell<Option<PromptHook>>,
    /// Every message shown (tests read it).
    pub messages: RefCell<Vec<Prompt>>,
    pub helper_command: RefCell<Vec<String>>,
    /// Apply, probe or an immediate action is running.
    pub busy: Cell<bool>,
    pub scanning: Cell<bool>,
    pub scans: Cell<u32>,
    pub rescan_after: Cell<bool>,
    pub debounce: RefCell<Option<glib::SourceId>>,
    pub updating: Cell<bool>,
    pub progress: RefCell<Option<crate::progress::ProgressDialog>>,
    pub closed: Cell<bool>,
    _css: gtk::CssProvider,
    _theme: tessel_gtk::theme::WindowTheme,
}

#[derive(Clone)]
pub struct DisksWindow(pub Rc<Inner>);

impl std::ops::Deref for DisksWindow {
    type Target = Inner;
    fn deref(&self) -> &Inner { &self.0 }
}

fn tool_button(icon: &str, title: &str, action: &str) -> gtk::Button {
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    content.append(&tessel_gtk::utils::image(icon, 16));
    content.append(&gtk::Label::new(Some(&tr!(title))));
    let button = gtk::Button::builder().child(&content).action_name(format!("win.{action}")).build();
    button.set_tooltip_text(Some(&tr!(title)));
    accessible(&button, &tr!(title));
    button
}

fn icon_button(icon: &str, tooltip: &str, action: &str) -> gtk::Button {
    let button = gtk::Button::builder().child(&tessel_gtk::utils::image(icon, 16)).action_name(format!("win.{action}")).build();
    button.add_css_class("flat");
    button.set_tooltip_text(Some(&tr!(tooltip)));
    accessible(&button, &tr!(tooltip));
    button
}

/// Cell text of `column` for `row` (`names[i]` is the row's display name).
pub fn cell_text(row: &Row, name: &str, column: &str) -> String {
    let part = &row.part;
    let free = part.is_free();
    match column {
        "Partition" => name.to_owned(),
        "Name" => part.name.clone(),
        "File System" if free => tr!("unallocated"),
        "File System" => format::fs_text(part),
        "Mount Point" => format::mount_text(part),
        "Label" => match &part.encryption {
            Some(e) if part.label.is_empty() => e.inner_label.clone(),
            _ => part.label.clone(),
        },
        "Size" => format::size(part.size),
        "Used" if free || part.role == Role::Extended => DASH.into(),
        "Used" => format::size_opt(format::used_of(part)),
        "Unused" if free || part.role == Role::Extended => DASH.into(),
        "Unused" => format::size_opt(format::unused_of(part)),
        "Flags" => format::flags_text(&part.flags),
        _ => String::new(),
    }
}

impl DisksWindow {
    pub fn new(application: &gtk::Application, backend: Rc<dyn Backend>, tools: Tools) -> DisksWindow {
        let window = gtk::ApplicationWindow::builder().application(application).title(tr!("Disks")).build();
        window.set_default_size(1040, 720);
        window.set_size_request(760, 520);
        window.add_css_class("tessel-disks");
        let css = add_css(STYLE, Some(&WidgetExt::display(&window)), gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 31);
        let theme = tessel_gtk::theme::attach(&window, None);
        let header = headerbar(&tr!("Disks"));
        window.set_titlebar(Some(&header));

        let device_list = gtk::StringList::new(&[]);
        let device_choice = gtk::DropDown::builder().model(&device_list).build();
        device_choice.set_tooltip_text(Some(&tr!("Device")));
        accessible(&device_choice, &tr!("Device"));
        header.pack_start(&device_choice);
        let refresh_button = icon_button("view-refresh-symbolic", "Refresh devices (F5)", "refresh");
        header.pack_start(&refresh_button);
        let apply_button = gtk::Button::builder().label(tr!("Apply")).action_name("win.apply").build();
        apply_button.add_css_class("suggested-action");
        apply_button.set_tooltip_text(Some(&tr!("Apply all operations (Ctrl+Return)")));
        let undo_button = icon_button("edit-undo-symbolic", "Undo last operation (Ctrl+Z)", "undo");

        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        window.set_child(Some(&root));

        let toolbar = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        toolbar.add_css_class("disks-toolbar");
        for (icon, title, action) in [("list-add-symbolic", "New", "new"), ("edit-delete-symbolic", "Delete", "delete"),
                                      ("object-flip-horizontal-symbolic", "Resize/Move", "resize"), ("edit-copy-symbolic", "Copy", "copy"),
                                      ("edit-paste-symbolic", "Paste", "paste")] {
            toolbar.append(&tool_button(icon, title, action));
        }
        let format_button = gtk::MenuButton::builder().label(tr!("Format to")).build();
        format_button.set_tooltip_text(Some(&tr!("Format to")));
        toolbar.append(&format_button);
        toolbar.append(&tool_button("dialog-information-symbolic", "Information", "information"));
        let spacer = gtk::Box::builder().hexpand(true).build();
        toolbar.append(&spacer);
        toolbar.append(&tool_button("edit-undo-symbolic", "Undo", "undo"));
        root.append(&toolbar);

        let card = gtk::Box::new(gtk::Orientation::Vertical, 8);
        card.add_css_class("disks-card");
        card.add_css_class("card");
        let device_title = gtk::Label::builder().xalign(0.0).ellipsize(pango::EllipsizeMode::End).build();
        device_title.add_css_class("disks-device-title");
        let device_caption = gtk::Label::builder().xalign(0.0).ellipsize(pango::EllipsizeMode::End).build();
        device_caption.add_css_class("disks-caption");
        card.append(&device_title);
        card.append(&device_caption);
        root.append(&card);

        let list = gtk::StringList::new(&[]);
        let selection = gtk::SingleSelection::builder().model(&list).autoselect(false).can_unselect(true).build();
        let table = gtk::ColumnView::builder().model(&selection).show_row_separators(true).show_column_separators(false).build();
        accessible(&table, &tr!("Partitions"));
        let scroll = gtk::ScrolledWindow::builder().vexpand(true).hexpand(true).child(&table).build();
        scroll.add_css_class("disks-list-card");
        scroll.add_css_class("card");
        scroll.set_overflow(gtk::Overflow::Hidden);
        root.append(&scroll);

        let pending = gtk::Revealer::builder().transition_type(gtk::RevealerTransitionType::SlideUp).build();
        let pending_box = gtk::Box::new(gtk::Orientation::Vertical, 6);
        pending_box.add_css_class("disks-pending");
        pending_box.add_css_class("card");
        let pending_head = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let pending_title = gtk::Label::builder().xalign(0.0).hexpand(true).build();
        pending_title.add_css_class("disks-pending-title");
        pending_head.append(&pending_title);
        let undo_last = gtk::Button::builder().label(tr!("Undo Last")).action_name("win.undo").build();
        let clear_all = gtk::Button::builder().label(tr!("Clear All")).action_name("win.clear").build();
        pending_head.append(&undo_last);
        pending_head.append(&clear_all);
        pending_box.append(&pending_head);
        let pending_list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).build();
        accessible(&pending_list, &tr!("Pending operations"));
        let pending_scroll = gtk::ScrolledWindow::builder().child(&pending_list).max_content_height(150).propagate_natural_height(true).build();
        pending_scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        pending_box.append(&pending_scroll);
        pending.set_child(Some(&pending_box));
        root.append(&pending);

        let status = gtk::Label::builder().xalign(0.0).ellipsize(pango::EllipsizeMode::End).build();
        status.add_css_class("disks-status");
        root.append(&status);

        let weak_cell: Rc<RefCell<Weak<Inner>>> = Rc::new(RefCell::new(Weak::new()));
        let click_weak = weak_cell.clone();
        let bar = DeviceBar::new(Rc::new(move |row, button, presses, x, y| {
            if let Some(inner) = click_weak.borrow().upgrade() {
                DisksWindow(inner).bar_clicked(row, button, presses, x, y);
            }
        }));
        card.insert_child_after(&bar.area, Some(&device_caption));

        let mut actions = HashMap::new();
        let mut names: Vec<String> = ACTIONS.iter().map(|a| a.to_string()).collect();
        names.extend(FsKind::FORMATTABLE.iter().map(|k| format!("format-{}", k.id())));
        for name in names {
            let action = gio::SimpleAction::new(&name, None);
            window.add_action(&action);
            actions.insert(name, action);
        }

        let inner = Rc::new(Inner {
            window, header, device_list, device_choice, apply_button, undo_button, refresh_button, toolbar, format_button, device_title,
            device_caption, bar, list, selection, table, pending, pending_title, pending_list, status, actions,
            menu_button: RefCell::new(None), context_menu: RefCell::new(None), backend, tools: RefCell::new(tools),
            devices: RefCell::new(Vec::new()), queue: RefCell::new(Queue::new(Vec::new())), current: RefCell::new(None),
            selected: RefCell::new(None), clipboard: Cell::new(None), probed: RefCell::new(HashMap::new()), descriptions: RefCell::new(Vec::new()),
            new_numbers: RefCell::new(HashMap::new()), prompt: RefCell::new(None), messages: RefCell::new(Vec::new()),
            helper_command: RefCell::new(helper::helper_command()), busy: Cell::new(false), scanning: Cell::new(false), scans: Cell::new(0),
            rescan_after: Cell::new(false), debounce: RefCell::new(None), updating: Cell::new(false), progress: RefCell::new(None),
            closed: Cell::new(false), _css: css, _theme: theme,
        });
        weak_cell.replace(Rc::downgrade(&inner));
        let this = DisksWindow(inner);
        this.header.pack_end(&this.apply_button);
        this.header.pack_end(&this.undo_button);
        this.build_columns();
        this.connect_signals(application);
        this.update_view();
        this
    }

    fn weak(&self) -> Weak<Inner> { Rc::downgrade(&self.0) }

    fn with(weak: &Weak<Inner>, f: impl FnOnce(&DisksWindow)) {
        if let Some(inner) = weak.upgrade() {
            f(&DisksWindow(inner));
        }
    }

    // ------------------------------------------------------------ columns

    fn build_columns(&self) {
        for title in COLUMNS {
            let factory = gtk::SignalListItemFactory::new();
            factory.connect_setup(move |_, item| {
                let item = item.downcast_ref::<gtk::ListItem>().unwrap();
                let cell = gtk::Box::new(gtk::Orientation::Horizontal, 6);
                if title == "File System" {
                    let swatch = gtk::DrawingArea::builder().content_width(12).content_height(12).valign(gtk::Align::Center).build();
                    cell.append(&swatch);
                    let lock = gtk::Image::new();
                    lock.set_pixel_size(14);
                    cell.append(&lock);
                }
                let numeric = matches!(title, "Size" | "Used" | "Unused");
                let label = gtk::Label::builder().xalign(if numeric { 1.0 } else { 0.0 }).hexpand(true)
                    .ellipsize(pango::EllipsizeMode::End).build();
                cell.append(&label);
                item.set_child(Some(&cell));
            });
            let rows = self.bar.rows.clone();
            let names = self.bar.names.clone();
            factory.connect_bind(move |_, item| {
                let item = item.downcast_ref::<gtk::ListItem>().unwrap();
                let Some(index) = item.item().and_downcast::<gtk::StringObject>().and_then(|s| s.string().parse::<usize>().ok()) else { return };
                let Some(cell) = item.child().and_downcast::<gtk::Box>() else { return };
                let rows = rows.borrow();
                let Some(row) = rows.get(index) else { return };
                let name = names.borrow().get(index).cloned().unwrap_or_default();
                unsafe { cell.set_data("row-index", index) };
                let label = cell.last_child().and_downcast::<gtk::Label>().unwrap();
                let text = cell_text(row, &name, title);
                label.set_label(&text);
                label.set_tooltip_text(if text.is_empty() { None } else { Some(&text) });
                if title == "Partition" {
                    cell.set_margin_start(row.depth as i32 * 20);
                    if row.part.busy() {
                        label.set_tooltip_text(Some(&tr!("{name} is in use", name = name.as_str())));
                    }
                }
                if title == "File System" {
                    let swatch = cell.first_child().and_downcast::<gtk::DrawingArea>().unwrap();
                    let colour = if row.part.role == Role::Extended { bar::EXTENDED_COLOUR } else { row.part.fs.colour() };
                    let (r, g, b) = bar::parse_colour(colour);
                    swatch.set_draw_func(move |_, cr, w, h| {
                        cr.set_source_rgb(r, g, b);
                        cr.arc(w as f64 / 2.0, h as f64 / 2.0, (w.min(h) as f64) / 2.0, 0.0, std::f64::consts::TAU);
                        let _ = cr.fill();
                    });
                    let lock = swatch.next_sibling().and_downcast::<gtk::Image>().unwrap();
                    match &row.part.encryption {
                        Some(e) => {
                            lock.set_icon_name(Some(if e.open { "changes-allow-symbolic" } else { "changes-prevent-symbolic" }));
                            lock.set_tooltip_text(Some(&if e.open { tr!("Encryption open") } else { tr!("Encryption locked") }));
                            lock.set_visible(true);
                        }
                        None => lock.set_visible(false),
                    }
                }
            });
            let expand = matches!(title, "Partition" | "Mount Point");
            let column = gtk::ColumnViewColumn::builder().title(tr!(title)).factory(&factory).expand(expand).resizable(true).build();
            self.table.append_column(&column);
        }
    }

    // ------------------------------------------------------------ signals

    fn connect_signals(&self, application: &gtk::Application) {
        let w = self.weak();
        self.device_choice.connect_selected_notify(move |choice| Self::with(&w, |m| {
            if m.updating.get() {
                return;
            }
            let path = m.queue.borrow().simulated().get(choice.selected() as usize).map(|d| d.path.clone());
            if path.is_some() {
                m.current.replace(path);
                m.selected.replace(None);
                m.update_view();
            }
        }));
        let w = self.weak();
        self.selection.connect_selection_changed(move |selection, _, _| Self::with(&w, |m| {
            if m.updating.get() {
                return;
            }
            let index = selection.selected();
            let key = m.bar.rows.borrow().get(index as usize).map(RowKey::of);
            m.selected.replace(key);
            m.bar.select(if index == gtk::INVALID_LIST_POSITION { None } else { Some(index as usize) });
            m.update_actions();
        }));
        let w = self.weak();
        self.table.connect_activate(move |_, _| Self::with(&w, |m| m.activate("information")));
        let context = gtk::GestureClick::builder().button(3).build();
        let w = self.weak();
        context.connect_pressed(move |gesture, _, x, y| Self::with(&w, |m| {
            if let Some(index) = m.row_at(x, y) {
                m.select_index(index);
            }
            m.popup_context_menu(gesture.widget().as_ref(), Some((x, y)));
        }));
        self.table.add_controller(context);
        let keys = gtk::EventControllerKey::new();
        let w = self.weak();
        keys.connect_key_pressed(move |_, key, _, modifiers| {
            let shift_f10 = key == gdk::Key::F10 && modifiers.contains(gdk::ModifierType::SHIFT_MASK);
            if key == gdk::Key::Menu || shift_f10 {
                let mut handled = false;
                Self::with(&w, |m| handled = m.popup_context_menu(None, None));
                if handled {
                    return glib::Propagation::Stop;
                }
            }
            glib::Propagation::Proceed
        });
        self.window.add_controller(keys);

        for (name, action) in &self.actions {
            let w = self.weak();
            let name = name.clone();
            action.connect_activate(move |_, _| Self::with(&w, |m| m.activate(&name)));
        }
        for (action, accels) in [("win.delete", &["Delete"][..]), ("win.undo", &["<Control>z"]), ("win.copy", &["<Control>c"]),
                                 ("win.paste", &["<Control>v"]), ("win.apply", &["<Control>Return", "<Control>KP_Enter"]), ("win.refresh", &["F5"])] {
            application.set_accels_for_action(action, accels);
        }

        let menu = gio::Menu::new();
        let device = gio::Menu::new();
        device.append(Some(&tr!("Create Partition Table…")), Some("win.create-table"));
        device.append(Some(&tr!("Device Information…")), Some("win.device-info"));
        device.append(Some(&tr!("Power Off Drive")), Some("win.power-off"));
        menu.append_section(Some(&tr!("Device")), &device);
        let view = gio::Menu::new();
        view.append(Some(&tr!("File System Support…")), Some("win.fs-support"));
        view.append(Some(&tr!("Refresh Devices")), Some("win.refresh"));
        menu.append_section(None, &view);
        let details = AboutDetails { name: "Disks".into(), icon: "drive-harddisk".into(),
                                     comments: Some("Create, resize, move, copy and format partitions".into()), ..Default::default() };
        let button = install_app_menu(application, &self.window, MenuTarget::Model(menu), details, shortcuts(), Some(&self.header), None);
        self.menu_button.replace(Some(button));
        // The menu button packs at the very end; keep Apply and Undo before it.
        self.header.remove(&self.apply_button);
        self.header.remove(&self.undo_button);
        self.header.pack_end(&self.apply_button);
        self.header.pack_end(&self.undo_button);

        let w = self.weak();
        let strong = RefCell::new(Some(self.0.clone()));
        self.window.connect_close_request(move |_| {
            let mut stop = false;
            Self::with(&w, |m| {
                if m.busy.get() && m.progress.borrow().is_some() {
                    m.show_message(&tr!("Operations are being applied"), &tr!("Wait until all operations have finished before closing Disks."));
                    stop = true;
                } else {
                    m.closed.set(true);
                    if let Some(source) = m.debounce.borrow_mut().take() {
                        source.remove();
                    }
                }
            });
            if stop { glib::Propagation::Stop } else { glib::Propagation::Proceed }
        });
        self.window.connect_destroy(move |_| { strong.borrow_mut().take(); });
        let w = self.weak();
        self.backend.watch(Rc::new(move || Self::with(&w, |m| m.schedule_refresh())));
    }

    // ------------------------------------------------------------ devices

    /// Rescan through the backend.
    pub fn refresh(&self) { self.refresh_with(false); }

    /// `clear`: drop every pending operation (after Apply).
    pub fn refresh_with(&self, clear: bool) {
        if self.closed.get() {
            return;
        }
        if self.scanning.get() {
            self.rescan_after.set(true);
            return;
        }
        self.scanning.set(true);
        self.status.set_label(&tr!("Scanning devices…"));
        let floor = self.queue.borrow().simulated().iter().flat_map(|d| d.partitions.iter().flat_map(|p| std::iter::once(p.id).chain(p.children.iter().map(|c| c.id))))
            .max().unwrap_or(0) + 1;
        let w = self.weak();
        self.backend.scan(floor, Box::new(move |result| Self::with(&w, |m| {
            m.scanning.set(false);
            m.scans.set(m.scans.get() + 1);
            match result {
                Ok(devices) => m.set_devices(devices, clear),
                Err(error) => {
                    m.status.set_label(&tr!("Could not read devices: {error}", error = error.as_str()));
                    m.show_message(&tr!("Could not read devices from UDisks2"), &error);
                }
            }
            if m.rescan_after.replace(false) {
                m.refresh_with(false);
            }
        })));
    }

    fn schedule_refresh(&self) {
        if self.closed.get() {
            return;
        }
        if let Some(source) = self.debounce.borrow_mut().take() {
            source.remove();
        }
        let w = self.weak();
        let source = glib::timeout_add_local_once(std::time::Duration::from_millis(400), move || Self::with(&w, |m| {
            m.debounce.replace(None);
            // Apply refreshes when it finishes; changes it causes are expected.
            if !m.busy.get() {
                m.refresh();
            }
        }));
        self.debounce.replace(Some(source));
    }

    fn merge_probed(&self, devices: &mut [Device]) {
        let probed = self.probed.borrow();
        let visit = |p: &mut tessel_disks_engine::model::Partition| {
            if let Some(path) = &p.path {
                if let Some((used, minimum)) = probed.get(&(path.clone(), p.start, p.size)) {
                    if p.used.is_none() {
                        p.used = *used;
                    }
                    p.minimum = *minimum;
                }
            }
        };
        for device in devices.iter_mut() {
            for part in device.partitions.iter_mut() {
                visit(part);
                for child in part.children.iter_mut() {
                    visit(child);
                }
            }
        }
    }

    /// A new scan: keep pending operations when they still validate (GParted drops them otherwise).
    pub fn set_devices(&self, mut devices: Vec<Device>, clear: bool) {
        self.merge_probed(&mut devices);
        self.devices.replace(devices.clone());
        let tools = self.tools.borrow().clone();
        let dropped = {
            let mut queue = self.queue.borrow_mut();
            if clear || queue.operations().is_empty() {
                *queue = Queue::new(devices);
                false
            } else {
                !queue.rescan(devices, &tools)
            }
        };
        if dropped {
            self.show_message(&tr!("Pending operations were removed"),
                              &tr!("The devices changed, so the pending operations no longer apply and have been removed."));
        }
        let simulated = self.queue.borrow().simulated().to_vec();
        let keep = self.current.borrow().clone().filter(|p| simulated.iter().any(|d| &d.path == p));
        self.current.replace(keep.or_else(|| simulated.first().map(|d| d.path.clone())));
        self.after_queue_change();
        self.status.set_label(&tr!("{count} devices", count = simulated.len() as i64));
        self.update_status();
    }

    /// The shown device as it will be after the pending operations.
    pub fn current_device(&self) -> Option<Device> {
        let current = self.current.borrow().clone()?;
        self.queue.borrow().simulated().iter().find(|d| d.path == current).cloned()
    }

    pub fn set_current(&self, path: &str) {
        let index = self.queue.borrow().simulated().iter().position(|d| d.path == path);
        if let Some(index) = index {
            self.current.replace(Some(path.to_owned()));
            self.selected.replace(None);
            self.update_view();
            self.updating.set(true);
            self.device_choice.set_selected(index as u32);
            self.updating.set(false);
        }
    }

    fn after_queue_change(&self) {
        let tools = self.tools.borrow().clone();
        let (texts, numbers) = format::describe_queue(&self.queue.borrow(), &tools);
        self.descriptions.replace(texts);
        self.new_numbers.replace(numbers);
        self.update_view();
    }

    /// Rebuild the selector, bar, list and pending panel from the queue's simulated devices.
    pub fn update_view(&self) {
        self.updating.set(true);
        let simulated = self.queue.borrow().simulated().to_vec();
        let labels: Vec<String> = simulated.iter().map(|d| {
            let size = format::size(d.size);
            if d.model.is_empty() { format!("{} ({size})", d.path) } else { format!("{} — {} ({size})", d.model, d.path) }
        }).collect();
        let refs: Vec<&str> = labels.iter().map(String::as_str).collect();
        let existing: Vec<String> = (0..self.device_list.n_items()).filter_map(|i| self.device_list.string(i).map(|s| s.to_string())).collect();
        if existing != labels {
            self.device_list.splice(0, self.device_list.n_items(), &refs);
        }
        let current_index = self.current.borrow().as_ref().and_then(|p| simulated.iter().position(|d| &d.path == p));
        if let Some(index) = current_index {
            self.device_choice.set_selected(index as u32);
        }
        let device = current_index.map(|i| simulated[i].clone());
        let rows = device.as_ref().map(|d| bar::rows(&d.layout())).unwrap_or_default();
        let numbers = self.new_numbers.borrow().clone();
        let names: Vec<String> = rows.iter().map(|r| format::partition_name(&r.part, &numbers)).collect();
        let key = self.selected.borrow().clone();
        let selected = key.as_ref().and_then(|k| rows.iter().position(|r| &RowKey::of(r) == k));
        if selected.is_none() {
            self.selected.replace(None);
        }
        match &device {
            Some(d) => {
                let title = if d.model.is_empty() { d.path.clone() } else { format!("{} — {}", d.model, d.path) };
                self.device_title.set_label(&title);
                let mut caption = tr!("{size} · {table} partition table", size = format::size(d.size), table = format::table_name(d.table));
                if d.table == TableKind::None {
                    caption = tr!("{size} · no partition table", size = format::size(d.size));
                }
                if d.read_only {
                    caption += &tr!(" · read-only");
                }
                if d.removable {
                    caption += &tr!(" · removable");
                }
                self.device_caption.set_label(&caption);
            }
            None => {
                self.device_title.set_label(&tr!("No devices found"));
                self.device_caption.set_label("");
            }
        }
        self.bar.set(rows.clone(), names, selected);
        let strings: Vec<String> = (0..rows.len()).map(|i| i.to_string()).collect();
        let refs: Vec<&str> = strings.iter().map(String::as_str).collect();
        self.list.splice(0, self.list.n_items(), &refs);
        self.selection.set_selected(selected.map(|i| i as u32).unwrap_or(gtk::INVALID_LIST_POSITION));
        self.updating.set(false);

        remove_children(&self.pending_list);
        let texts = self.descriptions.borrow().clone();
        for (i, text) in texts.iter().enumerate() {
            let label = gtk::Label::builder().label(format!("{}. {text}", i + 1)).xalign(0.0).wrap(true).build();
            self.pending_list.append(&label);
        }
        self.pending_title.set_label(&match texts.len() {
            1 => tr!("1 operation pending"),
            n => tr!("{count} operations pending", count = n as i64),
        });
        self.pending.set_reveal_child(!texts.is_empty());
        self.update_actions();
        self.update_status();
    }

    pub fn rows(&self) -> Vec<Row> { self.bar.rows.borrow().clone() }

    pub fn row_names(&self) -> Vec<String> { self.bar.names.borrow().clone() }

    pub fn selected_row(&self) -> Option<Row> {
        let index = self.selection.selected();
        self.bar.rows.borrow().get(index as usize).cloned()
    }

    pub fn select_index(&self, index: usize) { self.selection.set_selected(index as u32); }

    /// Select the row showing `path` (or the free space starting at `start`).
    pub fn select_path(&self, path: &str) -> bool {
        let index = self.bar.rows.borrow().iter().position(|r| r.part.path.as_deref() == Some(path));
        index.map(|i| self.select_index(i)).is_some()
    }

    pub fn select_free(&self, nth: usize) -> bool {
        let index = self.bar.rows.borrow().iter().enumerate().filter(|(_, r)| r.part.is_free()).nth(nth).map(|(i, _)| i);
        index.map(|i| self.select_index(i)).is_some()
    }

    fn row_at(&self, x: f64, y: f64) -> Option<usize> {
        let mut widget = self.table.pick(x, y, gtk::PickFlags::DEFAULT);
        while let Some(current) = widget {
            if let Some(index) = unsafe { current.data::<usize>("row-index") } {
                return Some(unsafe { *index.as_ref() });
            }
            if current == *self.table.upcast_ref::<gtk::Widget>() {
                break;
            }
            widget = current.parent();
        }
        None
    }

    fn bar_clicked(&self, row: Option<usize>, button: u32, presses: i32, x: f64, y: f64) {
        let Some(row) = row else { return };
        self.select_index(row);
        if button == 3 {
            let area = self.bar.area.clone().upcast::<gtk::Widget>();
            self.popup_context_menu(Some(&area), Some((x, y)));
        } else if presses == 2 {
            self.activate("information");
        }
    }

    fn update_status(&self) {
        let Some(row) = self.selected_row() else {
            if let Some(device) = self.current_device() {
                let parts = bar::rows(&device.layout()).iter().filter(|r| !r.part.is_free()).count();
                self.status.set_label(&tr!("{device}: {count} partitions", device = device.path.as_str(), count = parts as i64));
            }
            return;
        };
        let name = format::partition_name(&row.part, &self.new_numbers.borrow());
        let mut parts = vec![name, format::size(row.part.size)];
        if !row.part.is_free() {
            parts.insert(1, format::fs_text(&row.part));
            if let Some(used) = format::used_of(&row.part) {
                parts.push(tr!("{size} used", size = format::size(used)));
            }
            let mounts = format::mount_text(&row.part);
            if !mounts.is_empty() {
                parts.push(tr!("mounted at {points}", points = mounts.as_str()));
            }
        }
        self.status.set_label(&parts.join(" · "));
    }

    // ------------------------------------------------------------ actions

    pub fn action_enabled(&self, name: &str) -> bool { self.actions.get(name).is_some_and(|a| a.is_enabled()) }

    fn set_enabled(&self, name: &str, enabled: bool) {
        if let Some(action) = self.actions.get(name) {
            action.set_enabled(enabled);
        }
    }

    /// Enable each action for the selection, the queue and whether something is running.
    pub fn update_actions(&self) {
        let busy = self.busy.get();
        let queued = !self.queue.borrow().operations().is_empty();
        let device = self.current_device();
        let row = self.selected_row();
        let tools = self.tools.borrow().clone();
        let writable = device.as_ref().is_some_and(|d| !d.read_only) && !busy;
        let part = row.as_ref().map(|r| &r.part).filter(|p| !p.is_free());
        let free = row.as_ref().is_some_and(|r| r.part.is_free());
        let plain = part.filter(|p| p.role != Role::Extended);
        let supports = |test: fn(&tessel_disks_engine::caps::Support) -> bool| plain.is_some_and(|p| test(&support(&p.fs, &tools)));
        let on_disk = part.is_some_and(|p| p.path.is_some());
        self.set_enabled("new", writable && free);
        self.set_enabled("delete", writable && part.is_some_and(|p| p.role != Role::WholeDisk && !p.busy()));
        self.set_enabled("resize", writable && part.is_some_and(|p| p.role != Role::WholeDisk));
        self.set_enabled("copy", !busy && plain.is_some_and(|p| !p.busy() && !matches!(p.fs, FsKind::Unallocated | FsKind::Unformatted | FsKind::Cleared)));
        self.set_enabled("paste", writable && free && self.clipboard.get().is_some());
        for kind in FsKind::FORMATTABLE.iter() {
            let ok = writable && plain.is_some_and(|p| !p.busy()) && support(kind, &tools).create;
            self.set_enabled(&format!("format-{}", kind.id()), ok);
        }
        self.format_button.set_sensitive(writable && plain.is_some_and(|p| !p.busy()));
        self.format_button.set_menu_model(Some(&self.format_menu()));
        let immediate = !busy && !queued && on_disk;
        self.set_enabled("encryption", immediate && plain.is_some_and(|p| p.fs == FsKind::Luks
            && p.encryption.as_ref().is_none_or(|e| !e.open || e.inner_mount_points.is_empty())));
        self.set_enabled("mount", immediate && plain.is_some_and(|p| mountable(p).is_some()));
        self.set_enabled("take-ownership", !busy && on_disk && plain.is_some_and(|p| ownable(p).is_some()));
        self.set_enabled("swap", immediate && plain.is_some_and(|p| p.fs == FsKind::Swap));
        let table = device.as_ref().map(|d| d.table).unwrap_or(TableKind::None);
        self.set_enabled("name", writable && table == TableKind::Gpt && part.is_some());
        self.set_enabled("flags", writable && table != TableKind::None && part.is_some_and(|p| p.role != Role::WholeDisk));
        self.set_enabled("check", writable && supports(|s| s.check));
        self.set_enabled("label", writable && supports(|s| s.label));
        self.set_enabled("new-uuid", writable && supports(|s| s.uuid));
        self.set_enabled("information", row.is_some());
        self.set_enabled("probe", !busy && on_disk && plain.is_some_and(|p| format::used_of(p).is_none() && probeable(&p.fs)));
        self.set_enabled("undo", !busy && queued);
        self.set_enabled("clear", !busy && queued);
        self.set_enabled("apply", !busy && queued);
        self.set_enabled("refresh", !busy);
        self.set_enabled("create-table", writable && device.as_ref().is_some_and(|d| !d.partitions.iter().any(|p| p.busy())));
        self.set_enabled("device-info", device.is_some());
        self.set_enabled("fs-support", true);
        self.set_enabled("power-off", !busy && !queued && device.as_ref().is_some_and(|d| d.removable && !d.partitions.iter().any(|p| p.busy())));
        self.update_status();
    }

    /// Run a window action by name (the `win.<name>` handlers).
    pub fn activate(&self, name: &str) {
        if self.closed.get() || !self.action_enabled(name) {
            return;
        }
        if let Some(id) = name.strip_prefix("format-") {
            if let Some(part) = self.selected_row() {
                self.push(Operation::Format { id: part.part.id, fs: FsKind::from_id(id) });
            }
            return;
        }
        let row = self.selected_row();
        let id = row.as_ref().map(|r| r.part.id).unwrap_or(0);
        match name {
            "new" => { self.new_partition_dialog(); }
            "delete" => {
                if self.push(Operation::Delete { id }).is_some() && self.clipboard.get() == Some(id) {
                    self.clipboard.set(None);
                }
            }
            "resize" => { self.resize_dialog(); }
            "copy" => {
                self.clipboard.set(Some(id));
                self.status.set_label(&tr!("Copied {partition}", partition = format::partition_name(&row.unwrap().part, &self.new_numbers.borrow())));
                self.update_actions();
            }
            "paste" => { self.paste_dialog(); }
            "encryption" => self.toggle_encryption(),
            "mount" => self.toggle_mount(),
            "swap" => {
                let part = row.unwrap().part;
                let path = part.path.clone().unwrap_or_default();
                self.act(if part.swap_active { Action::SwapOff(path) } else { Action::SwapOn(path) });
            }
            "name" => { self.name_dialog(); }
            "flags" => { self.flags_dialog(); }
            "check" => { self.push(Operation::Check { id }); }
            "label" => { self.label_dialog(); }
            "new-uuid" => { self.push(Operation::NewUuid { id }); }
            "information" => { self.information_dialog(); }
            "probe" => {
                let part = row.unwrap().part;
                if let Some(path) = part.path.clone() {
                    self.probe(vec![(path, part.fs.clone())], Box::new(|_, _| {}));
                }
            }
            "undo" => self.undo(),
            "clear" => self.clear(),
            "apply" => self.apply(),
            "refresh" => self.refresh(),
            "create-table" => { self.create_table_dialog(); }
            "device-info" => { self.device_information_dialog(); }
            "fs-support" => { self.support_dialog(); }
            "power-off" => self.power_off(),
            "take-ownership" => { self.take_ownership_dialog(); }
            _ => {}
        }
    }

    /// "Format to" submenu: every formattable kind, with the programs to install when missing.
    pub fn format_menu(&self) -> gio::Menu {
        let menu = gio::Menu::new();
        let tools = self.tools.borrow().clone();
        for kind in FsKind::FORMATTABLE.iter() {
            let s = support(kind, &tools);
            let label = if s.create || s.missing.is_empty() { kind.display_name() } else {
                tr!("{fs} (install {programs})", fs = kind.display_name(), programs = s.missing.join(", "))
            };
            menu.append(Some(&label), Some(&format!("win.format-{}", kind.id())));
        }
        menu
    }

    /// The partition menu for the current selection.
    pub fn context_menu_model(&self) -> gio::Menu {
        let menu = gio::Menu::new();
        let part = self.selected_row().map(|r| r.part);
        let section = |items: &[(String, &str)]| {
            let section = gio::Menu::new();
            for (label, action) in items {
                section.append(Some(label), Some(&format!("win.{action}")));
            }
            section
        };
        menu.append_section(None, &section(&[(tr!("New"), "new"), (tr!("Delete"), "delete")]));
        menu.append_section(None, &section(&[(tr!("Resize/Move"), "resize"), (tr!("Copy"), "copy"), (tr!("Paste"), "paste")]));
        let format = gio::Menu::new();
        format.append_submenu(Some(&tr!("Format to")), &self.format_menu());
        menu.append_section(None, &format);
        let mut toggles = Vec::new();
        if let Some(p) = &part {
            if p.fs == FsKind::Luks {
                let open = p.encryption.as_ref().is_some_and(|e| e.open);
                toggles.push((if open { tr!("Close Encryption") } else { tr!("Open Encryption") }, "encryption"));
            }
            if p.fs == FsKind::Swap {
                toggles.push((if p.swap_active { tr!("Swap Off") } else { tr!("Swap On") }, "swap"));
            } else if let Some((_, mounted)) = mountable(p) {
                toggles.push((if mounted { tr!("Unmount") } else { tr!("Mount") }, "mount"));
            }
        }
        if part.as_ref().is_some_and(|p| ownable(p).is_some()) {
            toggles.push((tr!("Take Ownership…"), "take-ownership"));
        }
        if !toggles.is_empty() {
            menu.append_section(None, &section(&toggles));
        }
        menu.append_section(None, &section(&[(tr!("Name Partition…"), "name"), (tr!("Manage Flags…"), "flags"), (tr!("Check"), "check"),
                                             (tr!("Label File System…"), "label"), (tr!("New UUID"), "new-uuid")]));
        menu.append_section(None, &section(&[(tr!("Read Used Space"), "probe"), (tr!("Information"), "information")]));
        menu
    }

    pub fn popup_context_menu(&self, parent: Option<&gtk::Widget>, at: Option<(f64, f64)>) -> bool {
        if self.closed.get() || self.selected_row().is_none() {
            return false;
        }
        if let Some(old) = self.context_menu.borrow_mut().take() {
            old.popdown();
            old.unparent();
        }
        let parent = parent.cloned().unwrap_or_else(|| self.table.clone().upcast());
        let popup = gtk::PopoverMenu::from_model(Some(&self.context_menu_model()));
        popup.set_parent(&parent);
        popup.set_has_arrow(false);
        if let Some((x, y)) = at {
            popup.set_pointing_to(Some(&gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
        }
        let w = self.weak();
        popup.connect_closed(move |popup| {
            let popup = popup.clone();
            let w = w.clone();
            glib::idle_add_local_once(move || {
                Self::with(&w, |m| {
                    if m.context_menu.borrow().as_ref() == Some(&popup) {
                        m.context_menu.replace(None);
                    }
                });
                if popup.parent().is_some() {
                    popup.unparent();
                }
            });
        });
        popup.popup();
        self.context_menu.replace(Some(popup));
        true
    }

    // ------------------------------------------------------------ queue

    /// Validate and queue; shows the refusal and returns `None` when refused.
    pub fn push(&self, operation: Operation) -> Option<Option<u64>> {
        let tools = self.tools.borrow().clone();
        let result = self.queue.borrow_mut().push(operation, &tools);
        match result {
            Ok(id) => {
                self.after_queue_change();
                Some(id)
            }
            Err(refusal) => {
                self.show_refusal(&refusal);
                None
            }
        }
    }

    pub fn show_refusal(&self, refusal: &Refusal) {
        self.show_message(&tr!("This operation cannot be added"), &format::refusal(refusal));
    }

    pub fn undo(&self) {
        if self.queue.borrow_mut().undo().is_some() {
            self.after_queue_change();
        }
    }

    pub fn clear(&self) {
        self.queue.borrow_mut().clear();
        self.after_queue_change();
    }

    // ------------------------------------------------------------ prompts

    pub fn ask(&self, prompt: Prompt, answer: Box<dyn FnOnce(Option<i32>)>) {
        self.messages.borrow_mut().push(prompt.clone());
        let hook = self.prompt.borrow().clone();
        match hook {
            Some(hook) => hook(&prompt, answer),
            None => {
                let buttons: Vec<&str> = prompt.buttons.iter().map(String::as_str).collect();
                let dialog = gtk::AlertDialog::builder().message(&prompt.message).detail(&prompt.detail).buttons(buttons).modal(true)
                    .cancel_button(0).default_button(0).build();
                dialog.choose(Some(&self.window), None::<&gio::Cancellable>, move |result| answer(result.ok()));
            }
        }
    }

    pub fn show_message(&self, message: &str, detail: &str) {
        self.ask(Prompt { message: message.to_owned(), detail: detail.to_owned(), buttons: vec![tr!("OK")] }, Box::new(|_| {}));
    }

    // ------------------------------------------------------------ immediate actions

    pub fn act(&self, action: Action) {
        if self.busy.get() {
            return;
        }
        self.busy.set(true);
        self.update_actions();
        self.status.set_label(&tr!("Working…"));
        let w = self.weak();
        let label = action.to_string();
        self.backend.act(action, Box::new(move |result| Self::with(&w, |m| {
            m.busy.set(false);
            if let Err(error) = result {
                m.show_message(&tr!("Could not complete “{action}”", action = label.as_str()), &error);
            }
            m.refresh();
        })));
    }

    fn toggle_mount(&self) {
        let Some(part) = self.selected_row().map(|r| r.part) else { return };
        let Some((path, mounted)) = mountable(&part) else { return };
        self.act(if mounted { Action::Unmount(path) } else { Action::Mount(path) });
    }

    fn toggle_encryption(&self) {
        let Some(part) = self.selected_row().map(|r| r.part) else { return };
        let path = part.path.clone().unwrap_or_default();
        if part.encryption.as_ref().is_some_and(|e| e.open) {
            self.act(Action::Lock(path));
        } else {
            self.unlock_dialog();
        }
    }

    fn power_off(&self) {
        let Some(device) = self.current_device() else { return };
        let path = device.path.clone();
        let w = self.weak();
        self.ask(Prompt { message: tr!("Power off {device}?", device = path.as_str()),
                          detail: tr!("The drive is stopped so it can be removed safely."), buttons: vec![tr!("Cancel"), tr!("Power Off Drive")] },
                 Box::new(move |answer| if answer == Some(1) { Self::with(&w, |m| m.act(Action::PowerOff(path))) }));
    }

    // ------------------------------------------------------------ helper

    /// Read used space and minimum size of unmounted file systems through the
    /// helper, store them in the scan and re-validate the queue, then `then(ok)`.
    pub fn probe(&self, items: Vec<(String, FsKind)>, then: Box<dyn FnOnce(&DisksWindow, bool)>) {
        if self.busy.get() || items.is_empty() {
            return;
        }
        self.busy.set(true);
        self.update_actions();
        self.status.set_label(&tr!("Reading used space…"));
        let results: Rc<RefCell<Vec<(String, Option<u64>, Option<u64>)>>> = Rc::default();
        let errors: Rc<RefCell<Vec<String>>> = Rc::default();
        let (r, e) = (results.clone(), errors.clone());
        let on_event: Rc<dyn Fn(helper::HelperEvent)> = Rc::new(move |event| match event {
            helper::HelperEvent::Probe { path, used, minimum } => r.borrow_mut().push((path, used, minimum)),
            helper::HelperEvent::Error(text) => e.borrow_mut().push(text),
            _ => {}
        });
        let w = self.weak();
        let request = helper::probe_request(&items);
        let argv = self.helper_command.borrow().clone();
        helper::run(argv, request, on_event, Box::new(move |exit| Self::with(&w, |m| {
            m.busy.set(false);
            let results = results.borrow().clone();
            let ok = !results.is_empty() && results.iter().all(|(_, used, _)| used.is_some());
            if exit.authorization_failed() {
                m.show_message(&tr!("Authorization failed"), &tr!("Reading the used space needs administrator rights."));
            } else if !ok {
                let mut detail = errors.borrow().join("\n");
                if let Some(error) = &exit.spawn_error {
                    detail = error.clone();
                }
                if detail.is_empty() {
                    detail = exit.stderr.trim().to_owned();
                }
                m.show_message(&tr!("Could not read the used space"), &detail);
            }
            m.store_probe(&results);
            then(m, ok);
        })));
    }

    /// Merge probe results into the scan and the queue (like a rescan).
    pub fn store_probe(&self, results: &[(String, Option<u64>, Option<u64>)]) {
        let devices = self.devices.borrow().clone();
        {
            let mut probed = self.probed.borrow_mut();
            for device in devices.iter() {
                for part in device.partitions.iter().flat_map(|p| std::iter::once(p).chain(p.children.iter())) {
                    if let Some((_, used, minimum)) = results.iter().find(|(path, _, _)| part.path.as_deref() == Some(path.as_str())) {
                        probed.insert((part.path.clone().unwrap(), part.start, part.size), (*used, *minimum));
                    }
                }
            }
        }
        self.set_devices(devices, false);
    }

    /// Confirm, then run every pending operation through the helper.
    pub fn apply(&self) {
        let count = self.queue.borrow().operations().len();
        if count == 0 || self.busy.get() {
            return;
        }
        let tools = self.tools.borrow().clone();
        let plan = self.queue.borrow().plan(&tools);
        let (expect, steps) = match plan {
            Ok(plan) => plan,
            Err(refusal) => {
                self.show_message(&tr!("The operations cannot be applied"), &format::refusal(&refusal));
                return;
            }
        };
        let request = helper::apply_request(&expect, &steps);
        if request.len() > helper::MAX_REQUEST {
            self.show_message(&tr!("The operations cannot be applied"), &tr!("Too many operations at once. Apply some of them first."));
            return;
        }
        let message = if count == 1 { tr!("Apply 1 operation?") } else { tr!("Apply {count} operations?", count = count as i64) };
        let w = self.weak();
        self.ask(Prompt { message, detail: tr!("Editing partitions can cause data loss; back up first."),
                          buttons: vec![tr!("Cancel"), tr!("Apply")] },
                 Box::new(move |answer| if answer == Some(1) { Self::with(&w, |m| m.run_apply(steps, request)) }));
    }

    fn run_apply(&self, steps: Vec<tessel_disks_engine::steps::Step>, request: String) {
        if self.busy.get() {
            return;
        }
        self.busy.set(true);
        self.update_actions();
        let progress = crate::progress::ProgressDialog::new(self, &steps);
        self.progress.replace(Some(progress.clone()));
        let events = progress.clone();
        let w = self.weak();
        let argv = self.helper_command.borrow().clone();
        helper::run(argv, request, Rc::new(move |event| events.event(&event)), Box::new(move |exit| Self::with(&w, |m| {
            m.busy.set(false);
            let ran = progress.finish(&exit);
            if ran {
                // GParted's behaviour: whatever happened, rescan and drop the queue.
                m.probed.borrow_mut().clear();
                m.clipboard.set(None);
                m.refresh_with(true);
            } else {
                m.update_actions();
            }
        })));
    }
}

/// `(path to mount or unmount, mounted)`: the partition itself, or the open
/// LUKS container's cleartext device.
pub fn mountable(part: &tessel_disks_engine::model::Partition) -> Option<(String, bool)> {
    if let Some(e) = &part.encryption {
        if !e.open || e.inner_fs.as_ref().is_none_or(|fs| !has_filesystem(fs)) {
            return None;
        }
        return Some((e.cleartext_path.clone()?, !e.inner_mount_points.is_empty()));
    }
    if !has_filesystem(&part.fs) {
        return None;
    }
    Some((part.path.clone()?, !part.mount_points.is_empty()))
}

/// `(path, label or path)` of a mounted file system whose top folder can be
/// given to the user (`Filesystem.TakeOwnership`: Unix-owner file systems only).
pub fn ownable(part: &tessel_disks_engine::model::Partition) -> Option<(String, String)> {
    let owner_fs = |fs: &FsKind| matches!(fs, FsKind::Ext2 | FsKind::Ext3 | FsKind::Ext4 | FsKind::Btrfs | FsKind::Xfs | FsKind::F2fs);
    if let Some(e) = &part.encryption {
        if e.open && !e.inner_mount_points.is_empty() && e.inner_fs.as_ref().is_some_and(owner_fs) {
            let path = e.cleartext_path.clone()?;
            let name = if e.inner_label.is_empty() { path.clone() } else { e.inner_label.clone() };
            return Some((path, name));
        }
        return None;
    }
    if part.mount_points.is_empty() || !owner_fs(&part.fs) {
        return None;
    }
    let path = part.path.clone()?;
    let name = if part.label.is_empty() { path.clone() } else { part.label.clone() };
    Some((path, name))
}

fn has_filesystem(fs: &FsKind) -> bool {
    !matches!(fs, FsKind::Swap | FsKind::Luks | FsKind::LvmPv | FsKind::Unformatted | FsKind::Cleared | FsKind::Unallocated)
}

/// The helper can report usage for these.
pub fn probeable(fs: &FsKind) -> bool {
    matches!(fs, FsKind::Ext2 | FsKind::Ext3 | FsKind::Ext4 | FsKind::Btrfs | FsKind::Xfs | FsKind::Fat16 | FsKind::Fat32 | FsKind::Exfat
        | FsKind::Ntfs | FsKind::F2fs | FsKind::Udf | FsKind::LvmPv)
}

pub fn remove_children(widget: &impl IsA<gtk::Widget>) { tessel_gtk::utils::remove_children(widget); }
