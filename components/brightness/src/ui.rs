//! Display quick controls (`brightness_ui.py`): the "Brightness & Contrast"
//! popup with per-display brightness/contrast rows and the auto-dim switch.
//! Display scaling is in Global Settings > Displays, which the gear opens
//! (`--settings`). `BrightnessSettingsWindow` is not ported.

use crate::client::UiClient;
use crate::model::{self, number};
use crate::style::{icon, install_style, label, margins, style};
use gtk::glib;
use gtk::prelude::*;
use serde_json::Value;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::time::Duration;
use tessel_core::pyfmt::{format_value, Arg};
use tessel_core::tr;
use tessel_gtk::gtk;
use tessel_gtk::popup::{friendly_status, header_button, popup_header, set_popup_width, HeaderAction, PopupController, POPUP_PADDING,
                       POPUP_WIDTH};
use tessel_gtk::utils::{accessible, append, children, remove_css};

pub type Client = Rc<dyn UiClient>;

/// Map raw errors (paths, errno text) to plain status text; log the details.
pub fn friendly_message(message: &str, fallback: Option<&str>) -> String {
    let default = tr!("Some display settings are unavailable. See the log for details.");
    friendly_status(message, fallback.unwrap_or(&default), &[])
}

/// Why an HDR-locked control is disabled.
pub fn hdr_locked_text(feature: &str) -> String {
    if feature == "contrast" {
        tr!("This display doesn't allow changing contrast while HDR is on. Turn off HDR for this display to adjust it.")
    } else {
        tr!("This display doesn't allow changing brightness while HDR is on. Turn off HDR for this display to adjust it.")
    }
}

/// The display refuses this control while HDR is on.
pub fn hdr_locked(feature: &Value) -> bool {
    feature.get("hdr_locked").is_some_and(model::truthy)
}

fn display_for(state: &Value, connector: &str, identity: &str) -> Option<Value> {
    state.get("displays").and_then(Value::as_array)?.iter()
        .find(|d| model::text(d, "connector") == connector && model::text(d, "id") == identity).cloned()
}

/// `percent(feature)`: clamped float or `None`.
pub fn percent(feature: &Value) -> Option<f64> {
    let value = feature.get("valuepercent").or_else(|| feature.get("value"))?;
    number(value).map(|v| v.clamp(0.0, 100.0))
}

fn fmt(value: f64, spec: &str) -> String {
    format_value(&Arg::Float(value), spec).unwrap_or_default()
}

/// `f"{value * 100:g}%"`.
pub fn scale_text(value: f64) -> String {
    format!("{}%", fmt(value * 100.0, "g"))
}

fn card() -> (gtk::Box, gtk::Box) {
    let surface = gtk::Box::new(gtk::Orientation::Vertical, 0);
    style(&surface, &["card"]);
    let body = gtk::Box::new(gtk::Orientation::Vertical, 13);
    margins(&body, 15);
    surface.append(&body);
    (surface, body)
}

/// Slider writes: one in flight, the newest pending value next. Later
/// changes do not push the write back, so a long drag
/// still adjusts the display as it goes; DDC is the rate limit while a
/// write runs.
pub const SEND_INTERVAL_MS: u64 = 100;
/// A write the service never reported as busy or applied is given up after this.
pub const CONFIRM_TIMEOUT_MS: u64 = 3000;
/// A write the service reports as busy is waited for at most this long.
pub const BUSY_TIMEOUT_MS: u64 = 15000;

fn schedule_once(timer: &RefCell<Option<glib::SourceId>>, delay: u64, callback: impl FnOnce() + 'static) {
    if timer.borrow().is_none() {
        timer.replace(Some(glib::timeout_add_local_once(Duration::from_millis(delay), callback)));
    }
}

fn unschedule(timer: &RefCell<Option<glib::SourceId>>) {
    if let Some(source) = timer.take() {
        source.remove();
    }
}

