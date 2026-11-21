//! Polling watcher: [`Monitor::poll`] takes a [`Snapshot`] of the print
//! system and reports what changed since the previous one as [`Event`]s.
//! It blocks (it calls the backend), so GTK users run it on a worker thread;
//! the status stream runs it in its own loop.

use crate::backend::{Job, JobState, PrintBackend, PrintError, Printer, PrinterState, WhichJobs};
use std::collections::HashMap;
use std::sync::Arc;
use tessel_core::tr;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    /// cupsd reachable and answering.
    pub available: bool,
    pub printers: Vec<Printer>,
    /// Active jobs of every user (pending, held, processing, stopped).
    pub active_jobs: Vec<Job>,
    /// Jobs that were active in the previous snapshot and are not any more,
    /// with their final state (filled by [`Monitor::poll`], used by [`diff`]).
    pub finished_jobs: Vec<Job>,
}

impl Snapshot {
    /// Printers that need attention, with the reason text.
    pub fn attention(&self) -> Vec<(&Printer, Attention)> {
        self.printers.iter().filter_map(|p| attention(p).map(|a| (p, a))).collect()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    JobFinished { job: Job },
    JobFailed { job: Job, reason: String },
    PrinterNeedsAttention { printer: Printer, reason: String },
    PrinterBackToNormal { printer: Printer },
}

/// Why a printer needs attention: `key` identifies the onset (one event per
/// key change), `text` is translated.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attention {
    pub key: String,
    pub text: String,
}

/// `media-empty-error` → `media-empty`.
pub fn reason_keyword(reason: &str) -> &str {
    for suffix in ["-error", "-warning", "-report"] {
        if let Some(stem) = reason.strip_suffix(suffix) {
            return stem;
        }
    }
    reason
}

/// Translated text for a `printer-state-reasons` / `job-state-reasons`
/// keyword, `None` for uninteresting ones.
pub fn reason_text(reason: &str) -> Option<String> {
    Some(match reason_keyword(reason) {
        "media-empty" | "media-needed" => tr!("Out of paper"),
        "media-low" => tr!("Paper low"),
        "media-jam" | "jam" => tr!("Paper jam"),
        "toner-empty" => tr!("Out of toner"),
        "toner-low" => tr!("Toner low"),
        "marker-supply-empty" => tr!("Out of ink or toner"),
        "marker-supply-low" => tr!("Ink or toner low"),
        "marker-waste-full" | "marker-waste-almost-full" => tr!("Waste container full"),
        "cover-open" => tr!("Cover open"),
        "door-open" => tr!("Door open"),
        "interlock-open" => tr!("Cover open"),
        "input-tray-missing" => tr!("Paper tray missing"),
        "output-tray-missing" => tr!("Output tray missing"),
        "output-area-full" | "output-area-almost-full" => tr!("Output tray full"),
        "offline" => tr!("Offline"),
        "shutdown" => tr!("Turned off"),
        "timed-out" => tr!("Not responding"),
        "connecting-to-device" => tr!("Connecting to printer"),
        "paused" => tr!("Paused"),
        "moving-to-paused" => tr!("Pausing"),
        "spool-area-full" => tr!("Print queue storage is full"),
        "cups-missing-filter" => tr!("Printer driver is missing a filter"),
        "cups-insecure-filter" => tr!("Printer driver filter is insecure"),
        "cups-ipp-conformance-failure" => tr!("Printer does not support standard printing"),
        "fuser-over-temp" | "fuser-under-temp" => tr!("Fuser temperature problem"),
        "opc-near-eol" | "opc-life-over" => tr!("Drum needs replacing"),
        "developer-empty" | "developer-low" => tr!("Developer low"),
        "other" => tr!("Printer error"),
        // Job reasons for failed jobs.
        "job-canceled-by-user" => tr!("Cancelled"),
        "job-canceled-at-device" => tr!("Cancelled at the printer"),
        "aborted-by-system" | "job-aborted-by-system" => tr!("Stopped by the printing system"),
        "document-format" | "unsupported-document-format" | "document-unprintable" | "document-format-not-supported" => tr!("Document format not supported"),
        "printer-stopped" => tr!("Printer stopped"),
        "job-hold-until-specified" => tr!("On hold"),
        _ => return None,
    })
}

