//! The printer manager: printers with their state, details and actions, the
//! print queue, the Add Printer flow and the component settings. One widget
//! tree serves the `tessel-printers` window ([`Manager::new`]) and the Global
//! Settings page ([`Manager::new_embedded`]).

use crate::backend::{Job, JobState, PrintBackend, PrintError, Printer, PrinterState};
use crate::monitor::Snapshot;
use crate::options::{option_label, option_value_label, PrinterOptions, OPTION_NAMES};
use crate::settings::{self, Settings, TrayIcon};
use crate::ui::add::AddDialog;
use crate::ui::store::Store;
use crate::ui::*;
use gtk::prelude::*;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use tessel_core::tr;

pub struct Options {
    pub backend: Arc<dyn PrintBackend>,
    /// The component settings file (default `settings::settings_path()`).
    pub settings_path: PathBuf,
    pub application: Option<gtk::Application>,
}

impl Options {
    pub fn new(backend: Arc<dyn PrintBackend>) -> Self {
        Self { backend, settings_path: settings::settings_path(), application: None }
    }
}

/// One printer row.
#[derive(Clone)]
pub struct PrinterRow {
    pub name: String,
    pub row: gtk::ListBoxRow,
    pub title: gtk::Label,
    pub state: gtk::Label,
    pub badge: gtk::Label,
    pub count: gtk::Label,
    pub supplies: Vec<gtk::LevelBar>,
}

/// One job row and its actions (only those that apply are present).
#[derive(Clone)]
pub struct JobRow {
    pub job: Job,
    pub row: gtk::ListBoxRow,
    pub title: gtk::Label,
    pub state: gtk::Label,
    pub detail: gtk::Label,
    pub cancel: Option<gtk::Button>,
    pub hold: Option<gtk::Button>,
    pub release: Option<gtk::Button>,
    pub move_button: Option<gtk::MenuButton>,
    /// (queue name, button) inside the Move popover.
    pub move_targets: Vec<(String, gtk::Button)>,
    pub reprint: Option<gtk::Button>,
}

/// The selected printer's details card.
pub struct Details {
    pub root: gtk::Box,
    pub title: gtk::Label,
    pub subtitle: gtk::Label,
    pub make_default: gtk::Button,
    pub pause: gtk::Button,
    pub test_page: gtk::Button,
    pub remove: gtk::Button,
    pub accepting: gtk::Switch,
    pub shared: gtk::Switch,
    pub description: gtk::Entry,
    pub location: gtk::Entry,
    pub apply: gtk::Button,
    pub options_box: gtk::Box,
    pub options_grid: gtk::Grid,
    /// (option name, drop-down, values in list order).
    pub option_rows: RefCell<Vec<(String, gtk::DropDown, Vec<String>)>>,
    pub options_status: gtk::Label,
    pub model_value: gtk::Label,
    pub connection_value: gtk::Label,
    pub queue_value: gtk::Label,
}

/// The print queue section.
pub struct Queue {
    pub root: gtk::Box,
    pub active_toggle: gtk::ToggleButton,
    pub completed_toggle: gtk::ToggleButton,
    pub filter: gtk::DropDown,
    /// Queue names behind the filter entries (index 0 = all printers).
    pub filter_names: RefCell<Vec<String>>,
    pub cancel_all: gtk::Button,
    pub list: gtk::ListBox,
    pub empty: gtk::Label,
    pub rows: RefCell<Vec<JobRow>>,
}

/// A yes/no confirmation dialog.
#[derive(Clone)]
pub struct Confirm {
    pub window: gtk::Window,
    pub message: gtk::Label,
    pub cancel: gtk::Button,
    pub accept: gtk::Button,
}

pub struct Manager {
    pub store: Store,
    pub settings_path: PathBuf,
    /// The standalone window (`None` when embedded).
    pub window: Option<gtk::Window>,
    /// Global Settings window hosting the embedded manager.
    pub host: Option<gtk::Window>,
    pub root: gtk::Box,
    pub heading: gtk::Box,
    pub spinner: gtk::Spinner,
    pub add_button: gtk::Button,
    pub message_revealer: gtk::Revealer,
    pub message_box: gtk::Box,
    pub message_label: gtk::Label,
    pub message_close: gtk::Button,
    /// `loading`, `offline` or `main`.
    pub stack: gtk::Stack,
    pub offline_title: gtk::Label,
    pub printer_list: gtk::ListBox,
    pub printers_empty: gtk::Box,
    pub empty_add_button: gtk::Button,
    pub printer_rows: RefCell<Vec<PrinterRow>>,
    pub details: Details,
    pub queue: Queue,
    pub settings_box: gtk::Box,
    pub tray_icon: gtk::DropDown,
    pub notify_finished: gtk::Switch,
    pub notify_problems: gtk::Switch,
    pub add_dialog: RefCell<Option<AddDialog>>,
    pub confirm: RefCell<Option<Confirm>>,
    selected: RefCell<Option<String>>,
    pending_select: RefCell<Option<String>>,
    rendered: RefCell<Option<(Vec<Printer>, Vec<Job>)>>,
    rendered_jobs: RefCell<Option<(bool, String, Vec<Job>, usize)>>,
    details_for: RefCell<Option<String>>,
    synced_details: RefCell<(String, String)>,
    options: RefCell<HashMap<String, PrinterOptions>>,
    options_loading: RefCell<HashSet<String>>,
    rendered_options: RefCell<Option<(String, PrinterOptions)>>,
    syncing: Cell<bool>,
    closed: Cell<bool>,
    weak: Weak<Manager>,
}

fn card() -> gtk::Box {
    let card = gtk::Box::new(gtk::Orientation::Vertical, 0);
    card.add_css_class("pr-card");
    card
}

fn setting_row(title: &str, detail: Option<&str>, control: &impl IsA<gtk::Widget>) -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 16);
    row.set_margin_top(10);
    row.set_margin_bottom(10);
    row.set_margin_start(14);
    row.set_margin_end(14);
    let titles = gtk::Box::new(gtk::Orientation::Vertical, 2);
    titles.set_hexpand(true);
    titles.set_valign(gtk::Align::Center);
    let heading = wrapped(title, &["pr-value"]);
    titles.append(&heading);
    if let Some(detail) = detail {
        titles.append(&wrapped(detail, &["pr-detail"]));
    }
    row.append(&titles);
    control.set_valign(gtk::Align::Center);
    row.append(control);
    tessel_gtk::utils::accessible(control.upcast_ref::<gtk::Widget>(), title);
    row
}

fn separated(card: &gtk::Box, child: &impl IsA<gtk::Widget>) {
    if card.first_child().is_some() {
        card.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
    }
    card.append(child);
}

thread_local!(static SUPPLY_COLORS: RefCell<HashSet<String>> = RefCell::new(HashSet::new()));

