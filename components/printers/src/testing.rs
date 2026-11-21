//! In-memory [`PrintBackend`] for tests of this crate, the UI and the dock.
//! Mirrors the CUPS semantics the UI relies on and records every call.
//!
//! ```
//! use tessel_printers::testing::FakeBackend;
//! use tessel_printers::backend::{PrintBackend, PrintError, JobState};
//! let fake = FakeBackend::new();
//! fake.add_printer_named("Office");
//! let id = fake.add_job("Office", "report.pdf", "alice", JobState::Pending);
//! fake.fail("cancel_job", PrintError::NotAuthorized);
//! assert_eq!(fake.cancel_job(id), Err(PrintError::NotAuthorized));
//! assert_eq!(fake.calls(), vec![format!("cancel_job {id}")]);
//! ```

use crate::backend::*;
use crate::options::PrinterOptions;
use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard};

#[derive(Clone, Debug, Default)]
pub struct FakeState {
    pub available: bool,
    pub printers: Vec<Printer>,
    /// Every job ever created (active and finished), in id order.
    pub jobs: Vec<Job>,
    pub devices: Vec<Device>,
    pub drivers: Vec<Driver>,
    pub options: HashMap<String, PrinterOptions>,
    /// `call name` → error returned every time until [`FakeBackend::clear_failures`].
    pub failures: HashMap<String, PrintError>,
    /// `call name` → error returned once.
    pub failures_once: HashMap<String, PrintError>,
    /// Calls in order (`"pause_printer Office"`, `"cancel_job 3"`, …).
    pub calls: Vec<String>,
    /// The user `jobs(_, true)` filters for and test pages belong to.
    pub user: String,
    pub next_job_id: i32,
    /// Fake clock (unix seconds) used for job timestamps; advanced by 1 per job change.
    pub now: i64,
}

pub struct FakeBackend {
    state: Mutex<FakeState>,
}

impl Default for FakeBackend {
    fn default() -> Self { Self::new() }
}

impl FakeBackend {
    /// Available server, no printers, user = the login name.
    pub fn new() -> Self {
        Self::with_user(&login_name())
    }

    pub fn with_user(user: &str) -> Self {
        Self { state: Mutex::new(FakeState { available: true, user: user.into(), next_job_id: 1, now: 1_700_000_000,
                                             ..Default::default() }) }
    }

    /// Direct access for arbitrary setup / assertions.
    pub fn state(&self) -> MutexGuard<'_, FakeState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn calls(&self) -> Vec<String> { self.state().calls.clone() }
    pub fn clear_calls(&self) { self.state().calls.clear() }
    pub fn set_available(&self, available: bool) { self.state().available = available }

    /// Make `call` (method name, e.g. `"pause_printer"`) fail until cleared.
    pub fn fail(&self, call: &str, error: PrintError) { self.state().failures.insert(call.into(), error); }
    pub fn fail_once(&self, call: &str, error: PrintError) { self.state().failures_once.insert(call.into(), error); }
    pub fn clear_failures(&self) {
        let mut state = self.state();
        state.failures.clear();
        state.failures_once.clear();
    }

    pub fn add_printer_named(&self, name: &str) {
        self.state().printers.push(Printer::named(name));
    }

    pub fn insert_printer(&self, printer: Printer) {
        self.state().printers.push(printer);
    }

    /// Change one printer in place (state, reasons, supplies, …).
    pub fn update_printer(&self, name: &str, change: impl FnOnce(&mut Printer)) {
        if let Some(printer) = self.state().printers.iter_mut().find(|p| p.name == name) {
            change(printer);
        }
    }

    pub fn add_job(&self, printer: &str, title: &str, user: &str, state: JobState) -> i32 {
        let mut guard = self.state();
        let id = guard.next_job_id;
        guard.next_job_id += 1;
        guard.now += 1;
        let now = guard.now;
        guard.jobs.push(Job { id, printer: printer.into(), title: title.into(), user: user.into(), state,
                              state_reasons: Vec::new(), size_kb: 1, pages_completed: None, created: now,
                              completed: (!state.is_active()).then_some(now) });
        id
    }

    /// Finish a job as the printer would (`Completed`, `Aborted`, …) with optional reasons.
    pub fn finish_job(&self, id: i32, state: JobState, reasons: &[&str]) {
        let mut guard = self.state();
        guard.now += 1;
        let now = guard.now;
        if let Some(job) = guard.jobs.iter_mut().find(|j| j.id == id) {
            job.state = state;
            job.state_reasons = reasons.iter().map(|r| r.to_string()).collect();
            job.completed = (!state.is_active()).then_some(now);
        }
    }

