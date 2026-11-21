//! `tessel-printers-status`: the dock's printer status as JSON lines.
//!
//! `{"text": "", "tooltip": "…", "class": [...], "visible": bool, "jobs": N, "printers": N}`
//! printed (deduplicated, flushed) whenever it changes; polling every 5 s, every
//! 2 s while jobs are active. The loop is [`StatusLoop`], driven by injectable
//! output / sleep functions so it is tested without a terminal or a clock.

use crate::backend::PrintBackend;
use crate::monitor::{Event, Monitor, Snapshot};
use crate::notify::{notification_for, Notifier};
use crate::settings::{self, Settings, TrayIcon};
use serde_json::{Map, Value};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tessel_core::tr;

pub const IDLE_INTERVAL: Duration = Duration::from_secs(5);
pub const ACTIVE_INTERVAL: Duration = Duration::from_secs(2);

/// The status object (key order is the wire order).
pub fn status_value(snapshot: &Snapshot, settings: &Settings) -> Value {
    let jobs = snapshot.active_jobs.len();
    let attention = snapshot.attention();
    let mut classes: Vec<Value> = Vec::new();
    let mut lines: Vec<String> = Vec::new();
    if !snapshot.available {
        classes.push("offline".into());
        lines.push(tr!("Printers: the printing service is not running"));
    } else {
        if jobs > 0 {
            classes.push("printing".into());
            lines.push(if jobs == 1 { tr!("Printing 1 document") } else { tr!("Printing {count} documents", count = jobs) });
        }
        if !attention.is_empty() {
            classes.push("attention".into());
            for (printer, attention) in &attention {
                lines.push(tr!("{printer}: {reason}", printer = printer.display_name(), reason = attention.text.as_str()));
            }
        }
        if lines.is_empty() {
            lines.push(tr!("Printers"));
        }
    }
    let busy = snapshot.available && (jobs > 0 || !attention.is_empty());
    let visible = match settings.tray_icon {
        TrayIcon::Always => true,
        TrayIcon::Never => false,
        TrayIcon::Auto => busy,
    };
    let mut map = Map::new();
    map.insert("text".into(), "".into());
    map.insert("tooltip".into(), lines.join("\n").into());
    map.insert("class".into(), Value::Array(classes));
    map.insert("visible".into(), visible.into());
    map.insert("jobs".into(), jobs.into());
    map.insert("printers".into(), snapshot.printers.len().into());
    Value::Object(map)
}

/// `json.dumps(status_value(..))` (one line, ASCII-escaped like the other Tessel streams).
pub fn status_line(snapshot: &Snapshot, settings: &Settings) -> String {
    tessel_core::pyfmt::json_dumps(&status_value(snapshot, settings), &tessel_core::pyfmt::JsonStyle::DEFAULT)
}

pub fn interval(snapshot: &Snapshot) -> Duration {
    if snapshot.active_jobs.is_empty() { IDLE_INTERVAL } else { ACTIVE_INTERVAL }
}

/// Result of one [`StatusLoop::step`].
#[derive(Clone, Debug, PartialEq)]
pub struct Step {
    /// The line to print, when it differs from the previous one.
    pub line: Option<String>,
    pub events: Vec<Event>,
    pub next: Duration,
}

pub struct StatusLoop {
    monitor: Monitor,
    notifier: Box<dyn Notifier>,
    settings_path: PathBuf,
    last_line: Option<String>,
}

impl StatusLoop {
    pub fn new(backend: Arc<dyn PrintBackend>, notifier: Box<dyn Notifier>) -> Self {
        Self::with(Monitor::new(backend), notifier, settings::settings_path())
    }

    pub fn with(monitor: Monitor, notifier: Box<dyn Notifier>, settings_path: PathBuf) -> Self {
        Self { monitor, notifier, settings_path, last_line: None }
    }