/// Reason keywords (without suffix) that mean "a person must do something".
const PROBLEMS: [&str; 22] = [
    "media-empty", "media-needed", "media-jam", "jam", "toner-empty", "marker-supply-empty", "marker-waste-full",
    "cover-open", "door-open", "interlock-open", "input-tray-missing", "output-tray-missing", "output-area-full",
    "offline", "shutdown", "timed-out", "spool-area-full", "cups-missing-filter", "cups-insecure-filter",
    "fuser-over-temp", "fuser-under-temp", "opc-life-over",
];

fn is_problem(reason: &str) -> bool {
    if reason.ends_with("-warning") || reason.ends_with("-report") {
        return false;
    }
    let keyword = reason_keyword(reason);
    PROBLEMS.contains(&keyword) || (reason.ends_with("-error") && !keyword.starts_with("cups-waiting"))
}

/// Whether (and why) a printer needs attention: a reported problem reason,
/// or the queue being stopped.
pub fn attention(printer: &Printer) -> Option<Attention> {
    if let Some(reason) = printer.reasons.iter().find(|r| is_problem(r)) {
        let key = reason_keyword(reason).to_owned();
        let text = reason_text(reason).unwrap_or_else(|| {
            if printer.state_message.trim().is_empty() { tr!("Printer error") } else { printer.state_message.clone() }
        });
        return Some(Attention { key, text });
    }
    if printer.state == PrinterState::Stopped {
        let paused = printer.reasons.iter().any(|r| r == "paused");
        let text = if paused {
            tr!("Paused")
        } else if !printer.state_message.trim().is_empty() {
            printer.state_message.clone()
        } else {
            tr!("Stopped")
        };
        return Some(Attention { key: if paused { "paused".into() } else { "stopped".into() }, text });
    }
    None
}

/// Text for a failed job: the first known reason, else the state label.
pub fn job_failure_text(job: &Job) -> String {
    job.state_reasons.iter().filter(|r| r.as_str() != "job-canceled-by-user").find_map(|r| reason_text(r))
        .unwrap_or_else(|| job.state.label())
}

/// [`diff_for_user`] with the login name.
pub fn diff(old: &Snapshot, new: &Snapshot) -> Vec<Event> {
    diff_for_user(old, new, &crate::backend::login_name())
}

/// Events between two snapshots. Only `user`'s jobs produce job events;
/// nothing is reported while either snapshot has the server unavailable.
pub fn diff_for_user(old: &Snapshot, new: &Snapshot, user: &str) -> Vec<Event> {
    let mut events = Vec::new();
    if !old.available || !new.available {
        return events;
    }
    for job in &old.active_jobs {
        if job.user != user || new.active_jobs.iter().any(|j| j.id == job.id) {
            continue;
        }
        let Some(finished) = new.finished_jobs.iter().find(|j| j.id == job.id) else { continue };
        match finished.state {
            JobState::Completed => events.push(Event::JobFinished { job: finished.clone() }),
            JobState::Aborted => events.push(Event::JobFailed { reason: job_failure_text(finished), job: finished.clone() }),
            _ => {}
        }
    }
    let before: HashMap<&str, Option<Attention>> = old.printers.iter().map(|p| (p.name.as_str(), attention(p))).collect();
    for printer in &new.printers {
        let now = attention(printer);
        let was = before.get(printer.name.as_str()).cloned().flatten();
        match (&was, &now) {
            (None, Some(attention)) => events.push(Event::PrinterNeedsAttention { printer: printer.clone(), reason: attention.text.clone() }),
            (Some(old), Some(attention)) if old.key != attention.key => {
                events.push(Event::PrinterNeedsAttention { printer: printer.clone(), reason: attention.text.clone() })
            }
            (Some(_), None) => {
                events.push(Event::PrinterBackToNormal { printer: printer.clone() })
            }
            _ => {}
        }
    }
    events
}

/// Take a snapshot. `previous` (if any) decides which finished jobs to look up.
pub fn snapshot(backend: &dyn PrintBackend, previous: Option<&Snapshot>) -> Snapshot {
    let printers = match backend.printers() {
        Ok(printers) => printers,
        Err(_) => return Snapshot::default(),
    };
    let active_jobs = match backend.jobs(WhichJobs::Active, false) {
        Ok(jobs) => jobs,
        Err(PrintError::ServerUnavailable) => return Snapshot::default(),
        Err(_) => Vec::new(),
    };
    let mut finished_jobs = Vec::new();
    if let Some(previous) = previous {
        let gone: Vec<i32> = previous.active_jobs.iter().filter(|j| !active_jobs.iter().any(|a| a.id == j.id)).map(|j| j.id).collect();
        if !gone.is_empty() {
            if let Ok(done) = backend.jobs(WhichJobs::Completed, false) {
                finished_jobs = done.into_iter().filter(|j| gone.contains(&j.id)).collect();
            }
        }
    }
    Snapshot { available: true, printers, active_jobs, finished_jobs }
}