    pub fn set_job_state(&self, id: i32, state: JobState) {
        if let Some(job) = self.state().jobs.iter_mut().find(|j| j.id == id) {
            job.state = state;
        }
    }

    pub fn set_devices(&self, devices: Vec<Device>) { self.state().devices = devices }
    pub fn set_drivers(&self, drivers: Vec<Driver>) { self.state().drivers = drivers }
    pub fn set_options(&self, printer: &str, options: PrinterOptions) { self.state().options.insert(printer.into(), options); }

    /// Record the call, apply scripted failures and the "server down" rule.
    fn enter(&self, call: &str, args: &str) -> Result<MutexGuard<'_, FakeState>, PrintError> {
        let mut state = self.state();
        state.calls.push(if args.is_empty() { call.to_owned() } else { format!("{call} {args}") });
        if let Some(error) = state.failures_once.remove(call) {
            return Err(error);
        }
        if let Some(error) = state.failures.get(call) {
            return Err(error.clone());
        }
        if !state.available {
            return Err(PrintError::ServerUnavailable);
        }
        Ok(state)
    }
}

fn printer_mut<'a>(state: &'a mut FakeState, name: &str) -> Result<&'a mut Printer, PrintError> {
    state.printers.iter_mut().find(|p| p.name == name).ok_or(PrintError::NotFound)
}

fn job_mut(state: &mut FakeState, id: i32) -> Result<&mut Job, PrintError> {
    state.jobs.iter_mut().find(|j| j.id == id).ok_or(PrintError::NotFound)
}

fn not_possible(text: &str) -> PrintError { PrintError::NotPossible(text.into()) }

impl PrintBackend for FakeBackend {
    fn server_available(&self) -> bool {
        let mut state = self.state();
        state.calls.push("server_available".into());
        state.available
    }

    fn printers(&self) -> Result<Vec<Printer>, PrintError> {
        let state = self.enter("printers", "")?;
        Ok(state.printers.iter().map(|printer| {
            let mut printer = printer.clone();
            printer.queued_jobs = state.jobs.iter().filter(|j| j.printer == printer.name && j.state.is_active()).count() as u32;
            printer
        }).collect())
    }

    fn jobs(&self, which: WhichJobs, only_mine: bool) -> Result<Vec<Job>, PrintError> {
        let state = self.enter("jobs", &format!("{} {only_mine}", which.keyword()))?;
        Ok(state.jobs.iter().filter(|job| match which {
            WhichJobs::Active => job.state.is_active(),
            WhichJobs::Completed => !job.state.is_active(),
            WhichJobs::All => true,
        }).filter(|job| !only_mine || job.user == state.user).cloned().collect())
    }

    fn cancel_job(&self, id: i32) -> Result<(), PrintError> {
        let mut state = self.enter("cancel_job", &id.to_string())?;
        state.now += 1;
        let now = state.now;
        let job = job_mut(&mut state, id)?;
        if !job.state.is_active() {
            return Err(not_possible("job is already finished"));
        }
        job.state = JobState::Canceled;
        job.state_reasons = vec!["job-canceled-by-user".into()];
        job.completed = Some(now);
        Ok(())
    }

    fn hold_job(&self, id: i32) -> Result<(), PrintError> {
        let mut state = self.enter("hold_job", &id.to_string())?;
        let job = job_mut(&mut state, id)?;
        match job.state {
            JobState::Pending | JobState::Held => {
                job.state = JobState::Held;
                Ok(())
            }
            _ => Err(not_possible("job cannot be held")),
        }
    }

    fn release_job(&self, id: i32) -> Result<(), PrintError> {
        let mut state = self.enter("release_job", &id.to_string())?;
        let job = job_mut(&mut state, id)?;
        if job.state != JobState::Held {
            return Err(not_possible("job is not held"));
        }
        job.state = JobState::Pending;
        Ok(())
    }

    fn restart_job(&self, id: i32) -> Result<(), PrintError> {
        let mut state = self.enter("restart_job", &id.to_string())?;
        let job = job_mut(&mut state, id)?;
        if job.state.is_active() {
            return Err(not_possible("job is not finished"));
        }
        job.state = JobState::Pending;
        job.state_reasons.clear();
        job.completed = None;
        Ok(())
    }

