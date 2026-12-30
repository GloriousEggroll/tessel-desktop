//! The Audio Settings window (audio_ui.py:770-942).

#![allow(deprecated)]

use super::common::*;
use super::rows::{DeviceRow, LoopbackDialog, LoopbackRow, NodeRow};
use crate::api::{Action, AudioApi};
use crate::model::Node;
use crate::preferences;
use gtk::prelude::*;
use indexmap::IndexMap;
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use tessel_core::tr;
use tessel_gtk::gtk;
use tessel_gtk::utils::{append, children, headerbar};

fn volume_step_button() -> gtk::SpinButton {
    let button = gtk::SpinButton::with_range(preferences::MIN_VOLUME_STEP as f64, preferences::MAX_VOLUME_STEP as f64, 1.0);
    button.set_digits(0);
    button.set_numeric(true);
    button.set_valign(gtk::Align::Center);
    button.set_value(preferences::volume_step(None) as f64);
    button.update_property(&[gtk::accessible::Property::Label(&tr!("Volume key step"))]);
    button
}

/// One row: title, spin button and "%", with the explanation below. The title
/// shares its parent with the spin button so the settings search spotlight
/// highlights and focuses the control.
fn volume_step_row(button: &gtk::SpinButton) -> gtk::Box {
    let section = gtk::Box::new(gtk::Orientation::Vertical, 4);
    section.set_margin_bottom(16);
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let title = label(&tr!("Volume key step"), None);
    title.set_hexpand(true);
    title.set_xalign(0.0);
    append(&line, &title, true, false);
    append(&line, button, false, false);
    append(&line, &label("%", None), false, false);
    append(&section, &line, false, false);
    let helper = label(&tr!("How much each press of the volume keys raises or lowers the output volume."), Some("muted"));
    helper.set_ellipsize(gtk::pango::EllipsizeMode::None);
    helper.set_wrap(true);
    append(&section, &helper, false, false);
    section
}

/// "Move playing apps to the new default device": title and switch in one
/// row (for the settings search spotlight), the explanation below.
fn move_streams_row(switch: &gtk::Switch) -> gtk::Box {
    let section = gtk::Box::new(gtk::Orientation::Vertical, 4);
    section.set_margin_bottom(16);
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let title = label(&tr!("Move playing apps to the new default device"), None);
    title.set_hexpand(true);
    title.set_xalign(0.0);
    title.set_wrap(true);
    append(&line, &title, true, false);
    append(&line, switch, false, false);
    append(&section, &line, false, false);
    let helper = label(&tr!("When you choose a new default output or input device, apps that are playing or recording move to it, including apps you moved to another device. Apps that record an output or another app stay where they are."), Some("muted"));
    helper.set_ellipsize(gtk::pango::EllipsizeMode::None);
    helper.set_wrap(true);
    append(&section, &helper, false, false);
    section
}

/// (key, title, icon, media class / "loopbacks" / None = devices, empty text).
/// Some empty texts are untranslated literals in Python; kept for parity.
pub fn pages() -> Vec<(&'static str, String, &'static str, Option<&'static str>, String)> {
    vec![
        ("playback", tr!("Playback"), "audio-volume-high-symbolic", Some("Stream/Output/Audio"), "No applications are playing audio.".into()),
        ("recording", tr!("Recording"), "audio-input-microphone-symbolic", Some("Stream/Input/Audio"), "No applications are recording audio.".into()),
        ("outputs", tr!("Output Devices"), "audio-speakers-symbolic", Some("Audio/Sink"), "No output devices available.".into()),
        ("inputs", tr!("Input Devices"), "audio-input-microphone-symbolic", Some("Audio/Source"), "No input devices available.".into()),
        ("configuration", tr!("Configuration"), "audio-card-symbolic", None, "No audio devices found.".into()),
        ("loopbacks", tr!("Loopbacks"), "media-playlist-repeat-symbolic", Some("loopbacks"), tr!("No loopbacks yet. Add a virtual output for a speaker or headset.")),
    ]
}