    /// Poll once, notify (per the settings, re-read every poll), compute the line.
    pub fn step(&mut self) -> Step {
        let settings = settings::load_from(&self.settings_path);
        let (snapshot, events) = self.monitor.poll();
        for event in &events {
            if let Some((summary, body)) = notification_for(event, &settings) {
                self.notifier.notify(&summary, &body);
            }
        }
        let line = status_line(&snapshot, &settings);
        let changed = self.last_line.as_deref() != Some(line.as_str());
        if changed {
            self.last_line = Some(line.clone());
        }
        Step { line: changed.then_some(line), events, next: interval(&snapshot) }
    }

    /// Loop until `emit` fails (stdout closed) or `sleep` returns false.
    /// Returns the process exit code (0).
    pub fn run(&mut self, emit: &mut dyn FnMut(&str) -> bool, sleep: &mut dyn FnMut(Duration) -> bool) -> i32 {
        loop {
            let step = self.step();
            if let Some(line) = &step.line {
                if !emit(line) {
                    return 0;
                }
            }
            if !sleep(step.next) {
                return 0;
            }
        }
    }
}

/// CLI of the binary (`--watch` is the default and accepted for symmetry with
/// `tessel-weather-status --watch`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Watch,
    Once,
    Help,
}

pub const USAGE: &str = "usage: tessel-printers-status [--watch | --once]\n\n\
Print the printer status for Tessel Dock as JSON lines.\n\n\
options:\n  -h, --help  show this help message and exit\n  --watch     keep running and print a line whenever the status changes (default)\n  --once      print the current status once and exit\n";