    fn move_job(&self, id: i32, printer: &str) -> Result<(), PrintError> {
        let mut state = self.enter("move_job", &format!("{id} {printer}"))?;
        printer_mut(&mut state, printer)?;
        let job = job_mut(&mut state, id)?;
        if !job.state.is_active() {
            return Err(not_possible("job is already finished"));
        }
        job.printer = printer.into();
        Ok(())
    }

    fn cancel_all_jobs(&self, printer: &str) -> Result<(), PrintError> {
        let mut state = self.enter("cancel_all_jobs", printer)?;
        printer_mut(&mut state, printer)?;
        state.now += 1;
        let now = state.now;
        for job in state.jobs.iter_mut().filter(|j| j.printer == printer && j.state.is_active()) {
            job.state = JobState::Canceled;
            job.completed = Some(now);
        }
        Ok(())
    }

    fn pause_printer(&self, name: &str) -> Result<(), PrintError> {
        let mut state = self.enter("pause_printer", name)?;
        let printer = printer_mut(&mut state, name)?;
        printer.state = PrinterState::Stopped;
        if !printer.reasons.iter().any(|r| r == "paused") {
            printer.reasons.push("paused".into());
        }
        Ok(())
    }

    fn resume_printer(&self, name: &str) -> Result<(), PrintError> {
        let mut state = self.enter("resume_printer", name)?;
        let printer = printer_mut(&mut state, name)?;
        printer.state = PrinterState::Idle;
        printer.reasons.retain(|r| r != "paused");
        Ok(())
    }

    fn set_accepting(&self, name: &str, accepting: bool) -> Result<(), PrintError> {
        let mut state = self.enter("set_accepting", &format!("{name} {accepting}"))?;
        printer_mut(&mut state, name)?.accepting = accepting;
        Ok(())
    }

    fn set_default(&self, name: &str) -> Result<(), PrintError> {
        let mut state = self.enter("set_default", name)?;
        printer_mut(&mut state, name)?;
        for printer in &mut state.printers {
            printer.is_default = printer.name == name;
        }
        Ok(())
    }

    fn set_shared(&self, name: &str, shared: bool) -> Result<(), PrintError> {
        let mut state = self.enter("set_shared", &format!("{name} {shared}"))?;
        printer_mut(&mut state, name)?.shared = shared;
        Ok(())
    }

    fn set_details(&self, name: &str, description: &str, location: &str) -> Result<(), PrintError> {
        let mut state = self.enter("set_details", &format!("{name} {description:?} {location:?}"))?;
        let printer = printer_mut(&mut state, name)?;
        printer.description = description.into();
        printer.location = location.into();
        Ok(())
    }

    fn delete_printer(&self, name: &str) -> Result<(), PrintError> {
        let mut state = self.enter("delete_printer", name)?;
        printer_mut(&mut state, name)?;
        state.printers.retain(|p| p.name != name);
        // CUPS cancels (and forgets) the queue's jobs with it.
        state.jobs.retain(|j| j.printer != name);
        state.options.remove(name);
        Ok(())
    }

    fn add_printer(&self, request: &AddPrinter) -> Result<(), PrintError> {
        let mut state = self.enter("add_printer", &request.name)?;
        validate_add(request)?;
        let make_model = match &request.driver {
            DriverChoice::Everywhere => "IPP Everywhere".to_owned(),
            DriverChoice::Raw => "Local Raw Printer".to_owned(),
            DriverChoice::Ppd(ppd) => state.drivers.iter().find(|d| d.ppd_name == *ppd).map(|d| d.make_model.clone())
                .unwrap_or_else(|| ppd.clone()),
        };
        // Add-Modify semantics: an existing queue with that name is modified.
        let index = state.printers.iter().position(|p| p.name.eq_ignore_ascii_case(&request.name));
        let mut printer = index.map(|i| state.printers[i].clone()).unwrap_or_else(|| Printer::named(&request.name));
        printer.device_uri = request.device_uri.clone();
        printer.make_model = make_model;
        printer.description = request.description.clone();
        printer.location = request.location.clone();
        printer.shared = request.shared;
        printer.accepting = true;
        printer.state = PrinterState::Idle;
        match index {
            Some(i) => state.printers[i] = printer,
            None => state.printers.push(printer),
        }
        Ok(())
    }

