//! Running the root helper through pkexec (DESIGN.md "Helper protocol"):
//! the request goes to its stdin, JSON event lines come back on stdout and
//! are read asynchronously on the GTK main loop.

use gtk::prelude::*;
use gtk::{gio, glib};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::rc::Rc;
use tessel_disks_engine::caps::FsKind;
use tessel_disks_engine::model::Device;
use tessel_disks_engine::steps::Step;

pub const HELPER: &str = tessel_core::system_program!("tessel-disks-helper");

/// `pkexec /usr/lib/tessel/tessel-disks-helper` (`pkexec` is looked up in PATH).
pub fn helper_command() -> Vec<String> { vec!["pkexec".into(), HELPER.into()] }

/// The largest request the helper accepts.
pub const MAX_REQUEST: usize = 1 << 20;

pub fn apply_request(expect: &[Device], steps: &[Step]) -> String {
    json!({"version": 1, "expect": expect.iter().map(Device::to_json).collect::<Vec<_>>(),
           "steps": steps.iter().map(Step::to_json).collect::<Vec<_>>()}).to_string()
}

pub fn probe_request(items: &[(String, FsKind)]) -> String {
    json!({"version": 1, "probe": items.iter().map(|(path, fs)| json!({"path": path, "fs": fs.id()})).collect::<Vec<_>>()}).to_string()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepState {
    Pending,
    Running,
    Done,
    Failed,
}

#[derive(Clone, Debug, PartialEq)]
pub enum HelperEvent {
    Step { index: usize, state: StepState, description: Option<String>, command: Option<String>, error: Option<String> },
    Progress { index: usize, fraction: f64 },
    Output { index: usize, text: String },
    Finished { ok: bool, completed: usize },
    Probe { path: String, used: Option<u64>, minimum: Option<u64> },
    /// A refused request or other helper-level error (`{"event":"error","error"|"message":…}`).
    Error(String),
}

/// One stdout line; `None` for blank or unrecognised lines.
pub fn parse_event(line: &str) -> Option<HelperEvent> {
    let value: Value = serde_json::from_str(line.trim()).ok()?;
    let index = || value["index"].as_u64().map(|i| i as usize);
    let text = |key: &str| value[key].as_str().map(str::to_owned);
    match value["event"].as_str()? {
        "step" => {
            let state = match value["state"].as_str()? {
                "running" => StepState::Running,
                "done" => StepState::Done,
                "failed" => StepState::Failed,
                "pending" => StepState::Pending,
                _ => return None,
            };
            Some(HelperEvent::Step { index: index()?, state, description: text("description"), command: text("command"), error: text("error") })
        }
        "progress" => Some(HelperEvent::Progress { index: index()?, fraction: value["fraction"].as_f64()?.clamp(0.0, 1.0) }),
        "output" => Some(HelperEvent::Output { index: index()?, text: text("text").unwrap_or_default() }),
        "finished" => Some(HelperEvent::Finished { ok: value["ok"].as_bool()?, completed: value["completed"].as_u64().unwrap_or(0) as usize }),
        "probe" => Some(HelperEvent::Probe { path: text("path")?, used: value["used"].as_u64(), minimum: value["minimum"].as_u64() }),
        "error" | "refused" => Some(HelperEvent::Error(text("error").or_else(|| text("message")).unwrap_or_else(|| line.trim().to_owned()))),
        _ => None,
    }
}

/// How the helper process ended.
#[derive(Clone, Debug, PartialEq)]
pub struct Exit {
    /// Exit status; `None` when it could not be started or was killed.
    pub status: Option<i32>,
    /// Could not start (pkexec missing …).
    pub spawn_error: Option<String>,
    pub stderr: String,
}

impl Exit {
    /// pkexec's own codes: 126 = the authentication dialog was dismissed, 127 = not authorised.
    pub fn authorization_failed(&self) -> bool { matches!(self.status, Some(126) | Some(127)) }
}

/// Start `argv`, write `request`, report every event, then `done`.
pub fn run(argv: Vec<String>, request: String, on_event: Rc<dyn Fn(HelperEvent)>, done: Box<dyn FnOnce(Exit)>) {
    glib::MainContext::default().spawn_local(async move {
        let args: Vec<std::ffi::OsString> = argv.iter().map(std::ffi::OsString::from).collect();
        let args: Vec<&std::ffi::OsStr> = args.iter().map(|a| a.as_os_str()).collect();
        let flags = gio::SubprocessFlags::STDIN_PIPE | gio::SubprocessFlags::STDOUT_PIPE | gio::SubprocessFlags::STDERR_PIPE;
        let process = match gio::Subprocess::newv(&args, flags) {
            Ok(process) => process,
            Err(error) => {
                done(Exit { status: None, spawn_error: Some(error.message().to_owned()), stderr: String::new() });
                return;
            }
        };
        let stderr = Rc::new(RefCell::new(String::new()));
        let reader = {
            let stderr = stderr.clone();
            let pipe = process.stderr_pipe();
            glib::MainContext::default().spawn_local(async move {
                let Some(pipe) = pipe else { return };
                let lines = gio::DataInputStream::new(&pipe);
                while let Ok(Some(line)) = lines.read_line_utf8_future(glib::Priority::DEFAULT).await {
                    let mut text = stderr.borrow_mut();
                    text.push_str(&line);
                    text.push('\n');
                }
            })
        };
        if let Some(stdin) = process.stdin_pipe() {
            let _ = stdin.write_all_future(request.into_bytes(), glib::Priority::DEFAULT).await;
            let _ = stdin.close_future(glib::Priority::DEFAULT).await;
        }
        if let Some(stdout) = process.stdout_pipe() {
            let lines = gio::DataInputStream::new(&stdout);
            while let Ok(Some(line)) = lines.read_line_utf8_future(glib::Priority::DEFAULT).await {
                match parse_event(&line) {
                    Some(event) => on_event(event),
                    None if !line.trim().is_empty() => stderr.borrow_mut().push_str(&format!("{line}\n")),
                    None => {}
                }
            }
        }
        let _ = process.wait_future().await;
        let _ = reader.await;
        let status = if process.has_exited() { Some(process.exit_status()) } else { None };
        let stderr = stderr.borrow().clone();
        done(Exit { status, spawn_error: None, stderr });
    });
}