/// Keep local gestures stable while a different control is refreshing.
pub struct FeatureRowInner {
    pub root: gtk::Box,
    pub value_label: gtk::Label,
    pub scale: gtk::Scale,
    pub hint: gtk::Label,
    client: Client,
    connector: String,
    identity: String,
    feature: String,
    syncing: Cell<bool>,
    dragging: Cell<bool>,
    destroyed: Cell<bool>,
    timer: RefCell<Option<glib::SourceId>>,
    pending: Cell<Option<i64>>,
    submitted: Cell<Option<f64>>,
    submitted_busy: Cell<bool>,
    /// Feature and client errors when the value was sent; a new one means it failed.
    submitted_errors: RefCell<(String, String)>,
    submitted_at: Cell<Option<std::time::Instant>>,
    watchdog: RefCell<Option<glib::SourceId>>,
    message: RefCell<String>,
}

#[derive(Clone)]
pub struct FeatureRow(pub Rc<FeatureRowInner>);

impl FeatureRow {
    pub fn new(client: Client, connector: &str, identity: &str, feature: &str) -> Self {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 3);
        let title = if feature == "brightness" { tr!("Brightness") } else { tr!("Contrast") };
        let heading = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        append(&heading, &icon(if feature == "brightness" { "display-brightness-symbolic" } else { "weather-clear-night-symbolic" }, 16),
               false, false);
        append(&heading, &label(&title, None, false), true, false);
        let value_label = label("—", Some("value"), false);
        value_label.set_width_chars(5);
        value_label.set_xalign(1.0);
        append(&heading, &value_label, false, false);
        append(&root, &heading, false, false);
        let scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 100.0, 1.0);
        scale.set_draw_value(false);
        scale.set_hexpand(true);
        accessible(&scale, &format!("{connector} {}", title.to_lowercase()));
        append(&root, &scale, false, false);
        let hint = label("", Some("status"), true);
        append(&root, &hint, false, false);
        let row = Self(Rc::new(FeatureRowInner {
            root, value_label, scale, hint, client, connector: connector.into(), identity: identity.into(), feature: feature.into(),
            syncing: Cell::new(false), dragging: Cell::new(false), destroyed: Cell::new(false), timer: RefCell::new(None),
            pending: Cell::new(None), submitted: Cell::new(None), submitted_busy: Cell::new(false),
            submitted_errors: RefCell::default(), submitted_at: Cell::new(None), watchdog: RefCell::new(None),
            message: RefCell::new(String::new()),
        }));
        let weak = row.weak();
        row.0.scale.connect_value_changed(move |_| if let Some(r) = weak.upgrade().map(FeatureRow) { r.changed() });
        let gesture = gtk::GestureClick::new();
        gesture.set_button(1);
        gesture.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = row.weak();
        gesture.connect_pressed(move |_, _, _, _| if let Some(r) = weak.upgrade().map(FeatureRow) { r.pressed() });
        let weak = row.weak();
        gesture.connect_released(move |_, _, _, _| if let Some(r) = weak.upgrade().map(FeatureRow) { r.released() });
        // "stopped" fires as GtkScale claims the drag, not when it ends; the
        // release then arrives unpaired.
        let weak = row.weak();
        gesture.connect_unpaired_release(move |_, _, _, _, _| if let Some(r) = weak.upgrade().map(FeatureRow) { r.released() });
        row.0.scale.add_controller(gesture);
        let weak = row.weak();
        row.0.root.connect_unrealize(move |_| if let Some(r) = weak.upgrade().map(FeatureRow) { r.destroy() });
        row.refresh();
        row
    }

    fn weak(&self) -> Weak<FeatureRowInner> {
        Rc::downgrade(&self.0)
    }

    fn available(&self) -> (Option<Value>, Value, bool) {
        let display = display_for(&self.0.client.state(), &self.0.connector, &self.0.identity);
        let feature = display.as_ref().and_then(|d| d.get(&self.0.feature)).cloned().unwrap_or(Value::Null);
        let available = self.0.client.ready() && !self.0.identity.is_empty()
            && display.as_ref().is_some_and(|d| model::enabled(d, false))
            && feature.get("supported") == Some(&Value::Bool(true)) && percent(&feature).is_some()
            && !hdr_locked(&feature);
        (display, feature, available)
    }

    pub fn dragging(&self) -> bool {
        self.0.dragging.get()
    }

    pub fn pressed(&self) {
        self.0.dragging.set(true);
    }

    pub fn released(&self) {
        self.0.dragging.set(false);
        if self.0.pending.get().is_some() {
            self.schedule();
        }
        self.refresh();
    }

    fn changed(&self) {
        if self.0.syncing.get() || self.0.destroyed.get() || !self.available().2 {
            return;
        }
        let pending = self.0.scale.value().round_ties_even() as i64;
        self.0.pending.set(Some(pending));
        self.0.message.replace(String::new());
        self.0.value_label.set_text(&format!("{pending}%"));
        self.schedule();
    }

    fn schedule(&self) {
        let weak = self.weak();
        schedule_once(&self.0.timer, SEND_INTERVAL_MS,
                      move || if let Some(r) = weak.upgrade().map(FeatureRow) { r.0.timer.replace(None); r.send() });
    }

    fn send(&self) {
        let Some(value) = self.0.pending.get().filter(|_| !self.0.destroyed.get()) else { return };
        let (_display, feature, available) = self.available();
        if !available {
            self.cancel();
            self.refresh();
            return;
        }
        // One write in flight: the newest value goes once it is confirmed.
        if self.0.submitted.get().is_some() {
            return;
        }
        if feature.get("busy").is_some_and(model::truthy) {
            self.schedule();
            return;
        }
        self.0.pending.set(None);
        if percent(&feature).map(f64::round_ties_even) == Some(value as f64) {
            self.refresh();
            return;
        }
        self.0.submitted.set(Some(value as f64));
        self.0.submitted_busy.set(false);
        self.0.submitted_errors.replace((Self::feature_error(&feature), self.0.client.error()));
        self.0.submitted_at.set(Some(std::time::Instant::now()));
        self.watch(CONFIRM_TIMEOUT_MS);
        if !self.0.client.set_value(&self.0.connector, &self.0.feature, value as f64, Some(&self.0.identity)) {
            self.0.submitted.set(None);
            unschedule(&self.0.watchdog);
            let error = self.0.client.error();
            self.0.message.replace(if error.is_empty() { tr!("The display could not be adjusted.") } else { error });
        }
        self.refresh();
    }

    fn feature_error(feature: &Value) -> String {
        feature.get("error").filter(|e| model::truthy(e)).map(|e| e.as_str().map(String::from).unwrap_or_else(|| e.to_string()))
            .unwrap_or_default()
    }

    fn watch(&self, delay: u64) {
        unschedule(&self.0.watchdog);
        let weak = self.weak();
        self.0.watchdog.replace(Some(glib::timeout_add_local_once(Duration::from_millis(delay), move || {
            if let Some(r) = weak.upgrade().map(FeatureRow) {
                r.0.watchdog.replace(None);
                r.confirm_timeout();
            }
        })));
    }

    fn confirm_timeout(&self) {
        if self.0.destroyed.get() || self.0.submitted.get().is_none() {
            return;
        }
        let busy = self.available().1.get("busy").is_some_and(model::truthy);
        let recent = self.0.submitted_at.get().is_some_and(|t| t.elapsed() < Duration::from_millis(BUSY_TIMEOUT_MS));
        if self.0.submitted_busy.get() && busy && recent {
            self.watch(1000);
            return;
        }
        self.0.submitted.set(None);
        if self.0.pending.get().is_some() {
            self.schedule();
        }
        self.refresh();
    }

    pub fn refresh(&self) {
        if self.0.destroyed.get() {
            return;
        }
        let (display, feature, available) = self.available();
        let observed = percent(&feature);
        if !available {
            self.cancel();
        }
        if let Some(submitted) = self.0.submitted.get() {
            let errors = self.0.submitted_errors.borrow().clone();
            let (feature_error, client_error) = (Self::feature_error(&feature), self.0.client.error());
            let failed = (!feature_error.is_empty() && feature_error != errors.0)
                || (!client_error.is_empty() && client_error != errors.1);
            if feature.get("busy").is_some_and(model::truthy) {
                self.0.submitted_busy.set(true);
            } else if observed.map(f64::round_ties_even) == Some(submitted) || self.0.submitted_busy.get() || failed {
                self.0.submitted.set(None);
                unschedule(&self.0.watchdog);
                if self.0.pending.get().is_some() {
                    self.schedule();
                }
            }
        }
        self.0.scale.set_sensitive(available);
        let local = self.0.pending.get().map(|v| v as f64).or(self.0.submitted.get());
        if available && !self.0.dragging.get() && local.is_none() {
            self.0.syncing.set(true);
            self.0.scale.set_value(observed.unwrap_or(0.0));
            self.0.syncing.set(false);
        }
        let locked = hdr_locked(&feature);
        if locked {
            // Still show what the display is set to, greyed out.
            self.0.syncing.set(true);
            self.0.scale.set_value(observed.unwrap_or(0.0));
            self.0.syncing.set(false);
        }
        let shown = local.or(if self.0.dragging.get() && available { Some(self.0.scale.value()) } else { observed });
        self.0.value_label.set_text(&match shown.filter(|_| available || locked) {
            Some(shown) => format!("{}%", fmt(shown, ".0f")),
            None => "—".into(),
        });
        let raw = {
            let message = self.0.message.borrow().clone();
            if message.is_empty() { feature.get("error").and_then(Value::as_str).unwrap_or("").to_owned() } else { message }
        };
        let mut hint = if locked {
            self.0.message.replace(String::new());
            hdr_locked_text(&self.0.feature)
        } else {
            friendly_message(&raw, Some(&tr!("This display could not be adjusted.")))
        };
        if hint.is_empty() && !available {
            hint = if !self.0.client.ready() {
                tr!("Loading display controls…")
            } else if !display.as_ref().is_some_and(|d| model::enabled(d, false)) {
                tr!("Display is off or disconnected.")
            } else if feature.get("supported") != Some(&Value::Bool(true)) {
                tr!("Not supported by this display.")
            } else {
                tr!("The current value is unavailable.")
            };
        }
        self.0.hint.set_text(&hint);
        self.0.hint.set_visible(!hint.is_empty());
        self.0.scale.set_tooltip_text((!hint.is_empty()).then_some(hint.as_str()));
    }

    pub fn cancel(&self) {
        unschedule(&self.0.timer);
        unschedule(&self.0.watchdog);
        self.0.pending.set(None);
        self.0.submitted.set(None);
        self.0.dragging.set(false);
    }

    pub fn destroy(&self) {
        self.cancel();
        self.0.destroyed.set(true);
    }
}

