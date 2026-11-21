//! `CupsBackend` against a PRIVATE cupsd: foreground, non-root, every directory
//! under a fresh temporary folder, listening only on a private domain socket
//! (no TCP, no browsing, no DNS-SD), queues on `file:/dev/null`, and a private
//! ServerBin whose only backend is a fake discovery script. The real CUPS
//! server is never contacted: `CUPS_SERVER`, `CUPS_SERVERROOT`, `CUPS_STATEDIR`
//! and `HOME` point into the private folder before the first libcups call and
//! the test aborts if the backend would talk to anything else.
//!
//! Skips when /usr/sbin/cupsd is missing. Run as root (the build chroot), it
//! re-runs itself as an unprivileged user (`TESSEL_PRINTERS_TEST_USER`,
//! `mockbuild` or `nobody`) via runuser, because cupsd's non-root mode is the
//! one that needs no system changes.

use std::ffi::CString;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tessel_printers::backend::*;
use tessel_printers::CupsBackend;

const CUPSD: &str = "/usr/sbin/cupsd";
const CHILD_FLAG: &str = "--tessel-private-cupsd-child";

fn main() {
    if !Path::new(CUPSD).exists() {
        println!("SKIP private_cupsd: {CUPSD} is not installed");
        return;
    }
    let args: Vec<String> = std::env::args().collect();
    // SAFETY: plain getter.
    if unsafe { libc::geteuid() } == 0 && !args.iter().any(|a| a == CHILD_FLAG) {
        std::process::exit(rerun_unprivileged());
    }
    let result = std::panic::catch_unwind(run);
    match result {
        Ok(()) => println!("test result: ok. private_cupsd passed"),
        Err(_) => {
            println!("test result: FAILED. private_cupsd");
            std::process::exit(1);
        }
    }
}

fn user_entry(name: &str) -> Option<(libc::uid_t, libc::gid_t)> {
    let name = CString::new(name).ok()?;
    // SAFETY: getpwnam returns a static entry or NULL; copied immediately.
    let entry = unsafe { libc::getpwnam(name.as_ptr()) };
    if entry.is_null() {
        return None;
    }
    // SAFETY: non-null entry from getpwnam.
    unsafe { Some(((*entry).pw_uid, (*entry).pw_gid)) }
}

fn rerun_unprivileged() -> i32 {
    let runuser = ["/usr/sbin/runuser", "/usr/bin/runuser", "/sbin/runuser"].into_iter().find(|p| Path::new(p).exists());
    let candidates: Vec<String> = std::env::var("TESSEL_PRINTERS_TEST_USER").ok().into_iter()
        .chain(["mockbuild".to_string(), "nobody".to_string()]).collect();
    let user = candidates.into_iter().find(|u| user_entry(u).is_some_and(|(uid, _)| uid != 0));
    let (Some(runuser), Some(user)) = (runuser, user) else {
        println!("SKIP private_cupsd: running as root and no runuser/unprivileged user to run cupsd as");
        return 0;
    };
    let exe = std::env::current_exe().expect("test executable path");
    println!("private_cupsd: running as root, re-running as {user}");
    let status = Command::new(runuser).args(["-u", &user, "--"]).arg(&exe).arg(CHILD_FLAG)
        .env("TMPDIR", "/tmp").status().expect("runuser");
    status.code().unwrap_or(1)
}

fn group_name(gid: libc::gid_t) -> String {
    // SAFETY: getgrgid returns a static entry or NULL; copied immediately.
    let entry = unsafe { libc::getgrgid(gid) };
    assert!(!entry.is_null(), "no group for gid {gid}");
    // SAFETY: non-null entry.
    unsafe { std::ffi::CStr::from_ptr((*entry).gr_name) }.to_string_lossy().into_owned()
}

fn login() -> String {
    // SAFETY: plain getters; entry copied immediately.
    unsafe {
        let entry = libc::getpwuid(libc::geteuid());
        assert!(!entry.is_null());
        std::ffi::CStr::from_ptr((*entry).pw_name).to_string_lossy().into_owned()
    }
}

/// A private cupsd; SIGTERM (then SIGKILL) to exactly this PID on drop.
struct Daemon {
    child: Option<Child>,
    base: PathBuf,
    sock: String,
}