    fn devices(&self) -> Result<Vec<Device>, PrintError> {
        let state = self.enter("devices", "")?;
        Ok(sort_and_dedup_devices(state.devices.clone()))
    }

    fn drivers(&self, filter: &str) -> Result<Vec<Driver>, PrintError> {
        let state = self.enter("drivers", filter)?;
        let make = crate::cups::driver_make(filter).map(|m| m.to_lowercase());
        let mut drivers: Vec<Driver> = state.drivers.iter().filter(|d| match &make {
            None => true,
            Some(make) => d.make.to_lowercase() == *make || d.make_model.to_lowercase().starts_with(make.as_str()),
        }).cloned().collect();
        crate::cups::rank_drivers(filter, &mut drivers);
        Ok(drivers)
    }

    fn options(&self, name: &str) -> Result<PrinterOptions, PrintError> {
        let mut state = self.enter("options", name)?;
        printer_mut(&mut state, name)?;
        Ok(state.options.get(name).cloned().unwrap_or_default())
    }

    fn set_default_options(&self, name: &str, values: &[(String, String)]) -> Result<(), PrintError> {
        let args: Vec<String> = values.iter().map(|(k, v)| format!("{k}={v}")).collect();
        let mut state = self.enter("set_default_options", &format!("{name} {}", args.join(" ")))?;
        printer_mut(&mut state, name)?;
        for (option, value) in values {
            if !valid_option_name(option) || crate::options::encode_default(option, value).is_none() {
                return Err(PrintError::Invalid(format!("{option} cannot be set as a default.")));
            }
        }
        let options = state.options.entry(name.into()).or_default();
        for (option, value) in values {
            if let Some(choice) = options.get_mut(option) {
                choice.default = Some(value.clone());
            }
        }
        Ok(())
    }