pub fn parse_args(args: &[String]) -> Result<Mode, String> {
    let mut mode = Mode::Watch;
    for arg in args {
        mode = match arg.as_str() {
            "--watch" => Mode::Watch,
            "--once" => Mode::Once,
            "-h" | "--help" => return Ok(Mode::Help),
            other => return Err(format!("tessel-printers-status: error: unrecognized arguments: {other}")),
        };
    }
    Ok(mode)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::{JobState, PrinterState};
    use crate::notify::RecordingNotifier;
    use crate::testing::FakeBackend;

    fn settings(tray: TrayIcon) -> Settings { Settings { tray_icon: tray, ..Settings::default() } }

    #[test]
    fn idle_printing_attention_offline_lines() {
        let fake = FakeBackend::with_user("me");
        fake.add_printer_named("HP_LaserJet");
        fake.add_printer_named("Other");
        let snapshot = crate::monitor::snapshot(&fake, None);
        assert_eq!(status_line(&snapshot, &Settings::default()),
                   r#"{"text": "", "tooltip": "Printers", "class": [], "visible": false, "jobs": 0, "printers": 2}"#);
        assert_eq!(status_value(&snapshot, &settings(TrayIcon::Always))["visible"], true);
        fake.add_job("HP_LaserJet", "a", "me", JobState::Processing);
        fake.add_job("HP_LaserJet", "b", "bob", JobState::Pending);
        let snapshot = crate::monitor::snapshot(&fake, None);
        assert_eq!(status_line(&snapshot, &Settings::default()),
                   r#"{"text": "", "tooltip": "Printing 2 documents", "class": ["printing"], "visible": true, "jobs": 2, "printers": 2}"#);
        assert_eq!(status_value(&snapshot, &settings(TrayIcon::Never))["visible"], false);
        fake.update_printer("HP_LaserJet", |p| { p.reasons = vec!["media-empty-error".into()]; p.state = PrinterState::Stopped; });
        let snapshot = crate::monitor::snapshot(&fake, None);
        assert_eq!(status_line(&snapshot, &Settings::default()),
                   r#"{"text": "", "tooltip": "Printing 2 documents\nHP_LaserJet: Out of paper", "class": ["printing", "attention"], "visible": true, "jobs": 2, "printers": 2}"#);
        fake.state().jobs.clear();
        let snapshot = crate::monitor::snapshot(&fake, None);
        assert_eq!(status_value(&snapshot, &Settings::default())["class"], serde_json::json!(["attention"]));
        assert_eq!(status_value(&snapshot, &Settings::default())["visible"], true);
        fake.add_job("Other", "c", "me", JobState::Pending);
        let one = crate::monitor::snapshot(&fake, None);
        assert!(status_value(&one, &Settings::default())["tooltip"].as_str().unwrap().starts_with("Printing 1 document\n"));
        fake.set_available(false);
        let down = crate::monitor::snapshot(&fake, None);
        assert_eq!(status_line(&down, &Settings::default()),
                   r#"{"text": "", "tooltip": "Printers: the printing service is not running", "class": ["offline"], "visible": false, "jobs": 0, "printers": 0}"#);
        assert_eq!(status_value(&down, &settings(TrayIcon::Always))["visible"], true);
        assert_eq!(interval(&down), IDLE_INTERVAL);
        assert_eq!(interval(&one), ACTIVE_INTERVAL);
    }

    struct SharedRecorder(Arc<RecordingNotifier>);
    impl Notifier for SharedRecorder {
        fn notify(&self, summary: &str, body: &str) { self.0.notify(summary, body) }
    }

    #[test]
    fn loop_dedups_lines_notifies_and_survives_server_restarts() {
        let base = std::env::temp_dir().join(format!("tessel-printers-status-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let path = base.join("settings.json");
        let fake = Arc::new(FakeBackend::with_user("me"));
        fake.add_printer_named("P");
        let recorder = Arc::new(RecordingNotifier::default());
        let mut status = StatusLoop::with(Monitor::with_user(fake.clone(), "me"), Box::new(SharedRecorder(recorder.clone())), path.clone());
        let first = status.step();
        assert!(first.line.is_some());
        assert_eq!(first.next, IDLE_INTERVAL);
        assert_eq!(status.step().line, None, "unchanged status is not printed again");
        let id = fake.add_job("P", "report", "me", JobState::Processing);
        let step = status.step();
        assert!(step.line.unwrap().contains("\"jobs\": 1"));
        assert_eq!(step.next, ACTIVE_INTERVAL);
        fake.finish_job(id, JobState::Completed, &[]);
        status.step();
        assert_eq!(recorder.sent(), vec![("Document printed".to_string(), "“report” was printed on P.".to_string())]);
        // Settings are re-read every poll: finished notifications off, tray always.
        settings::save_to(&path, &Settings { tray_icon: TrayIcon::Always, notify_finished: false, notify_problems: true }).unwrap();
        let id = fake.add_job("P", "second", "me", JobState::Processing);
        assert!(status.step().line.unwrap().contains("\"visible\": true"));
        fake.finish_job(id, JobState::Completed, &[]);
        status.step();
        assert_eq!(recorder.sent().len(), 1);
        // cupsd goes away and comes back: the loop keeps going and reports both.
        fake.set_available(false);
        assert!(status.step().line.unwrap().contains("offline"));
        fake.set_available(true);
        assert!(!status.step().line.unwrap().contains("offline"));

        // run(): stops when output fails, sleeps with the computed interval.
        fake.set_available(false);
        let mut emitted = 0;
        let code = status.run(&mut |_| { emitted += 1; false }, &mut |_| true);
        assert_eq!((code, emitted), (0, 1));
        fake.set_available(true);
        let mut sleeps = Vec::new();
        status.run(&mut |_| true, &mut |d| { sleeps.push(d); sleeps.len() < 3 });
        assert_eq!(sleeps, vec![IDLE_INTERVAL; 3]);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn cli_flags() {
        let args = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(parse_args(&args(&[])), Ok(Mode::Watch));
        assert_eq!(parse_args(&args(&["--watch"])), Ok(Mode::Watch));
        assert_eq!(parse_args(&args(&["--once"])), Ok(Mode::Once));
        assert_eq!(parse_args(&args(&["--help"])), Ok(Mode::Help));
        assert!(parse_args(&args(&["--bogus"])).is_err());
    }
}