impl Daemon {
    fn start(base: &Path, peer_cred: bool) -> Daemon {
        let _ = std::fs::remove_dir_all(base);
        for dir in ["state", "cache", "spool/temp", "log", "doc", "bin/backend", "nostate", "home", "ppd"] {
            std::fs::create_dir_all(base.join(dir)).unwrap();
        }
        // Private ServerBin: CUPS' helpers, but only our fake backend.
        for dir in ["daemon", "filter", "notifier", "cgi-bin", "monitor", "driver"] {
            let target = Path::new("/usr/lib/cups").join(dir);
            if target.exists() {
                std::os::unix::fs::symlink(&target, base.join("bin").join(dir)).unwrap();
            }
        }
        let backend = base.join("bin/backend/tesselfake");
        std::fs::write(&backend, "#!/bin/sh\n# Discovery only: never prints anything anywhere.\n\
            if [ $# -eq 0 ]; then\n  echo 'network tesselfake://office \"Tessel Fake Printer\" \"Tessel Test Printer\" \"MFG:Tessel;MDL:Fake Printer;\" \"Lab\"'\n  exit 0\nfi\nexit 1\n").unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&backend, std::fs::Permissions::from_mode(0o755)).unwrap();
        // The private folder must not be group/world writable for cupsd.
        std::fs::set_permissions(base, std::fs::Permissions::from_mode(0o755)).unwrap();