#[derive(Clone)]
pub enum Row {
    Feature(FeatureRow),
}

impl Row {
    pub fn refresh(&self) {
        match self {
            Row::Feature(r) => r.refresh(),
        }
    }

    pub fn cancel(&self) {
        match self {
            Row::Feature(r) => r.cancel(),
        }
    }

    pub fn destroy(&self) {
        match self {
            Row::Feature(r) => r.destroy(),
        }
    }

    pub fn root(&self) -> gtk::Box {
        match self {
            Row::Feature(r) => r.0.root.clone(),
        }
    }

    pub fn scale(&self) -> gtk::Scale {
        match self {
            Row::Feature(r) => r.0.scale.clone(),
        }
    }

    pub fn value_label(&self) -> gtk::Label {
        match self {
            Row::Feature(r) => r.0.value_label.clone(),
        }
    }

    pub fn hint(&self) -> gtk::Label {
        match self {
            Row::Feature(r) => r.0.hint.clone(),
        }
    }

    pub fn dragging(&self) -> bool {
        match self {
            Row::Feature(r) => r.dragging(),
        }
    }

    pub fn pressed(&self) {
        match self {
            Row::Feature(r) => r.pressed(),
        }
    }

    pub fn released(&self) {
        match self {
            Row::Feature(r) => r.released(),
        }
    }
}