fn supply_bar(supply: &crate::backend::Supply) -> gtk::LevelBar {
    let bar = gtk::LevelBar::for_interval(0.0, 100.0);
    bar.add_css_class("pr-supply");
    bar.set_value(supply.level_percent.unwrap_or(0) as f64);
    bar.set_valign(gtk::Align::Center);
    let text = supply_text(supply);
    bar.set_tooltip_text(Some(&text));
    tessel_gtk::utils::accessible(&bar, &text);
    for name in ["low", "high", "full"] {
        bar.remove_offset_value(Some(name));
    }
    if let Some(hex) = supply_color(supply) {
        let class = format!("pr-supply-{hex}");
        let new = SUPPLY_COLORS.with(|colors| colors.borrow_mut().insert(hex.clone()));
        if new {
            // Above the suite theme, which paints every level bar in the accent colour.
            tessel_gtk::utils::add_css(&format!("levelbar.{class} > trough > block.filled {{ background-color: #{hex}; border-color: #{hex}; }}"),
                                       Some(&WidgetExt::display(&bar)), tessel_gtk::utils::PRIORITY_APPLICATION + 40);
        }
        bar.add_css_class(&class);
    }
    bar
}

impl Manager {
    /// The standalone manager window (not shown yet; `present()` it).
    pub fn new(options: Options) -> Rc<Manager> {
        let window: gtk::Window = match &options.application {
            Some(app) => gtk::ApplicationWindow::new(app).upcast(),
            None => gtk::Window::new(),
        };
        window.set_title(Some(&tr!("Printers")));
        window.set_default_size(860, 760);
        window.set_size_request(520, 420);
        window.add_css_class("tessel-printers");
        window.set_titlebar(Some(&tessel_gtk::utils::headerbar(&tr!("Printers"))));
        tessel_gtk::theme::attach(&window, None);
        let manager = Self::build(options, Some(window.clone()), None);
        window.set_child(Some(&manager.root));
        // The manager keeps a reference to its window, so "destroy" alone would
        // not run when the user closes it: close-request ends polling too.
        let weak = Rc::downgrade(&manager);
        window.connect_close_request(move |_| {
            if let Some(manager) = weak.upgrade() {
                manager.close();
            }
            glib::Propagation::Proceed
        });
        let weak = Rc::downgrade(&manager);
        window.connect_destroy(move |_| if let Some(manager) = weak.upgrade() { manager.close() });
        manager
    }

    /// The same controls without a window, for Global Settings: dialogs are
    /// transient for `host`. The host calls [`Manager::close`] when the page goes.
    pub fn new_embedded(options: Options, host: &gtk::Window) -> Rc<Manager> {
        Self::build(options, None, Some(host.clone()))
    }

    fn build(options: Options, window: Option<gtk::Window>, host: Option<gtk::Window>) -> Rc<Manager> {
        let store = Store::new(options.backend.clone());
        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.add_css_class("tessel-printers");
        root.set_hexpand(true);
        root.set_vexpand(true);
        install_css(&root);

        // Heading: title, subtitle, busy spinner and Add printer.
        let heading = gtk::Box::new(gtk::Orientation::Horizontal, 16);
        heading.set_margin_top(20);
        heading.set_margin_start(28);
        heading.set_margin_end(28);
        heading.set_margin_bottom(16);
        let titles = gtk::Box::new(gtk::Orientation::Vertical, 6);
        titles.set_hexpand(true);
        titles.append(&label(&tr!("Printers"), &["page-title"]));
        titles.append(&wrapped(&tr!("Manage printers and print jobs."), &["page-subtitle"]));
        heading.append(&titles);
        let spinner = gtk::Spinner::new();
        spinner.set_valign(gtk::Align::Center);
        spinner.set_visible(false);
        tessel_gtk::utils::accessible(&spinner, &tr!("Working…"));
        heading.append(&spinner);
        let add_button = gtk::Button::new();
        let add_content = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        add_content.append(&gtk::Image::from_icon_name("list-add-symbolic"));
        add_content.append(&gtk::Label::new(Some(&tr!("Add Printer"))));
        add_button.set_child(Some(&add_content));
        add_button.add_css_class("suggested-action");
        add_button.set_valign(gtk::Align::Center);
        tessel_gtk::utils::accessible(&add_button, &tr!("Add Printer"));
        heading.append(&add_button);
        root.append(&heading);

        // Inline message line (errors from operations, confirmations).
        let message_box = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        message_box.add_css_class("pr-message");
        let message_icon = gtk::Image::from_icon_name("dialog-warning-symbolic");
        message_icon.set_valign(gtk::Align::Center);
        message_box.append(&message_icon);
        let message_label = wrapped("", &[]);
        message_label.set_hexpand(true);
        message_label.set_selectable(true);
        message_box.append(&message_label);
        let message_close = icon_button("window-close-symbolic", &tr!("Close"));
        message_close.add_css_class("flat");
        message_box.append(&message_close);
        let message_revealer = gtk::Revealer::builder().transition_type(gtk::RevealerTransitionType::SlideDown).build();
        message_revealer.set_child(Some(&message_box));
        message_revealer.set_margin_start(28);
        message_revealer.set_margin_end(28);
        message_box.set_margin_bottom(12);
        root.append(&message_revealer);

        let stack = gtk::Stack::new();
        stack.set_vexpand(true);
        stack.set_hhomogeneous(false);
        stack.set_vhomogeneous(false);
        // Loading.
        let loading = gtk::Box::new(gtk::Orientation::Vertical, 12);
        loading.set_valign(gtk::Align::Center);
        loading.set_halign(gtk::Align::Center);
        let loading_spinner = gtk::Spinner::new();
        loading_spinner.set_spinning(true);
        loading_spinner.set_size_request(32, 32);
        loading.append(&loading_spinner);
        loading.append(&label(&tr!("Loading…"), &["pr-detail"]));
        stack.add_named(&loading, Some("loading"));
        // The printing service is not running.
        let offline = gtk::Box::new(gtk::Orientation::Vertical, 10);
        offline.set_valign(gtk::Align::Center);
        offline.set_halign(gtk::Align::Center);
        tessel_gtk::utils::set_margins(&offline, 28);
        let offline_icon = tessel_gtk::utils::image("printer-error-symbolic", 56);
        offline_icon.add_css_class("pr-empty-icon");
        offline.append(&offline_icon);
        let offline_title = wrapped(&tr!("The printing service is not running."), &["pr-empty-title"]);
        offline_title.set_justify(gtk::Justification::Center);
        offline_title.set_xalign(0.5);
        offline.append(&offline_title);
        let offline_detail = wrapped(&tr!("Printers appear here as soon as it starts."), &["pr-detail"]);
        offline_detail.set_justify(gtk::Justification::Center);
        offline_detail.set_xalign(0.5);
        offline_detail.set_max_width_chars(46);
        offline.append(&offline_detail);
        stack.add_named(&offline, Some("offline"));

        // Main content.
        let main = gtk::Box::new(gtk::Orientation::Vertical, 12);
        main.set_margin_start(28);
        main.set_margin_end(28);
        main.set_margin_bottom(24);
        let printer_list = gtk::ListBox::new();
        printer_list.add_css_class("pr-list");
        printer_list.set_selection_mode(gtk::SelectionMode::Single);
        tessel_gtk::utils::accessible(&printer_list, &tr!("Printers"));
        main.append(&printer_list);
        let printers_empty = card();
        let empty_inner = gtk::Box::new(gtk::Orientation::Vertical, 8);
        tessel_gtk::utils::set_margins(&empty_inner, 24);
        empty_inner.set_halign(gtk::Align::Center);
        let empty_icon = tessel_gtk::utils::image("printer-symbolic", 48);
        empty_icon.add_css_class("pr-empty-icon");
        empty_inner.append(&empty_icon);
        let empty_title = wrapped(&tr!("No printers set up yet."), &["pr-empty-title"]);
        empty_title.set_xalign(0.5);
        empty_inner.append(&empty_title);
        let empty_detail = wrapped(&tr!("Add a printer to start printing."), &["pr-detail"]);
        empty_detail.set_xalign(0.5);
        empty_inner.append(&empty_detail);
        let empty_add_button = text_button(&tr!("Add Printer"));
        empty_add_button.set_halign(gtk::Align::Center);
        empty_add_button.set_margin_top(6);
        empty_inner.append(&empty_add_button);
        printers_empty.append(&empty_inner);
        printers_empty.set_visible(false);
        main.append(&printers_empty);

        let details = Self::build_details();
        main.append(&details.root);
        let queue = Self::build_queue();
        main.append(&queue.root);

        // Component settings.
        let settings_box = gtk::Box::new(gtk::Orientation::Vertical, 8);
        settings_box.set_margin_top(12);
        settings_box.append(&tessel_gtk::popup::section_title(&tr!("Settings")));
        let settings_card = card();
        let tray_choices = [tr!("When printing or attention is needed"), tr!("Always"), tr!("Never")];
        let tray_refs: Vec<&str> = tray_choices.iter().map(String::as_str).collect();
        let tray_icon = gtk::DropDown::from_strings(&tray_refs);
        separated(&settings_card, &setting_row(&tr!("Show the printer icon in the panel"), None, &tray_icon));
        let notify_finished = gtk::Switch::new();
        separated(&settings_card, &setting_row(&tr!("Notify when a document has finished printing"), None, &notify_finished));
        let notify_problems = gtk::Switch::new();
        separated(&settings_card, &setting_row(&tr!("Notify when a printer needs attention"), None, &notify_problems));
        settings_box.append(&settings_card);
        main.append(&settings_box);

        let scroll = gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).vexpand(true).build();
        scroll.set_child(Some(&main));
        stack.add_named(&scroll, Some("main"));
        stack.set_visible_child_name("loading");
        root.append(&stack);