        let user = login();
        // SAFETY: plain getter.
        let group = group_name(unsafe { libc::getegid() });
        let sock = base.join("sock").to_string_lossy().into_owned();
        let b = base.display();
        std::fs::write(base.join("cups-files.conf"), format!(
            "FileDevice Yes\nPrintcap {b}/printcap\nUser {user}\nSystemGroup {group}\nPeerCred {}\nServerRoot {b}\nStateDir {b}/state\n\
             CacheDir {b}/cache\nDataDir /usr/share/cups\nDocumentRoot {b}/doc\nRequestRoot {b}/spool\nTempDir {b}/spool/temp\n\
             ServerBin {b}/bin\nAccessLog {b}/log/access_log\nErrorLog {b}/log/error_log\nPageLog {b}/log/page_log\n",
            if peer_cred { "On" } else { "Off" })).unwrap();
        std::fs::write(base.join("cupsd.conf"), format!(r#"LogLevel debug
MaxLogSize 0
Listen {sock}
Browsing Off
BrowseLocalProtocols none
DefaultShared No
WebInterface No
DefaultAuthType Basic
PreserveJobHistory Yes
PreserveJobFiles Yes
<Location />
  Order allow,deny
  Allow all
</Location>
<Location /admin>
  Order allow,deny
  Allow all
</Location>
<Policy default>
  JobPrivateAccess default
  JobPrivateValues default
  SubscriptionPrivateAccess default
  SubscriptionPrivateValues default
  <Limit Create-Job Print-Job Print-URI Validate-Job>
    Order deny,allow
  </Limit>
  <Limit Send-Document Send-URI Hold-Job Release-Job Restart-Job Purge-Jobs Set-Job-Attributes Create-Job-Subscription Renew-Subscription Cancel-Subscription Get-Notifications Reprocess-Job Cancel-Current-Job Suspend-Current-Job Resume-Job Cancel-My-Jobs Close-Job CUPS-Move-Job CUPS-Get-Document>
    Require user @OWNER @SYSTEM
    Order deny,allow
  </Limit>
  <Limit CUPS-Add-Modify-Printer CUPS-Delete-Printer CUPS-Add-Modify-Class CUPS-Delete-Class CUPS-Set-Default CUPS-Get-Devices>
    AuthType Default
    Require user @SYSTEM
    Order deny,allow
  </Limit>
  <Limit Pause-Printer Resume-Printer Enable-Printer Disable-Printer Pause-Printer-After-Current-Job Hold-New-Jobs Release-Held-New-Jobs Deactivate-Printer Activate-Printer Restart-Printer Shutdown-Printer Startup-Printer Promote-Job Schedule-Job-After Cancel-Jobs CUPS-Accept-Jobs CUPS-Reject-Jobs>
    AuthType Default
    Require user @SYSTEM
    Order deny,allow
  </Limit>
  <Limit Cancel-Job CUPS-Authenticate-Job>
    Require user @OWNER @SYSTEM
    Order deny,allow
  </Limit>
  <Limit All>
    Order deny,allow
  </Limit>
</Policy>
"#)).unwrap();
        let log = std::fs::File::create(base.join("log/stderr_log")).unwrap();
        let child = Command::new(CUPSD)
            .args(["-f", "-c"]).arg(base.join("cupsd.conf")).arg("-s").arg(base.join("cups-files.conf"))
            .env_clear().env("PATH", "/usr/bin:/bin").env("HOME", base.join("home")).env("TMPDIR", base.join("spool/temp"))
            .stdin(Stdio::null()).stdout(log.try_clone().unwrap()).stderr(log)
            .spawn().expect("start cupsd");
        println!("private_cupsd: started cupsd pid {} on {sock} (PeerCred {})", child.id(), if peer_cred { "On" } else { "Off" });
        let mut daemon = Daemon { child: Some(child), base: base.to_owned(), sock };
        let backend = CupsBackend::with_server(&daemon.sock);
        let end = Instant::now() + Duration::from_secs(20);
        while !backend.server_available() {
            if let Some(Ok(Some(status))) = daemon.child.as_mut().map(|c| c.try_wait()) {
                daemon.child = None;
                daemon.dump_logs();
                panic!("private cupsd exited: {status}");
            }
            if Instant::now() > end {
                daemon.dump_logs();
                panic!("private cupsd did not come up");
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        daemon
    }

    fn dump_logs(&self) {
        for name in ["stderr_log", "error_log"] {
            let text = std::fs::read_to_string(self.base.join("log").join(name)).unwrap_or_default();
            let lines: Vec<&str> = text.lines().collect();
            println!("---- {name} (last 60 lines) ----");
            for line in &lines[lines.len().saturating_sub(60)..] {
                println!("{line}");
            }
        }
    }

    fn stop(&mut self) {
        if let Some(mut child) = self.child.take() {
            // SAFETY: signalling the PID of the child we spawned and still own.
            unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGTERM) };
            let end = Instant::now() + Duration::from_secs(10);
            loop {
                match child.try_wait() {
                    Ok(Some(_)) => break,
                    _ if Instant::now() > end => {
                        let _ = child.kill();
                        let _ = child.wait();
                        break;
                    }
                    _ => std::thread::sleep(Duration::from_millis(50)),
                }
            }
        }
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        if std::thread::panicking() {
            self.dump_logs();
        }
        self.stop();
    }
}

fn printer(backend: &CupsBackend, name: &str) -> Printer {
    backend.printers().unwrap().into_iter().find(|p| p.name == name).unwrap_or_else(|| panic!("no printer {name}"))
}

fn active(backend: &CupsBackend) -> Vec<Job> {
    backend.jobs(WhichJobs::Active, false).unwrap()
}

/// The status binary with the private server and private config/home; no
/// session bus, so a notification could not reach a real desktop either.
fn status_command(base: &Path, sock: &str) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_tessel-printers-status"));
    command.env_clear().env("PATH", "/usr/bin:/bin").env("CUPS_SERVER", sock).env("CUPS_SERVERROOT", base)
        .env("CUPS_STATEDIR", base.join("nostate")).env("HOME", base.join("home"))
        .env("XDG_CONFIG_HOME", base.join("home/.config")).env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nonexistent")
        .env("LANG", "C.UTF-8").stdin(Stdio::null());
    command
}

fn status_once(base: &Path, sock: &str) -> String {
    let output = status_command(base, sock).arg("--once").output().unwrap();
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout).unwrap().trim_end().to_owned()
}

fn step(name: &str) {
    println!("private_cupsd: {name}");
}