pub struct Monitor {
    backend: Arc<dyn PrintBackend>,
    user: String,
    last: Option<Snapshot>,
}

impl Monitor {
    pub fn new(backend: Arc<dyn PrintBackend>) -> Self {
        Self::with_user(backend, &crate::backend::login_name())
    }

    pub fn with_user(backend: Arc<dyn PrintBackend>, user: &str) -> Self {
        Self { backend, user: user.into(), last: None }
    }

    /// Snapshot now; events relative to the previous poll (none on the first).
    pub fn poll(&mut self) -> (Snapshot, Vec<Event>) {
        let new = snapshot(self.backend.as_ref(), self.last.as_ref());
        let events = match &self.last {
            Some(old) => diff_for_user(old, &new, &self.user),
            None => Vec::new(),
        };
        // While the server is down keep the last good snapshot as the
        // reference, so a restart does not re-announce old problems.
        if new.available || self.last.is_none() {
            self.last = Some(new.clone());
        }
        (new, events)
    }

    pub fn last(&self) -> Option<&Snapshot> { self.last.as_ref() }
    pub fn backend(&self) -> &Arc<dyn PrintBackend> { &self.backend }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::FakeBackend;

    fn snap(printers: Vec<Printer>, jobs: Vec<Job>, finished: Vec<Job>) -> Snapshot {
        Snapshot { available: true, printers, active_jobs: jobs, finished_jobs: finished }
    }

    fn job(id: i32, user: &str, state: JobState) -> Job {
        Job { id, printer: "P".into(), title: format!("doc{id}"), user: user.into(), state, state_reasons: Vec::new(),
              size_kb: 1, pages_completed: None, created: 1, completed: None }
    }

    fn printer(reasons: &[&str], state: PrinterState) -> Printer {
        let mut printer = Printer::named("P");
        printer.reasons = reasons.iter().map(|r| r.to_string()).collect();
        printer.state = state;
        printer
    }

    #[test]
    fn reason_texts() {
        assert_eq!(reason_text("media-empty-error").as_deref(), Some("Out of paper"));
        assert_eq!(reason_text("media-empty").as_deref(), Some("Out of paper"));
        assert_eq!(reason_text("media-jam-warning").as_deref(), Some("Paper jam"));
        assert_eq!(reason_text("toner-low-report").as_deref(), Some("Toner low"));
        assert_eq!(reason_text("cover-open").as_deref(), Some("Cover open"));
        assert_eq!(reason_text("offline-report").as_deref(), Some("Offline"));
        assert_eq!(reason_text("cups-waiting-for-job-completed"), None);
        assert_eq!(reason_text("none"), None);
        assert_eq!(reason_text("com.vendor-thing"), None);
        assert_eq!(reason_keyword("x-error"), "x");
    }

    #[test]
    fn attention_rules() {
        assert_eq!(attention(&printer(&[], PrinterState::Idle)), None);
        assert_eq!(attention(&printer(&["toner-low-warning"], PrinterState::Idle)), None);
        assert_eq!(attention(&printer(&["toner-low"], PrinterState::Idle)), None);
        assert_eq!(attention(&printer(&["cups-waiting-for-job-completed"], PrinterState::Printing)), None);
        assert_eq!(attention(&printer(&["connecting-to-device"], PrinterState::Printing)), None);
        let a = attention(&printer(&["media-empty-error"], PrinterState::Printing)).unwrap();
        assert_eq!((a.key.as_str(), a.text.as_str()), ("media-empty", "Out of paper"));
        assert_eq!(attention(&printer(&["offline-report"], PrinterState::Idle)), None);
        assert_eq!(attention(&printer(&["offline"], PrinterState::Idle)).unwrap().text, "Offline");
        assert_eq!(attention(&printer(&["paused"], PrinterState::Stopped)).unwrap().text, "Paused");
        let mut stopped = printer(&[], PrinterState::Stopped);
        stopped.state_message = "Filter failed".into();
        assert_eq!(attention(&stopped).unwrap(), Attention { key: "stopped".into(), text: "Filter failed".into() });
        let mut vendor = printer(&["com.acme-melted-error"], PrinterState::Idle);
        assert_eq!(attention(&vendor).unwrap().text, "Printer error");
        vendor.state_message = "Melted".into();
        assert_eq!(attention(&vendor).unwrap().text, "Melted");
    }

