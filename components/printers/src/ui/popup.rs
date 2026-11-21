//! The tray popup: active print jobs (with Cancel), printers with a quick
//! Pause/Resume and "Printer settings…". Placed and dismissed like the other
//! tray popups (`tessel_gtk::popup::PopupController`, group `service_apps`).

use crate::backend::{Job, PrintBackend, PrintError, Printer, PrinterState};
use crate::monitor::Snapshot;
use crate::ui::store::Store;
use crate::ui::*;
use gtk::prelude::*;
use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use tessel_core::tr;
use tessel_gtk::popup::{footer_button, popup_footer, popup_header, section_title, set_popup_width, PopupController, PopupHeader,
                        POPUP_PADDING, POPUP_WIDTH};

pub const LIST_MAX_HEIGHT: i32 = 230;

pub struct PopupInner {
    pub window: gtk::Window,
    pub store: Store,
    pub header: PopupHeader,
    pub jobs_list: gtk::ListBox,
    pub jobs_scroll: gtk::ScrolledWindow,
    pub jobs_empty: gtk::Label,
    pub printers_title: gtk::Label,
    pub printers_list: gtk::ListBox,
    pub printers_scroll: gtk::ScrolledWindow,
    pub offline: gtk::Label,
    pub error: gtk::Label,
    pub settings_button: gtk::Button,
    /// (job id, Cancel button).
    pub job_buttons: RefCell<Vec<(i32, gtk::Button)>>,
    /// (queue name, Pause/Resume button).
    pub printer_buttons: RefCell<Vec<(String, gtk::Button)>>,
    controller: RefCell<Option<PopupController>>,
    rendered: RefCell<Option<Snapshot>>,
}

#[derive(Clone)]
pub struct PrintersPopup(pub Rc<PopupInner>);

fn popup_row(content: &gtk::Box) -> gtk::ListBoxRow {
    content.set_margin_top(7);
    content.set_margin_bottom(7);
    content.set_margin_start(12);
    content.set_margin_end(8);
    let row = gtk::ListBoxRow::new();
    row.set_activatable(false);
    row.set_child(Some(content));
    row
}

