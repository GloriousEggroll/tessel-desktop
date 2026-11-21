//! GTK4 user interface: the printer manager (window and Global Settings
//! page), the Add Printer dialog, the tray popup and the password dialog.
//! Every backend call runs on a worker thread ([`store`]).

pub mod add;
pub mod auth;
pub mod manager;
pub mod popup;
pub mod store;

use crate::backend::{Device, Job, JobState, PrintBackend, Printer, PrinterState, Supply};
use crate::monitor::{attention, reason_text};
use gtk::prelude::*;
use std::sync::Arc;
use tessel_core::tr;

pub use manager::{Manager, Options};
pub use popup::PrintersPopup;
pub use store::Store;

pub const CSS: &str = "
@define-color pr_accent @theme_selected_bg_color;
@define-color pr_surface mix(@theme_base_color, @theme_bg_color, 0.18);
@define-color pr_muted alpha(@theme_fg_color, 0.66);
@define-color pr_line alpha(@theme_fg_color, 0.11);
@define-color pr_error mix(@theme_fg_color, #e05d65, 0.75);
window.tessel-printers { background-color: @theme_bg_color; }
.tessel-printers headerbar {
    background-image: none; background-color: @theme_bg_color; border: none; box-shadow: none; padding: 8px 14px;
}
.tessel-printers .page-title { font-size: 26pt; font-weight: 700; letter-spacing: -0.8px; }
.tessel-printers .page-subtitle { color: @pr_muted; font-size: 10pt; }
.tessel-printers .section-title { font-size: 10pt; font-weight: 600; }
.tessel-printers .pr-card, .tessel-printers list.pr-list {
    background-color: @pr_surface; border: 1px solid @pr_line; border-radius: 8px;
}
.tessel-printers list.pr-list > row {
    background-color: transparent; border: none; border-bottom: 1px solid @pr_line; padding: 0;
}
.tessel-printers list.pr-list > row:last-child { border-bottom: none; }
.tessel-printers list.pr-list > row:first-child { border-top-left-radius: 7px; border-top-right-radius: 7px; }
.tessel-printers list.pr-list > row:last-child { border-bottom-left-radius: 7px; border-bottom-right-radius: 7px; }
.tessel-printers list.pr-list > row:hover { background-color: alpha(@theme_fg_color, 0.03); }
.tessel-printers list.pr-list > row:selected { background-color: alpha(@pr_accent, 0.14); color: @theme_fg_color; }
.tessel-printers .pr-icon {
    min-width: 42px; min-height: 42px; border-radius: 8px;
    background-color: alpha(@theme_fg_color, 0.06); color: alpha(@theme_fg_color, 0.75);
}
.tessel-printers .pr-icon.printing { color: @pr_accent; background-color: alpha(@pr_accent, 0.12); }
.tessel-printers .pr-icon.attention { color: @pr_error; background-color: alpha(@pr_error, 0.12); }
.tessel-printers .pr-name { font-weight: 600; font-size: 10.5pt; }
.tessel-printers .pr-detail { color: @pr_muted; font-size: 9pt; }
.tessel-printers .pr-attention { color: @pr_error; font-size: 9pt; }
.tessel-printers .pr-badge {
    font-size: 8pt; font-weight: 600; color: mix(@pr_accent, @theme_fg_color, 0.45);
    background-color: alpha(@pr_accent, 0.20); border-radius: 10px; padding: 1px 8px;
}
.tessel-printers .pr-count { color: @pr_muted; font-size: 9pt; }
.tessel-printers .pr-field-label { color: @pr_muted; font-size: 9pt; }
.tessel-printers .pr-value { font-size: 9.5pt; }
.tessel-printers .pr-message { background-color: alpha(@pr_error, 0.11); border-radius: 8px; padding: 8px 6px 8px 12px; }
.tessel-printers .pr-message.info { background-color: alpha(@pr_accent, 0.11); }
.tessel-printers .pr-error-text { color: @pr_error; font-size: 9pt; }
.tessel-printers .pr-empty-title { font-size: 13pt; font-weight: 600; }
.tessel-printers .pr-empty-icon { color: alpha(@theme_fg_color, 0.40); }
.tessel-printers levelbar.pr-supply { min-width: 52px; }
.tessel-printers levelbar.pr-supply trough {
    min-height: 6px; border-radius: 3px; background-color: alpha(@theme_fg_color, 0.13); border: none;
}
.tessel-printers levelbar.pr-supply block { min-height: 6px; border-radius: 3px; }
.tessel-printers levelbar.pr-supply block.filled { box-shadow: inset 0 0 0 1px alpha(@theme_fg_color, 0.35); }
window.tessel-printers-popup.tray-popup { background: transparent; }
.tessel-printers-popup .popup-surface {
    background-color: @theme_bg_color; color: @theme_fg_color;
    border: 1px solid alpha(@theme_fg_color, 0.14); border-radius: 8px;
}
.tessel-printers-popup list.pr-list { background-color: alpha(@theme_fg_color, 0.05); border-radius: 8px; }
.tessel-printers-popup list.pr-list > row { background: transparent; }
.tessel-printers-popup .pr-attention { color: mix(@theme_fg_color, #e05d65, 0.75); }
.tessel-printers-popup .pr-error-text { color: mix(@theme_fg_color, #e05d65, 0.75); font-size: 9pt; }
";

/// Load the component's stylesheet once for `widget`'s display.
pub fn install_css(widget: &impl IsA<gtk::Widget>) {
    tessel_gtk::utils::css_once(&WidgetExt::display(widget), "tessel-printers-style", CSS,
                                tessel_gtk::utils::PRIORITY_APPLICATION);
}

/// The real print system: the user's CUPS server, asking for a password with
/// [`auth::dialog_authenticator`] when the server wants one.
pub fn cups_backend() -> Arc<dyn PrintBackend> {
    let backend = crate::CupsBackend::new();
    backend.set_authenticator(Some(auth::dialog_authenticator()));
    Arc::new(backend)
}

/// The suite theme colours text through its own classes (above application
/// CSS): muted detail text, errors and badges also carry those.
fn theme_class(class: &str) -> Option<&'static str> {
    match class {
        "pr-detail" | "pr-count" | "pr-field-label" => Some("muted"),
        "pr-attention" | "pr-error-text" => Some("error"),
        "pr-badge" => Some("badge"),
        _ => None,
    }
}

pub(crate) fn label(text: &str, classes: &[&str]) -> gtk::Label {
    let label = gtk::Label::builder().label(text).xalign(0.0).build();
    for class in classes {
        label.add_css_class(class);
        if let Some(theme) = theme_class(class) {
            label.add_css_class(theme);
        }
    }
    label
}

pub(crate) fn wrapped(text: &str, classes: &[&str]) -> gtk::Label {
    let label = label(text, classes);
    label.set_wrap(true);
    label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    label
}

pub(crate) fn icon_button(icon: &str, tooltip: &str) -> gtk::Button {
    let button = gtk::Button::from_icon_name(icon);
    button.set_tooltip_text(Some(tooltip));
    tessel_gtk::utils::accessible(&button, tooltip);
    button.set_valign(gtk::Align::Center);
    button
}

pub(crate) fn text_button(text: &str) -> gtk::Button {
    let button = gtk::Button::with_label(text);
    button.set_valign(gtk::Align::Center);
    button
}

/// A modal dialog window transient for `parent` (themed like the suite's dialogs).
pub(crate) fn dialog_window(parent: Option<&gtk::Window>, title: &str, width: i32) -> gtk::Window {
    let window = gtk::Window::builder().title(title).modal(true).default_width(width).resizable(false).build();
    if let Some(parent) = parent {
        window.set_transient_for(Some(parent));
        if let Some(app) = parent.application() {
            window.set_application(Some(&app));
        }
    } else if let Some(app) = gio::Application::default().and_downcast::<gtk::Application>() {
        window.set_application(Some(&app));
    }
    window.add_css_class("tessel-printers");
    window.add_css_class("dialog");
    window.set_titlebar(Some(&tessel_gtk::utils::headerbar(title)));
    install_css(&window);
    tessel_gtk::theme::attach(&window, None);
    let keys = gtk::EventControllerKey::new();
    let weak = window.downgrade();
    keys.connect_key_pressed(move |_, key, _, _| {
        if key == gtk::gdk::Key::Escape {
            if let Some(window) = weak.upgrade() {
                window.close();
            }
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });
    window.add_controller(keys);
    window
}

/// Hide any password in a device URI: `smb://bob:secret@host/q` → `smb://bob:•••@host/q`.
pub fn mask_uri(uri: &str) -> String {
    let Some((scheme, rest)) = uri.split_once("://") else { return uri.to_owned() };
    let (authority, path) = match rest.find('/') {
        Some(at) => rest.split_at(at),
        None => (rest, ""),
    };
    let Some((userinfo, host)) = authority.rsplit_once('@') else { return uri.to_owned() };
    let user = match userinfo.split_once(':') {
        Some((user, _password)) => format!("{user}:•••"),
        None => userinfo.to_owned(),
    };
    format!("{scheme}://{user}@{host}{path}")
}

/// Symbolic icon for a printer row.
pub fn printer_icon(printer: &Printer) -> &'static str {
    if attention(printer).is_some_and(|a| a.key != "paused") {
        "printer-error-symbolic"
    } else if printer.state == PrinterState::Printing {
        "printer-printing-symbolic"
    } else {
        "printer-symbolic"
    }
}

/// The one-line state of a printer: its problem, "Printing “title”", "Paused" or "Ready".
pub fn printer_state_text(printer: &Printer, jobs: &[Job]) -> (String, bool) {
    let mut problem = false;
    let mut text = match attention(printer) {
        Some(attention) => {
            problem = attention.key != "paused";
            attention.text
        }
        None if printer.state == PrinterState::Printing => {
            match jobs.iter().find(|j| j.printer == printer.name && j.state == JobState::Processing) {
                Some(job) if !job.title.trim().is_empty() => tr!("Printing “{title}”", title = job.title.as_str()),
                _ => PrinterState::Printing.label(),
            }
        }
        None => PrinterState::Idle.label(),
    };
    if !printer.accepting {
        text = format!("{text} · {}", tr!("Not accepting jobs"));
    }
    (text, problem)
}

pub fn jobs_count_text(count: u32) -> String {
    if count == 1 { tr!("1 job") } else { tr!("{count} jobs", count = count as u64) }
}

/// "Black 40 %" (or the name alone when the level is unknown).
pub fn supply_text(supply: &Supply) -> String {
    match supply.level_percent {
        Some(level) => tr!("{name}: {level} %", name = supply.name.as_str(), level = level as u64),
        None => tr!("{name}: level unknown", name = supply.name.as_str()),
    }
}

/// `#RRGGBB` → `rrggbb`, else `None` (only plain hex reaches the stylesheet).
pub fn supply_color(supply: &Supply) -> Option<String> {
    let color = supply.color.as_deref()?.trim();
    let hex = color.strip_prefix('#')?.get(..6)?;
    hex.chars().all(|c| c.is_ascii_hexdigit()).then(|| hex.to_ascii_lowercase())
}

/// A job's state for display (with the printer's reason for stopped/held jobs when known).
pub fn job_state_text(job: &Job) -> String {
    if matches!(job.state, JobState::Stopped | JobState::Aborted) {
        if let Some(reason) = job.state_reasons.iter().filter(|r| r.as_str() != "job-canceled-by-user").find_map(|r| reason_text(r)) {
            return format!("{} · {reason}", job.state.label());
        }
    }
    job.state.label()
}

/// Local time of a unix timestamp: `14:05` today, else the date and time.
pub fn time_text(seconds: i64) -> String {
    let Ok(moment) = glib::DateTime::from_unix_local(seconds) else { return String::new() };
    let today = glib::DateTime::now_local().ok().map(|now| (now.year(), now.day_of_year()));
    let format = if today == Some((moment.year(), moment.day_of_year())) { "%H:%M" } else { "%e %b, %H:%M" };
    moment.format(format).map(|s| s.trim().to_owned()).unwrap_or_default()
}

/// "Office · alice · 3 pages printed · 12 kB · 14:05" (state shown separately).
pub fn job_detail_text(job: &Job, printer_name: &str) -> String {
    let mut parts = vec![printer_name.to_owned()];
    if !job.user.is_empty() {
        parts.push(job.user.clone());
    }
    match job.pages_completed {
        Some(1) => parts.push(tr!("1 page printed")),
        Some(pages) if pages > 0 => parts.push(tr!("{count} pages printed", count = pages as u64)),
        _ => {}
    }
    if job.size_kb > 0 {
        parts.push(glib::format_size(job.size_kb as u64 * 1024).to_string());
    }
    let time = time_text(job.completed.filter(|_| !job.state.is_active()).unwrap_or(job.created));
    if !time.is_empty() {
        parts.push(time);
    }
    parts.join(" · ")
}

/// What kind of connection a found device is.
pub fn device_kind_text(device: &Device) -> String {
    if device.driverless() {
        tr!("Network printer (driverless)")
    } else if device.class == "network" {
        tr!("Network printer")
    } else if device.scheme() == "usb" {
        tr!("USB printer")
    } else if device.class == "serial" {
        tr!("Serial port")
    } else {
        tr!("Local printer")
    }
}

/// Manual addresses: a scheme the add flow accepts and something after it.
pub fn manual_uri_error(uri: &str) -> Option<String> {
    let uri = uri.trim();
    let valid = uri.split_once("://").is_some_and(|(scheme, rest)| {
        matches!(scheme.to_ascii_lowercase().as_str(), "ipp" | "ipps" | "socket" | "lpd" | "smb" | "http" | "https")
            && !rest.trim().is_empty() && !rest.chars().any(char::is_whitespace)
    });
    (!valid).then(|| tr!("Enter an address such as ipp://printer.local/ipp/print or socket://192.168.1.20."))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job(state: JobState) -> Job {
        Job { id: 1, printer: "Office".into(), title: "report.pdf".into(), user: "alice".into(), state,
              state_reasons: Vec::new(), size_kb: 12, pages_completed: Some(3), created: 1_700_000_000, completed: None }
    }

    #[test]
    fn uri_passwords_are_masked() {
        assert_eq!(mask_uri("smb://bob:secret@server/queue"), "smb://bob:•••@server/queue");
        assert_eq!(mask_uri("ipp://user:pa:ss@p.local:631/ipp/print"), "ipp://user:•••@p.local:631/ipp/print");
        assert_eq!(mask_uri("ipp://p.local/ipp/print"), "ipp://p.local/ipp/print");
        assert_eq!(mask_uri("smb://bob@server/q"), "smb://bob@server/q");
        assert_eq!(mask_uri("file:/dev/null"), "file:/dev/null");
        assert!(!mask_uri("socket://u:hunter2@10.0.0.1").contains("hunter2"));
    }

    #[test]
    fn printer_state_lines() {
        let mut printer = Printer::named("Office");
        assert_eq!(printer_state_text(&printer, &[]), ("Ready".to_string(), false));
        printer.state = PrinterState::Printing;
        let mut printing = job(JobState::Processing);
        assert_eq!(printer_state_text(&printer, &[printing.clone()]).0, "Printing “report.pdf”");
        printing.printer = "Other".into();
        assert_eq!(printer_state_text(&printer, &[printing]).0, "Printing");
        printer.state = PrinterState::Stopped;
        printer.reasons = vec!["paused".into()];
        assert_eq!(printer_state_text(&printer, &[]), ("Paused".to_string(), false));
        printer.reasons = vec!["media-empty-error".into()];
        printer.accepting = false;
        assert_eq!(printer_state_text(&printer, &[]), ("Out of paper · Not accepting jobs".to_string(), true));
        assert_eq!(printer_icon(&printer), "printer-error-symbolic");
    }

    #[test]
    fn job_and_supply_texts() {
        assert_eq!(jobs_count_text(1), "1 job");
        assert_eq!(jobs_count_text(4), "4 jobs");
        let detail = job_detail_text(&job(JobState::Pending), "Office printer");
        assert!(detail.starts_with("Office printer · alice · 3 pages printed · 12"), "{detail}");
        let mut failed = job(JobState::Aborted);
        failed.state_reasons = vec!["job-canceled-at-device".into()];
        assert_eq!(job_state_text(&failed), "Failed · Cancelled at the printer");
        let supply = Supply { name: "Black".into(), kind: "toner".into(), level_percent: Some(40), color: Some("#1A1a1a".into()) };
        assert_eq!(supply_text(&supply), "Black: 40 %");
        assert_eq!(supply_color(&supply).as_deref(), Some("1a1a1a"));
        let odd = Supply { color: Some("red;}".into()), level_percent: None, ..supply };
        assert_eq!(supply_color(&odd), None);
        assert_eq!(supply_text(&odd), "Black: level unknown");
    }

    #[test]
    fn manual_addresses_need_a_known_scheme() {
        for good in ["ipp://printer.local/ipp/print", "ipps://p:443/ipp", "socket://192.168.1.20", "lpd://h/q", "smb://srv/q"] {
            assert_eq!(manual_uri_error(good), None, "{good}");
        }
        for bad in ["", "printer.local", "ipp://", "ftp://x", "ipp://a b"] {
            assert!(manual_uri_error(bad).is_some(), "{bad}");
        }
        let device = Device { uri: "usb://HP/x".into(), class: "direct".into(), info: String::new(), make_model: String::new(),
                              device_id: String::new(), location: String::new() };
        assert_eq!(device_kind_text(&device), "USB printer");
    }
}
