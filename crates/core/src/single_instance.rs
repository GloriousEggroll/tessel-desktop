//! Single-instance conventions shared by the GApplication-based components.
//!
//! Every component is a unique `GApplication` with `HANDLES_COMMAND_LINE`: a
//! second launch forwards its argv to the primary over D-Bus and exits. Status
//! queries and stale tray clicks pass `launcher = true` (G_APPLICATION_IS_LAUNCHER)
//! so they never become a new primary/daemon; only the explicit `--background`
//! start may own the name.
//!
//! Components that run as a systemd user unit (`tessel-<name>.service`, whose
//! `ExecStart` passes `--background`) use [`resident_start`] first, so the unit
//! is always the one resident instance:
//! - a UI invocation (a dock click's `--popup`, `--settings`, …) while the
//!   service is down asks systemd to start the unit (`StartUnit` on the user
//!   bus), waits a bounded time for the bus name and then only forwards; it
//!   never becomes the primary itself;
//! - the unit's own `--background` process, finding the name held by an
//!   instance outside the unit (started before this rule, or by hand), stops
//!   that instance (SIGTERM, its orderly shutdown) and takes over.
//!
//! Fallback without systemd (no `org.freedesktop.systemd1` on the session bus:
//! tests on a private bus, other sessions) or when the unit is not installed or
//! is masked: the old behaviour, the first process becomes the primary.

use gio::ApplicationFlags;
use std::time::Duration;

/// `HANDLES_COMMAND_LINE`, plus `IS_LAUNCHER` when this process must not become primary.
pub fn application_flags(launcher: bool) -> ApplicationFlags {
    let mut flags = ApplicationFlags::HANDLES_COMMAND_LINE;
    if launcher {
        flags |= ApplicationFlags::IS_LAUNCHER;
    }
    flags
}

/// The object path GApplication exports for an id (`org.foo.Bar-x` → `/org/foo/Bar_x`).
pub fn object_path(application_id: &str) -> String {
    format!("/{}", application_id.replace('.', "/").replace('-', "_"))
}

/// Whether some process currently owns `name` on the session bus (bounded, no auto-start).
pub fn name_has_owner(connection: &gio::DBusConnection, name: &str) -> bool {
    connection
        .call_sync(Some("org.freedesktop.DBus"), "/org/freedesktop/DBus", "org.freedesktop.DBus", "NameHasOwner",
                   Some(&(name,).into()), Some(glib::VariantTy::new("(b)").unwrap()),
                   gio::DBusCallFlags::NO_AUTO_START, 500, None::<&gio::Cancellable>)
        .ok()
        .and_then(|reply| reply.get::<(bool,)>())
        .is_some_and(|(owned,)| owned)
}

pub const SYSTEMD_NAME: &str = "org.freedesktop.systemd1";
const SYSTEMD_PATH: &str = "/org/freedesktop/systemd1";
const SYSTEMD_MANAGER: &str = "org.freedesktop.systemd1.Manager";
/// How long a UI invocation waits for the started unit's bus name.
pub const UNIT_START_TIMEOUT: Duration = Duration::from_secs(10);
/// How long the unit waits for a stray instance to finish its orderly shutdown
/// (below the units' `TimeoutStopSec=60`).
pub const HANDOVER_TIMEOUT: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(50);

/// What a process of a component with a resident unit does before registering.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Start {
    /// The unit's instance runs: forward the command line to it (IS_LAUNCHER).
    Forward,
    /// Register as usual (become the primary if the name is free).
    Register,
    /// The unit did not come up, or a stray instance did not stop: print this, exit 1.
    Failed(String),
}

impl Start {
    /// `true` when the process must not become the primary ([`application_flags`]).
    pub fn launcher(&self) -> bool {
        *self == Start::Forward
    }
}

/// Why `StartUnit` failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StartError {
    /// No such unit, or it is masked: run without it (fallback).
    Unavailable,
    Other(String),
}

