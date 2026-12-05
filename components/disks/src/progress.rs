//! Apply's progress window: every step with its state, the running step's
//! command and output, overall and per-step progress, and a summary.

use crate::format;
use crate::helper::{Exit, HelperEvent, StepState};
use crate::ui::DisksWindow;
use gtk::prelude::*;
use gtk::{gio, glib, pango};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use tessel_core::tr;
use tessel_disks_engine::steps::Step;
use tessel_gtk::utils::{headerbar, set_margins};

pub struct StepRow {
    pub icon: gtk::Image,
    pub description: gtk::Label,
    pub command: gtk::Label,
}

pub struct Inner {
    pub window: gtk::Window,
    pub steps: Vec<StepRow>,
    pub states: RefCell<Vec<StepState>>,
    pub overall: gtk::ProgressBar,
    pub current: gtk::ProgressBar,
    pub details: gtk::TextBuffer,
    pub expander: gtk::Expander,
    pub summary: gtk::Label,
    pub close: gtk::Button,
    pub save: gtk::Button,
    pub log: RefCell<String>,
    pub fraction: Cell<f64>,
    pub running: Cell<Option<usize>>,
    /// `(index, error)` of the failed step.
    pub failed: RefCell<Option<(usize, String)>>,
    pub errors: RefCell<Vec<String>>,
    pub finished: Cell<bool>,
}

#[derive(Clone)]
pub struct ProgressDialog(pub Rc<Inner>);

impl std::ops::Deref for ProgressDialog {
    type Target = Inner;
    fn deref(&self) -> &Inner { &self.0 }
}

fn state_icon(state: StepState) -> &'static str {
    match state {
        StepState::Pending => "content-loading-symbolic",
        StepState::Running => "media-playback-start-symbolic",
        StepState::Done => "object-select-symbolic",
        StepState::Failed => "dialog-error-symbolic",
    }
}