pub type RowKey = (String, String, String);

pub struct DisplayControls {
    pub root: gtk::Box,
    client: Client,
    features: Vec<&'static str>,
    pub empty: gtk::Label,
    cards: RefCell<HashMap<(String, String), (gtk::Box, gtk::Label, gtk::Label)>>,
    pub rows: RefCell<HashMap<RowKey, Row>>,
}

impl DisplayControls {
    pub fn new(client: Client) -> Rc<Self> {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 12);
        let empty = label(&tr!("Looking for displays…"), Some("status"), true);
        append(&root, &empty, false, false);
        let features = vec!["brightness", "contrast"];
        Rc::new(Self { root, client, features, empty, cards: RefCell::new(HashMap::new()), rows: RefCell::new(HashMap::new()) })
    }

    pub fn row(&self, connector: &str, identity: &str, feature: &str) -> Option<Row> {
        self.rows.borrow().get(&(connector.into(), identity.into(), feature.into())).cloned()
    }

    pub fn refresh(&self) {
        let state = self.client.state();
        let displays: Vec<Value> = state.get("displays").and_then(Value::as_array).cloned().unwrap_or_default();
        let keys: Vec<(String, String)> = displays.iter().map(|d| (model::text(d, "connector").to_owned(), model::text(d, "id").to_owned()))
            .collect();
        let stale: Vec<(String, String)> = self.cards.borrow().keys().filter(|k| !keys.contains(k)).cloned().collect();
        for key in stale {
            if let Some((surface, _, _)) = self.cards.borrow_mut().remove(&key) {
                self.root.remove(&surface);
            }
            for feature in &self.features {
                if let Some(row) = self.rows.borrow_mut().remove(&(key.0.clone(), key.1.clone(), feature.to_string())) {
                    row.destroy();
                }
            }
        }
        for (index, display) in displays.iter().enumerate() {
            let key = keys[index].clone();
            if !self.cards.borrow().contains_key(&key) {
                let (surface, body) = card();
                let heading = gtk::Box::new(gtk::Orientation::Horizontal, 9);
                append(&heading, &icon("video-display-symbolic", 21), false, false);
                let titles = gtk::Box::new(gtk::Orientation::Vertical, 2);
                let name = label("", Some("row-title"), false);
                let connector = label("", Some("status"), false);
                append(&titles, &name, false, false);
                append(&titles, &connector, false, false);
                append(&heading, &titles, true, false);
                append(&body, &heading, false, false);
                for feature in &self.features {
                    let row = Row::Feature(FeatureRow::new(self.client.clone(), &key.0, &key.1, feature));
                    append(&body, &row.root(), false, false);
                    self.rows.borrow_mut().insert((key.0.clone(), key.1.clone(), feature.to_string()), row);
                }
                append(&self.root, &surface, false, false);
                surface.set_visible(true);
                self.cards.borrow_mut().insert(key.clone(), (surface, name, connector));
            }
            let (surface, name, connector) = self.cards.borrow()[&key].clone();
            let title = [display.get("name"), display.get("connector")].into_iter().flatten().find(|v| model::truthy(v))
                .map(|v| v.as_str().map(String::from).unwrap_or_else(|| v.to_string())).unwrap_or_else(|| tr!("Display"));
            name.set_text(&title);
            let output = model::text(display, "connector");
            connector.set_text(&if !model::enabled(display, false) { tr!("{display} · Off", display = output) } else { output.to_owned() });
            let previous = if index > 0 { children(&self.root).get(index - 1).cloned() } else { None };
            self.root.reorder_child_after(&surface, previous.as_ref());
            for feature in &self.features {
                let row = self.rows.borrow().get(&(key.0.clone(), key.1.clone(), feature.to_string())).cloned();
                if let Some(row) = row {
                    row.refresh();
                }
            }
        }
        self.empty.set_text(&if self.client.ready() { tr!("No displays found.") } else { tr!("Looking for displays…") });
        self.empty.set_visible(displays.is_empty());
    }

    pub fn cancel(&self) {
        let rows: Vec<Row> = self.rows.borrow().values().cloned().collect();
        for row in rows {
            row.cancel();
        }
    }
}