fn run() {
    let root = std::env::temp_dir().join(format!("tpc-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let base = root.join("a");
    // Fail closed: every default libcups lookup points into the private folder.
    let sock = base.join("sock").to_string_lossy().into_owned();
    std::env::set_var("CUPS_SERVER", &sock);
    std::env::set_var("CUPS_SERVERROOT", &base);
    std::env::set_var("CUPS_STATEDIR", base.join("nostate"));
    std::env::set_var("HOME", base.join("home"));
    std::env::remove_var("CUPS_USER");
    assert_eq!(CupsBackend::new().server().0, sock, "default server must be the private socket");

    let mut daemon = Daemon::start(&base, true);
    let prompts = Arc::new(AtomicU32::new(0));
    let counter = prompts.clone();
    let backend = CupsBackend::with_server(&daemon.sock)
        .with_authenticator(Arc::new(move |_request: &AuthRequest| {
            counter.fetch_add(1, Ordering::SeqCst);
            None
        }));
    assert_eq!(backend.server().0, sock, "must target the private socket");
    assert!(backend.server_available());
    assert_eq!(backend.printers().unwrap(), Vec::new());
    assert_eq!(active(&backend), Vec::new());

    step("add raw queues on file:/dev/null");
    let add = |name: &str| AddPrinter { name: name.into(), device_uri: "file:/dev/null".into(), driver: DriverChoice::Raw,
                                        description: format!("{name} description"), location: "Lab".into(), shared: false };
    backend.add_printer(&add("TestQ")).unwrap();
    backend.add_printer(&add("TestQ2")).unwrap();
    let q = printer(&backend, "TestQ");
    println!("private_cupsd: TestQ = {:?}", q);
    assert_eq!((q.description.as_str(), q.location.as_str(), q.device_uri.as_str()), ("TestQ description", "Lab", "file:/dev/null"));
    assert!(q.accepting && !q.shared && !q.temporary);
    assert_eq!(q.state, PrinterState::Idle);
    assert_eq!(backend.printers().unwrap().len(), 2);
    assert!(matches!(backend.add_printer(&add("bad name")), Err(PrintError::Invalid(_))));
    let everywhere = AddPrinter { driver: DriverChoice::Everywhere, ..add("TestEverywhere") };
    assert!(matches!(backend.add_printer(&everywhere), Err(PrintError::Invalid(_))), "everywhere needs an IPP URI");

    step("default printer is unique");
    backend.set_default("TestQ").unwrap();
    assert!(printer(&backend, "TestQ").is_default && !printer(&backend, "TestQ2").is_default);
    backend.set_default("TestQ2").unwrap();
    assert!(!printer(&backend, "TestQ").is_default && printer(&backend, "TestQ2").is_default);
    assert_eq!(backend.set_default("Missing"), Err(PrintError::NotFound));

    step("pause / resume / accept / reject");
    backend.pause_printer("TestQ").unwrap();
    let q = printer(&backend, "TestQ");
    assert_eq!(q.state, PrinterState::Stopped);
    assert!(q.reasons.iter().any(|r| r == "paused"), "{:?}", q.reasons);
    backend.resume_printer("TestQ").unwrap();
    assert_eq!(printer(&backend, "TestQ").state, PrinterState::Idle);
    backend.set_accepting("TestQ", false).unwrap();
    assert!(!printer(&backend, "TestQ").accepting);
    let rejected = backend.print_test_page("TestQ");
    println!("private_cupsd: test page on a rejecting queue → {rejected:?}");
    assert!(matches!(rejected, Err(PrintError::NotPossible(_))), "{rejected:?}");
    backend.set_accepting("TestQ", true).unwrap();
    assert!(printer(&backend, "TestQ").accepting);
    // Keep both queues paused: nothing is ever processed.
    backend.pause_printer("TestQ").unwrap();
    backend.pause_printer("TestQ2").unwrap();

    step("details and sharing");
    backend.set_details("TestQ", "Büro printer", "Room 2").unwrap();
    let q = printer(&backend, "TestQ");
    assert_eq!((q.description.as_str(), q.location.as_str()), ("Büro printer", "Room 2"));
    backend.set_shared("TestQ", true).unwrap();
    assert!(printer(&backend, "TestQ").shared);
    backend.set_shared("TestQ", false).unwrap();
    assert!(!printer(&backend, "TestQ").shared);

    step("tessel-printers-status --once against the private server");
    let line = status_once(&base, &sock);
    println!("private_cupsd: status line {line}");
    let value: serde_json::Value = serde_json::from_str(&line).unwrap();
    assert_eq!((value["printers"].as_u64(), value["jobs"].as_u64()), (Some(2), Some(0)));
    assert_eq!(value["class"], serde_json::json!(["attention"]), "both queues are paused");
    assert_eq!(value["visible"], true);
    assert!(value["tooltip"].as_str().unwrap().contains("Büro printer: Paused"), "{line}");

    step("jobs on a paused queue: test page, hold, release, move, cancel all");
    let user = login();
    let id = backend.print_test_page("TestQ").unwrap();
    let jobs = active(&backend);
    println!("private_cupsd: jobs = {jobs:?}");
    let job = jobs.iter().find(|j| j.id == id).expect("test page job listed");
    assert_eq!((job.printer.as_str(), job.user.as_str(), job.state), ("TestQ", user.as_str(), JobState::Pending));
    assert!(job.created > 0 && job.completed.is_none());
    assert!(backend.jobs(WhichJobs::Active, true).unwrap().iter().any(|j| j.id == id));
    assert_eq!(printer(&backend, "TestQ").queued_jobs, 1);
    backend.hold_job(id).unwrap();
    assert_eq!(active(&backend)[0].state, JobState::Held);
    backend.release_job(id).unwrap();
    assert_eq!(active(&backend)[0].state, JobState::Pending);
    backend.move_job(id, "TestQ2").unwrap();
    assert_eq!(active(&backend)[0].printer, "TestQ2");
    let id2 = backend.print_test_page("TestQ2").unwrap();
    assert_eq!(active(&backend).len(), 2);
    backend.cancel_all_jobs("TestQ2").unwrap();
    assert_eq!(active(&backend), Vec::new());
    let done = backend.jobs(WhichJobs::Completed, false).unwrap();
    for wanted in [id, id2] {
        let job = done.iter().find(|j| j.id == wanted).unwrap_or_else(|| panic!("job {wanted} in history: {done:?}"));
        assert_eq!(job.state, JobState::Canceled);
        assert!(job.completed.is_some());
    }
    assert_eq!(backend.jobs(WhichJobs::All, false).unwrap().len(), 2);

    step("restart (reprint) a retained job, cancel it");
    let restarted = backend.restart_job(id);
    println!("private_cupsd: restart_job → {restarted:?}");
    restarted.unwrap();
    assert!(active(&backend).iter().any(|j| j.id == id));
    backend.cancel_job(id).unwrap();
    assert!(active(&backend).is_empty());
    let again = backend.cancel_job(id);
    println!("private_cupsd: cancel finished job → {again:?}");
    assert!(matches!(again, Err(PrintError::NotPossible(_))), "{again:?}");
    assert_eq!(backend.cancel_job(99999), Err(PrintError::NotFound));

    step("options of a raw queue");
    let options = backend.options("TestQ").unwrap();
    println!("private_cupsd: raw options = {options:?}");
    backend.set_default_options("TestQ", &[("sides".into(), "two-sided-long-edge".into()),
                                           ("print-quality".into(), "high".into())]).unwrap();
    let options = backend.options("TestQ").unwrap();
    println!("private_cupsd: raw options after set = {options:?}");
    assert!(matches!(backend.set_default_options("TestQ", &[("Bad Name".into(), "x".into())]), Err(PrintError::Invalid(_))));
    assert_eq!(backend.options("Missing"), Err(PrintError::NotFound));

    step("devices (private fake backend only)");
    let started = Instant::now();
    let devices = backend.devices().unwrap();
    println!("private_cupsd: devices in {:?} = {devices:?}", started.elapsed());
    let fake = devices.iter().find(|d| d.uri == "tesselfake://office").expect("fake device listed");
    assert_eq!((fake.class.as_str(), fake.make_model.as_str(), fake.info.as_str()), ("network", "Tessel Fake Printer", "Tessel Test Printer"));
    assert_eq!(fake.id_field(&["MDL"]).as_deref(), Some("Fake Printer"));
    assert!(!fake.driverless());

    step("drivers");
    let started = Instant::now();
    let drivers = backend.drivers("").unwrap();
    println!("private_cupsd: {} drivers in {:?}; first: {:?}", drivers.len(), started.elapsed(), drivers.iter().take(5).collect::<Vec<_>>());
    let hp = backend.drivers("HP LaserJet").unwrap();
    println!("private_cupsd: {} drivers for \"HP LaserJet\"; first: {:?}", hp.len(), hp.iter().take(3).collect::<Vec<_>>());
    assert!(hp.iter().all(|d| d.make.eq_ignore_ascii_case("HP")), "ppd-make filter");
    if let Some(driver) = drivers.iter().find(|d| d.ppd_name.starts_with("drv:///sample.drv/")).or(drivers.first()).cloned() {
        step(&format!("PPD queue with {}", driver.ppd_name));
        let ppd = AddPrinter { driver: DriverChoice::Ppd(driver.ppd_name.clone()), ..add("TestPPD") };
        backend.add_printer(&ppd).unwrap();
        backend.pause_printer("TestPPD").unwrap();
        let q = printer(&backend, "TestPPD");
        println!("private_cupsd: TestPPD = {q:?}");
        assert!(!q.make_model.is_empty());
        let options = backend.options("TestPPD").unwrap();
        println!("private_cupsd: PPD options = {options:?}");
        assert!(!options.media.supported.is_empty(), "a PPD queue reports media-supported");
        let other = options.media.supported.iter().find(|m| Some(*m) != options.media.default.as_ref()).cloned();
        if let Some(media) = other {
            backend.set_default_options("TestPPD", &[("media".into(), media.clone())]).unwrap();
            let after = backend.options("TestPPD").unwrap();
            println!("private_cupsd: PPD media default after set = {:?} (wanted {media})", after.media.default);
            assert_eq!(after.media.default.as_deref(), Some(media.as_str()));
        }
        // Whether a test page can be queued depends on the installed filters
        // for this driver; either it is queued (paused, never processed) or
        // the server says it cannot convert it.
        match backend.print_test_page("TestPPD") {
            Ok(page) => {
                println!("private_cupsd: PPD test page queued as job {page}");
                assert!(active(&backend).iter().any(|j| j.id == page && j.state == JobState::Pending));
                backend.cancel_job(page).unwrap();
            }
            Err(error) => {
                println!("private_cupsd: PPD test page not possible here: {error:?}");
                assert!(matches!(error, PrintError::NotPossible(_)), "{error:?}");
            }
        }
        backend.delete_printer("TestPPD").unwrap();
    } else {
        println!("private_cupsd: no drivers installed, PPD queue not tested");
    }

    step("delete queues");
    backend.delete_printer("TestQ").unwrap();
    backend.delete_printer("TestQ2").unwrap();
    assert_eq!(backend.printers().unwrap(), Vec::new());
    assert_eq!(backend.delete_printer("TestQ"), Err(PrintError::NotFound));
    assert_eq!(prompts.load(Ordering::SeqCst), 0, "admin operations passed by peer credentials, no password prompt");

    step("server goes away");
    daemon.stop();
    assert!(!backend.server_available());
    assert_eq!(backend.printers(), Err(PrintError::ServerUnavailable));
    drop(daemon);
    let line = status_once(&base, &sock);
    println!("private_cupsd: status line without a server {line}");
    let value: serde_json::Value = serde_json::from_str(&line).unwrap();
    assert_eq!(value["class"], serde_json::json!(["offline"]));
    assert_eq!(value["visible"], false);

    step("tessel-printers-status keeps running while the server is down");
    let mut watch = status_command(&base, &sock).stdout(Stdio::piped()).spawn().unwrap();
    let mut reader = std::io::BufReader::new(watch.stdout.take().unwrap());
    let mut first = String::new();
    std::io::BufRead::read_line(&mut reader, &mut first).unwrap();
    assert!(first.contains("\"offline\""), "{first}");
    std::thread::sleep(Duration::from_millis(6000));
    assert!(watch.try_wait().unwrap().is_none(), "still polling after a failed poll");
    // SAFETY: signalling the PID of the child we spawned.
    unsafe { libc::kill(watch.id() as libc::pid_t, libc::SIGTERM) };
    let _ = watch.wait();

    step("password callback path (PeerCred Off)");
    let base = root.join("b");
    std::env::set_var("CUPS_SERVERROOT", &base);
    let daemon = Daemon::start(&base, false);
    let requests: Arc<Mutex<Vec<AuthRequest>>> = Arc::default();
    let seen = requests.clone();
    let asking = CupsBackend::with_server(&daemon.sock).with_authenticator(Arc::new(move |request: &AuthRequest| {
        seen.lock().unwrap().push(request.clone());
        None
    }));
    let result = asking.add_printer(&add("Locked"));
    let requests = requests.lock().unwrap().clone();
    println!("private_cupsd: without peer credentials → {result:?}, prompts {requests:?}");
    assert_eq!(result, Err(PrintError::Cancelled));
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].attempt, 1);
    assert_eq!(requests[0].username_hint, user);
    assert!(!requests[0].prompt.is_empty());
    let silent = CupsBackend::with_server(&daemon.sock);
    assert_eq!(silent.add_printer(&add("Locked")), Err(PrintError::NotAuthorized));
    assert_eq!(silent.printers().unwrap(), Vec::new(), "read-only calls need no authentication");
    drop(daemon);
    let _ = std::fs::remove_dir_all(&root);
}
