//! Add Printer: find a device (slow CUPS discovery on a worker, or a typed
//! address), name it, pick driverless / a driver / no driver, add the queue.
//! Cancelling at any step adds nothing; late results are ignored.

use crate::backend::{best_driver, suggest_queue_name, unique_queue_name, validate_add, valid_queue_name, AddPrinter, Device,
                     Driver, DriverChoice, PrintError};
use crate::ui::store::Store;
use crate::ui::*;
use gtk::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use tessel_core::tr;

pub struct AddInner {
    pub window: gtk::Window,
    /// `devices` or `setup`.
    pub stack: gtk::Stack,
    // Step 1: the device.
    pub search_spinner: gtk::Spinner,
    pub search_status: gtk::Label,
    pub device_list: gtk::ListBox,
    /// The "Enter an address…" row (always last).
    pub manual_row: gtk::ListBoxRow,
    pub manual_revealer: gtk::Revealer,
    pub manual_entry: gtk::Entry,
    pub manual_error: gtk::Label,
    pub search_again: gtk::Button,
    pub next: gtk::Button,
    pub cancel: gtk::Button,
    // Step 2: the queue.
    pub connection: gtk::Label,
    pub name: gtk::Entry,
    pub name_error: gtk::Label,
    pub description: gtk::Entry,
    pub location: gtk::Entry,
    pub driverless: gtk::CheckButton,
    pub choose_driver: gtk::CheckButton,
    pub raw: gtk::CheckButton,
    pub driver_box: gtk::Box,
    pub driver_search: gtk::SearchEntry,
    pub driver_spinner: gtk::Spinner,
    pub driver_status: gtk::Label,
    pub driver_list: gtk::ListBox,
    pub show_all_drivers: gtk::Button,
    pub back: gtk::Button,
    pub add: gtk::Button,
    pub add_spinner: gtk::Spinner,
    pub error: gtk::Label,
    devices: RefCell<Vec<Device>>,
    device_rows: RefCell<Vec<(gtk::ListBoxRow, Device)>>,
    drivers: RefCell<Vec<Driver>>,
    driver_rows: RefCell<Vec<(gtk::ListBoxRow, Driver)>>,
    chosen: RefCell<Option<Device>>,
    existing: Vec<String>,
    store: Store,
    on_added: Rc<dyn Fn(&str)>,
    searching: Cell<bool>,
    drivers_loading: Cell<bool>,
    drivers_for: RefCell<Option<String>>,
    adding: Cell<bool>,
    closed: Cell<bool>,
    syncing: Cell<bool>,
}

#[derive(Clone)]
pub struct AddDialog(pub Rc<AddInner>);

fn field(grid: &gtk::Grid, row: i32, title: &str, widget: &impl IsA<gtk::Widget>) {
    let name = label(title, &["pr-field-label"]);
    name.set_valign(gtk::Align::Center);
    grid.attach(&name, 0, row, 1, 1);
    grid.attach(widget, 1, row, 1, 1);
}

fn device_row(device: &Device) -> gtk::ListBoxRow {
    let row = gtk::ListBoxRow::new();
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    content.set_margin_top(9);
    content.set_margin_bottom(9);
    content.set_margin_start(12);
    content.set_margin_end(12);
    let icon = if device.class == "network" { "network-wired-symbolic" } else { "printer-symbolic" };
    let image = tessel_gtk::utils::image(icon, 20);
    image.set_valign(gtk::Align::Center);
    content.append(&image);
    let texts = gtk::Box::new(gtk::Orientation::Vertical, 2);
    texts.set_hexpand(true);
    let title = label(device.label(), &["pr-name"]);
    title.set_ellipsize(gtk::pango::EllipsizeMode::End);
    texts.append(&title);
    let mut detail = device_kind_text(device);
    if !device.make_model.trim().is_empty() && device.make_model != device.label() && device.make_model != "Unknown" {
        detail = format!("{} · {detail}", device.make_model);
    }
    let detail_label = label(&detail, &["pr-detail"]);
    detail_label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    texts.append(&detail_label);
    content.append(&texts);
    row.set_child(Some(&content));
    row.set_tooltip_text(Some(&mask_uri(&device.uri)));
    tessel_gtk::utils::accessible(&row, &format!("{}, {detail}", device.label()));
    row
}