pub struct AutoDimRow {
    pub root: gtk::Box,
    pub toggle: gtk::Switch,
    pub hint: gtk::Label,
    client: Client,
    changed: RefCell<Option<Rc<dyn Fn()>>>,
    syncing: Cell<bool>,
    pending: Cell<Option<bool>>,
    pub message: RefCell<String>,
}

impl AutoDimRow {
    pub fn new(client: Client) -> Rc<Self> {
        let root = gtk::Box::new(gtk::Orientation::Horizontal, 14);
        let titles = gtk::Box::new(gtk::Orientation::Vertical, 3);
        append(&titles, &label(&tr!("Auto-dim"), Some("row-title"), false), false, false);
        let hint = label(&tr!("Dim displays while inactive."), Some("status"), true);
        append(&titles, &hint, false, false);
        append(&root, &titles, true, false);
        let toggle = gtk::Switch::new();
        toggle.set_valign(gtk::Align::Center);
        accessible(&toggle, &tr!("Automatically dim displays"));
        append(&root, &toggle, false, false);
        let row = Rc::new(Self { root, toggle, hint, client, changed: RefCell::new(None), syncing: Cell::new(false),
                                 pending: Cell::new(None), message: RefCell::new(String::new()) });
        let weak = Rc::downgrade(&row);
        row.toggle.connect_active_notify(move |toggle| if let Some(r) = weak.upgrade() { r.toggled(toggle.is_active()) });
        row
    }

