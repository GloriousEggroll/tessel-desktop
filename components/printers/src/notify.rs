//! Desktop notifications for monitor events, behind [`Notifier`] so tests
//! never reach a real notification server.

use crate::monitor::Event;
use crate::settings::Settings;
use tessel_core::tr;

pub const APP_NAME: &str = "Printers";
pub const ICON: &str = "printer";

pub trait Notifier {
    fn notify(&self, summary: &str, body: &str);
}

/// Records notifications (for tests of this crate, the UI and the dock).
#[derive(Default)]
pub struct RecordingNotifier {
    pub sent: std::sync::Mutex<Vec<(String, String)>>,
}

impl RecordingNotifier {
    pub fn sent(&self) -> Vec<(String, String)> {
        self.sent.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

impl Notifier for RecordingNotifier {
    fn notify(&self, summary: &str, body: &str) {
        self.sent.lock().unwrap_or_else(|e| e.into_inner()).push((summary.into(), body.into()));
    }
}

/// Summary and body for an event, or `None` when the settings turn that
/// kind off (back-to-normal is never announced).
pub fn notification_for(event: &Event, settings: &Settings) -> Option<(String, String)> {
    match event {
        Event::JobFinished { job } if settings.notify_finished => Some((
            tr!("Document printed"),
            tr!("“{title}” was printed on {printer}.", title = job.title.as_str(), printer = job.printer.as_str()),
        )),
        Event::JobFailed { job, reason } if settings.notify_problems => Some((
            tr!("Printing failed"),
            tr!("“{title}” could not be printed on {printer}: {reason}", title = job.title.as_str(),
                printer = job.printer.as_str(), reason = reason.as_str()),
        )),
        Event::PrinterNeedsAttention { printer, reason } if settings.notify_problems => Some((
            tr!("{printer} needs attention", printer = printer.display_name()),
            reason.clone(),
        )),
        _ => None,
    }
}

/// org.freedesktop.Notifications on the session bus (gio, synchronous,
/// connected lazily; failures are ignored).
#[derive(Default)]
pub struct DbusNotifier {
    connection: std::cell::RefCell<Option<gio::DBusConnection>>,
}

impl DbusNotifier {
    pub fn new() -> Self { Self::default() }
}

impl Notifier for DbusNotifier {
    fn notify(&self, summary: &str, body: &str) {
        use glib::prelude::ToVariant;
        if self.connection.borrow().as_ref().is_none_or(|c| c.is_closed()) {
            let connection = gio::bus_get_sync(gio::BusType::Session, None::<&gio::Cancellable>).ok();
            self.connection.replace(connection);
        }
        let Some(connection) = self.connection.borrow().clone() else { return };
        let hints = glib::VariantDict::new(None);
        hints.insert("urgency", 1u8);
        hints.insert("category", "device");
        let parameters = glib::Variant::tuple_from_iter([
            APP_NAME.to_variant(), 0u32.to_variant(), ICON.to_variant(), summary.to_variant(), body.to_variant(),
            Vec::<String>::new().to_variant(), hints.end(), (-1i32).to_variant(),
        ]);
        let _ = connection.call_sync(Some("org.freedesktop.Notifications"), "/org/freedesktop/Notifications",
                                     "org.freedesktop.Notifications", "Notify", Some(&parameters),
                                     Some(glib::VariantTy::new("(u)").expect("valid type")), gio::DBusCallFlags::NONE,
                                     5000, None::<&gio::Cancellable>);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::{Job, JobState, Printer};

    fn job() -> Job {
        Job { id: 1, printer: "Office".into(), title: "report.pdf".into(), user: "me".into(), state: JobState::Completed,
              state_reasons: Vec::new(), size_kb: 1, pages_completed: None, created: 0, completed: Some(1) }
    }

    #[test]
    fn texts_and_switches() {
        let on = Settings::default();
        let off = Settings { notify_finished: false, notify_problems: false, ..Settings::default() };
        let finished = Event::JobFinished { job: job() };
        assert_eq!(notification_for(&finished, &on),
                   Some(("Document printed".into(), "“report.pdf” was printed on Office.".into())));
        assert_eq!(notification_for(&finished, &off), None);
        let failed = Event::JobFailed { job: job(), reason: "Paper jam".into() };
        assert_eq!(notification_for(&failed, &on).unwrap().1, "“report.pdf” could not be printed on Office: Paper jam");
        assert_eq!(notification_for(&failed, &off), None);
        let mut printer = Printer::named("HP");
        printer.description = "Hall printer".into();
        let attention = Event::PrinterNeedsAttention { printer: printer.clone(), reason: "Out of paper".into() };
        assert_eq!(notification_for(&attention, &on), Some(("Hall printer needs attention".into(), "Out of paper".into())));
        assert_eq!(notification_for(&Event::PrinterBackToNormal { printer }, &on), None);
        let recorder = RecordingNotifier::default();
        recorder.notify("a", "b");
        assert_eq!(recorder.sent(), vec![("a".to_string(), "b".to_string())]);
    }
}