impl ProgressDialog {
    pub fn new(parent: &DisksWindow, steps: &[Step]) -> ProgressDialog {
        let window = gtk::Window::builder().transient_for(&parent.window).modal(true).destroy_with_parent(true)
            .title(tr!("Applying Operations")).default_width(620).default_height(520).deletable(false).build();
        if let Some(app) = parent.window.application() {
            window.set_application(Some(&app));
        }
        window.add_css_class("disks-dialog");
        window.set_titlebar(Some(&headerbar(&tr!("Applying Operations"))));
        let content = gtk::Box::new(gtk::Orientation::Vertical, 10);
        set_margins(&content, 18);
        let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).build();
        list.add_css_class("card");
        let mut rows = Vec::new();
        for step in steps {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
            set_margins(&row, 6);
            let icon = gtk::Image::from_icon_name(state_icon(StepState::Pending));
            icon.set_valign(gtk::Align::Start);
            row.append(&icon);
            let text = gtk::Box::new(gtk::Orientation::Vertical, 2);
            let description = gtk::Label::builder().label(format::describe_step(step)).xalign(0.0).wrap(true).build();
            let command = gtk::Label::builder().xalign(0.0).wrap(true).wrap_mode(pango::WrapMode::WordChar).selectable(true).visible(false).build();
            command.add_css_class("disks-step-command");
            text.append(&description);
            text.append(&command);
            row.append(&text);
            list.append(&row);
            rows.push(StepRow { icon, description, command });
        }
        let scroll = gtk::ScrolledWindow::builder().child(&list).vexpand(true).min_content_height(160).build();
        scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        content.append(&scroll);
        let current = gtk::ProgressBar::builder().show_text(true).build();
        current.set_text(Some(&tr!("Current step")));
        let overall = gtk::ProgressBar::builder().show_text(true).build();
        overall.set_text(Some(&tr!("Waiting for authorization…")));
        content.append(&current);
        content.append(&overall);
        let summary = gtk::Label::builder().xalign(0.0).wrap(true).build();
        content.append(&summary);
        let details = gtk::TextBuffer::new(None);
        let view = gtk::TextView::builder().buffer(&details).editable(false).monospace(true).wrap_mode(gtk::WrapMode::WordChar).build();
        let details_scroll = gtk::ScrolledWindow::builder().child(&view).min_content_height(140).build();
        let expander = gtk::Expander::builder().label(tr!("Details")).child(&details_scroll).build();
        content.append(&expander);
        let actions = gtk::Box::builder().spacing(8).halign(gtk::Align::End).build();
        let save = gtk::Button::with_label(&tr!("Save Details…"));
        let close = gtk::Button::with_label(&tr!("Close"));
        close.add_css_class("suggested-action");
        close.set_sensitive(false);
        save.set_sensitive(false);
        actions.append(&save);
        actions.append(&close);
        content.append(&actions);
        window.set_child(Some(&content));
        let n = rows.len();
        let dialog = ProgressDialog(Rc::new(Inner {
            window, steps: rows, states: RefCell::new(vec![StepState::Pending; n]), overall, current, details, expander, summary, close, save,
            log: RefCell::new(String::new()), fraction: Cell::new(0.0), running: Cell::new(None), failed: RefCell::new(None),
            errors: RefCell::new(Vec::new()), finished: Cell::new(false),
        }));
        let weak = Rc::downgrade(&dialog.0);
        dialog.close.connect_clicked(move |_| {
            if let Some(inner) = weak.upgrade() {
                inner.window.destroy();
            }
        });
        let weak = Rc::downgrade(&dialog.0);
        dialog.save.connect_clicked(move |_| {
            if let Some(inner) = weak.upgrade() {
                ProgressDialog(inner).save_details();
            }
        });
        // Not closable while the helper runs.
        let weak = Rc::downgrade(&dialog.0);
        dialog.window.connect_close_request(move |_| {
            let running = weak.upgrade().is_some_and(|i| !i.finished.get());
            if running { glib::Propagation::Stop } else { glib::Propagation::Proceed }
        });
        tessel_gtk::theme::attach(&dialog.window, None);
        dialog.window.present();
        dialog
    }

    fn append(&self, text: &str) {
        self.log.borrow_mut().push_str(text);
        let mut end = self.details.end_iter();
        self.details.insert(&mut end, text);
    }

    fn set_state(&self, index: usize, state: StepState) {
        if let Some(row) = self.steps.get(index) {
            row.icon.set_icon_name(Some(state_icon(state)));
            self.states.borrow_mut()[index] = state;
        }
    }

    fn update_overall(&self) {
        let total = self.steps.len().max(1) as f64;
        let done = self.states.borrow().iter().filter(|s| **s == StepState::Done).count() as f64;
        let running = if self.running.get().is_some() { self.fraction.get() } else { 0.0 };
        self.overall.set_fraction(((done + running) / total).clamp(0.0, 1.0));
        self.overall.set_text(Some(&tr!("{done} of {total} steps done", done = done as i64, total = total as i64)));
    }

    pub fn event(&self, event: &HelperEvent) {
        match event {
            HelperEvent::Step { index, state, description, command, error } => {
                let index = *index;
                if let (Some(row), Some(text)) = (self.steps.get(index), description) {
                    row.description.set_label(text);
                }
                if let (Some(row), Some(command)) = (self.steps.get(index), command) {
                    row.command.set_label(command);
                    row.command.set_visible(true);
                }
                self.set_state(index, *state);
                let title = self.steps.get(index).map(|r| r.description.label().to_string()).unwrap_or_default();
                match state {
                    StepState::Running => {
                        self.running.set(Some(index));
                        self.fraction.set(0.0);
                        self.current.set_fraction(0.0);
                        self.current.set_text(Some(&title));
                        self.append(&format!("\n== {title} ==\n"));
                        if let Some(command) = command {
                            self.append(&format!("$ {command}\n"));
                        }
                    }
                    StepState::Done => {
                        self.running.set(None);
                        self.current.set_fraction(1.0);
                        self.append(&tr!("Done.") );
                        self.append("\n");
                    }
                    StepState::Failed => {
                        self.running.set(None);
                        let error = error.clone().unwrap_or_default();
                        self.append(&format!("{}\n", tr!("Failed: {error}", error = error.as_str())));
                        self.failed.replace(Some((index, error)));
                    }
                    StepState::Pending => {}
                }
                self.update_overall();
            }
            HelperEvent::Progress { index, fraction } => {
                if self.running.get() == Some(*index) {
                    self.fraction.set(*fraction);
                    self.current.set_fraction(*fraction);
                    self.update_overall();
                }
            }
            HelperEvent::Output { text, .. } => {
                self.append(text);
                if !text.ends_with('\n') {
                    self.append("\n");
                }
            }
            HelperEvent::Finished { .. } | HelperEvent::Probe { .. } => {}
            HelperEvent::Error(text) => {
                self.errors.borrow_mut().push(text.clone());
                self.append(&format!("{text}\n"));
            }
        }
    }

    /// The helper exited: show the summary. Returns whether anything ran
    /// (then the caller rescans and drops the queue).
    pub fn finish(&self, exit: &Exit) -> bool {
        self.finished.set(true);
        self.close.set_sensitive(true);
        self.save.set_sensitive(true);
        let states = self.states.borrow().clone();
        let started = states.iter().any(|s| *s != StepState::Pending);
        let total = states.len();
        if !exit.stderr.trim().is_empty() {
            self.append(&format!("\n{}\n", exit.stderr.trim_end()));
        }
        let failed = self.failed.borrow().clone();
        let text = if let Some(error) = &exit.spawn_error {
            tr!("The helper could not be started: {error}. Nothing was changed.", error = error.as_str())
        } else if !started && exit.authorization_failed() {
            tr!("Authorization failed or was cancelled. Nothing was changed.")
        } else if !started && exit.status != Some(0) {
            let reason = self.errors.borrow().join("; ");
            let reason = if reason.is_empty() { exit.stderr.trim().lines().last().unwrap_or("").to_owned() } else { reason };
            tr!("The helper refused the operations: {reason}. Nothing was changed.", reason = reason.as_str())
        } else if let Some((index, error)) = failed {
            let step = self.steps.get(index).map(|r| r.description.label().to_string()).unwrap_or_default();
            tr!("Step {number} of {total} failed: {step}: {error}. The remaining operations were not applied.", number = (index + 1) as i64,
                total = total as i64, step = step.as_str(), error = error.as_str())
        } else if exit.status == Some(0) && states.iter().all(|s| *s == StepState::Done) {
            tr!("All operations were applied successfully.")
        } else {
            tr!("The helper stopped unexpectedly (exit status {status}). Check the details.", status = exit.status.unwrap_or(-1) as i64)
        };
        let ok = exit.status == Some(0) && failed_none(&states);
        self.summary.set_label(&text);
        if ok {
            self.overall.set_fraction(1.0);
        } else {
            self.summary.add_css_class("disks-error");
            self.expander.set_expanded(started);
        }
        self.update_overall();
        started
    }

    pub fn details_text(&self) -> String { self.log.borrow().clone() }

    pub fn summary_text(&self) -> String { self.summary.label().to_string() }

    pub fn states(&self) -> Vec<StepState> { self.states.borrow().clone() }

    fn save_details(&self) {
        let dialog = gtk::FileDialog::builder().title(tr!("Save Details")).initial_name("tessel-disks-details.txt").modal(true).build();
        let text = self.details_text();
        dialog.save(Some(&self.window), None::<&gio::Cancellable>, move |result| {
            if let Ok(file) = result {
                if let Some(path) = file.path() {
                    let _ = std::fs::write(path, text.as_bytes());
                }
            }
        });
    }
}

fn failed_none(states: &[StepState]) -> bool { states.iter().all(|s| *s == StepState::Done) }