    fn toggled(&self, desired: bool) {
        if self.syncing.get() || !self.client.ready() {
            return;
        }
        self.pending.set(Some(desired));
        self.message.replace(String::new());
        if !self.client.set_auto_dim(desired) {
            self.pending.set(None);
            let error = self.client.error();
            self.message.replace(if error.is_empty() { tr!("The automatic dimming setting could not be saved.") } else { error });
        }
        let changed = self.changed.borrow().clone();
        if let Some(changed) = changed {
            changed();
        }
    }

    pub fn refresh(&self) {
        let state = self.client.state();
        let value = state.get("settings").and_then(|s| s.get("auto_dim")).and_then(Value::as_bool);
        let available = self.client.ready() && value.is_some();
        if self.pending.get() == value || !self.client.error().is_empty() || state.get("error").is_some_and(model::truthy) {
            self.pending.set(None);
        }
        self.syncing.set(true);
        self.toggle.set_active(self.pending.get().unwrap_or(value.unwrap_or(false)));
        self.toggle.set_sensitive(available);
        self.syncing.set(false);
        self.hint.set_text(&if state.get("dimmed").is_some_and(model::truthy) {
            tr!("Displays are dimmed. Move the pointer to restore.")
        } else {
            tr!("Dim displays while inactive.")
        });
    }
}

/// Local, application, client and service messages, friendly and de-duplicated.
pub fn status_message(application_error: &str, client: &dyn UiClient, local: &str) -> String {
    let state_error = model::text(&client.state(), "error").to_owned();
    let mut lines: Vec<String> = Vec::new();
    for message in [local.to_owned(), application_error.to_owned(), client.error(), state_error] {
        if message.is_empty() {
            continue;
        }
        let friendly = friendly_message(&message, None);
        if !lines.contains(&friendly) {
            lines.push(friendly);
        }
    }
    lines.join("\n")
}

pub struct BrightnessPopup {
    pub window: gtk::Window,
    pub settings_button: gtk::Button,
    pub controls: Rc<DisplayControls>,
    pub auto_dim: Rc<AutoDimRow>,
    pub status_label: gtk::Label,
    pub controller: PopupController,
    client: Client,
    application_error: Rc<dyn Fn() -> String>,
    destroyed: Cell<bool>,
    css: RefCell<Option<gtk::CssProvider>>,
}