    #[test]
    fn job_events_only_for_own_jobs() {
        let old = snap(vec![], vec![job(1, "me", JobState::Processing), job(2, "me", JobState::Pending),
                                    job(3, "bob", JobState::Pending), job(4, "me", JobState::Pending), job(5, "me", JobState::Pending)], vec![]);
        let mut failed = job(2, "me", JobState::Aborted);
        failed.state_reasons = vec!["document-format-error".into()];
        let new = snap(vec![], vec![job(5, "me", JobState::Processing)],
                       vec![job(1, "me", JobState::Completed), failed.clone(), job(3, "bob", JobState::Completed),
                            job(4, "me", JobState::Canceled)]);
        let events = diff_for_user(&old, &new, "me");
        assert_eq!(events, vec![Event::JobFinished { job: job(1, "me", JobState::Completed) },
                                Event::JobFailed { job: failed, reason: "Document format not supported".into() }]);
        // Server down on either side: nothing.
        let down = Snapshot::default();
        assert!(diff_for_user(&old, &down, "me").is_empty());
        assert!(diff_for_user(&down, &new, "me").is_empty());
    }

    #[test]
    fn printer_attention_once_per_onset() {
        let normal = snap(vec![printer(&[], PrinterState::Idle)], vec![], vec![]);
        let empty = snap(vec![printer(&["media-empty-error"], PrinterState::Stopped)], vec![], vec![]);
        let empty_and_low = snap(vec![printer(&["media-empty-error", "toner-low-warning"], PrinterState::Stopped)], vec![], vec![]);
        let jam = snap(vec![printer(&["media-jam-error"], PrinterState::Stopped)], vec![], vec![]);
        assert!(matches!(&diff_for_user(&normal, &empty, "me")[..],
                         [Event::PrinterNeedsAttention { reason, .. }] if reason == "Out of paper"));
        assert!(diff_for_user(&empty, &empty, "me").is_empty());
        assert!(diff_for_user(&empty, &empty_and_low, "me").is_empty());
        assert!(matches!(&diff_for_user(&empty, &jam, "me")[..], [Event::PrinterNeedsAttention { reason, .. }] if reason == "Paper jam"));
        assert!(matches!(&diff_for_user(&jam, &normal, "me")[..], [Event::PrinterBackToNormal { .. }]));
        // A new printer that already has a problem is reported; a removed one is not "back to normal".
        let nothing = snap(vec![], vec![], vec![]);
        assert_eq!(diff_for_user(&nothing, &empty, "me").len(), 1);
        assert!(diff_for_user(&empty, &nothing, "me").is_empty());
    }

    #[test]
    fn monitor_polls_fake_backend() {
        let fake = Arc::new(FakeBackend::with_user("me"));
        fake.add_printer_named("P");
        let id = fake.add_job("P", "report", "me", JobState::Processing);
        let mut monitor = Monitor::with_user(fake.clone(), "me");
        let (first, events) = monitor.poll();
        assert!(first.available && events.is_empty());
        assert_eq!(first.active_jobs.len(), 1);
        fake.finish_job(id, JobState::Completed, &["job-completed-successfully"]);
        let (second, events) = monitor.poll();
        assert!(second.active_jobs.is_empty());
        assert!(matches!(&events[..], [Event::JobFinished { job }] if job.id == id && job.title == "report"));
        // Server goes away and comes back with the same problem: one event only.
        fake.update_printer("P", |p| p.reasons = vec!["cover-open-error".into()]);
        assert_eq!(monitor.poll().1.len(), 1);
        fake.set_available(false);
        let (down, events) = monitor.poll();
        assert!(!down.available && events.is_empty());
        fake.set_available(true);
        assert!(monitor.poll().1.is_empty());
        fake.update_printer("P", |p| p.reasons.clear());
        assert!(matches!(&monitor.poll().1[..], [Event::PrinterBackToNormal { .. }]));
    }
}