/// The bus and systemd calls [`decide`] needs (faked in tests).
pub trait UnitBus {
    fn has_owner(&self, name: &str) -> bool;
    fn owner_pid(&self, name: &str) -> Option<u32>;
    /// The object path of the unit `pid` belongs to (`GetUnitByPID`); `None` without systemd.
    fn unit_of_pid(&self, pid: u32) -> Option<String>;
    fn start_unit(&self, unit: &str) -> Result<(), StartError>;
    fn terminate(&self, pid: u32);
    fn sleep(&self, duration: Duration);
}

/// systemd's object path for a unit name (`tessel-x.service` → `…/unit/tessel_2dx_2eservice`).
pub fn unit_path(unit: &str) -> String {
    let mut path = String::from("/org/freedesktop/systemd1/unit/");
    for byte in unit.bytes() {
        if byte.is_ascii_alphanumeric() {
            path.push(byte as char);
        } else {
            path.push_str(&format!("_{byte:02x}"));
        }
    }
    path
}

fn wait(bus: &dyn UnitBus, timeout: Duration, mut done: impl FnMut() -> bool) -> bool {
    let mut waited = Duration::ZERO;
    loop {
        if done() {
            return true;
        }
        if waited >= timeout {
            return false;
        }
        bus.sleep(POLL);
        waited += POLL;
    }
}

/// The decision for `bus_name` served by `unit`; `background` = the unit's own
/// `--background` start, otherwise a UI invocation (status probes stay plain
/// launchers and do not call this). `own_pid` is this process.
pub fn decide(bus: &dyn UnitBus, bus_name: &str, unit: &str, background: bool, own_pid: u32,
              start_timeout: Duration, handover_timeout: Duration) -> Start {
    let path = unit_path(unit);
    if background {
        if !bus.has_owner(bus_name) || bus.unit_of_pid(own_pid).as_deref() != Some(path.as_str()) {
            return Start::Register;
        }
        let Some(owner) = bus.owner_pid(bus_name).filter(|pid| *pid != own_pid) else { return Start::Register };
        if bus.unit_of_pid(owner).as_deref() == Some(path.as_str()) {
            return Start::Register;
        }
        // An instance outside the unit (a dock click while the service was down):
        // stop it so the unit owns auto-dimming, the tray state and `systemctl stop`.
        eprintln!("{unit}: taking over from the instance outside the unit (pid {owner})");
        bus.terminate(owner);
        if wait(bus, handover_timeout, || !bus.has_owner(bus_name)) {
            return Start::Register;
        }
        return Start::Failed(format!("{unit}: the instance outside the unit (pid {owner}) did not stop"));
    }
    if bus.has_owner(bus_name) {
        return Start::Forward;
    }
    if !bus.has_owner(SYSTEMD_NAME) {
        return Start::Register;
    }
    match bus.start_unit(unit) {
        Ok(()) => {}
        Err(StartError::Unavailable) => return Start::Register,
        Err(StartError::Other(message)) => return Start::Failed(format!("Could not start {unit}: {message}")),
    }
    if wait(bus, start_timeout, || bus.has_owner(bus_name)) {
        Start::Forward
    } else {
        Start::Failed(format!("{unit} did not start in time"))
    }
}

/// [`UnitBus`] over a real bus connection.
pub struct GioUnitBus(pub gio::DBusConnection);

impl GioUnitBus {
    fn call(&self, destination: &str, path: &str, interface: &str, method: &str, args: glib::Variant, reply: &str, timeout: i32)
            -> Result<glib::Variant, glib::Error> {
        self.0.call_sync(Some(destination), path, interface, method, Some(&args), Some(glib::VariantTy::new(reply).unwrap()),
                         gio::DBusCallFlags::NO_AUTO_START, timeout, None::<&gio::Cancellable>)
    }
}

impl UnitBus for GioUnitBus {
    fn has_owner(&self, name: &str) -> bool {
        name_has_owner(&self.0, name)
    }

    fn owner_pid(&self, name: &str) -> Option<u32> {
        self.call("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", "GetConnectionUnixProcessID",
                  (name,).into(), "(u)", 500)
            .ok()?.get::<(u32,)>().map(|(pid,)| pid)
    }

    fn unit_of_pid(&self, pid: u32) -> Option<String> {
        let reply = self.call(SYSTEMD_NAME, SYSTEMD_PATH, SYSTEMD_MANAGER, "GetUnitByPID", (pid,).into(), "(o)", 2000).ok()?;
        Some(reply.child_value(0).str()?.to_owned())
    }