    fn print_test_page(&self, name: &str) -> Result<i32, PrintError> {
        let mut state = self.enter("print_test_page", name)?;
        let accepting = printer_mut(&mut state, name)?.accepting;
        if !accepting {
            return Err(not_possible("printer is not accepting jobs"));
        }
        let user = state.user.clone();
        drop(state);
        Ok(self.add_job(name, "Test Page", &user, JobState::Pending))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake() -> FakeBackend {
        let fake = FakeBackend::with_user("alice");
        fake.add_printer_named("A");
        fake.add_printer_named("B");
        fake
    }

    #[test]
    fn job_lifecycle_semantics() {
        let fake = fake();
        let mine = fake.add_job("A", "doc", "alice", JobState::Pending);
        let other = fake.add_job("A", "theirs", "bob", JobState::Pending);
        assert_eq!(fake.printers().unwrap()[0].queued_jobs, 2);
        assert_eq!(fake.jobs(WhichJobs::Active, true).unwrap().len(), 1);
        assert_eq!(fake.jobs(WhichJobs::Active, false).unwrap().len(), 2);
        fake.hold_job(mine).unwrap();
        assert_eq!(fake.jobs(WhichJobs::Active, true).unwrap()[0].state, JobState::Held);
        assert!(matches!(fake.release_job(other), Err(PrintError::NotPossible(_))));
        fake.release_job(mine).unwrap();
        fake.move_job(mine, "B").unwrap();
        assert_eq!(fake.jobs(WhichJobs::Active, true).unwrap()[0].printer, "B");
        assert_eq!(fake.move_job(mine, "Nope"), Err(PrintError::NotFound));
        fake.cancel_job(mine).unwrap();
        assert!(fake.jobs(WhichJobs::Active, true).unwrap().is_empty());
        let done = fake.jobs(WhichJobs::Completed, true).unwrap();
        assert_eq!((done.len(), done[0].state), (1, JobState::Canceled));
        assert!(done[0].completed.is_some());
        assert!(matches!(fake.cancel_job(mine), Err(PrintError::NotPossible(_))));
        assert_eq!(fake.cancel_job(999), Err(PrintError::NotFound));
        fake.restart_job(mine).unwrap();
        assert_eq!(fake.jobs(WhichJobs::Active, true).unwrap()[0].state, JobState::Pending);
        fake.cancel_all_jobs("A").unwrap();
        assert_eq!(fake.jobs(WhichJobs::Active, false).unwrap().iter().map(|j| j.id).collect::<Vec<_>>(), vec![mine]);
        assert_eq!(fake.jobs(WhichJobs::All, false).unwrap().len(), 2);
    }

    #[test]
    fn printer_semantics() {
        let fake = fake();
        fake.pause_printer("A").unwrap();
        let a = &fake.printers().unwrap()[0];
        assert_eq!((a.state, a.reasons.clone()), (PrinterState::Stopped, vec!["paused".to_string()]));
        fake.resume_printer("A").unwrap();
        assert_eq!(fake.printers().unwrap()[0].state, PrinterState::Idle);
        fake.set_default("A").unwrap();
        fake.set_default("B").unwrap();
        let defaults: Vec<bool> = fake.printers().unwrap().iter().map(|p| p.is_default).collect();
        assert_eq!(defaults, vec![false, true]);
        fake.set_accepting("A", false).unwrap();
        assert!(matches!(fake.print_test_page("A"), Err(PrintError::NotPossible(_))));
        fake.set_accepting("A", true).unwrap();
        let id = fake.print_test_page("A").unwrap();
        assert_eq!(fake.jobs(WhichJobs::Active, true).unwrap()[0].id, id);
        fake.set_shared("A", true).unwrap();
        fake.set_details("A", "Office", "Hall").unwrap();
        let a = fake.printers().unwrap()[0].clone();
        assert!(a.shared);
        assert_eq!((a.description.as_str(), a.location.as_str()), ("Office", "Hall"));
        fake.delete_printer("A").unwrap();
        assert_eq!(fake.printers().unwrap().len(), 1);
        assert!(fake.jobs(WhichJobs::All, false).unwrap().is_empty(), "jobs go with the queue");
        assert_eq!(fake.pause_printer("A"), Err(PrintError::NotFound));
        let request = AddPrinter { name: "C".into(), device_uri: "file:/dev/null".into(), driver: DriverChoice::Raw,
                                   description: "Cee".into(), location: String::new(), shared: false };
        fake.add_printer(&request).unwrap();
        fake.add_printer(&request).unwrap();
        assert_eq!(fake.printers().unwrap().iter().filter(|p| p.name == "C").count(), 1);
        let bad = AddPrinter { name: "bad name".into(), ..request };
        assert!(matches!(fake.add_printer(&bad), Err(PrintError::Invalid(_))));
    }

    #[test]
    fn failures_calls_and_availability() {
        let fake = fake();
        fake.fail_once("pause_printer", PrintError::NotAuthorized);
        assert_eq!(fake.pause_printer("A"), Err(PrintError::NotAuthorized));
        assert_eq!(fake.pause_printer("A"), Ok(()));
        fake.fail("printers", PrintError::Other("x".into()));
        assert!(fake.printers().is_err());
        assert!(fake.printers().is_err());
        fake.clear_failures();
        assert!(fake.printers().is_ok());
        fake.set_available(false);
        assert!(!fake.server_available());
        assert_eq!(fake.printers(), Err(PrintError::ServerUnavailable));
        assert_eq!(fake.calls(), vec!["pause_printer A", "pause_printer A", "printers", "printers", "printers",
                                      "server_available", "printers"]);
    }

    #[test]
    fn options_and_drivers() {
        let fake = fake();
        let mut options = PrinterOptions::default();
        options.sides.supported = vec!["one-sided".into(), "two-sided-long-edge".into()];
        options.sides.default = Some("one-sided".into());
        fake.set_options("A", options);
        fake.set_default_options("A", &[("sides".into(), "two-sided-long-edge".into())]).unwrap();
        assert_eq!(fake.options("A").unwrap().sides.default.as_deref(), Some("two-sided-long-edge"));
        assert!(fake.set_default_options("A", &[("print-quality".into(), "ultra".into())]).is_err());
        assert_eq!(fake.options("Z"), Err(PrintError::NotFound));
        let driver = |make: &str, model: &str| Driver { ppd_name: format!("{model}.ppd"), make: make.into(), make_model: model.into(),
                                                        language: "en".into(), device_id: String::new() };
        fake.set_drivers(vec![driver("HP", "HP DeskJet"), driver("HP", "HP LaserJet 4"), driver("Epson", "Epson Stylus")]);
        assert_eq!(fake.drivers("").unwrap().len(), 3);
        let hp = fake.drivers("HP LaserJet 4").unwrap();
        assert_eq!(hp.iter().map(|d| d.make_model.as_str()).collect::<Vec<_>>(), vec!["HP LaserJet 4", "HP DeskJet"]);
    }
}