/// The make/model text to look drivers up with.
fn driver_filter(device: &Device) -> String {
    let make_model = device.make_model.trim();
    if !make_model.is_empty() && !make_model.eq_ignore_ascii_case("unknown") {
        return make_model.to_owned();
    }
    match (device.id_field(&["MFG", "MANUFACTURER"]), device.id_field(&["MDL", "MODEL"])) {
        (Some(make), Some(model)) if !model.to_lowercase().starts_with(&make.to_lowercase()) => format!("{make} {model}"),
        (_, Some(model)) => model,
        _ => String::new(),
    }
}

impl AddDialog {
    pub fn new(parent: Option<&gtk::Window>, store: Store, existing: Vec<String>, on_added: Rc<dyn Fn(&str)>) -> AddDialog {
        let window = dialog_window(parent, &tr!("Add Printer"), 560);
        window.set_resizable(true);
        window.set_default_height(560);
        let outer = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let stack = gtk::Stack::new();
        stack.set_vexpand(true);
        stack.set_transition_type(gtk::StackTransitionType::SlideLeftRight);

        // Step 1.
        let devices_page = gtk::Box::new(gtk::Orientation::Vertical, 10);
        tessel_gtk::utils::set_margins(&devices_page, 20);
        let status_line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let search_spinner = gtk::Spinner::new();
        status_line.append(&search_spinner);
        let search_status = wrapped("", &["pr-detail"]);
        search_status.set_hexpand(true);
        status_line.append(&search_status);
        let search_again = icon_button("view-refresh-symbolic", &tr!("Search Again"));
        search_again.add_css_class("flat");
        status_line.append(&search_again);
        devices_page.append(&status_line);
        let device_list = gtk::ListBox::new();
        device_list.add_css_class("pr-list");
        device_list.set_selection_mode(gtk::SelectionMode::Single);
        tessel_gtk::utils::accessible(&device_list, &tr!("Printers found"));
        let manual_row = gtk::ListBoxRow::new();
        let manual_content = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        manual_content.set_margin_top(9);
        manual_content.set_margin_bottom(9);
        manual_content.set_margin_start(12);
        manual_content.set_margin_end(12);
        manual_content.append(&tessel_gtk::utils::image("document-edit-symbolic", 20));
        let manual_texts = gtk::Box::new(gtk::Orientation::Vertical, 2);
        manual_texts.append(&label(&tr!("Enter an address…"), &["pr-name"]));
        manual_texts.append(&label(&tr!("For a printer that is not found automatically"), &["pr-detail"]));
        manual_content.append(&manual_texts);
        manual_row.set_child(Some(&manual_content));
        tessel_gtk::utils::accessible(&manual_row, &tr!("Enter an address…"));
        device_list.append(&manual_row);
        let scroll = gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).vexpand(true)
            .propagate_natural_height(true).min_content_height(200).build();
        scroll.set_child(Some(&device_list));
        devices_page.append(&scroll);
        let manual_box = gtk::Box::new(gtk::Orientation::Vertical, 6);
        let manual_entry = gtk::Entry::builder().placeholder_text("ipp://printer.local/ipp/print").hexpand(true).build();
        tessel_gtk::utils::accessible(&manual_entry, &tr!("Printer address"));
        manual_box.append(&label(&tr!("Printer address"), &["pr-field-label"]));
        manual_box.append(&manual_entry);
        let manual_error = wrapped("", &["pr-error-text"]);
        manual_error.set_visible(false);
        manual_box.append(&manual_error);
        let manual_revealer = gtk::Revealer::new();
        manual_revealer.set_child(Some(&manual_box));
        devices_page.append(&manual_revealer);
        stack.add_named(&devices_page, Some("devices"));