impl PrintersPopup {
    /// Build the popup (hidden); `open_settings` opens the manager window.
    pub fn new(application: Option<&gtk::Application>, backend: Arc<dyn PrintBackend>, edge: &str, offset: i32,
               open_settings: Rc<dyn Fn()>) -> PrintersPopup {
        let window: gtk::Window = match application {
            Some(app) => gtk::ApplicationWindow::new(app).upcast(),
            None => gtk::Window::new(),
        };
        window.set_title(Some(&tr!("Printers")));
        window.add_css_class("tessel-printers-popup");
        window.add_css_class("tessel-printers");
        set_popup_width(&window, POPUP_WIDTH);
        install_css(&window);
        tessel_gtk::theme::attach(&window, None);
        let surface = gtk::Box::new(gtk::Orientation::Vertical, 0);
        surface.add_css_class("popup-surface");
        window.set_child(Some(&surface));
        let content = gtk::Box::new(gtk::Orientation::Vertical, 10);
        tessel_gtk::utils::set_margins(&content, POPUP_PADDING);
        surface.append(&content);
        let header = popup_header(&["printer-symbolic"], &tr!("Printers"), Some(" "), Vec::new());
        header.subtitle_label.set_max_width_chars(34);
        content.append(&header.root);
        let offline = wrapped(&tr!("The printing service is not running."), &["row-detail"]);
        offline.set_visible(false);
        content.append(&offline);

        content.append(&section_title(&tr!("Print queue")));
        let jobs_list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["pr-list"]).build();
        tessel_gtk::utils::accessible(&jobs_list, &tr!("Print queue"));
        let jobs_scroll = gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).propagate_natural_height(true)
            .max_content_height(LIST_MAX_HEIGHT).build();
        jobs_scroll.set_child(Some(&jobs_list));
        content.append(&jobs_scroll);
        let jobs_empty = label(&tr!("No print jobs."), &["row-detail"]);
        content.append(&jobs_empty);

        let printers_title = section_title(&tr!("Printers"));
        printers_title.set_margin_top(4);
        content.append(&printers_title);
        let printers_list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["pr-list"]).build();
        tessel_gtk::utils::accessible(&printers_list, &tr!("Printers"));
        let printers_scroll = gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true).max_content_height(LIST_MAX_HEIGHT).build();
        printers_scroll.set_child(Some(&printers_list));
        content.append(&printers_scroll);
        let error = wrapped("", &["pr-error-text"]);
        error.set_visible(false);
        content.append(&error);
        let settings_button = footer_button(&tr!("Printer settings…"), None, false, Some("emblem-system-symbolic"));
        content.append(&popup_footer(&[Some(settings_button.clone().upcast())]));

        let popup = PrintersPopup(Rc::new(PopupInner {
            window: window.clone(), store: Store::new(backend), header, jobs_list, jobs_scroll, jobs_empty, printers_title,
            printers_list, printers_scroll, offline, error, settings_button: settings_button.clone(), job_buttons: RefCell::default(),
            printer_buttons: RefCell::default(), controller: RefCell::new(None), rendered: RefCell::new(None),
        }));
        let weak = popup.weak();
        popup.0.store.connect_changed(move || if let Some(p) = Self::with(&weak) { p.render() });
        let weak = popup.weak();
        window.connect_map(move |_| if let Some(p) = Self::with(&weak) { p.0.store.set_active(true) });
        let weak = popup.weak();
        window.connect_unmap(move |_| if let Some(p) = Self::with(&weak) { p.0.store.set_active(false) });
        settings_button.connect_clicked(move |_| open_settings());
        let weak = popup.weak();
        let controller = PopupController::new(&window, move || if let Some(p) = Self::with(&weak) { p.render() },
                                              edge, offset, "service_apps");
        popup.0.controller.replace(Some(controller));
        popup.render();
        popup
    }

    fn weak(&self) -> Weak<PopupInner> { Rc::downgrade(&self.0) }

    fn with(weak: &Weak<PopupInner>) -> Option<PrintersPopup> { weak.upgrade().map(PrintersPopup) }

    pub fn window(&self) -> &gtk::Window { &self.0.window }
    pub fn store(&self) -> &Store { &self.0.store }
    pub fn controller(&self) -> PopupController { self.0.controller.borrow().clone().expect("popup controller") }

    /// Tear down: stop polling and destroy the window.
    pub fn close(&self) {
        self.0.store.close();
        if let Some(controller) = self.0.controller.take() {
            controller.close();
        }
        self.0.window.destroy();
    }

    fn call(&self, work: impl FnOnce(&dyn PrintBackend) -> Result<(), PrintError> + Send + 'static) {
        let weak = self.weak();
        self.0.error.set_visible(false);
        self.0.store.call(true, work, move |result| {
            let Some(p) = Self::with(&weak) else { return };
            match result {
                Ok(()) => p.0.error.set_visible(false),
                Err(error) => {
                    p.0.error.set_text(&error.to_string());
                    p.0.error.set_visible(true);
                }
            }
        });
    }

    fn render(&self) {
        let p = &self.0;
        let snapshot = p.store.snapshot();
        let loaded = p.store.loaded();
        let subtitle = if !loaded {
            tr!("Loading…")
        } else if !snapshot.available {
            tr!("The printing service is not running.")
        } else {
            let attention = snapshot.attention();
            match (snapshot.active_jobs.len(), attention.first()) {
                (_, Some((printer, attention))) =>
                    tr!("{printer}: {reason}", printer = printer.display_name(), reason = attention.text.as_str()),
                (0, None) if snapshot.printers.is_empty() => tr!("No printers set up yet."),
                (0, None) => tr!("Ready"),
                (1, None) => tr!("Printing 1 document"),
                (count, None) => tr!("Printing {count} documents", count = count),
            }
        };
        p.header.set_subtitle(&subtitle);
        let online = loaded && snapshot.available;
        p.offline.set_visible(loaded && !snapshot.available);
        p.printers_title.set_visible(online && !snapshot.printers.is_empty());
        p.printers_scroll.set_visible(online && !snapshot.printers.is_empty());
        if p.rendered.borrow().as_ref() == Some(&snapshot) {
            return;
        }
        p.rendered.replace(Some(snapshot.clone()));
        tessel_gtk::utils::remove_children(&p.jobs_list);
        let mut job_buttons = Vec::new();
        let mut jobs: Vec<&Job> = snapshot.active_jobs.iter().collect();
        jobs.sort_by_key(|j| j.id);
        for job in jobs {
            let printer = snapshot.printers.iter().find(|q| q.name == job.printer).map(|q| q.display_name().to_owned())
                .unwrap_or_else(|| job.printer.clone());
            let content = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            let texts = gtk::Box::new(gtk::Orientation::Vertical, 1);
            texts.set_hexpand(true);
            let title_text = if job.title.trim().is_empty() { tr!("Untitled document") } else { job.title.clone() };
            let title = label(&title_text, &["row-title"]);
            title.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
            texts.append(&title);
            let detail = label(&format!("{printer} · {}", job_state_text(job)), &["row-detail"]);
            detail.set_ellipsize(gtk::pango::EllipsizeMode::End);
            texts.append(&detail);
            content.append(&texts);
            let cancel = icon_button("window-close-symbolic", &tr!("Cancel print job"));
            cancel.add_css_class("popup-flat-icon");
            cancel.add_css_class("flat");
            let (weak, id) = (self.weak(), job.id);
            cancel.connect_clicked(move |_| if let Some(p) = Self::with(&weak) { p.call(move |b| b.cancel_job(id)) });
            content.append(&cancel);
            p.jobs_list.append(&popup_row(&content));
            job_buttons.push((job.id, cancel));
        }
        let no_jobs = job_buttons.is_empty();
        p.jobs_scroll.set_visible(online && !no_jobs);
        p.jobs_empty.set_visible(online && no_jobs);
        p.job_buttons.replace(job_buttons);

        tessel_gtk::utils::remove_children(&p.printers_list);
        let mut printer_buttons = Vec::new();
        for printer in &snapshot.printers {
            printer_buttons.push((printer.name.clone(), self.printer_row(printer, &snapshot)));
        }
        p.printer_buttons.replace(printer_buttons);
    }

    fn printer_row(&self, printer: &Printer, snapshot: &Snapshot) -> gtk::Button {
        let content = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let texts = gtk::Box::new(gtk::Orientation::Vertical, 1);
        texts.set_hexpand(true);
        let name_line = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let title = label(printer.display_name(), &["row-title"]);
        title.set_ellipsize(gtk::pango::EllipsizeMode::End);
        name_line.append(&title);
        if printer.is_default {
            let badge = label(&tr!("Default"), &["pr-badge"]);
            badge.set_valign(gtk::Align::Center);
            name_line.append(&badge);
        }
        texts.append(&name_line);
        let (state, problem) = printer_state_text(printer, &snapshot.active_jobs);
        let state_label = label(&state, &[if problem { "pr-attention" } else { "row-detail" }]);
        state_label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        texts.append(&state_label);
        content.append(&texts);
        let paused = printer.state == PrinterState::Stopped;
        let button = gtk::Button::with_label(&if paused { tr!("Resume") } else { tr!("Pause") });
        button.add_css_class("popup-chip");
        button.set_valign(gtk::Align::Center);
        tessel_gtk::utils::accessible(&button, &format!("{} {}", if paused { tr!("Resume") } else { tr!("Pause") },
                                                        printer.display_name()));
        let (weak, name) = (self.weak(), printer.name.clone());
        button.connect_clicked(move |_| {
            let Some(p) = Self::with(&weak) else { return };
            let name = name.clone();
            if paused { p.call(move |b| b.resume_printer(&name)) } else { p.call(move |b| b.pause_printer(&name)) }
        });
        content.append(&button);
        self.0.printers_list.append(&popup_row(&content));
        button
    }
}