    fn start_unit(&self, unit: &str) -> Result<(), StartError> {
        match self.call(SYSTEMD_NAME, SYSTEMD_PATH, SYSTEMD_MANAGER, "StartUnit", (unit, "replace").into(), "(o)", 5000) {
            Ok(_) => Ok(()),
            Err(mut error) => {
                let remote = gio::DBusError::remote_error(&error).map(|n| n.to_string()).unwrap_or_default();
                gio::DBusError::strip_remote_error(&mut error);
                if ["org.freedesktop.systemd1.NoSuchUnit", "org.freedesktop.systemd1.UnitMasked"].contains(&remote.as_str()) {
                    Err(StartError::Unavailable)
                } else {
                    Err(StartError::Other(error.message().to_owned()))
                }
            }
        }
    }

    fn terminate(&self, pid: u32) {
        // SAFETY: plain kill(2) on a pid that owns our own bus name.
        unsafe { libc::kill(pid as libc::pid_t, libc::SIGTERM) };
    }

    fn sleep(&self, duration: Duration) {
        std::thread::sleep(duration);
    }
}

/// [`decide`] on the session bus with the default timeouts. No session bus:
/// [`Start::Register`] (GApplication then reports the problem as before).
pub fn resident_start(bus_name: &str, unit: &str, background: bool) -> Start {
    match gio::bus_get_sync(gio::BusType::Session, None::<&gio::Cancellable>) {
        Ok(connection) => decide(&GioUnitBus(connection), bus_name, unit, background, std::process::id(),
                                 UNIT_START_TIMEOUT, HANDOVER_TIMEOUT),
        Err(_) => Start::Register,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    const NAME: &str = "org.tessel.Test";
    const UNIT: &str = "tessel-test.service";

    /// A session bus with (optionally) systemd and the unit.
    #[derive(Default)]
    struct Fake {
        systemd: bool,
        installed: bool,
        start_error: Option<String>,
        /// (pid, in the unit) of the name's owner.
        owner: Cell<Option<(u32, bool)>>,
        /// Sleeps until a started unit owns the name (None = never).
        starts_after: Option<u32>,
        /// Sleeps until a terminated stray releases the name (None = never).
        stops_after: Option<u32>,
        unit_pid: u32,
        sleeps: Cell<u32>,
        log: RefCell<Vec<String>>,
        started: Cell<bool>,
        terminated: Cell<bool>,
    }

    impl UnitBus for Fake {
        fn has_owner(&self, name: &str) -> bool {
            if name == SYSTEMD_NAME { self.systemd } else { self.owner.get().is_some() }
        }
        fn owner_pid(&self, _: &str) -> Option<u32> { self.owner.get().map(|(pid, _)| pid) }
        fn unit_of_pid(&self, pid: u32) -> Option<String> {
            if !self.systemd {
                return None;
            }
            let in_unit = pid == self.unit_pid || self.owner.get() == Some((pid, true));
            Some(if in_unit { unit_path(UNIT) } else { unit_path("app-tessel-dock-1.service") })
        }
        fn start_unit(&self, unit: &str) -> Result<(), StartError> {
            self.log.borrow_mut().push(format!("StartUnit {unit}"));
            if !self.installed {
                return Err(StartError::Unavailable);
            }
            if let Some(message) = &self.start_error {
                return Err(StartError::Other(message.clone()));
            }
            self.started.set(true);
            self.sleeps.set(0);
            Ok(())
        }
        fn terminate(&self, pid: u32) {
            self.log.borrow_mut().push(format!("SIGTERM {pid}"));
            self.terminated.set(true);
            self.sleeps.set(0);
        }
        fn sleep(&self, _: Duration) {
            let n = self.sleeps.get() + 1;
            self.sleeps.set(n);
            if self.started.get() && self.starts_after.is_some_and(|after| n >= after) {
                self.owner.set(Some((self.unit_pid, true)));
            }
            if self.terminated.get() && self.stops_after.is_some_and(|after| n >= after) {
                self.owner.set(None);
            }
        }
    }

    fn run(fake: &Fake, background: bool, own_pid: u32) -> Start {
        decide(fake, NAME, UNIT, background, own_pid, Duration::from_secs(1), Duration::from_secs(2))
    }

    fn systemd() -> Fake {
        Fake { systemd: true, installed: true, unit_pid: 10, starts_after: Some(3), stops_after: Some(5), ..Default::default() }
    }

    #[test]
    fn unit_paths_are_systemd_escaped() {
        assert_eq!(unit_path("tessel-brightness.service"), "/org/freedesktop/systemd1/unit/tessel_2dbrightness_2eservice");
        assert_eq!(unit_path("power-manager-lock.service"), "/org/freedesktop/systemd1/unit/power_2dmanager_2dlock_2eservice");
    }

    #[test]
    fn popup_while_the_unit_runs_only_forwards() {
        let fake = systemd();
        fake.owner.set(Some((10, true)));
        assert_eq!(run(&fake, false, 99), Start::Forward);
        assert!(run(&fake, false, 99).launcher());
        assert!(fake.log.borrow().is_empty(), "no StartUnit when the service runs");
    }

    #[test]
    fn popup_while_the_unit_is_down_starts_it_and_forwards() {
        let fake = systemd();
        assert_eq!(run(&fake, false, 99), Start::Forward);
        assert_eq!(*fake.log.borrow(), ["StartUnit tessel-test.service"]);
        assert_eq!(fake.owner.get(), Some((10, true)), "the unit, not the popup, owns the name");
    }

    #[test]
    fn popup_gives_up_after_the_timeout_without_becoming_primary() {
        let fake = Fake { starts_after: None, ..systemd() };
        assert_eq!(run(&fake, false, 99), Start::Failed("tessel-test.service did not start in time".into()));
        assert_eq!(fake.sleeps.get(), 20, "1 s in 50 ms steps");
        let fake = Fake { start_error: Some("Start request repeated too quickly.".into()), ..systemd() };
        assert_eq!(run(&fake, false, 99),
                   Start::Failed("Could not start tessel-test.service: Start request repeated too quickly.".into()));
    }

    #[test]
    fn without_systemd_or_the_unit_the_first_process_is_primary() {
        let fake = Fake::default();
        assert_eq!(run(&fake, false, 99), Start::Register);
        assert!(fake.log.borrow().is_empty());
        let fake = Fake { installed: false, ..systemd() };
        assert_eq!(run(&fake, false, 99), Start::Register, "not installed or masked");
        assert_eq!(run(&Fake::default(), true, 10), Start::Register);
    }

    #[test]
    fn the_unit_takes_over_from_a_stray_instance() {
        let fake = systemd();
        fake.owner.set(Some((42, false)));
        assert_eq!(run(&fake, true, 10), Start::Register);
        assert_eq!(*fake.log.borrow(), ["SIGTERM 42"]);
        assert_eq!(fake.owner.get(), None);
        let fake = Fake { stops_after: None, ..systemd() };
        fake.owner.set(Some((42, false)));
        assert_eq!(run(&fake, true, 10), Start::Failed("tessel-test.service: the instance outside the unit (pid 42) did not stop".into()));
    }

    #[test]
    fn background_outside_the_unit_never_stops_anything() {
        // A manual `--background` (or one without systemd) forwards to the primary as before.
        let fake = systemd();
        fake.owner.set(Some((42, false)));
        assert_eq!(run(&fake, true, 77), Start::Register);
        let fake = systemd();
        fake.owner.set(Some((11, true)));
        assert_eq!(run(&fake, true, 10), Start::Register, "the owner is already the unit's");
        assert!(fake.log.borrow().is_empty());
        let fake = Fake { owner: Cell::new(Some((42, false))), ..Fake::default() };
        assert_eq!(run(&fake, true, 10), Start::Register);
        assert!(fake.log.borrow().is_empty());
    }

    #[test]
    fn flags_and_object_path() {
        assert_eq!(application_flags(false), ApplicationFlags::HANDLES_COMMAND_LINE);
        assert!(application_flags(true).contains(ApplicationFlags::IS_LAUNCHER));
        assert_eq!(object_path("org.tessel.Keep-Awake"), "/org/tessel/Keep_Awake");
    }
}