pub struct AudioSettingsWindow {
    weak: RefCell<Weak<AudioSettingsWindow>>,
    backend: Rc<dyn AudioApi>,
    pub window: gtk::ApplicationWindow,
    pub stack: gtk::Stack,
    pub navigation: gtk::ListBox,
    pub node_rows: RefCell<IndexMap<i64, Rc<NodeRow>>>,
    pub device_rows: RefCell<IndexMap<i64, Rc<DeviceRow>>>,
    pub loopback_rows: RefCell<IndexMap<String, Rc<LoopbackRow>>>,
    pub loopback_dialog: RefCell<Option<Rc<LoopbackDialog>>>,
    pub pages: RefCell<IndexMap<&'static str, (gtk::Box, gtk::Label)>>,
    pub add_loopback_button: gtk::Button,
    /// "Volume key step" (percent, `preferences::volume_step`), on the
    /// Output Devices page.
    pub volume_step: gtk::SpinButton,
    /// Set while the control shows the stored value, so that showing it never
    /// writes (a malformed file stays untouched until the user picks a step).
    volume_step_syncing: Rc<Cell<bool>>,
    /// "Move playing apps to the new default device"
    /// (`preferences::move_streams_to_default`), on the Output Devices page.
    pub move_streams: gtk::Switch,
    move_streams_syncing: Rc<Cell<bool>>,
    pub status_label: gtk::Label,
    /// `window._settings_host`: the Global Settings window that embeds these
    /// controls; dialogs are transient for it instead of the hidden window.
    pub settings_host: RefCell<Option<gtk::Window>>,
    css: gtk::CssProvider,
}

impl View for AudioSettingsWindow {
    fn backend(&self) -> Rc<dyn AudioApi> {
        self.backend.clone()
    }
    /// `perform(action, *arguments)`: exceptions become the status error.
    fn perform(&self, action: Action) {
        if let Err(error) = action.run(&*self.backend) {
            self.set_error(&error);
        }
    }
    fn set_error(&self, message: &str) {
        self.status_label.set_text(message);
        self.status_label.set_tooltip_text(Some(message));
        style(&self.status_label, &["error"]);
    }
}