        // Step 2.
        let setup_page = gtk::Box::new(gtk::Orientation::Vertical, 12);
        tessel_gtk::utils::set_margins(&setup_page, 20);
        let grid = gtk::Grid::builder().row_spacing(8).column_spacing(12).build();
        let connection = label("", &["pr-value"]);
        connection.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        connection.set_hexpand(true);
        field(&grid, 0, &tr!("Connection"), &connection);
        let name = gtk::Entry::builder().hexpand(true).build();
        tessel_gtk::utils::accessible(&name, &tr!("Name"));
        field(&grid, 1, &tr!("Name"), &name);
        let name_error = wrapped("", &["pr-error-text"]);
        name_error.set_visible(false);
        grid.attach(&name_error, 1, 2, 1, 1);
        let description = gtk::Entry::builder().hexpand(true).build();
        tessel_gtk::utils::accessible(&description, &tr!("Description"));
        field(&grid, 3, &tr!("Description"), &description);
        let location = gtk::Entry::builder().hexpand(true).placeholder_text(tr!("For example: Office, 2nd floor")).build();
        tessel_gtk::utils::accessible(&location, &tr!("Location"));
        field(&grid, 4, &tr!("Location"), &location);
        setup_page.append(&grid);
        setup_page.append(&label(&tr!("Driver"), &["section-title"]));
        let driverless = gtk::CheckButton::with_label(&tr!("Driverless (recommended)"));
        let choose_driver = gtk::CheckButton::with_label(&tr!("Choose a driver"));
        let raw = gtk::CheckButton::with_label(&tr!("No driver (send documents unchanged)"));
        choose_driver.set_group(Some(&driverless));
        raw.set_group(Some(&driverless));
        setup_page.append(&driverless);
        setup_page.append(&choose_driver);
        let driver_box = gtk::Box::new(gtk::Orientation::Vertical, 6);
        driver_box.set_margin_start(26);
        let driver_bar = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let driver_search = gtk::SearchEntry::builder().hexpand(true).placeholder_text(tr!("Search drivers")).build();
        tessel_gtk::utils::accessible(&driver_search, &tr!("Search drivers"));
        driver_bar.append(&driver_search);
        let driver_spinner = gtk::Spinner::new();
        driver_bar.append(&driver_spinner);
        let show_all_drivers = text_button(&tr!("Show All"));
        show_all_drivers.set_tooltip_text(Some(&tr!("Show drivers of every make")));
        driver_bar.append(&show_all_drivers);
        driver_box.append(&driver_bar);
        let driver_list = gtk::ListBox::new();
        driver_list.add_css_class("pr-list");
        driver_list.set_selection_mode(gtk::SelectionMode::Single);
        tessel_gtk::utils::accessible(&driver_list, &tr!("Drivers"));
        let driver_scroll = gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).min_content_height(150)
            .max_content_height(220).propagate_natural_height(true).build();
        driver_scroll.set_child(Some(&driver_list));
        driver_box.append(&driver_scroll);
        let driver_status = wrapped("", &["pr-detail"]);
        driver_box.append(&driver_status);
        setup_page.append(&driver_box);
        setup_page.append(&raw);
        let setup_scroll = gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).vexpand(true).build();
        setup_scroll.set_child(Some(&setup_page));
        stack.add_named(&setup_scroll, Some("setup"));
        outer.append(&stack);

        // Footer.
        let error = wrapped("", &["pr-error-text"]);
        error.set_visible(false);
        error.set_margin_start(20);
        error.set_margin_end(20);
        outer.append(&error);
        let footer = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        tessel_gtk::utils::set_margins(&footer, 16);
        footer.set_margin_top(8);
        let back = text_button(&tr!("Back"));
        footer.append(&back);
        let spacer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        spacer.set_hexpand(true);
        footer.append(&spacer);
        let add_spinner = gtk::Spinner::new();
        footer.append(&add_spinner);
        let cancel = text_button(&tr!("Cancel"));
        footer.append(&cancel);
        let next = text_button(&tr!("Next"));
        next.add_css_class("suggested-action");
        footer.append(&next);
        let add = text_button(&tr!("Add"));
        add.add_css_class("suggested-action");
        footer.append(&add);
        outer.append(&footer);
        window.set_child(Some(&outer));

        let dialog = AddDialog(Rc::new(AddInner {
            window, stack, search_spinner, search_status, device_list, manual_row, manual_revealer, manual_entry, manual_error,
            search_again, next, cancel, connection, name, name_error, description, location, driverless, choose_driver, raw,
            driver_box, driver_search, driver_spinner, driver_status, driver_list, show_all_drivers, back, add, add_spinner, error,
            devices: RefCell::default(), device_rows: RefCell::default(), drivers: RefCell::default(),
            driver_rows: RefCell::default(), chosen: RefCell::new(None), existing, store, on_added, searching: Cell::new(false),
            drivers_loading: Cell::new(false), drivers_for: RefCell::new(None), adding: Cell::new(false), closed: Cell::new(false),
            syncing: Cell::new(false),
        }));
        dialog.connect();
        dialog.show_step("devices");
        dialog
    }

    fn weak(&self) -> Weak<AddInner> { Rc::downgrade(&self.0) }

    fn with(weak: &Weak<AddInner>) -> Option<AddDialog> {
        weak.upgrade().map(AddDialog).filter(|d| !d.closed())
    }

    pub fn window(&self) -> &gtk::Window { &self.0.window }
    pub fn closed(&self) -> bool { self.0.closed.get() }
    pub fn searching(&self) -> bool { self.0.searching.get() }
    pub fn adding(&self) -> bool { self.0.adding.get() }
    pub fn drivers_loading(&self) -> bool { self.0.drivers_loading.get() }
    /// Found devices in list order (the manual row is not included).
    pub fn device_rows(&self) -> Vec<(gtk::ListBoxRow, Device)> { self.0.device_rows.borrow().clone() }
    pub fn driver_rows(&self) -> Vec<(gtk::ListBoxRow, Driver)> { self.0.driver_rows.borrow().clone() }
    pub fn chosen(&self) -> Option<Device> { self.0.chosen.borrow().clone() }
    pub fn step(&self) -> String { self.0.stack.visible_child_name().map(|n| n.to_string()).unwrap_or_default() }

    /// The selected driver row's driver.
    pub fn selected_driver(&self) -> Option<Driver> {
        let row = self.0.driver_list.selected_row()?;
        self.0.driver_rows.borrow().iter().find(|(r, _)| *r == row).map(|(_, d)| d.clone())
    }

    fn connect(&self) {
        let a = &self.0;
        let weak = self.weak();
        a.cancel.connect_clicked(move |_| if let Some(d) = Self::with(&weak) { d.close() });
        // The dialog keeps its window alive, so "destroy" does not follow a
        // close by itself: Escape and the title button go through close-request.
        let weak = self.weak();
        a.window.connect_close_request(move |_| {
            if let Some(inner) = weak.upgrade() {
                inner.closed.set(true);
            }
            glib::Propagation::Proceed
        });
        let weak = self.weak();
        a.window.connect_destroy(move |_| if let Some(inner) = weak.upgrade() { inner.closed.set(true) });
        let weak = self.weak();
        a.search_again.connect_clicked(move |_| if let Some(d) = Self::with(&weak) { d.start() });
        let weak = self.weak();
        a.device_list.connect_row_selected(move |_, _| if let Some(d) = Self::with(&weak) { d.device_selected() });
        let weak = self.weak();
        a.device_list.connect_row_activated(move |_, row| {
            if let Some(d) = Self::with(&weak) {
                if *row != d.0.manual_row {
                    d.go_setup();
                }
            }
        });
        let weak = self.weak();
        a.manual_entry.connect_changed(move |_| if let Some(d) = Self::with(&weak) { d.update_step1() });
        let weak = self.weak();
        a.manual_entry.connect_activate(move |_| if let Some(d) = Self::with(&weak) { d.go_setup() });
        let weak = self.weak();
        a.next.connect_clicked(move |_| if let Some(d) = Self::with(&weak) { d.go_setup() });
        let weak = self.weak();
        a.back.connect_clicked(move |_| if let Some(d) = Self::with(&weak) {
            if !d.adding() {
                d.0.error.set_visible(false);
                d.show_step("devices");
            }
        });
        let weak = self.weak();
        a.name.connect_changed(move |_| if let Some(d) = Self::with(&weak) { d.update_step2() });
        for check in [&a.driverless, &a.choose_driver, &a.raw] {
            let weak = self.weak();
            check.connect_toggled(move |_| if let Some(d) = Self::with(&weak) {
                if !d.0.syncing.get() {
                    d.driver_mode_changed();
                }
            });
        }
        let weak = self.weak();
        a.driver_list.connect_row_selected(move |_, _| if let Some(d) = Self::with(&weak) { d.update_step2() });
        let weak = self.weak();
        a.driver_search.connect_search_changed(move |_| if let Some(d) = Self::with(&weak) { d.filter_drivers() });
        let weak = self.weak();
        a.show_all_drivers.connect_clicked(move |_| if let Some(d) = Self::with(&weak) { d.load_drivers(String::new()) });
        let weak = self.weak();
        a.add.connect_clicked(move |_| if let Some(d) = Self::with(&weak) { d.submit() });
        let weak = self.weak();
        a.driver_list.set_filter_func(move |row| {
            let Some(inner) = weak.upgrade() else { return true };
            let query = inner.driver_search.text().to_lowercase();
            if query.trim().is_empty() {
                return true;
            }
            let rows = inner.driver_rows.borrow();
            let visible = rows.iter().find(|(r, _)| r == row)
                .is_none_or(|(_, d)| query.split_whitespace().all(|word| d.make_model.to_lowercase().contains(word)));
            visible
        });
    }

    fn show_step(&self, step: &str) {
        let a = &self.0;
        a.stack.set_visible_child_name(step);
        let setup = step == "setup";
        a.back.set_visible(setup);
        a.next.set_visible(!setup);
        a.add.set_visible(setup);
        if setup { self.update_step2() } else { self.update_step1() }
    }

    /// Start (or restart) looking for printers.
    pub fn start(&self) {
        if self.closed() || self.searching() {
            return;
        }
        let a = &self.0;
        a.searching.set(true);
        a.search_spinner.set_spinning(true);
        a.search_spinner.set_visible(true);
        a.search_again.set_sensitive(false);
        a.search_status.set_text(&tr!("Searching for printers…"));
        let weak = self.weak();
        a.store.call(false, |b| b.devices(), move |result| {
            let Some(d) = Self::with(&weak) else { return };
            d.devices_found(result);
        });
    }

    fn devices_found(&self, result: Result<Vec<Device>, PrintError>) {
        let a = &self.0;
        a.searching.set(false);
        a.search_spinner.set_spinning(false);
        a.search_spinner.set_visible(false);
        a.search_again.set_sensitive(true);
        let previous = self.selected_device().map(|d| d.uri);
        for (row, _) in a.device_rows.take() {
            a.device_list.remove(&row);
        }
        match result {
            Ok(devices) => {
                // Generic backend entries without an address are covered by "Enter an address…".
                let devices: Vec<Device> = devices.into_iter().filter(|d| d.uri.contains(':') && d.class != "file").collect();
                let mut rows = Vec::new();
                for (index, device) in devices.iter().enumerate() {
                    let row = device_row(device);
                    a.device_list.insert(&row, index as i32);
                    rows.push((row, device.clone()));
                }
                a.search_status.set_text(&if devices.is_empty() { tr!("No printers were found. Enter an address instead.") }
                                          else { tr!("Choose a printer.") });
                if let Some(row) = rows.iter().find(|(_, d)| Some(&d.uri) == previous.as_ref()).map(|(r, _)| r.clone()) {
                    a.device_list.select_row(Some(&row));
                }
                a.device_rows.replace(rows);
                a.devices.replace(devices);
            }
            Err(error) => a.search_status.set_text(&error.to_string()),
        }
        self.update_step1();
    }

    fn selected_device(&self) -> Option<Device> {
        let row = self.0.device_list.selected_row()?;
        self.0.device_rows.borrow().iter().find(|(r, _)| *r == row).map(|(_, d)| d.clone())
    }

    fn manual_selected(&self) -> bool {
        self.0.device_list.selected_row().as_ref() == Some(&self.0.manual_row)
    }

    fn device_selected(&self) {
        let manual = self.manual_selected();
        self.0.manual_revealer.set_reveal_child(manual);
        if manual {
            self.0.manual_entry.grab_focus();
        }
        self.update_step1();
    }

    fn update_step1(&self) {
        let a = &self.0;
        let ready = if self.manual_selected() {
            let text = a.manual_entry.text();
            let error = manual_uri_error(&text);
            a.manual_error.set_text(error.as_deref().unwrap_or(""));
            a.manual_error.set_visible(error.is_some() && !text.trim().is_empty());
            error.is_none()
        } else {
            a.manual_error.set_visible(false);
            self.selected_device().is_some()
        };
        a.next.set_sensitive(ready);
    }

    /// The device the user picked (a found one, or one made from the typed address).
    fn picked_device(&self) -> Option<Device> {
        if self.manual_selected() {
            let uri = self.0.manual_entry.text().trim().to_owned();
            if manual_uri_error(&uri).is_some() {
                return None;
            }
            return Some(Device { uri, class: "network".into(), info: String::new(), make_model: String::new(),
                                 device_id: String::new(), location: String::new() });
        }
        self.selected_device()
    }

    /// Go to step 2 with the picked device.
    pub fn go_setup(&self) {
        let Some(device) = self.picked_device() else { return };
        let a = &self.0;
        let same = a.chosen.borrow().as_ref() == Some(&device);
        if !same {
            a.connection.set_text(&mask_uri(&device.uri));
            a.connection.set_tooltip_text(Some(&format!("{} · {}", device_kind_text(&device), mask_uri(&device.uri))));
            let base = if !device.make_model.trim().is_empty() && device.make_model != "Unknown" { device.make_model.clone() }
                       else if !device.info.trim().is_empty() { device.info.clone() }
                       else { device.uri.split("://").nth(1).and_then(|r| r.split(['/', ':', '?']).next()).unwrap_or("Printer").to_owned() };
            a.name.set_text(&unique_queue_name(&suggest_queue_name(&base), &a.existing));
            a.description.set_text(if device.info.trim().is_empty() { base.as_str() } else { device.info.as_str() });
            a.location.set_text(&device.location);
            a.syncing.set(true);
            a.driverless.set_visible(device.driverless());
            if device.driverless() {
                a.driverless.set_active(true);
            } else {
                a.choose_driver.set_active(true);
            }
            a.syncing.set(false);
            a.chosen.replace(Some(device.clone()));
            a.drivers_for.replace(None);
            for (row, _) in a.driver_rows.take() {
                a.driver_list.remove(&row);
            }
            a.drivers.replace(Vec::new());
            a.driver_status.set_text("");
        }
        a.error.set_visible(false);
        self.show_step("setup");
        self.driver_mode_changed();
    }

    fn driver_mode_changed(&self) {
        let a = &self.0;
        let choose = a.choose_driver.is_active();
        a.driver_box.set_visible(choose);
        if choose && a.drivers_for.borrow().is_none() {
            let filter = a.chosen.borrow().as_ref().map(driver_filter).unwrap_or_default();
            self.load_drivers(filter);
        }
        self.update_step2();
    }

    /// Fetch drivers matching `filter` (empty: every driver) on a worker.
    pub fn load_drivers(&self, filter: String) {
        let a = &self.0;
        if a.drivers_loading.get() {
            return;
        }
        a.drivers_loading.set(true);
        a.drivers_for.replace(Some(filter.clone()));
        a.driver_spinner.set_spinning(true);
        a.driver_spinner.set_visible(true);
        a.driver_status.set_text(&tr!("Looking for drivers…"));
        a.show_all_drivers.set_sensitive(false);
        let weak = self.weak();
        let query = filter.clone();
        a.store.call(false, move |b| b.drivers(&query), move |result| {
            let Some(d) = Self::with(&weak) else { return };
            d.drivers_found(&filter, result);
        });
    }

    fn drivers_found(&self, filter: &str, result: Result<Vec<Driver>, PrintError>) {
        let a = &self.0;
        a.drivers_loading.set(false);
        a.driver_spinner.set_spinning(false);
        a.driver_spinner.set_visible(false);
        a.show_all_drivers.set_sensitive(!filter.is_empty());
        let drivers = match result {
            Ok(drivers) => drivers,
            Err(error) => {
                a.driver_status.set_text(&error.to_string());
                return;
            }
        };
        if drivers.is_empty() && !filter.is_empty() {
            // Nothing for this make: offer every driver.
            self.load_drivers(String::new());
            return;
        }
        for (row, _) in a.driver_rows.take() {
            a.driver_list.remove(&row);
        }
        let mut rows = Vec::new();
        for driver in &drivers {
            let row = gtk::ListBoxRow::new();
            let text = label(&driver.make_model, &["pr-value"]);
            text.set_ellipsize(gtk::pango::EllipsizeMode::End);
            text.set_margin_top(7);
            text.set_margin_bottom(7);
            text.set_margin_start(12);
            text.set_margin_end(12);
            row.set_child(Some(&text));
            row.set_tooltip_text(Some(&driver.make_model));
            a.driver_list.append(&row);
            rows.push((row, driver.clone()));
        }
        let best = a.chosen.borrow().as_ref().and_then(|device| best_driver(device, &drivers));
        a.driver_rows.replace(rows);
        a.drivers.replace(drivers);
        if let Some(index) = best {
            let row = a.driver_rows.borrow()[index].0.clone();
            a.driver_list.select_row(Some(&row));
        }
        a.driver_status.set_text(&match (best.is_some(), a.drivers.borrow().is_empty()) {
            (_, true) => tr!("No drivers are installed."),
            (true, _) => tr!("The best match is selected."),
            (false, _) => tr!("Choose the driver for your printer's model."),
        });
        self.update_step2();
    }

    fn filter_drivers(&self) {
        self.0.driver_list.invalidate_filter();
    }

    /// The live name check: `None` when the name can be used.
    pub fn name_error(&self) -> Option<String> {
        let name = self.0.name.text().trim().to_owned();
        if name.is_empty() {
            return Some(tr!("Enter a name."));
        }
        if !valid_queue_name(&name) {
            let probe = AddPrinter { name, device_uri: "x:".into(), driver: DriverChoice::Raw, description: String::new(),
                                     location: String::new(), shared: false };
            return match validate_add(&probe) {
                Err(error) => Some(error.to_string()),
                Ok(()) => None,
            };
        }
        if self.0.existing.iter().any(|e| e.eq_ignore_ascii_case(&name)) {
            return Some(tr!("A printer with this name already exists."));
        }
        None
    }

    fn driver_choice(&self) -> Option<DriverChoice> {
        let a = &self.0;
        if a.driverless.is_active() && a.driverless.is_visible() {
            Some(DriverChoice::Everywhere)
        } else if a.raw.is_active() {
            Some(DriverChoice::Raw)
        } else if a.choose_driver.is_active() {
            self.selected_driver().map(|d| DriverChoice::Ppd(d.ppd_name))
        } else {
            None
        }
    }

    fn update_step2(&self) {
        let a = &self.0;
        let error = self.name_error();
        let typed = !a.name.text().is_empty();
        a.name_error.set_text(error.as_deref().unwrap_or(""));
        a.name_error.set_visible(error.is_some() && typed);
        if error.is_some() && typed { a.name.add_css_class("error") } else { a.name.remove_css_class("error") }
        a.add.set_sensitive(error.is_none() && self.driver_choice().is_some() && !a.adding.get());
    }

    /// Add the printer with the entered settings.
    pub fn submit(&self) {
        let a = &self.0;
        if a.adding.get() || self.name_error().is_some() {
            self.update_step2();
            return;
        }
        let (Some(device), Some(driver)) = (self.chosen(), self.driver_choice()) else { return };
        let request = AddPrinter { name: a.name.text().trim().to_owned(), device_uri: device.uri.clone(), driver,
                                   description: a.description.text().trim().to_owned(),
                                   location: a.location.text().trim().to_owned(), shared: false };
        if let Err(error) = validate_add(&request) {
            a.error.set_text(&error.to_string());
            a.error.set_visible(true);
            return;
        }
        a.adding.set(true);
        a.add_spinner.set_spinning(true);
        a.add_spinner.set_visible(true);
        a.back.set_sensitive(false);
        a.error.set_visible(false);
        self.update_step2();
        let weak = self.weak();
        let name = request.name.clone();
        a.store.call(true, move |b| b.add_printer(&request), move |result| {
            let Some(d) = Self::with(&weak) else { return };
            let a = &d.0;
            a.adding.set(false);
            a.add_spinner.set_spinning(false);
            a.add_spinner.set_visible(false);
            a.back.set_sensitive(true);
            match result {
                Ok(()) => {
                    (a.on_added)(&name);
                    d.close();
                }
                Err(error) => {
                    a.error.set_text(&error.to_string());
                    a.error.set_visible(true);
                    d.update_step2();
                }
            }
        });
    }

    /// Close the dialog; nothing is added (a running add still finishes on the server).
    pub fn close(&self) {
        if self.0.closed.replace(true) {
            return;
        }
        self.0.window.destroy();
    }

    pub fn present(&self) { self.0.window.present() }
}