        let manager = Rc::new_cyclic(|weak| Manager {
            store, settings_path: options.settings_path, window, host, root, heading, spinner, add_button,
            message_revealer, message_box, message_label, message_close, stack, offline_title, printer_list, printers_empty,
            empty_add_button, printer_rows: RefCell::default(), details, queue, settings_box, tray_icon, notify_finished,
            notify_problems, add_dialog: RefCell::new(None), confirm: RefCell::new(None), selected: RefCell::new(None),
            pending_select: RefCell::new(None), rendered: RefCell::new(None), rendered_jobs: RefCell::new(None),
            details_for: RefCell::new(None), synced_details: RefCell::default(), options: RefCell::default(),
            options_loading: RefCell::default(), rendered_options: RefCell::new(None), syncing: Cell::new(false),
            closed: Cell::new(false), weak: weak.clone(),
        });
        manager.connect_signals();
        manager.load_settings();
        manager.render();
        manager
    }

    fn build_details() -> Details {
        let root = card();
        root.set_margin_top(4);
        root.set_visible(false);
        let top = gtk::Box::new(gtk::Orientation::Vertical, 10);
        tessel_gtk::utils::set_margins(&top, 14);
        let titles = gtk::Box::new(gtk::Orientation::Vertical, 2);
        let title = label("", &["pr-name"]);
        title.set_ellipsize(gtk::pango::EllipsizeMode::End);
        titles.append(&title);
        let subtitle = label("", &["pr-detail"]);
        subtitle.set_ellipsize(gtk::pango::EllipsizeMode::End);
        titles.append(&subtitle);
        top.append(&titles);
        let actions = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let make_default = text_button(&tr!("Make Default"));
        let pause = text_button(&tr!("Pause"));
        let test_page = text_button(&tr!("Print Test Page"));
        let remove = text_button(&tr!("Remove"));
        remove.add_css_class("destructive-action");
        for button in [&make_default, &pause, &test_page] {
            actions.append(button);
        }
        let spacer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        spacer.set_hexpand(true);
        actions.append(&spacer);
        actions.append(&remove);
        top.append(&actions);
        root.append(&top);

        let accepting = gtk::Switch::new();
        separated(&root, &setting_row(&tr!("Accepting jobs"), Some(tr!("When off, new documents are refused.").as_str()),
                                      &accepting));
        let shared = gtk::Switch::new();
        separated(&root, &setting_row(&tr!("Share on the network"), Some(tr!("Other computers can print to it.").as_str()),
                                      &shared));

        let fields = gtk::Grid::builder().row_spacing(8).column_spacing(12).margin_top(12).margin_bottom(12)
            .margin_start(14).margin_end(14).build();
        let description = gtk::Entry::builder().hexpand(true).build();
        tessel_gtk::utils::accessible(&description, &tr!("Description"));
        let location = gtk::Entry::builder().hexpand(true).placeholder_text(tr!("For example: Office, 2nd floor")).build();
        tessel_gtk::utils::accessible(&location, &tr!("Location"));
        fields.attach(&label(&tr!("Description"), &["pr-field-label"]), 0, 0, 1, 1);
        fields.attach(&description, 1, 0, 1, 1);
        fields.attach(&label(&tr!("Location"), &["pr-field-label"]), 0, 1, 1, 1);
        fields.attach(&location, 1, 1, 1, 1);
        let apply = text_button(&tr!("Apply"));
        apply.set_halign(gtk::Align::End);
        apply.set_sensitive(false);
        fields.attach(&apply, 1, 2, 1, 1);
        separated(&root, &fields);

        let options_box = gtk::Box::new(gtk::Orientation::Vertical, 8);
        tessel_gtk::utils::set_margins(&options_box, 14);
        options_box.append(&label(&tr!("Default print options"), &["section-title"]));
        let options_grid = gtk::Grid::builder().row_spacing(8).column_spacing(12).build();
        options_box.append(&options_grid);
        let options_status = label("", &["pr-detail"]);
        options_status.set_visible(false);
        options_box.append(&options_status);
        options_box.set_visible(false);
        let options_wrapper = gtk::Box::new(gtk::Orientation::Vertical, 0);
        options_wrapper.append(&options_box);
        separated(&root, &options_wrapper);

        let info = gtk::Grid::builder().row_spacing(6).column_spacing(12).margin_top(12).margin_bottom(14)
            .margin_start(14).margin_end(14).build();
        let value = || {
            let value = label("", &["pr-value"]);
            value.set_selectable(true);
            value.set_wrap(true);
            value.set_wrap_mode(gtk::pango::WrapMode::WordChar);
            value.set_hexpand(true);
            value
        };
        let (model_value, connection_value, queue_value) = (value(), value(), value());
        for (row, (name, widget)) in [(tr!("Model"), &model_value), (tr!("Connection"), &connection_value),
                                       (tr!("Queue name"), &queue_value)].into_iter().enumerate() {
            let name_label = label(&name, &["pr-field-label"]);
            name_label.set_valign(gtk::Align::Start);
            info.attach(&name_label, 0, row as i32, 1, 1);
            info.attach(widget, 1, row as i32, 1, 1);
        }
        separated(&root, &info);
        Details { root, title, subtitle, make_default, pause, test_page, remove, accepting, shared, description, location, apply,
                  options_box, options_grid, option_rows: RefCell::default(), options_status, model_value, connection_value,
                  queue_value }
    }

    fn build_queue() -> Queue {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 8);
        root.set_margin_top(12);
        let bar = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let title = tessel_gtk::popup::section_title(&tr!("Print queue"));
        title.set_hexpand(true);
        bar.append(&title);
        let filter = gtk::DropDown::from_strings(&[&tr!("All printers")]);
        tessel_gtk::utils::accessible(&filter, &tr!("Show jobs of"));
        bar.append(&filter);
        let views = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        views.add_css_class("linked");
        let active_toggle = gtk::ToggleButton::with_label(&tr!("Active"));
        let completed_toggle = gtk::ToggleButton::with_label(&tr!("Completed"));
        completed_toggle.set_group(Some(&active_toggle));
        active_toggle.set_active(true);
        views.append(&active_toggle);
        views.append(&completed_toggle);
        bar.append(&views);
        let cancel_all = text_button(&tr!("Cancel All"));
        cancel_all.set_visible(false);
        bar.append(&cancel_all);
        root.append(&bar);
        let list = gtk::ListBox::new();
        list.add_css_class("pr-list");
        list.set_selection_mode(gtk::SelectionMode::None);
        tessel_gtk::utils::accessible(&list, &tr!("Print queue"));
        root.append(&list);
        let empty = label(&tr!("No print jobs."), &["pr-detail"]);
        empty.set_margin_top(4);
        empty.set_margin_start(2);
        root.append(&empty);
        Queue { root, active_toggle, completed_toggle, filter, filter_names: RefCell::new(vec![String::new()]), cancel_all, list,
                empty, rows: RefCell::default() }
    }

    fn me(&self) -> Weak<Manager> { self.weak.clone() }

    fn connect_signals(&self) {
        let weak = self.me();
        self.store.connect_changed(move || if let Some(m) = weak.upgrade() { m.render() });
        let weak = self.me();
        self.store.connect_busy(move || if let Some(m) = weak.upgrade() { m.update_busy() });
        // Poll only while the manager is on screen.
        let weak = self.me();
        self.root.connect_map(move |_| if let Some(m) = weak.upgrade() { m.store.set_active(true) });
        let weak = self.me();
        self.root.connect_unmap(move |_| if let Some(m) = weak.upgrade() { m.store.set_active(false) });
        let weak = self.me();
        self.message_close.connect_clicked(move |_| if let Some(m) = weak.upgrade() { m.hide_message() });
        for button in [&self.add_button, &self.empty_add_button] {
            let weak = self.me();
            button.connect_clicked(move |_| if let Some(m) = weak.upgrade() { m.open_add(); });
        }
        let weak = self.me();
        self.printer_list.connect_row_selected(move |_, row| {
            let Some(m) = weak.upgrade() else { return };
            if m.syncing.get() {
                return;
            }
            let name = row.and_then(|row| m.printer_rows.borrow().iter().find(|r| r.row == *row).map(|r| r.name.clone()));
            if name.is_some() {
                m.selected.replace(name);
                m.render_details();
                m.render_queue();
            }
        });
        self.connect_details();
        self.connect_queue();
        self.connect_settings();
    }

    fn with_selected(&self, action: impl Fn(&Manager, &Printer) + 'static) -> impl Fn() + 'static {
        let weak = self.me();
        move || {
            let Some(m) = weak.upgrade() else { return };
            if m.syncing.get() {
                return;
            }
            if let Some(printer) = m.selected_printer() {
                action(&m, &printer);
            }
        }
    }

    fn connect_details(&self) {
        let d = &self.details;
        let run = self.with_selected(|m, p| {
            let name = p.name.clone();
            m.call(move |b| b.set_default(&name), None);
        });
        d.make_default.connect_clicked(move |_| run());
        let run = self.with_selected(|m, p| {
            let name = p.name.clone();
            if p.state == PrinterState::Stopped {
                m.call(move |b| b.resume_printer(&name), None);
            } else {
                m.call(move |b| b.pause_printer(&name), None);
            }
        });
        d.pause.connect_clicked(move |_| run());
        let run = self.with_selected(|m, p| {
            let (name, shown) = (p.name.clone(), p.display_name().to_owned());
            m.call(move |b| b.print_test_page(&name), Some(tr!("A test page was sent to {printer}.", printer = shown.as_str())));
        });
        d.test_page.connect_clicked(move |_| run());
        let run = self.with_selected(|m, p| m.confirm_remove(p));
        d.remove.connect_clicked(move |_| run());
        let run = self.with_selected(|m, p| {
            let (name, on) = (p.name.clone(), m.details.accepting.is_active());
            if on != p.accepting {
                m.call(move |b| b.set_accepting(&name, on), None);
            }
        });
        d.accepting.connect_active_notify(move |_| run());
        let run = self.with_selected(|m, p| {
            let (name, on) = (p.name.clone(), m.details.shared.is_active());
            if on != p.shared {
                m.call(move |b| b.set_shared(&name, on), None);
            }
        });
        d.shared.connect_active_notify(move |_| run());
        for entry in [&d.description, &d.location] {
            let weak = self.me();
            entry.connect_changed(move |_| if let Some(m) = weak.upgrade() { m.update_apply() });
            let weak = self.me();
            entry.connect_activate(move |_| if let Some(m) = weak.upgrade() { m.apply_details() });
        }
        let weak = self.me();
        d.apply.connect_clicked(move |_| if let Some(m) = weak.upgrade() { m.apply_details() });
    }

    fn connect_queue(&self) {
        let q = &self.queue;
        // A group emits "toggled" on the old button before the new one is active.
        for toggle in [&q.active_toggle, &q.completed_toggle] {
            let weak = self.me();
            toggle.connect_toggled(move |button| {
                let Some(m) = weak.upgrade() else { return };
                if button.is_active() {
                    m.store.set_want_completed(m.queue.completed_toggle.is_active());
                    m.render_queue();
                }
            });
        }
        let weak = self.me();
        q.filter.connect_selected_notify(move |_| {
            if let Some(m) = weak.upgrade() {
                if !m.syncing.get() {
                    m.render_queue();
                }
            }
        });
        let weak = self.me();
        q.cancel_all.connect_clicked(move |_| {
            let Some(m) = weak.upgrade() else { return };
            if let Some(name) = m.queue_filter() {
                m.call(move |b| b.cancel_all_jobs(&name), None);
            }
        });
    }

    fn connect_settings(&self) {
        let weak = self.me();
        self.tray_icon.connect_selected_notify(move |dropdown| {
            let Some(m) = weak.upgrade() else { return };
            if m.syncing.get() {
                return;
            }
            let tray = TrayIcon::ALL.get(dropdown.selected() as usize).copied().unwrap_or_default();
            m.save_settings(|s| s.tray_icon = tray);
        });
        let weak = self.me();
        self.notify_finished.connect_active_notify(move |switch| {
            let Some(m) = weak.upgrade() else { return };
            if !m.syncing.get() {
                let on = switch.is_active();
                m.save_settings(|s| s.notify_finished = on);
            }
        });
        let weak = self.me();
        self.notify_problems.connect_active_notify(move |switch| {
            let Some(m) = weak.upgrade() else { return };
            if !m.syncing.get() {
                let on = switch.is_active();
                m.save_settings(|s| s.notify_problems = on);
            }
        });
    }

    // ------------------------------------------------------------- settings

    pub fn load_settings(&self) {
        let current = settings::load_from(&self.settings_path);
        self.syncing.set(true);
        self.tray_icon.set_selected(TrayIcon::ALL.iter().position(|t| *t == current.tray_icon).unwrap_or(0) as u32);
        self.notify_finished.set_active(current.notify_finished);
        self.notify_problems.set_active(current.notify_problems);
        self.syncing.set(false);
    }

    fn save_settings(&self, change: impl FnOnce(&mut Settings)) {
        let mut current = settings::load_from(&self.settings_path);
        change(&mut current);
        if let Err(error) = settings::save_to(&self.settings_path, &current) {
            glib::g_warning!("tessel-printers", "saving {}: {error}", self.settings_path.display());
            self.show_message(&tr!("The setting could not be saved."), true);
        }
    }

    // --------------------------------------------------------------- state

    pub fn closed(&self) -> bool { self.closed.get() }

    /// The queue name of the selected printer.
    pub fn selected(&self) -> Option<String> { self.selected.borrow().clone() }

    pub fn selected_printer(&self) -> Option<Printer> {
        let name = self.selected()?;
        self.store.snapshot().printers.into_iter().find(|p| p.name == name)
    }

    /// Select a printer by queue name (it is shown once it exists).
    pub fn select(&self, name: &str) {
        if self.store.snapshot().printers.iter().any(|p| p.name == name) {
            self.selected.replace(Some(name.to_owned()));
            self.pending_select.replace(None);
        } else {
            self.pending_select.replace(Some(name.to_owned()));
        }
        self.render();
    }

    /// Poll now (e.g. when a settings page is shown again).
    pub fn refresh(&self) {
        self.load_settings();
        self.store.refresh();
    }

    /// The window dialogs belong to.
    pub fn dialog_parent(&self) -> Option<gtk::Window> {
        self.host.clone().or_else(|| self.window.clone())
            .or_else(|| self.root.root().and_then(|r| r.downcast::<gtk::Window>().ok()))
    }

    /// Stop polling, close dialogs and drop late results.
    pub fn close(&self) {
        if self.closed.replace(true) {
            return;
        }
        self.store.close();
        self.close_dialogs();
    }

    /// Close the Add Printer and confirmation dialogs (leaving the page cancels them).
    pub fn close_dialogs(&self) {
        if let Some(dialog) = self.add_dialog.take() {
            dialog.close();
        }
        self.close_confirm();
    }

    fn close_confirm(&self) {
        if let Some(confirm) = self.confirm.take() {
            confirm.window.destroy();
        }
    }

    fn update_busy(&self) {
        let busy = self.store.busy();
        self.spinner.set_visible(busy);
        self.spinner.set_spinning(busy);
    }

    pub fn show_message(&self, text: &str, error: bool) {
        self.message_label.set_text(text);
        if error { self.message_box.remove_css_class("info") } else { self.message_box.add_css_class("info") }
        if let Some(icon) = self.message_box.first_child().and_downcast::<gtk::Image>() {
            icon.set_icon_name(Some(if error { "dialog-warning-symbolic" } else { "emblem-ok-symbolic" }));
        }
        self.message_revealer.set_reveal_child(true);
    }

    pub fn hide_message(&self) {
        self.message_revealer.set_reveal_child(false);
        self.message_label.set_text("");
    }

    /// The message line's text when shown.
    pub fn message(&self) -> Option<String> {
        self.message_revealer.reveals_child().then(|| self.message_label.text().to_string())
    }

    /// Run an operation; on failure show its error, on success `done_text` (if any).
    pub fn call<T: Send + 'static>(&self, work: impl FnOnce(&dyn PrintBackend) -> Result<T, PrintError> + Send + 'static,
                                   done_text: Option<String>) {
        self.call_then(work, done_text, |_, _| {});
    }

    fn call_then<T: Send + 'static>(&self, work: impl FnOnce(&dyn PrintBackend) -> Result<T, PrintError> + Send + 'static,
                                    done_text: Option<String>, after: impl FnOnce(&Manager, Result<T, PrintError>) + 'static) {
        let weak = self.me();
        self.store.call(true, work, move |result| {
            let Some(m) = weak.upgrade() else { return };
            match &result {
                Ok(_) => match &done_text {
                    Some(text) => m.show_message(text, false),
                    None => m.hide_message(),
                },
                Err(error) => m.show_message(&error.to_string(), true),
            }
            after(&m, result);
        });
    }

    // -------------------------------------------------------------- render

    fn render(&self) {
        if self.closed.get() {
            return;
        }
        let snapshot = self.store.snapshot();
        let page = if !self.store.loaded() { "loading" } else if !snapshot.available { "offline" } else { "main" };
        if self.stack.visible_child_name().as_deref() != Some(page) {
            self.stack.set_visible_child_name(page);
        }
        self.add_button.set_sensitive(page == "main");
        if page != "main" {
            if page == "offline" {
                // Dialogs about printers make no sense without the service.
                self.close_dialogs();
            }
            return;
        }
        let exists = |name: &str| snapshot.printers.iter().any(|p| p.name == name);
        let pending = self.pending_select.borrow().clone();
        if let Some(name) = pending.filter(|n| exists(n)) {
            self.selected.replace(Some(name));
            self.pending_select.replace(None);
        }
        if self.pending_select.borrow().is_none() && !self.selected().is_some_and(|n| exists(&n)) {
            let choice = snapshot.printers.iter().find(|p| p.is_default).or(snapshot.printers.first()).map(|p| p.name.clone());
            self.selected.replace(choice);
        }
        self.render_printers(&snapshot);
        self.render_details();
        self.render_queue();
    }

    fn render_printers(&self, snapshot: &Snapshot) {
        let key = (snapshot.printers.clone(), snapshot.active_jobs.clone());
        let unchanged = self.rendered.borrow().as_ref() == Some(&key);
        if !unchanged {
            self.syncing.set(true);
            tessel_gtk::utils::remove_children(&self.printer_list);
            let mut rows = Vec::new();
            for printer in &snapshot.printers {
                let row = self.printer_row(printer, &snapshot.active_jobs);
                self.printer_list.append(&row.row);
                rows.push(row);
            }
            self.printer_rows.replace(rows);
            self.syncing.set(false);
            self.rendered.replace(Some(key));
        }
        let empty = snapshot.printers.is_empty();
        self.printer_list.set_visible(!empty);
        self.printers_empty.set_visible(empty);
        let selected = self.selected();
        let row = self.printer_rows.borrow().iter().find(|r| Some(&r.name) == selected.as_ref()).map(|r| r.row.clone());
        self.syncing.set(true);
        match row {
            Some(row) if self.printer_list.selected_row().as_ref() != Some(&row) => self.printer_list.select_row(Some(&row)),
            None => self.printer_list.unselect_all(),
            _ => {}
        }
        self.syncing.set(false);
    }

    fn printer_row(&self, printer: &Printer, jobs: &[Job]) -> PrinterRow {
        let row = gtk::ListBoxRow::new();
        let content = gtk::Box::new(gtk::Orientation::Horizontal, 14);
        content.set_margin_top(10);
        content.set_margin_bottom(10);
        content.set_margin_start(14);
        content.set_margin_end(14);
        let tile = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        tile.add_css_class("pr-icon");
        tile.set_valign(gtk::Align::Center);
        // Explicitly not expanding: the centred icon must not widen the tile.
        tile.set_hexpand(false);
        let (state_text, problem) = printer_state_text(printer, jobs);
        if problem {
            tile.add_css_class("attention");
        } else if printer.state == PrinterState::Printing {
            // The suite theme's accent tile (readable on a selected row in both themes).
            tile.add_css_class("printing");
            tile.add_css_class("device-icon");
            tile.add_css_class("connected");
        }
        let icon = tessel_gtk::utils::image(printer_icon(printer), 24);
        icon.set_hexpand(true);
        icon.set_halign(gtk::Align::Center);
        tile.append(&icon);
        content.append(&tile);
        let texts = gtk::Box::new(gtk::Orientation::Vertical, 3);
        texts.set_hexpand(true);
        texts.set_valign(gtk::Align::Center);
        let name_line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let title = label(printer.display_name(), &["pr-name"]);
        title.set_ellipsize(gtk::pango::EllipsizeMode::End);
        name_line.append(&title);
        let badge = label(&tr!("Default"), &["pr-badge"]);
        badge.set_valign(gtk::Align::Center);
        badge.set_visible(printer.is_default);
        name_line.append(&badge);
        texts.append(&name_line);
        let state = label(&state_text, &[if problem { "pr-attention" } else { "pr-detail" }]);
        state.set_ellipsize(gtk::pango::EllipsizeMode::End);
        texts.append(&state);
        let mut supplies = Vec::new();
        let known: Vec<&crate::backend::Supply> = printer.supplies.iter().filter(|s| s.level_percent.is_some()).take(6).collect();
        if !known.is_empty() {
            let line = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            line.set_margin_top(3);
            for supply in known {
                let bar = supply_bar(supply);
                line.append(&bar);
                supplies.push(bar);
            }
            texts.append(&line);
        }
        content.append(&texts);
        let count_text = if printer.queued_jobs > 0 { jobs_count_text(printer.queued_jobs) } else { String::new() };
        let count = label(&count_text, &["pr-count"]);
        count.set_valign(gtk::Align::Center);
        content.append(&count);
        row.set_child(Some(&content));
        let mut description = vec![printer.display_name().to_owned(), state_text.clone()];
        if printer.is_default {
            description.push(tr!("Default"));
        }
        if printer.queued_jobs > 0 {
            description.push(jobs_count_text(printer.queued_jobs));
        }
        tessel_gtk::utils::accessible(&row, &description.join(", "));
        PrinterRow { name: printer.name.clone(), row, title, state, badge, count, supplies }
    }

    fn render_details(&self) {
        let printer = self.selected_printer();
        let d = &self.details;
        d.root.set_visible(printer.is_some());
        let Some(printer) = printer else {
            self.details_for.replace(None);
            return;
        };
        let new_selection = self.details_for.borrow().as_deref() != Some(printer.name.as_str());
        self.syncing.set(true);
        d.title.set_text(printer.display_name());
        let mut subtitle = printer.make_model.clone();
        if !printer.location.trim().is_empty() {
            subtitle = if subtitle.is_empty() { printer.location.clone() } else { format!("{subtitle} · {}", printer.location) };
        }
        d.subtitle.set_text(&subtitle);
        d.subtitle.set_visible(!subtitle.is_empty());
        d.make_default.set_visible(!printer.is_default);
        d.pause.set_label(&if printer.state == PrinterState::Stopped { tr!("Resume") } else { tr!("Pause") });
        d.test_page.set_sensitive(printer.accepting);
        d.accepting.set_active(printer.accepting);
        d.shared.set_active(printer.shared);
        let synced = self.synced_details.borrow().clone();
        let dirty = !new_selection && (d.description.text() != synced.0 || d.location.text() != synced.1);
        if !dirty {
            d.description.set_text(&printer.description);
            d.location.set_text(&printer.location);
            self.synced_details.replace((printer.description.clone(), printer.location.clone()));
        }
        d.model_value.set_text(if printer.make_model.is_empty() { "—" } else { printer.make_model.as_str() });
        d.connection_value.set_text(&if printer.device_uri.is_empty() { "—".to_owned() } else { mask_uri(&printer.device_uri) });
        d.queue_value.set_text(&printer.name);
        self.syncing.set(false);
        if new_selection {
            self.details_for.replace(Some(printer.name.clone()));
        }
        self.update_apply();
        self.render_options(&printer.name);
    }

    fn update_apply(&self) {
        let d = &self.details;
        let synced = self.synced_details.borrow().clone();
        d.apply.set_sensitive(d.description.text() != synced.0 || d.location.text() != synced.1);
    }

    /// Apply the edited description and location.
    pub fn apply_details(&self) {
        let Some(printer) = self.selected_printer() else { return };
        let (description, location) = (self.details.description.text().trim().to_owned(), self.details.location.text().trim().to_owned());
        if (description.as_str(), location.as_str()) == (printer.description.as_str(), printer.location.as_str()) {
            self.update_apply();
            return;
        }
        let name = printer.name.clone();
        let (d2, l2) = (description.clone(), location.clone());
        self.details.apply.set_sensitive(false);
        self.call_then(move |b| b.set_details(&name, &d2, &l2), None, move |m, result| {
            if result.is_ok() {
                m.synced_details.replace((description.clone(), location.clone()));
                m.details.description.set_text(&description);
                m.details.location.set_text(&location);
            }
            m.update_apply();
        });
    }

    fn render_options(&self, name: &str) {
        let cached = self.options.borrow().get(name).cloned();
        let Some(options) = cached else {
            self.details.options_box.set_visible(false);
            self.rendered_options.replace(None);
            self.load_options(name);
            return;
        };
        let key = (name.to_owned(), options.clone());
        if self.rendered_options.borrow().as_ref() == Some(&key) {
            return;
        }
        self.rendered_options.replace(Some(key));
        let d = &self.details;
        tessel_gtk::utils::remove_children(&d.options_grid);
        let mut rows = Vec::new();
        self.syncing.set(true);
        for option in OPTION_NAMES {
            let Some(choice) = options.get(option) else { continue };
            if choice.supported.is_empty() {
                continue;
            }
            let labels: Vec<String> = choice.supported.iter().map(|v| option_value_label(option, v)).collect();
            let refs: Vec<&str> = labels.iter().map(String::as_str).collect();
            let dropdown = gtk::DropDown::from_strings(&refs);
            dropdown.set_hexpand(true);
            let position = choice.default.as_ref().and_then(|d| choice.supported.iter().position(|v| v == d));
            dropdown.set_selected(position.map(|p| p as u32).unwrap_or(gtk::INVALID_LIST_POSITION));
            tessel_gtk::utils::accessible(&dropdown, &option_label(option));
            let row = rows.len() as i32;
            d.options_grid.attach(&label(&option_label(option), &["pr-field-label"]), 0, row, 1, 1);
            d.options_grid.attach(&dropdown, 1, row, 1, 1);
            let (weak, printer, option_name, values) = (self.me(), name.to_owned(), option.to_owned(), choice.supported.clone());
            dropdown.connect_selected_notify(move |dropdown| {
                let Some(m) = weak.upgrade() else { return };
                if m.syncing.get() {
                    return;
                }
                let Some(value) = values.get(dropdown.selected() as usize).cloned() else { return };
                m.set_option(&printer, &option_name, &value);
            });
            rows.push((option.to_owned(), dropdown, choice.supported.clone()));
        }
        self.syncing.set(false);
        d.options_box.set_visible(!rows.is_empty());
        d.option_rows.replace(rows);
    }

    fn load_options(&self, name: &str) {
        if !self.options_loading.borrow_mut().insert(name.to_owned()) {
            return;
        }
        let (weak, queue) = (self.me(), name.to_owned());
        let key = queue.clone();
        self.store.call(false, move |b| b.options(&queue), move |result| {
            let Some(m) = weak.upgrade() else { return };
            m.options_loading.borrow_mut().remove(&key);
            // A printer without options (raw queue, or the call failed) shows none.
            m.options.borrow_mut().insert(key.clone(), result.unwrap_or_default());
            if m.selected().as_deref() == Some(key.as_str()) {
                m.render_options(&key);
            }
        });
    }

    fn set_option(&self, printer: &str, option: &str, value: &str) {
        let (name, pair) = (printer.to_owned(), vec![(option.to_owned(), value.to_owned())]);
        let (key, option_name, chosen) = (printer.to_owned(), option.to_owned(), value.to_owned());
        self.call_then(move |b| b.set_default_options(&name, &pair), None, move |m, result| {
            if result.is_ok() {
                if let Some(choice) = m.options.borrow_mut().get_mut(&key).and_then(|o| o.get_mut(&option_name)) {
                    choice.default = Some(chosen.clone());
                }
            }
            // Re-sync the drop-down with what the printer has now.
            m.rendered_options.replace(None);
            if m.selected().as_deref() == Some(key.as_str()) {
                m.render_options(&key);
            }
        });
    }

    fn confirm_remove(&self, printer: &Printer) {
        if let Some(old) = self.confirm.take() {
            old.window.destroy();
        }
        let window = dialog_window(self.dialog_parent().as_ref(), &tr!("Remove Printer"), 400);
        let content = gtk::Box::new(gtk::Orientation::Vertical, 12);
        tessel_gtk::utils::set_margins(&content, 20);
        let message = wrapped(&tr!("Remove “{printer}”? Its waiting print jobs are cancelled.", printer = printer.display_name()), &[]);
        message.set_max_width_chars(44);
        content.append(&message);
        let buttons = gtk::Box::builder().spacing(8).halign(gtk::Align::End).margin_top(8).build();
        let cancel = gtk::Button::with_label(&tr!("Cancel"));
        let accept = gtk::Button::with_label(&tr!("Remove"));
        accept.add_css_class("destructive-action");
        buttons.append(&cancel);
        buttons.append(&accept);
        content.append(&buttons);
        window.set_child(Some(&content));
        let confirm = Confirm { window: window.clone(), message, cancel: cancel.clone(), accept: accept.clone() };
        let weak = self.me();
        cancel.connect_clicked(move |_| if let Some(m) = weak.upgrade() { m.close_confirm() });
        let (weak, name) = (self.me(), printer.name.clone());
        accept.connect_clicked(move |_| {
            let Some(m) = weak.upgrade() else { return };
            m.close_confirm();
            let queue = name.clone();
            m.call_then(move |b| b.delete_printer(&queue), None, |m, result| {
                if result.is_ok() {
                    m.selected.replace(None);
                }
            });
        });
        let weak = self.me();
        window.connect_close_request(move |w| {
            if let Some(m) = weak.upgrade() {
                let mine = m.confirm.borrow().as_ref().is_some_and(|c| c.window == *w);
                if mine {
                    m.confirm.replace(None);
                }
            }
            glib::Propagation::Proceed
        });
        self.confirm.replace(Some(confirm));
        window.present();
    }

    // --------------------------------------------------------------- queue

    /// The queue name the job list is filtered to (`None` = all printers).
    pub fn queue_filter(&self) -> Option<String> {
        let index = self.queue.filter.selected() as usize;
        self.queue.filter_names.borrow().get(index).filter(|n| !n.is_empty()).cloned()
    }

    /// Filter the job list to one printer (`None` = all printers).
    pub fn set_queue_filter(&self, name: Option<&str>) {
        let index = self.queue.filter_names.borrow().iter().position(|n| Some(n.as_str()) == name.or(Some(""))).unwrap_or(0);
        self.queue.filter.set_selected(index as u32);
    }

    fn render_queue(&self) {
        let snapshot = self.store.snapshot();
        let q = &self.queue;
        // Filter entries follow the printers.
        let names: Vec<String> = std::iter::once(String::new()).chain(snapshot.printers.iter().map(|p| p.name.clone())).collect();
        if *q.filter_names.borrow() != names {
            let current = self.queue_filter();
            let mut labels = vec![tr!("All printers")];
            labels.extend(snapshot.printers.iter().map(|p| p.display_name().to_owned()));
            let refs: Vec<&str> = labels.iter().map(String::as_str).collect();
            self.syncing.set(true);
            q.filter.set_model(Some(&gtk::StringList::new(&refs)));
            q.filter_names.replace(names.clone());
            let index = current.and_then(|c| names.iter().position(|n| *n == c)).unwrap_or(0);
            q.filter.set_selected(index as u32);
            self.syncing.set(false);
        }
        let completed = q.completed_toggle.is_active();
        let filter = self.queue_filter();
        let mut jobs: Vec<Job> = if completed { self.store.completed_jobs() } else { snapshot.active_jobs.clone() };
        if !completed {
            jobs.sort_by_key(|j| j.id);
        }
        if let Some(name) = &filter {
            jobs.retain(|j| j.printer == *name);
        }
        q.cancel_all.set_visible(!completed && filter.is_some() && !jobs.is_empty());
        q.empty.set_visible(jobs.is_empty());
        q.list.set_visible(!jobs.is_empty());
        let key = (completed, filter.clone().unwrap_or_default(), jobs.clone(), snapshot.printers.len());
        if self.rendered_jobs.borrow().as_ref() == Some(&key) {
            return;
        }
        self.rendered_jobs.replace(Some(key));
        tessel_gtk::utils::remove_children(&q.list);
        let rows: Vec<JobRow> = jobs.iter().map(|job| self.job_row(job, &snapshot)).collect();
        for row in &rows {
            q.list.append(&row.row);
        }
        q.rows.replace(rows);
    }

    fn job_row(&self, job: &Job, snapshot: &Snapshot) -> JobRow {
        let printer_name = snapshot.printers.iter().find(|p| p.name == job.printer).map(|p| p.display_name().to_owned())
            .unwrap_or_else(|| job.printer.clone());
        let row = gtk::ListBoxRow::new();
        row.set_activatable(false);
        let content = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        content.set_margin_top(10);
        content.set_margin_bottom(10);
        content.set_margin_start(14);
        content.set_margin_end(10);
        let texts = gtk::Box::new(gtk::Orientation::Vertical, 3);
        texts.set_hexpand(true);
        texts.set_valign(gtk::Align::Center);
        let title_text = if job.title.trim().is_empty() { tr!("Untitled document") } else { job.title.clone() };
        let title_line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let title = label(&title_text, &["pr-name"]);
        title.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        title_line.append(&title);
        let failed = matches!(job.state, JobState::Aborted | JobState::Stopped);
        let state = label(&job_state_text(job), &[if failed { "pr-attention" } else { "pr-badge" }]);
        state.set_valign(gtk::Align::Center);
        title_line.append(&state);
        texts.append(&title_line);
        let detail = label(&job_detail_text(job, &printer_name), &["pr-detail"]);
        detail.set_ellipsize(gtk::pango::EllipsizeMode::End);
        texts.append(&detail);
        content.append(&texts);
        let actions = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        actions.set_valign(gtk::Align::Center);
        let (mut cancel, mut hold, mut release, mut move_button, mut reprint) = (None, None, None, None, None);
        let mut move_targets = Vec::new();
        let id = job.id;
        if job.state.is_active() {
            if job.state == JobState::Pending {
                let button = text_button(&tr!("Hold"));
                button.set_tooltip_text(Some(&tr!("Keep this job waiting until you release it")));
                let weak = self.me();
                button.connect_clicked(move |_| if let Some(m) = weak.upgrade() { m.call(move |b| b.hold_job(id), None) });
                actions.append(&button);
                hold = Some(button);
            } else if job.state == JobState::Held {
                let button = text_button(&tr!("Release"));
                let weak = self.me();
                button.connect_clicked(move |_| if let Some(m) = weak.upgrade() { m.call(move |b| b.release_job(id), None) });
                actions.append(&button);
                release = Some(button);
            }
            let others: Vec<&Printer> = snapshot.printers.iter().filter(|p| p.name != job.printer).collect();
            if !others.is_empty() {
                let menu = gtk::MenuButton::builder().label(tr!("Move To")).valign(gtk::Align::Center).build();
                tessel_gtk::utils::accessible(&menu, &tr!("Move to another printer"));
                let popover = gtk::Popover::new();
                let list = gtk::Box::new(gtk::Orientation::Vertical, 2);
                for target in others {
                    let button = gtk::Button::with_label(target.display_name());
                    button.add_css_class("flat");
                    if let Some(child) = button.child().and_downcast::<gtk::Label>() {
                        child.set_xalign(0.0);
                    }
                    let (weak, queue, popover_weak) = (self.me(), target.name.clone(), popover.downgrade());
                    button.connect_clicked(move |_| {
                        if let Some(p) = popover_weak.upgrade() {
                            p.popdown();
                        }
                        let Some(m) = weak.upgrade() else { return };
                        let queue = queue.clone();
                        m.call(move |b| b.move_job(id, &queue), None);
                    });
                    list.append(&button);
                    move_targets.push((target.name.clone(), button));
                }
                popover.set_child(Some(&list));
                menu.set_popover(Some(&popover));
                actions.append(&menu);
                move_button = Some(menu);
            }
            let button = text_button(&tr!("Cancel"));
            button.set_tooltip_text(Some(&tr!("Cancel print job")));
            tessel_gtk::utils::accessible(&button, &tr!("Cancel print job"));
            let weak = self.me();
            button.connect_clicked(move |_| if let Some(m) = weak.upgrade() { m.call(move |b| b.cancel_job(id), None) });
            actions.append(&button);
            cancel = Some(button);
        } else {
            let button = text_button(&tr!("Print Again"));
            let weak = self.me();
            button.connect_clicked(move |_| if let Some(m) = weak.upgrade() { m.call(move |b| b.restart_job(id), None) });
            actions.append(&button);
            reprint = Some(button);
        }
        content.append(&actions);
        row.set_child(Some(&content));
        tessel_gtk::utils::accessible(&row, &format!("{title_text}, {}, {}", job_state_text(job), job_detail_text(job, &printer_name)));
        JobRow { job: job.clone(), row, title, state, detail, cancel, hold, release, move_button, move_targets, reprint }
    }

    // ----------------------------------------------------------------- add

    /// Open the Add Printer dialog (or present the open one).
    pub fn open_add(&self) -> AddDialog {
        if let Some(dialog) = self.add_dialog.borrow().clone().filter(|d| !d.closed()) {
            dialog.window().present();
            return dialog;
        }
        let existing: Vec<String> = self.store.snapshot().printers.iter().map(|p| p.name.clone()).collect();
        let weak = self.me();
        let dialog = AddDialog::new(self.dialog_parent().as_ref(), self.store.clone(), existing, Rc::new(move |name: &str| {
            if let Some(m) = weak.upgrade() {
                m.show_message(&tr!("{printer} was added.", printer = name), false);
                m.select(name);
            }
        }));
        self.add_dialog.replace(Some(dialog.clone()));
        dialog.present();
        dialog.start();
        dialog
    }
}