impl AudioSettingsWindow {
    pub fn new(application: &gtk::Application, backend: Rc<dyn AudioApi>) -> Rc<Self> {
        let window = gtk::ApplicationWindow::new(application);
        window.set_title(Some(&tr!("Audio Settings")));
        window.set_default_size(980, 740);
        window.set_size_request(780, 560);
        style(&window, &["audiomanager"]);
        let css = gtk::CssProvider::new();
        css.load_from_string(STYLE_CSS);
        gtk::style_context_add_provider_for_display(&WidgetExt::display(&window), &css, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
        let header = headerbar(&tr!("Audio Settings"));
        window.set_titlebar(Some(&header));
        let root = gtk::Box::new(gtk::Orientation::Vertical, 20);
        margins(&root, 24);
        window.set_child(Some(&root));
        let heading = gtk::Box::new(gtk::Orientation::Vertical, 6);
        append(&heading, &label(&tr!("Sound"), Some("title")), false, false);
        append(&heading, &label(&tr!("Manage devices and application audio."), Some("subtitle")), false, false);
        append(&root, &heading, false, false);
        let body = gtk::Box::new(gtk::Orientation::Horizontal, 24);
        body.set_vexpand(true);
        append(&root, &body, true, false);
        let navigation = gtk::ListBox::new();
        style(&navigation, &["navigation"]);
        navigation.set_size_request(190, -1);
        navigation.set_valign(gtk::Align::Start);
        append(&body, &navigation, false, false);
        let stack = gtk::Stack::new();
        stack.set_hexpand(true);
        stack.set_transition_type(gtk::StackTransitionType::Crossfade);
        stack.set_transition_duration(120);
        append(&body, &stack, true, false);
        let add_loopback_button = gtk::Button::with_label(&tr!("Add Loopback"));
        style(&add_loopback_button, &["primary"]);
        add_loopback_button.set_valign(gtk::Align::Start);
        let volume_step = volume_step_button();
        let move_streams = gtk::Switch::new();
        move_streams.set_valign(gtk::Align::Center);
        move_streams.set_active(preferences::move_streams_to_default(None));
        move_streams.update_property(&[gtk::accessible::Property::Label(&tr!("Move playing apps to the new default device"))]);
        let mut page_map = IndexMap::new();
        let mut names = Vec::new();
        for (key, title, symbol, _class, empty_text) in pages() {
            let nav = gtk::ListBoxRow::new();
            let nav_content = gtk::Box::new(gtk::Orientation::Horizontal, 10);
            append(&nav_content, &icon(Some(symbol), 18), false, false);
            append(&nav_content, &label(&title, None), false, false);
            nav.set_child(Some(&nav_content));
            navigation.append(&nav);
            names.push(key);
            let scroll = gtk::ScrolledWindow::new();
            scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
            let page = gtk::Box::new(gtk::Orientation::Vertical, 0);
            page.set_margin_end(6);
            let title_label = label(&title, Some("section-title"));
            title_label.set_margin_bottom(14);
            if key == "loopbacks" {
                let page_heading = gtk::Box::new(gtk::Orientation::Horizontal, 12);
                append(&page_heading, &title_label, true, false);
                append(&page_heading, &add_loopback_button, false, false);
                append(&page, &page_heading, false, false);
                let helper = label(&tr!("Virtual outputs that reconnect to their saved devices."), Some("muted"));
                helper.set_margin_bottom(16);
                append(&page, &helper, false, false);
            } else {
                append(&page, &title_label, false, false);
            }
            if key == "outputs" {
                append(&page, &volume_step_row(&volume_step), false, false);
                append(&page, &move_streams_row(&move_streams), false, false);
            }
            let rows = gtk::Box::new(gtk::Orientation::Vertical, 0);
            append(&page, &rows, false, false);
            let empty = gtk::Label::new(Some(&empty_text));
            style(&empty, &["empty"]);
            empty.set_wrap(true);
            empty.set_justify(gtk::Justification::Center);
            append(&page, &empty, true, false);
            scroll.set_child(Some(&page));
            stack.add_named(&scroll, Some(key));
            page_map.insert(key, (rows, empty));
        }
        let stack_ref = stack.clone();
        navigation.connect_row_selected(move |_, row| {
            if let Some(row) = row {
                if let Some(name) = names.get(row.index() as usize) {
                    stack_ref.set_visible_child_name(name);
                }
            }
        });
        navigation.select_row(navigation.row_at_index(0).as_ref());
        let status_label = label("", Some("status"));
        append(&root, &status_label, false, false);
        let this = Rc::new(Self {
            weak: RefCell::new(Weak::new()), backend, window, stack, navigation, node_rows: RefCell::default(), device_rows: RefCell::default(),
            loopback_rows: RefCell::default(), loopback_dialog: RefCell::new(None), pages: RefCell::new(page_map), add_loopback_button,
            volume_step, volume_step_syncing: Rc::default(), move_streams, move_streams_syncing: Rc::default(), status_label, settings_host: RefCell::new(None), css,
        });
        *this.weak.borrow_mut() = Rc::downgrade(&this);
        let weak = Rc::downgrade(&this);
        this.add_loopback_button.connect_clicked(move |_| if let Some(w) = weak.upgrade() { w.add_loopback() });
        let weak = Rc::downgrade(&this);
        this.volume_step.connect_value_changed(move |button| {
            let Some(this) = weak.upgrade() else { return };
            if this.volume_step_syncing.get() {
                return;
            }
            if let Err(error) = preferences::set_volume_step(button.value_as_int().max(0) as u32, None) {
                this.set_error(&tr!("Could not save the volume key step: {error}", error = error));
            }
        });
        // Another window (Global Settings or Audio Settings) may have changed
        // it; show the stored value whenever the page is shown again.
        let weak = Rc::downgrade(&this);
        this.volume_step.connect_map(move |_| if let Some(this) = weak.upgrade() { this.sync_volume_step() });
        let weak = Rc::downgrade(&this);
        this.move_streams.connect_active_notify(move |switch| {
            let Some(this) = weak.upgrade() else { return };
            if this.move_streams_syncing.get() {
                return;
            }
            if let Err(error) = preferences::set_move_streams_to_default(switch.is_active(), None) {
                this.set_error(&tr!("Could not save the setting for moving apps: {error}", error = error));
            }
        });
        let weak = Rc::downgrade(&this);
        this.move_streams.connect_map(move |_| if let Some(this) = weak.upgrade() { this.sync_move_streams() });
        let weak = Rc::downgrade(&this);
        this.window.connect_unrealize(move |window| {
            if let Some(this) = weak.upgrade() {
                gtk::style_context_remove_provider_for_display(&WidgetExt::display(window), &this.css);
            }
        });
        this.refresh();
        this
    }

    fn view(&self) -> Weak<dyn View> {
        let weak: Weak<dyn View> = self.weak.borrow().clone();
        weak
    }

    pub fn add_loopback(&self) {
        if self.loopback_dialog.borrow().is_none() {
            let host = self.settings_host.borrow().clone();
            let parent = host.unwrap_or_else(|| self.window.clone().upcast());
            let dialog = LoopbackDialog::new(self.view(), &parent);
            let weak = self.weak.borrow().clone();
            dialog.dialog.connect_unrealize(move |widget| {
                if let Some(this) = weak.upgrade() {
                    let current = this.loopback_dialog.borrow().as_ref().map(|d| d.dialog.clone());
                    if current.as_ref() == Some(widget) {
                        this.loopback_dialog.replace(None);
                    }
                }
            });
            *self.loopback_dialog.borrow_mut() = Some(dialog);
        }
        let dialog = self.loopback_dialog.borrow().as_ref().map(|d| d.dialog.clone());
        if let Some(dialog) = dialog {
            dialog.set_visible(true);
            dialog.present();
        }
    }

    fn place(rows: &gtk::Box, widget: &gtk::Box, position: usize) {
        let previous = if position > 0 { children(rows).get(position - 1).cloned() } else { None };
        rows.reorder_child_after(widget, previous.as_ref());
    }

    pub fn refresh(&self) {
        let state = snapshot(&*self.backend);
        let live_nodes: IndexMap<i64, Node> = state.nodes.iter().filter(|(_, n)| !n.loopback_internal).map(|(k, v)| (*k, v.clone())).collect();
        let stale: Vec<i64> = self.node_rows.borrow().iter().filter(|(id, row)| {
            let old = row.node.borrow();
            live_nodes.get(*id).is_none_or(|n| n.serial != old.serial || n.media_class != old.media_class)
        }).map(|(id, _)| *id).collect();
        for id in stale {
            if let Some(row) = self.node_rows.borrow_mut().shift_remove(&id) {
                row.destroyed();
                if let Some(parent) = row.root.parent().and_downcast::<gtk::Box>() {
                    parent.remove(&row.root);
                }
            }
        }
        let stale: Vec<i64> = self.device_rows.borrow().iter()
            .filter(|(id, row)| state.devices.get(*id).is_none_or(|d| d.serial != row.device.borrow().serial)).map(|(id, _)| *id).collect();
        for id in stale {
            if let Some(row) = self.device_rows.borrow_mut().shift_remove(&id) {
                if let Some(parent) = row.root.parent().and_downcast::<gtk::Box>() {
                    parent.remove(&row.root);
                }
            }
        }
        let stale: Vec<String> = self.loopback_rows.borrow().keys().filter(|id| !state.loopbacks.contains_key(*id)).cloned().collect();
        for id in stale {
            if let Some(row) = self.loopback_rows.borrow_mut().shift_remove(&id) {
                if let Some(parent) = row.root.parent().and_downcast::<gtk::Box>() {
                    parent.remove(&row.root);
                }
            }
        }
        let page_widgets = self.pages.borrow().clone();
        for (key, _title, _symbol, media_class, _empty) in pages() {
            let (rows, empty) = &page_widgets[key];
            let count;
            if key == "loopbacks" {
                let mut objects: Vec<_> = state.loopbacks.values().cloned().collect();
                objects.sort_by_key(|l| (casefold(&l.name), l.id.clone()));
                count = objects.len();
                for (position, loopback) in objects.iter().enumerate() {
                    let existing = self.loopback_rows.borrow().get(&loopback.id).cloned();
                    let row = match existing {
                        Some(row) => {
                            row.refresh(loopback);
                            row
                        }
                        None => {
                            let row = LoopbackRow::new(self.view(), loopback);
                            self.loopback_rows.borrow_mut().insert(loopback.id.clone(), row.clone());
                            append(rows, &row.root, false, false);
                            row.root.set_visible(true);
                            row.refresh(loopback);
                            row
                        }
                    };
                    // Preserve widgets, focus and open menus across state changes.
                    Self::place(rows, &row.root, position);
                }
            } else if media_class.is_none() {
                let mut objects: Vec<_> = state.devices.values().cloned().collect();
                objects.sort_by_key(|d| (casefold(&d.description), d.id));
                count = objects.len();
                for (position, device) in objects.iter().enumerate() {
                    let existing = self.device_rows.borrow().get(&device.id).cloned();
                    let row = match existing {
                        Some(row) => {
                            row.refresh(device);
                            row
                        }
                        None => {
                            let row = DeviceRow::new(self.view(), device);
                            self.device_rows.borrow_mut().insert(device.id, row.clone());
                            append(rows, &row.root, false, false);
                            row.root.set_visible(true);
                            row.refresh(device);
                            row
                        }
                    };
                    Self::place(rows, &row.root, position);
                }
            } else {
                let class = media_class.unwrap();
                let mut objects: Vec<_> = live_nodes.values().filter(|n| device_class(n) == class).cloned().collect();
                objects.sort_by_key(|n| (casefold(if n.application.is_empty() { &n.description } else { &n.application }), n.id));
                count = objects.len();
                for (position, node) in objects.iter().enumerate() {
                    let existing = self.node_rows.borrow().get(&node.id).cloned();
                    let row = match existing {
                        Some(row) => {
                            row.refresh(node);
                            row
                        }
                        None => {
                            let row = NodeRow::new(self.view(), node, false);
                            self.node_rows.borrow_mut().insert(node.id, row.clone());
                            append(rows, &row.root, false, false);
                            row.root.set_visible(true);
                            row.refresh(node);
                            row
                        }
                    };
                    Self::place(rows, &row.root, position);
                }
            }
            empty.set_visible(count == 0);
        }
        self.add_loopback_button.set_sensitive(state.ready);
        let dialog = self.loopback_dialog.borrow().clone();
        if let Some(dialog) = dialog {
            dialog.refresh();
        }
        let error = self.backend.state().error.clone();
        if !error.is_empty() {
            self.set_error(&error);
        } else {
            self.status_label.remove_css_class("error");
            let text = if state.ready { tr!("Changes take effect immediately.") } else { tr!("Connecting to the audio service…") };
            self.status_label.set_text(&text);
            self.status_label.set_tooltip_text(Some(&text));
        }
    }

    /// `window._css` (released by Global Settings when the embedded page closes).
    pub fn css_provider(&self) -> &gtk::CssProvider {
        &self.css
    }

    /// Show the stored volume key step (it is read from disk, never cached).
    pub fn sync_volume_step(&self) {
        self.volume_step_syncing.set(true);
        self.volume_step.set_value(preferences::volume_step(None) as f64);
        self.volume_step_syncing.set(false);
    }

    /// Show the stored "move playing apps" preference (never cached).
    pub fn sync_move_streams(&self) {
        self.move_streams_syncing.set(true);
        self.move_streams.set_active(preferences::move_streams_to_default(None));
        self.move_streams_syncing.set(false);
    }

    pub fn page_titles(&self) -> Vec<String> {
        pages().into_iter().map(|p| p.1).collect()
    }
}