impl BrightnessPopup {
    pub fn new(client: Client, application_error: Rc<dyn Fn() -> String>, open_settings: Rc<dyn Fn()>, edge: &str, offset: i32)
               -> Rc<Self> {
        let window = gtk::Window::new();
        window.set_title(Some(&tr!("Brightness & Contrast")));
        set_popup_width(&window, POPUP_WIDTH);
        style(&window, &["brightnessmanager"]);
        let css = install_style(&window);
        let surface = gtk::Box::new(gtk::Orientation::Vertical, 0);
        style(&surface, &["popup-surface"]);
        let content = gtk::Box::new(gtk::Orientation::Vertical, 12);
        margins(&content, POPUP_PADDING);
        surface.append(&content);
        window.set_child(Some(&surface));
        let settings_button = header_button("emblem-system-symbolic", &tr!("Display settings"), None, false);
        let heading = popup_header(&["video-display-symbolic"], &tr!("Brightness & Contrast"), None,
                                   vec![HeaderAction::Widget(settings_button.clone().upcast())]);
        append(&content, &heading.root, false, false);
        let controls = DisplayControls::new(client.clone());
        let scroll = gtk::ScrolledWindow::new();
        scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        scroll.set_propagate_natural_height(true);
        scroll.set_max_content_height(440);
        scroll.set_child(Some(&controls.root));
        append(&content, &scroll, true, false);
        let auto_dim = AutoDimRow::new(client.clone());
        append(&content, &auto_dim.root, false, false);
        let status_label = label("", Some("status"), true);
        append(&content, &status_label, false, false);
        let popup = Rc::new_cyclic(|weak: &Weak<BrightnessPopup>| {
            let apply = weak.clone();
            let controller = PopupController::new(&window, move || if let Some(p) = apply.upgrade() { p.refresh() }, edge, offset,
                                                  "service_apps");
            Self { window: window.clone(), settings_button: settings_button.clone(), controls, auto_dim, status_label,
                   controller, client, application_error, destroyed: Cell::new(false), css: RefCell::new(Some(css)) }
        });
        let weak = Rc::downgrade(&popup);
        popup.auto_dim.changed.replace(Some(Rc::new(move || if let Some(p) = weak.upgrade() { p.refresh() })));
        let weak = Rc::downgrade(&popup);
        popup.settings_button.connect_clicked(move |_| {
            if let Some(p) = weak.upgrade() {
                p.dismiss();
                open_settings();
            }
        });
        let weak = Rc::downgrade(&popup);
        popup.window.connect_visible_notify(move |window| {
            if !window.get_visible() {
                if let Some(p) = weak.upgrade() {
                    p.controls.cancel();
                }
            }
        });
        let weak = Rc::downgrade(&popup);
        popup.window.connect_unrealize(move |window| {
            if let Some(p) = weak.upgrade() {
                p.destroyed.set(true);
                p.controls.cancel();
                if let Some(css) = p.css.take() {
                    remove_css(&WidgetExt::display(window), &css);
                }
            }
        });
        popup.refresh();
        popup
    }

    pub fn destroyed(&self) -> bool {
        self.destroyed.get()
    }

    pub fn refresh(&self) {
        if self.destroyed.get() {
            return;
        }
        self.controls.refresh();
        self.auto_dim.refresh();
        let local = self.auto_dim.message.borrow().clone();
        let message = status_message(&(self.application_error)(), self.client.as_ref(), &local);
        self.status_label.set_text(&message);
        self.status_label.set_visible(!message.is_empty());
    }

    pub fn show(&self) {
        if !self.destroyed.get() {
            self.controller.show();
        }
    }

    pub fn activate(&self) {
        if !self.destroyed.get() {
            self.controller.activate();
        }
    }

    pub fn dismiss(&self) {
        if !self.destroyed.get() {
            self.controller.dismiss();
            // notify::visible only fires for a mapped popup; a dismiss that
            // races an asynchronous show must still drop unsent slider values.
            self.controls.cancel();
        }
    }

    pub fn destroy(&self) {
        if !self.destroyed.get() {
            self.window.destroy();
        }
    }
}
