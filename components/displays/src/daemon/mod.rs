//! `tessel-displays --daemon`: keeps every monitor as Tessel's display settings
//! say, through the compositor's wlr-output-management protocol. It applies the
//! layout at login, when a monitor is plugged in or removed, when the lid moves
//! and when cfg.yaml or a client asks for a change.
//!
//! Clients (the Displays window, Brightness, Global Settings) talk to it over
//! `$XDG_RUNTIME_DIR/tessel-displays.sock` in the protocol way-displays used:
//! `OP: <OP>\n<yaml>`, answered with YAML, then the socket closes.
//!
//! A monitor that shows another one's picture (MIRROR) is asked for over
//! tessel-wc's control socket (`crate::compositor`); one without that request
//! gets an ordinary layout.
//!
//! Adaptive sync is not switched through the protocol. The daemon writes each
//! screen's choice (VRR_OFF, VRR_ALWAYS or neither: only while fullscreen) into
//! a block of tessel-wc's rc.xml, and tests each screen once per mode to tell
//! whether the compositor accepts adaptive sync there.
//!
//! `tessel-displays --login-screen FILE` is the same loop for the login screen's
//! compositor (run from its autostart as the greeter's user): the layout comes
//! from FILE only (`/etc/tessel/login/displays.json`, see
//! `tessel_locking::login_displays`), and it writes nothing: no socket, lock
//! file, cfg.yaml, rc.xml or environment block, and it never runs a callback.
//! It applies the layout at start and when a monitor is plugged in or removed,
//! and exits with the compositor. Without FILE it applies the defaults, so the
//! login screen's screens run at their best modes too.

pub mod config;
pub mod layout;

use crate::compositor::{Mirror, Reply};
use config::{Cfg, Level, Partial};
use glib::ControlFlow;
use tessel_core::tr;
use layout::{Head, Lid, Mode, Plan};
use serde_json::{json, Map, Value};
use std::cell::RefCell;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;
use wayland_client::protocol::{wl_output, wl_registry};
use wayland_client::{event_created_child, Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum};
use wayland_protocols_wlr::output_management::v1::client::{
    zwlr_output_configuration_head_v1::ZwlrOutputConfigurationHeadV1 as ConfigHead,
    zwlr_output_configuration_v1::{self, ZwlrOutputConfigurationV1 as Configuration},
    zwlr_output_head_v1::{self, AdaptiveSyncState, ZwlrOutputHeadV1 as HeadProxy},
    zwlr_output_manager_v1::{self, ZwlrOutputManagerV1 as Manager},
    zwlr_output_mode_v1::{self, ZwlrOutputModeV1 as ModeProxy},
};

const MANAGER_VERSION: u32 = 4;
const MAX_CANCELLED_RETRIES: u32 = 5;
/// How long the compositor gets to report the outputs after a mirror starts or ends.
const MIRROR_SETTLE: Duration = Duration::from_millis(100);
const LID_POLL_SECONDS: u32 = 2;
const RC_WARN: i64 = 1;
const RC_ERROR: i64 = 2;
const RC_BAD_REQUEST: i64 = 3;
const RC_IN_PROGRESS: i64 = 4;

pub fn socket_path() -> PathBuf {
    tessel_core::paths::runtime_dir().join("tessel-displays.sock")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase { Idle, Outstanding, Succeeded, Failed, Cancelled }

/// What the change in flight was, for telling how to handle its outcome.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Delta {
    None,
    Mode(u32, u32),
    /// A test (never applied) of adaptive sync on a head: its id, the current
    /// mode tested and the serial used.
    Probe(u32, Option<u32>, u32),
}

/// A client waiting for a change to finish.
struct Operation {
    client: UnixStream,
    command: String,
    rc: i64,
    messages: Vec<Value>,
}

struct Daemon {
    cfg: Cfg,
    /// The file's text as last read or written, so our own write is not "a change".
    file_text: String,
    heads: Vec<Head>,
    head_proxies: HashMap<u32, HeadProxy>,
    mode_proxies: HashMap<u32, ModeProxy>,
    mode_owner: HashMap<u32, u32>,
    manager: Option<Manager>,
    serial: Option<u32>,
    phase: Phase,
    delta: Delta,
    summary: String,
    retries: u32,
    /// A change the compositor refused: not tried again until something changes.
    blocked: bool,
    lid: Lid,
    operation: Option<Operation>,
    /// Heads or settings changed since rc.xml's adaptive sync block was checked.
    vrr_sync: bool,
    /// A capability test was cancelled with this serial: wait for a newer one.
    probe_cancelled: Option<u32>,
    /// Heads or settings changed since the compositor's mirrors were checked.
    mirror_sync: bool,
    /// Whether the compositor can mirror; `None` until it answered.
    mirror_supported: Option<bool>,
    /// What the compositor last said it mirrors.
    mirrors: Vec<Mirror>,
    /// Requests the compositor refused with these heads connected: not repeated.
    mirror_refused: (Vec<String>, Vec<(String, Option<String>)>),
    /// A mirror just started or ended: the heads' new state is on its way.
    mirror_wait: bool,
    /// `--login-screen`: a fixed layout; no rc.xml, callbacks or capability tests.
    login_screen: bool,
    /// Heads or settings changed since the XWayland primary was checked (issue #109).
    primary_sync: bool,
    /// The saved primary output whose monitor was missing last time, so that is said once.
    primary_absent: Option<String>,
    /// For the main loop: make this output XWayland's primary one (`Some`), or
    /// stop trying (`None`: its monitor went away or was turned off).
    xwayland_primary: Option<Option<String>>,
}

impl Daemon {
    fn new(cfg: Cfg, file_text: String) -> Self {
        Self {
            cfg, file_text, heads: Vec::new(), head_proxies: HashMap::new(), mode_proxies: HashMap::new(), mode_owner: HashMap::new(),
            manager: None, serial: None, phase: Phase::Idle, delta: Delta::None, summary: String::new(), retries: 0, blocked: false,
            lid: None, operation: None, vrr_sync: true, probe_cancelled: None, mirror_sync: true,
            mirror_supported: None, mirrors: Vec::new(), mirror_refused: Default::default(), mirror_wait: false, login_screen: false,
            primary_sync: true, primary_absent: None, xwayland_primary: None,
        }
    }

    /// The login screen's daemon: `cfg` as [`login_screen_cfg`] made it.
    fn for_login_screen(cfg: Cfg) -> Self {
        Self { login_screen: true, vrr_sync: false, ..Self::new(cfg, String::new()) }
    }

    /// Print only: for what is no client's business (rc.xml upkeep).
    fn note(&self, level: Level, message: &str) {
        if level >= self.cfg.threshold {
            eprintln!("tessel-displays: {}: {message}", level.name());
        }
    }

    fn log(&mut self, level: Level, message: &str) {
        if level >= self.cfg.threshold {
            eprintln!("tessel-displays: {}: {message}", level.name());
        }
        if let Some(operation) = &mut self.operation {
            if level >= Level::Warning {
                let mut item = Map::new();
                item.insert(level.name().into(), message.into());
                operation.messages.push(Value::Object(item));
                operation.rc = operation.rc.max(if level == Level::Warning { RC_WARN } else { RC_ERROR });
            }
        }
    }

    fn callback(&self, level: Level, message: &str) {
        if self.login_screen || self.cfg.callback.is_empty() || level < self.cfg.threshold {
            return;
        }
        let mut command = std::process::Command::new("/bin/sh");
        let title = match level {
            Level::Warning => tr!("Display warning"),
            Level::Error => tr!("Display error"),
            _ => tr!("Display settings"),
        };
        command.args(["-c", &self.cfg.callback]).env("CALLBACK_MSG", message).env("CALLBACK_LEVEL", level.name())
            .env("CALLBACK_TITLE", title)
            .stdin(std::process::Stdio::null());
        // SAFETY: only async-signal-safe calls between fork and exec.
        unsafe {
            command.pre_exec(|| {
                libc::setsid();
                libc::signal(libc::SIGCHLD, libc::SIG_DFL);
                Ok(())
            });
        }
        if let Err(error) = command.spawn() {
            eprintln!("tessel-displays: ERROR: could not run CALLBACK_CMD: {error}");
        }
    }

    fn head_mut(&mut self, id: u32) -> Option<&mut Head> {
        self.heads.iter_mut().find(|head| head.id == id)
    }

    /// One step of the state machine, after every wake-up.
    fn act(&mut self, qh: &QueueHandle<Self>) {
        match self.phase {
            Phase::Outstanding => return,
            Phase::Succeeded => {
                self.phase = Phase::Idle;
                if !self.finish_probe(Some(true)) {
                    self.handle_success();
                }
            }
            Phase::Failed => {
                self.phase = Phase::Idle;
                if !self.finish_probe(Some(false)) {
                    self.handle_failure();
                }
            }
            // A cancelled test is tried again with the next serial, quietly.
            Phase::Cancelled if matches!(self.delta, Delta::Probe(..)) => {
                self.phase = Phase::Idle;
                self.finish_probe(None);
            }
            Phase::Cancelled => {
                self.phase = Phase::Idle;
                self.retries += 1;
                if self.retries <= MAX_CANCELLED_RETRIES {
                    let message = tr!("Display changes were cancelled. Retrying (attempt {attempt}).", attempt = self.retries.to_string());
                    self.log(Level::Warning, &message);
                } else {
                    let message = tr!("Display changes were cancelled after {retries} retries.", retries = MAX_CANCELLED_RETRIES.to_string());
                    self.log(Level::Warning, &message);
                    self.callback(Level::Warning, &message);
                    self.blocked = true;
                }
            }
            Phase::Idle => {}
        }
        if self.serial.is_none() || self.mirror_wait {
            return;
        }
        if !self.login_screen {
            self.sync_adaptive_sync();
            self.sync_primary(&crate::primary::labwc_environment_path(), &config::config_path(), &|| {
                // Only the tessel-wc this daemon runs in.
                if std::env::var_os("TESSEL_WC_PID").is_some_and(|pid| !pid.is_empty()) { reconfigure_labwc() } else { (true, None) }
            });
            if self.sync_mirrors(&crate::compositor::request) {
                self.mirror_wait = true;
                return;
            }
        }
        layout::desire(&self.cfg, &mut self.heads, self.lid);
        if !self.blocked {
            self.apply(qh);
        }
        // Tests only while nothing else is in flight; they change nothing.
        if self.phase == Phase::Idle && !self.login_screen {
            self.probe(qh);
        }
    }

    // ---------------------------------------------------------- mirroring

    /// Make the compositor mirror what MIRROR says. True when that changed
    /// something: the heads it reports are out of date then.
    fn sync_mirrors(&mut self, request: &dyn Fn(&str) -> std::io::Result<Reply>) -> bool {
        if self.heads.is_empty() || !std::mem::take(&mut self.mirror_sync) {
            return false;
        }
        // Nothing to do for those who do not use it, once it is known to be there.
        if self.cfg.mirrors.is_empty() && self.mirrors.is_empty() && self.mirror_supported.is_some() {
            return false;
        }
        match request("status") {
            Ok(reply) => self.mirrors_reported(reply),
            Err(error) => {
                self.note(Level::Debug, &format!("No mirroring: {error}"));
                self.mirrors_reported(Reply { supported: self.mirror_supported == Some(true), mirrors: self.mirrors.clone(), ..Default::default() });
                return false;
            }
        }
        if self.mirror_supported != Some(true) {
            if !self.cfg.mirrors.is_empty() {
                self.note(Level::Info, "The compositor cannot mirror displays until the next sign-in.");
            }
            return false;
        }
        let connected: Vec<String> = self.heads.iter().map(|head| head.name.clone()).collect();
        if self.mirror_refused.0 != connected {
            self.mirror_refused = (connected, Vec::new());
        }
        let mut changed = false;
        for (output, source) in layout::mirror_requests(&self.cfg, &self.heads, &self.mirrors) {
            let wanted = (output.clone(), source.clone());
            if self.mirror_refused.1.contains(&wanted) {
                continue;
            }
            match request(&format!("mirror-output {output} {}", source.as_deref().unwrap_or("off"))) {
                Ok(reply) if reply.error.is_empty() => {
                    self.note(Level::Info, &format!("{output}: mirrors {}", source.as_deref().unwrap_or("nothing")));
                    self.mirrors_reported(reply);
                    changed = true;
                }
                result => {
                    let error = result.map_or_else(|error| error.to_string(), |reply| reply.error);
                    self.mirror_refused.1.push(wanted);
                    self.note(Level::Warning, &format!("mirror-output {output}: {error}"));
                    if let Some(source) = source {
                        let message = tr!("{name}: could not show the picture of {source}.", name = output.as_str(), source = source.as_str());
                        self.log(Level::Warning, &message);
                        self.callback(Level::Warning, &message);
                    }
                }
            }
        }
        changed
    }

    fn settings_changed_mirrors(&mut self) {
        self.mirror_sync = true;
        self.mirror_refused.1.clear();
    }

    fn mirrors_reported(&mut self, reply: Reply) {
        self.mirror_supported = Some(reply.supported);
        self.mirrors = reply.mirrors;
        for head in &mut self.heads {
            head.mirror = self.mirrors.iter().find(|mirror| mirror.output == head.name).map(|mirror| mirror.source.clone());
        }
    }

    // ------------------------------------------------------ adaptive sync

    /// Make rc.xml's adaptive sync block match every connected screen's choice.
    fn sync_adaptive_sync(&mut self) {
        if self.login_screen || self.heads.is_empty() || !std::mem::take(&mut self.vrr_sync) {
            return;
        }
        if std::env::var_os("TESSEL_WC_PID").is_none_or(|pid| pid.is_empty()) {
            return self.note(Level::Debug, "Not running under tessel-wc: adaptive sync is left to the compositor.");
        }
        let modes = layout::vrr_modes(&self.cfg, &self.heads);
        let path = crate::labwc::labwc_config_path();
        let moved = self.sync_identities(&path);
        match crate::labwc::sync_adaptive_sync_with(&path, &modes, &crate::compat::fsx::os_replace, &reconfigure_labwc) {
            Ok(crate::labwc::BlockWrite::NoFile) => {
                self.note(Level::Debug, &format!("No {}: adaptive sync is left to the compositor.", path.display()));
            }
            Ok(crate::labwc::BlockWrite::Unchanged) => {
                if moved {
                    if let (false, error) = reconfigure_labwc() {
                        self.note(Level::Warning, &format!("tessel-wc did not reload rc.xml: {}", error.unwrap_or_default()));
                    }
                }
            }
            Ok(crate::labwc::BlockWrite::Written) => {
                let list: Vec<String> = modes.iter().map(|(name, mode)| format!("{name} {}", mode.labwc())).collect();
                self.note(Level::Info, &format!("Adaptive sync in {}: {}", path.display(), list.join(", ")));
            }
            Err(error) => self.note(Level::Warning, &format!("Could not set adaptive sync in {}: {error}", path.display())),
        }
    }

    /// Move rc.xml's HDR, colour and HDR calibration entries to the connector
    /// their monitor is on now (issue #109). True when rc.xml was written.
    fn sync_identities(&mut self, path: &Path) -> bool {
        let connectors: Vec<String> = self.heads.iter().map(|head| head.name.clone()).filter(|name| !name.is_empty()).collect();
        let heads = &self.heads;
        let description = |connector: &str| heads.iter().find(|head| head.name == connector).and_then(layout::head_identity).map(str::to_owned);
        let status = crate::color_config::read_status();
        let display_id = |connector: &str| status.get(connector).and_then(|section| section.get("display_id"))
            .filter(|id| id.len() == 16 && id.bytes().all(|b| b.is_ascii_hexdigit()) && id.bytes().any(|b| b != b'0')).cloned();
        match crate::identity::rekey_rc(path, &connectors, &description, &display_id, &crate::compat::fsx::os_replace) {
            Ok(true) => {
                self.note(Level::Info, &format!("Per-display HDR and colour settings in {} follow their monitors: {}", path.display(), connectors.join(", ")));
                true
            }
            Ok(false) => false,
            Err(error) => {
                self.note(Level::Warning, &format!("Could not update per-display settings in {}: {error}", path.display()));
                false
            }
        }
    }

    // ------------------------------------------------- XWayland primary

    /// Keep the XWayland primary output on the monitor it was chosen for
    /// (issue #109). The primary is saved by connector name, with the
    /// monitor's identity, in three places: cfg.yaml's CALLBACK_CMD, tessel-wc's
    /// `environment` (SDL, Wine and Proton read it) and its `xinitrc` (run when
    /// XWayland starts). When the monitor is on another connector now, all
    /// three follow it; a primary saved without identity is stamped with the
    /// monitor on its connector. While the monitor is not connected nothing
    /// changes. Then the main loop has XRandR make it primary
    /// ([`crate::primary::XwaylandPrimary`]), as XWayland forgets it when its
    /// output goes away and does not know a monitor just plugged in yet.
    fn sync_primary(&mut self, environment: &Path, cfg_path: &Path, reconfigure: &dyn Fn() -> (bool, Option<String>)) {
        use crate::primary::{self, Identity};
        if self.login_screen || self.heads.is_empty() || !std::mem::take(&mut self.primary_sync) {
            return;
        }
        let (user, in_callback) = primary::parse_primary_callback(&self.cfg.callback);
        let from_callback = in_callback.is_some();
        let saved = in_callback.or_else(|| crate::compat::fsx::read_text(environment).ok()
            .and_then(|text| primary::parse_labwc_primary_environment_identity(&text)));
        let Some(saved) = saved else { return };
        let identities: Vec<Option<String>> = self.heads.iter().map(|head| layout::head_identity(head).map(str::to_owned)).collect();
        let screens: Vec<tessel_core::display_identity::Screen> = self.heads.iter().zip(&identities)
            .filter(|(head, _)| !head.name.is_empty())
            .map(|(head, identity)| tessel_core::display_identity::Screen { connector: &head.name, identity: identity.as_deref() }).collect();
        let Some((connector, identity)) = primary::locate(&saved, &screens) else {
            self.xwayland_primary = Some(None);
            if self.primary_absent.as_deref() != Some(saved.output.as_str()) {
                self.note(Level::Info, &format!("The primary display ({}) is not connected: XWayland's primary output stays as it is until it is back.",
                                                saved.identity.as_deref().unwrap_or(&saved.output)));
                self.primary_absent = Some(saved.output.clone());
            }
            return;
        };
        self.primary_absent = None;
        if (&connector, &identity) != (&saved.output, &saved.identity) {
            if connector != saved.output {
                self.note(Level::Info, &format!("The primary display moved from {} to {connector}.", saved.output));
            }
            if from_callback {
                self.cfg.callback = primary::compose_primary_callback_with(&user, Some(&connector), identity.as_deref());
                self.save_primary_callback(&saved, &connector, identity.as_deref(), cfg_path);
            }
        }
        // Both writers leave a file alone when it already says this.
        let before = primary::read_labwc_primary_environment(environment);
        let replace = &crate::compat::fsx::os_replace;
        let (ok, error, _) = primary::write_labwc_primary_xinitrc_identity(&environment.with_file_name("xinitrc"), Some(&connector),
                                                                        Identity::Set(identity.as_deref()), replace);
        if !ok {
            self.note(Level::Warning, &format!("Could not update the primary output in tessel-wc's xinitrc: {}", error.unwrap_or_default()));
        }
        let (ok, error, changed) = primary::write_labwc_primary_environment_identity(environment, Some(&connector), Identity::Set(identity.as_deref()), replace);
        if !ok {
            self.note(Level::Warning, &format!("Could not update the primary output in tessel-wc's environment: {}", error.unwrap_or_default()));
        } else if changed && before.as_deref() != Some(connector.as_str()) {
            // tessel-wc reads its environment again then, for what it starts next.
            if let (false, error) = reconfigure() {
                self.note(Level::Warning, &format!("tessel-wc did not reload its environment: {}", error.unwrap_or_default()));
            }
        }
        let enabled = self.heads.iter().any(|head| head.name == connector && head.cur.enabled);
        self.xwayland_primary = Some(enabled.then_some(connector));
    }

    /// The new primary in cfg.yaml's CALLBACK_CMD on disk too, when the file
    /// names the old one: a primary only in memory is a change a client has
    /// not confirmed yet (the Displays window's 10 second question), and other
    /// unconfirmed changes are not written with it.
    fn save_primary_callback(&mut self, old: &crate::primary::Primary, connector: &str, identity: Option<&str>, path: &Path) {
        use crate::primary;
        if self.file_text.is_empty() {
            return;
        }
        let Ok(mut file) = Cfg::load(&self.file_text) else { return };
        let (user, saved) = primary::parse_primary_callback(&file.callback);
        if saved.map(|saved| saved.output).as_deref() != Some(old.output.as_str()) {
            return;
        }
        file.callback = primary::compose_primary_callback_with(&user, Some(connector), identity);
        let text = file.file_text();
        if text == self.file_text {
            return;
        }
        match write_atomic(path, &text) {
            Ok(()) => {
                self.file_text = text;
                self.note(Level::Info, &format!("Wrote {}", path.display()));
            }
            Err(error) => self.note(Level::Warning, &format!("Could not write {}: {error}", path.display())),
        }
    }

    /// Ask the compositor, with a test that changes nothing, whether the next
    /// unknown head takes adaptive sync in its current mode.
    fn probe(&mut self, qh: &QueueHandle<Self>) {
        let (Some(manager), Some(serial)) = (self.manager.clone(), self.serial) else { return };
        if self.probe_cancelled == Some(serial) {
            return;
        }
        while let Some(index) = layout::vrr_probe_candidate(&self.heads) {
            let head = &mut self.heads[index];
            head.vrr_probed = head.cur.mode;
            let (id, mode) = (head.id, head.cur.mode);
            if head.cur.vrr {
                self.set_capable(id, true);
                continue;
            }
            // Without the protocol's adaptive sync it stays unknown.
            let Some(proxy) = self.head_proxies.get(&id).filter(|proxy| proxy.version() >= 4) else { continue };
            let configuration = manager.create_configuration(serial, qh, ());
            configuration.enable_head(proxy, qh, ()).set_adaptive_sync(AdaptiveSyncState::Enabled);
            configuration.test();
            self.delta = Delta::Probe(id, mode, serial);
            self.phase = Phase::Outstanding;
            return;
        }
    }

    /// The outcome of a capability test: `None` when it was cancelled. False
    /// when no test was in flight.
    fn finish_probe(&mut self, capable: Option<bool>) -> bool {
        let Delta::Probe(id, mode, serial) = self.delta else { return false };
        self.delta = Delta::None;
        match capable {
            Some(capable) => {
                self.probe_cancelled = None;
                self.set_capable(id, capable);
            }
            None => {
                // Tested again with the next serial.
                self.probe_cancelled = Some(serial);
                if let Some(head) = self.head_mut(id).filter(|head| head.vrr_probed == mode) {
                    head.vrr_probed = None;
                }
            }
        }
        true
    }

    fn set_capable(&mut self, id: u32, capable: bool) {
        let Some(head) = self.head_mut(id) else { return };
        if head.vrr_capable == Some(capable) {
            return;
        }
        head.vrr_capable = Some(capable);
        let message = if capable {
            format!("{}: adaptive sync is available", head.name)
        } else {
            format!("{}: adaptive sync is not available (the compositor refused a test)", head.name)
        };
        self.log(Level::Info, &message);
    }

    fn handle_success(&mut self) {
        self.retries = 0;
        match self.delta {
            // A successful mode change is not always reported.
            Delta::Mode(head, mode) => {
                if let Some(head) = self.head_mut(head) {
                    head.cur.mode = Some(mode);
                }
            }
            Delta::None | Delta::Probe(..) => {}
        }
        let summary = std::mem::take(&mut self.summary);
        self.log(Level::Info, &format!("Changes successful: {summary}"));
        let message = if summary.is_empty() { tr!("Display changes applied.") } else { summary };
        self.callback(Level::Info, &message);
        self.delta = Delta::None;
    }

    fn handle_failure(&mut self) {
        let delta = std::mem::replace(&mut self.delta, Delta::None);
        match delta {
            Delta::Mode(id, mode_id) => {
                let Some(head) = self.head_mut(id) else { return };
                let name = head.name.clone();
                if let Some(index) = head.modes.iter().position(|mode| mode.id == mode_id) {
                    let mode = head.modes.remove(index);
                    head.modes_failed.push(mode);
                    // The current mode may be misreported after a failure.
                    head.cur.mode = None;
                    let message = tr!("{name}: could not set {width}x{height} at {hz} Hz. Trying another mode.", name = name.as_str(),
                                      width = mode.width.to_string(), height = mode.height.to_string(), hz = mode.hz().to_string());
                    self.log(Level::Error, &message);
                    self.callback(Level::Error, &message);
                }
            }
            Delta::Probe(..) => {}
            Delta::None => {
                // Not fatal: exiting would only repeat this through the service's
                // restarts. Wait until something changes instead.
                let message = tr!("The compositor refused the display layout: {details}", details = self.summary.as_str());
                self.log(Level::Error, &message);
                self.callback(Level::Error, &message);
                self.blocked = true;
            }
        }
    }

    fn apply(&mut self, qh: &QueueHandle<Self>) {
        let plan = layout::plan(&self.heads);
        if plan == Plan::Nothing {
            return;
        }
        let (Some(manager), Some(serial)) = (self.manager.clone(), self.serial) else { return };
        let configuration = manager.create_configuration(serial, qh, ());
        self.delta = Delta::None;
        match plan {
            Plan::Nothing => unreachable!(),
            Plan::Reapply(index) => {
                let head = &mut self.heads[index];
                head.reapply = false;
                self.summary = tr!("{name}: reapplying settings.", name = head.name.as_str());
                if let Some(proxy) = self.head_proxies.get(&head.id) {
                    configuration.disable_head(proxy);
                }
            }
            Plan::Mode(index) => {
                let head = &self.heads[index];
                let Some(mode_id) = head.des.mode else { return configuration.destroy() };
                let (Some(proxy), Some(mode)) = (self.head_proxies.get(&head.id), self.mode_proxies.get(&mode_id)) else { return configuration.destroy() };
                self.delta = Delta::Mode(head.id, mode_id);
                self.summary = describe_mode(head, mode_id);
                configuration.enable_head(proxy, qh, ()).set_mode(mode);
            }
            Plan::All(indices) => {
                let mut summary = Vec::new();
                for index in indices {
                    let head = &self.heads[index];
                    let Some(proxy) = self.head_proxies.get(&head.id) else { continue };
                    if head.des.enabled {
                        let change = configuration.enable_head(proxy, qh, ());
                        change.set_scale(f64::from(head.des.scale) / 256.0);
                        change.set_position(head.des.x, head.des.y);
                        change.set_transform(transform(head.des.transform));
                        summary.push(tr!("{name}: scale {scale} at position {x}, {y}.", name = head.name.as_str(), scale = (f64::from(head.des.scale) / 256.0).to_string(),
                                         x = head.des.x.to_string(), y = head.des.y.to_string()));
                    } else {
                        configuration.disable_head(proxy);
                        summary.push(tr!("{name}: off.", name = head.name.as_str()));
                    }
                }
                self.summary = summary.join("\n");
            }
        }
        configuration.apply();
        self.phase = Phase::Outstanding;
    }

    // ------------------------------------------------------------- state

    fn head_value(&self, head: &Head) -> Value {
        let mode_value = |mode: &Mode| json!({"WIDTH": mode.width, "HEIGHT": mode.height, "REFRESH_MHZ": mode.mhz});
        let state = |state: &layout::State| {
            let mut out = Map::new();
            if state.scale != 0 {
                out.insert("SCALE".into(), json!(f64::from(state.scale) / 256.0));
            }
            out.insert("ENABLED".into(), state.enabled.into());
            out.insert("X".into(), state.x.into());
            out.insert("Y".into(), state.y.into());
            out.insert("VRR".into(), state.vrr.into());
            out.insert("TRANSFORM".into(), config::transform_name(state.transform).into());
            if let Some(mode) = state.mode.and_then(|id| head.modes.iter().find(|mode| mode.id == id)) {
                out.insert("MODE".into(), mode_value(mode));
            }
            Value::Object(out)
        };
        let mut out = Map::new();
        out.insert("NAME".into(), head.name.clone().into());
        out.insert("DESCRIPTION".into(), head.description.clone().into());
        out.insert("MAKE".into(), head.make.clone().into());
        out.insert("MODEL".into(), head.model.clone().into());
        out.insert("SERIAL_NUMBER".into(), head.serial.clone().into());
        out.insert("WIDTH_MM".into(), head.width_mm.into());
        out.insert("HEIGHT_MM".into(), head.height_mm.into());
        out.insert("CURRENT".into(), state(&head.cur));
        out.insert("DESIRED".into(), state(&head.des));
        out.insert("OVERRIDES".into(), match head.override_enabled {
            Some(enabled) => json!({"DISABLED": enabled}),
            None => json!({}),
        });
        if let Some(mode) = head.preferred.and_then(|id| head.modes.iter().find(|mode| mode.id == id)) {
            out.insert("MODE_PREFERRED".into(), mode_value(mode));
        }
        out.insert("MODES".into(), head.modes.iter().map(mode_value).collect());
        out.insert("MODES_FAILED".into(), head.modes_failed.iter().map(mode_value).collect());
        out.insert("VRR_MODE".into(), layout::vrr_mode(&self.cfg, head, &self.heads).name().into());
        if let Some(mirror) = self.mirrors.iter().find(|mirror| mirror.output == head.name && mirror.active) {
            out.insert("MIRROR".into(), mirror.source.clone().into());
        }
        if let Some(capable) = head.vrr_capable {
            out.insert("VRR_CAPABLE".into(), capable.into());
        }
        Value::Object(out)
    }

    fn reply(&self, done: bool, with_state: bool, messages: Vec<Value>, rc: i64) -> Value {
        let mut out = Map::new();
        out.insert("DONE".into(), done.into());
        if with_state {
            out.insert("CFG".into(), self.cfg.to_value());
            let mut state = Map::new();
            if let Some(closed) = self.lid {
                state.insert("LID".into(), json!({"CLOSED": closed, "DEVICE_PATH": ""}));
            }
            if let Some(supported) = self.mirror_supported {
                state.insert("MIRROR_SUPPORTED".into(), supported.into());
            }
            if !self.heads.is_empty() {
                state.insert("HEADS".into(), self.heads.iter().map(|head| self.head_value(head)).collect());
            }
            out.insert("STATE".into(), Value::Object(state));
        }
        if !messages.is_empty() {
            out.insert("MESSAGES".into(), Value::Array(messages));
        }
        out.insert("RC".into(), rc.into());
        Value::Object(out)
    }

    // --------------------------------------------------------------- ipc

    fn finish_operation(&mut self) {
        if self.phase != Phase::Idle || self.mirror_wait {
            return;
        }
        let Some(operation) = self.operation.take() else { return };
        let reply = self.reply(true, true, operation.messages, operation.rc);
        send(operation.client, &operation.command, &reply);
    }

    fn receive(&mut self, listener: &UnixListener) {
        let Ok((mut client, _)) = listener.accept() else { return };
        let _ = client.set_nonblocking(false);
        let _ = client.set_write_timeout(Some(Duration::from_secs(2)));
        if self.operation.is_some() {
            let reply = self.reply(true, false, Vec::new(), RC_IN_PROGRESS);
            return send(client, "", &reply);
        }
        let Some(text) = read_request(&mut client) else { return };
        let Ok(request) = crate::compat::yaml::load(&text) else {
            let reply = self.reply(true, false, Vec::new(), RC_BAD_REQUEST);
            return send(client, "", &reply);
        };
        let command = request.get("OP").and_then(Value::as_str).unwrap_or("").to_owned();
        let mut from = Partial::from_value(request.get("CFG").unwrap_or(&Value::Null));
        self.operation = Some(Operation { client, command: command.clone(), rc: 0, messages: Vec::new() });
        match command.as_str() {
            "GET" | "LIST" => {}
            "CFG_WRITE" => self.write_config(),
            "REAPPLY" => {
                self.blocked = false;
                for head in &mut self.heads {
                    head.reapply = true;
                }
            }
            "CFG_SET" | "CFG_DEL" | "CFG_TOGGLE" => {
                layout::apply_disabled_overrides(&self.cfg, &mut self.heads, &command, &mut from.disabled);
                let merged = match command.as_str() {
                    "CFG_SET" => self.cfg.merged_set(&from),
                    "CFG_DEL" => self.cfg.merged_del(&from),
                    _ => self.cfg.merged_toggle(&from),
                };
                if merged != self.cfg {
                    self.cfg = merged;
                    self.vrr_sync = true;
                    self.primary_sync = true;
                    self.settings_changed_mirrors();
                }
                self.blocked = false;
            }
            _ => {
                let operation = self.operation.take().unwrap();
                let reply = self.reply(true, false, Vec::new(), RC_BAD_REQUEST);
                send(operation.client, "", &reply);
            }
        }
    }

    fn write_config(&mut self) {
        if self.login_screen {
            return;
        }
        let text = self.cfg.file_text();
        let path = config::config_path();
        match write_atomic(&path, &text) {
            Ok(()) => {
                self.file_text = text;
                self.log(Level::Info, &format!("Wrote {}", path.display()));
            }
            Err(error) => {
                let message = tr!("Could not write {path}: {error}", path = path.display().to_string(), error = error.to_string());
                self.log(Level::Error, &message);
            }
        }
    }

    /// cfg.yaml changed on disk. A file that does not parse changes nothing.
    fn reload(&mut self) {
        if self.login_screen {
            return;
        }
        let path = config::config_path();
        let Ok(text) = std::fs::read_to_string(&path) else { return };
        if text == self.file_text {
            return;
        }
        self.file_text = text;
        match Cfg::load(&self.file_text) {
            Ok(cfg) => {
                self.cfg = cfg;
                self.blocked = false;
                self.vrr_sync = true;
                self.primary_sync = true;
                self.settings_changed_mirrors();
            }
            Err(error) => {
                let message = tr!("Keeping the current display layout: {path} could not be read: {error}", path = path.display().to_string(), error = error);
                self.log(Level::Error, &message);
            }
        }
    }
}

fn describe_mode(head: &Head, mode_id: u32) -> String {
    match head.modes.iter().find(|mode| mode.id == mode_id) {
        Some(mode) => tr!("{name}: {width}x{height} at {hz} Hz.", name = head.name.as_str(), width = mode.width.to_string(),
                          height = mode.height.to_string(), hz = mode.hz().to_string()),
        None => head.name.clone(),
    }
}

fn transform(value: i32) -> wl_output::Transform {
    match value {
        1 => wl_output::Transform::_90,
        2 => wl_output::Transform::_180,
        3 => wl_output::Transform::_270,
        4 => wl_output::Transform::Flipped,
        5 => wl_output::Transform::Flipped90,
        6 => wl_output::Transform::Flipped180,
        7 => wl_output::Transform::Flipped270,
        _ => wl_output::Transform::Normal,
    }
}

/// `tessel-wc --reconfigure`, not waited for: children of the daemon are reaped
/// by the kernel (SIGCHLD is ignored), so there is no exit status to read.
fn reconfigure_labwc() -> (bool, Option<String>) {
    let mut command = std::process::Command::new("tessel-wc");
    command.arg("--reconfigure").stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null());
    // SAFETY: only async-signal-safe calls between fork and exec.
    unsafe {
        command.pre_exec(|| {
            libc::signal(libc::SIGCHLD, libc::SIG_DFL);
            Ok(())
        });
    }
    match command.spawn() {
        Ok(_) => (true, None),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => (false, Some("tessel-wc is not installed".into())),
        Err(error) => (false, Some(error.to_string())),
    }
}

fn write_atomic(path: &Path, text: &str) -> std::io::Result<()> {
    let directory = path.parent().ok_or(std::io::ErrorKind::InvalidInput)?;
    std::fs::create_dir_all(directory)?;
    let temporary = directory.join(format!(".cfg.yaml.{}", std::process::id()));
    std::fs::write(&temporary, text)?;
    std::fs::rename(&temporary, path)
}

/// Clients send the whole request, then wait for the answer without closing.
fn read_request(client: &mut UnixStream) -> Option<String> {
    let _ = client.set_read_timeout(Some(Duration::from_secs(2)));
    let mut data = Vec::new();
    let mut chunk = [0u8; 65536];
    let count = client.read(&mut chunk).ok()?;
    data.extend_from_slice(&chunk[..count]);
    // Anything longer arrives right behind the first chunk.
    let _ = client.set_read_timeout(Some(Duration::from_millis(20)));
    while let Ok(count) = client.read(&mut chunk) {
        if count == 0 || data.len() > 16 * 1024 * 1024 {
            break;
        }
        data.extend_from_slice(&chunk[..count]);
    }
    String::from_utf8(data).ok()
}

/// GET answers with a mapping, other operations with a one-item sequence.
fn send(mut client: UnixStream, command: &str, reply: &Value) {
    let value = if command == "GET" { reply.clone() } else { json!([reply]) };
    let _ = client.write_all(crate::compat::yaml::safe_dump(&value).as_bytes());
}

// --------------------------------------------------------------- wayland

impl Dispatch<wl_registry::WlRegistry, ()> for Daemon {
    fn event(state: &mut Self, registry: &wl_registry::WlRegistry, event: wl_registry::Event, _: &(), _: &Connection, qh: &QueueHandle<Self>) {
        if let wl_registry::Event::Global { name, interface, version } = event {
            if interface == Manager::interface().name && state.manager.is_none() {
                state.manager = Some(registry.bind(name, version.min(MANAGER_VERSION), qh, ()));
            }
        }
    }
}

impl Dispatch<Manager, ()> for Daemon {
    fn event(state: &mut Self, _: &Manager, event: zwlr_output_manager_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match event {
            zwlr_output_manager_v1::Event::Head { head } => {
                let id = head.id().protocol_id();
                state.head_proxies.insert(id, head);
                state.heads.push(Head { id, ..Default::default() });
            }
            zwlr_output_manager_v1::Event::Done { serial } => {
                state.serial = Some(serial);
                // Monitors changed, so a refused layout may work now.
                state.blocked = false;
                state.vrr_sync = true;
                state.primary_sync = true;
                state.mirror_sync = true;
            }
            zwlr_output_manager_v1::Event::Finished => state.manager = None,
            _ => {}
        }
    }

    event_created_child!(Daemon, Manager, [
        zwlr_output_manager_v1::EVT_HEAD_OPCODE => (HeadProxy, ()),
    ]);
}

impl Dispatch<HeadProxy, ()> for Daemon {
    fn event(state: &mut Self, proxy: &HeadProxy, event: zwlr_output_head_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        use zwlr_output_head_v1::Event as E;
        let id = proxy.id().protocol_id();
        if let E::Finished = event {
            state.heads.retain(|head| head.id != id);
            state.head_proxies.remove(&id);
            if proxy.version() >= 3 {
                proxy.release();
            }
            return;
        }
        if let E::Mode { mode } = event {
            let mode_id = mode.id().protocol_id();
            state.mode_owner.insert(mode_id, id);
            state.mode_proxies.insert(mode_id, mode);
            if let Some(head) = state.head_mut(id) {
                head.modes.push(Mode { id: mode_id, width: 0, height: 0, mhz: 0 });
            }
            return;
        }
        let Some(head) = state.head_mut(id) else { return };
        match event {
            E::Name { name } => head.name = name,
            E::Description { description } => head.description = description,
            E::PhysicalSize { width, height } => (head.width_mm, head.height_mm) = (width, height),
            E::Enabled { enabled } => head.cur.enabled = enabled != 0,
            E::CurrentMode { mode } => head.cur.mode = Some(mode.id().protocol_id()),
            E::Position { x, y } => (head.cur.x, head.cur.y) = (x, y),
            E::Transform { transform } => {
                if let WEnum::Value(transform) = transform {
                    head.cur.transform = u32::from(transform) as i32;
                }
            }
            E::Scale { scale } => head.cur.scale = (scale * 256.0).round() as i32,
            E::Make { make } => head.make = make,
            E::Model { model } => head.model = model,
            E::SerialNumber { serial_number } => head.serial = serial_number,
            E::AdaptiveSync { state } => head.cur.vrr = matches!(state, WEnum::Value(AdaptiveSyncState::Enabled)),
            _ => {}
        }
    }

    event_created_child!(Daemon, HeadProxy, [
        zwlr_output_head_v1::EVT_MODE_OPCODE => (ModeProxy, ()),
    ]);
}

impl Dispatch<ModeProxy, ()> for Daemon {
    fn event(state: &mut Self, proxy: &ModeProxy, event: zwlr_output_mode_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        use zwlr_output_mode_v1::Event as E;
        let id = proxy.id().protocol_id();
        let Some(&owner) = state.mode_owner.get(&id) else { return };
        if let E::Finished = event {
            state.mode_owner.remove(&id);
            state.mode_proxies.remove(&id);
            if let Some(head) = state.head_mut(owner) {
                head.modes.retain(|mode| mode.id != id);
                head.modes_failed.retain(|mode| mode.id != id);
            }
            if proxy.version() >= 3 {
                proxy.release();
            }
            return;
        }
        let Some(head) = state.head_mut(owner) else { return };
        if let E::Preferred = event {
            head.preferred = Some(id);
            return;
        }
        let Some(mode) = head.modes.iter_mut().find(|mode| mode.id == id) else { return };
        match event {
            E::Size { width, height } => (mode.width, mode.height) = (width, height),
            E::Refresh { refresh } => mode.mhz = refresh,
            _ => {}
        }
    }
}

impl Dispatch<Configuration, ()> for Daemon {
    fn event(state: &mut Self, proxy: &Configuration, event: zwlr_output_configuration_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        state.phase = match event {
            zwlr_output_configuration_v1::Event::Succeeded => Phase::Succeeded,
            zwlr_output_configuration_v1::Event::Failed => Phase::Failed,
            zwlr_output_configuration_v1::Event::Cancelled => Phase::Cancelled,
            _ => return,
        };
        proxy.destroy();
    }
}

impl Dispatch<ConfigHead, ()> for Daemon {
    fn event(_: &mut Self, _: &ConfigHead, _: <ConfigHead as Proxy>::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

// ------------------------------------------------------------------- lid

/// logind's view of the lid: `None` without a lid or with LAPTOP_LID_MONITOR off.
fn read_lid(bus: Option<&gio::DBusConnection>, monitor: bool) -> Lid {
    if !monitor {
        return None;
    }
    let property = |name: &str| -> Option<bool> {
        use glib::prelude::*;
        let reply = bus?.call_sync(Some("org.freedesktop.login1"), "/org/freedesktop/login1", "org.freedesktop.DBus.Properties", "Get",
            Some(&("org.freedesktop.login1.Manager", name).to_variant()), None, gio::DBusCallFlags::NONE, 1000, None::<&gio::Cancellable>).ok()?;
        reply.child_value(0).as_variant()?.get::<bool>()
    };
    if property("LidPresent") == Some(true) { property("LidClosed") } else { None }
}

// ------------------------------------------------------------------ main

fn read_config() -> (Cfg, String) {
    for path in config::read_candidates() {
        let Ok(text) = std::fs::read_to_string(&path) else { continue };
        match Cfg::load(&text) {
            Ok(cfg) => {
                let own = path == config::config_path();
                return (cfg, if own { text } else { String::new() });
            }
            Err(error) => eprintln!("tessel-displays: ERROR: {} does not parse, using defaults: {error}", path.display()),
        }
        break;
    }
    (Cfg::default(), String::new())
}

/// Held for the daemon's life: a second copy must not fight over the monitors.
fn take_lock() -> Option<std::fs::File> {
    let path = tessel_core::paths::runtime_dir().join("tessel-displays.lock");
    let file = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(path).ok()?;
    // SAFETY: flock on a descriptor this function owns.
    (unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0).then_some(file)
}

fn watch_config_directory() -> Option<OwnedFd> {
    let directory = config::config_path().parent()?.to_path_buf();
    std::fs::create_dir_all(&directory).ok()?;
    let path = std::ffi::CString::new(directory.to_string_lossy().as_bytes()).ok()?;
    // SAFETY: a new descriptor and a valid path.
    unsafe {
        let fd = libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC);
        if fd < 0 {
            return None;
        }
        libc::inotify_add_watch(fd, path.as_ptr(), libc::IN_CLOSE_WRITE | libc::IN_MOVED_TO);
        Some(OwnedFd::from_raw_fd(fd))
    }
}

struct Loop {
    daemon: RefCell<Daemon>,
    queue: RefCell<EventQueue<Daemon>>,
    conn: Connection,
    quit: glib::MainLoop,
    /// Counts XWayland primary requests: an older one's tries stop.
    primary_generation: std::cell::Cell<u64>,
}

impl Loop {
    /// Dispatch what was read, take the next step, tell any waiting client.
    fn settle(self: &Rc<Self>) {
        let mut daemon = self.daemon.borrow_mut();
        let mut queue = self.queue.borrow_mut();
        let qh = queue.handle();
        if queue.dispatch_pending(&mut daemon).is_err() {
            return self.quit.quit();
        }
        if daemon.manager.is_none() {
            eprintln!("tessel-displays: the compositor's output manager went away");
            return self.quit.quit();
        }
        let waited = daemon.mirror_wait;
        daemon.act(&qh);
        daemon.finish_operation();
        let xwayland_primary = daemon.xwayland_primary.take();
        if daemon.mirror_wait && !waited {
            let this = self.clone();
            glib::timeout_add_local_once(MIRROR_SETTLE, move || {
                this.daemon.borrow_mut().mirror_wait = false;
                this.settle();
            });
        }
        let _ = self.conn.flush();
        drop((daemon, queue));
        match xwayland_primary {
            Some(Some(output)) => self.make_xwayland_primary(output),
            // Tries for a monitor that went away stop.
            Some(None) => self.primary_generation.set(self.primary_generation.get() + 1),
            None => {}
        }
    }

    /// Have XRandR make `output` primary, verified, trying again every
    /// half second for a few seconds while XWayland catches up.
    fn make_xwayland_primary(self: &Rc<Self>, output: String) {
        if std::env::var_os("DISPLAY").is_none_or(|display| display.is_empty()) {
            return self.daemon.borrow().note(Level::Debug, "No DISPLAY: no XWayland primary output to set.");
        }
        let generation = self.primary_generation.get() + 1;
        self.primary_generation.set(generation);
        let mut job = crate::primary::XwaylandPrimary::new(&output);
        let this = self.clone();
        glib::timeout_add_local(crate::primary::XWAYLAND_RETRY_DELAY, move || {
            if this.primary_generation.get() != generation {
                return ControlFlow::Break;
            }
            let note = |level, message: &str| match this.daemon.try_borrow() {
                Ok(daemon) => daemon.note(level, message),
                Err(_) => eprintln!("tessel-displays: {}: {message}", level.name()),
            };
            match job.attempt("xrandr") {
                crate::primary::Attempt::Done => {
                    note(Level::Debug, &format!("XWayland primary output: {} (try {})", job.output, job.tries));
                    ControlFlow::Break
                }
                crate::primary::Attempt::Retry(_) => ControlFlow::Continue,
                crate::primary::Attempt::GaveUp(error) => {
                    note(Level::Warning, &format!("Could not make {} XWayland's primary output: {error}", job.output));
                    ControlFlow::Break
                }
            }
        });
    }
}

/// The login screen's layout from `text` (`/etc/tessel/login/displays.json`,
/// JSON being YAML): only what arranges screens is kept. The file is checked
/// when it is written; this drops a callback, adaptive sync choices and debug
/// logging again so that nothing but the layout can ever come from it.
pub fn login_screen_cfg(text: &str) -> Result<Cfg, String> {
    let mut cfg = Cfg::load(text)?;
    cfg.callback.clear();
    cfg.vrr_off.clear();
    cfg.vrr_always.clear();
    cfg.vrr_auto.clear();
    cfg.mirrors.clear();
    cfg.threshold = Level::Warning;
    Ok(cfg)
}

/// `tessel-displays --login-screen FILE`. Returns the process exit code.
/// Without FILE (no layout chosen for the login screen) the defaults apply:
/// every screen at its best mode (`layout::best_mode`), not the compositor's
/// preferred one.
pub fn run_login_screen(path: &Path) -> i32 {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => {
            eprintln!("tessel-displays: could not read {}: {error}", path.display());
            return 1;
        }
    };
    match login_screen_cfg(&text) {
        Ok(cfg) => serve(Daemon::for_login_screen(cfg)),
        Err(error) => {
            eprintln!("tessel-displays: {} does not parse: {error}", path.display());
            1
        }
    }
}

/// `tessel-displays --daemon`. Returns the process exit code.
pub fn run() -> i32 {
    let (cfg, file_text) = read_config();
    serve(Daemon::new(cfg, file_text))
}

fn serve(mut daemon: Daemon) -> i32 {
    // SAFETY: at startup, before any thread or child exists. Callbacks reset this.
    unsafe { libc::signal(libc::SIGCHLD, libc::SIG_IGN) };
    let login_screen = daemon.login_screen;
    // The login screen's daemon is a child of the greeter's own compositor: nothing to share.
    let _lock = if login_screen {
        None
    } else {
        let Some(lock) = take_lock() else {
            eprintln!("tessel-displays: another daemon is already running");
            return 1;
        };
        Some(lock)
    };
    let conn = match Connection::connect_to_env() {
        Ok(conn) => conn,
        Err(error) => {
            eprintln!("tessel-displays: could not connect to the compositor: {error}");
            return 1;
        }
    };
    let bus = tessel_core::bus::shared_sync(gio::BusType::System).ok();
    daemon.lid = read_lid(bus.as_ref(), daemon.cfg.lid_monitor);

    let mut queue = conn.new_event_queue::<Daemon>();
    let qh = queue.handle();
    conn.display().get_registry(&qh, ());
    // Twice: the first binds the manager, the second brings its heads and modes.
    for _ in 0..2 {
        if let Err(error) = queue.roundtrip(&mut daemon) {
            eprintln!("tessel-displays: {error}");
            return 1;
        }
    }
    if daemon.manager.is_none() {
        eprintln!("tessel-displays: this compositor has no output management");
        return 1;
    }

    let socket = (!login_screen).then(socket_path);
    let listener = match &socket {
        None => None,
        Some(socket) => {
            let _ = std::fs::remove_file(socket);
            match UnixListener::bind(socket) {
                Ok(listener) => {
                    let _ = listener.set_nonblocking(true);
                    Some(listener)
                }
                Err(error) => {
                    eprintln!("tessel-displays: could not listen on {}: {error}", socket.display());
                    return 1;
                }
            }
        }
    };

    let quit = glib::MainLoop::new(None, false);
    let state = Rc::new(Loop { daemon: RefCell::new(daemon), queue: RefCell::new(queue), conn: conn.clone(), quit: quit.clone(),
                             primary_generation: Default::default() });

    let source = state.clone();
    let wayland_fd = conn.backend().poll_fd().as_raw_fd();
    tessel_core::glib_compat::unix_fd_add_local(wayland_fd, glib::IOCondition::IN | glib::IOCondition::HUP | glib::IOCondition::ERR, move |_, _| {
        let guard = source.queue.borrow().prepare_read();
        if let Some(guard) = guard {
            if guard.read().is_err() {
                source.quit.quit();
                return ControlFlow::Break;
            }
        }
        source.settle();
        ControlFlow::Continue
    });

    if let Some(listener) = listener {
        let source = state.clone();
        tessel_core::glib_compat::unix_fd_add_local(listener.as_raw_fd(), glib::IOCondition::IN, move |_, _| {
            source.daemon.borrow_mut().receive(&listener);
            source.settle();
            ControlFlow::Continue
        });
    }

    let inotify = if login_screen { None } else { watch_config_directory() };
    if let Some(fd) = &inotify {
        let source = state.clone();
        let raw = fd.as_raw_fd();
        tessel_core::glib_compat::unix_fd_add_local(raw, glib::IOCondition::IN, move |_, _| {
            let mut buffer = [0u8; 4096];
            // SAFETY: the descriptor outlives the main loop; the buffer is ours.
            while unsafe { libc::read(raw, buffer.as_mut_ptr().cast(), buffer.len()) } > 0 {}
            source.daemon.borrow_mut().reload();
            source.settle();
            ControlFlow::Continue
        });
    }

    if bus.is_some() {
        let source = state.clone();
        glib::timeout_add_seconds_local(LID_POLL_SECONDS, move || {
            let monitor = source.daemon.borrow().cfg.lid_monitor;
            let lid = read_lid(bus.as_ref(), monitor);
            let changed = {
                let mut daemon = source.daemon.borrow_mut();
                let changed = daemon.lid != lid;
                if changed {
                    daemon.lid = lid;
                    daemon.blocked = false;
                }
                changed
            };
            if changed {
                source.settle();
            }
            ControlFlow::Continue
        });
    }

    for signal in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
        let quit = quit.clone();
        tessel_core::glib_compat::unix_signal_add_local(signal, move || {
            quit.quit();
            ControlFlow::Break
        });
    }

    state.settle();
    quit.run();
    if let Some(socket) = socket {
        let _ = std::fs::remove_file(&socket);
    }
    drop(inotify);
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn daemon_with_head(cfg: Cfg) -> Daemon {
        let mut daemon = Daemon::new(cfg, String::new());
        daemon.heads.push(Head { id: 1, name: "DP-2".into(), description: "Dell Inc. AW3225QF (DP-2)".into(),
                                 cur: layout::State { enabled: true, mode: Some(10), vrr: true, ..Default::default() }, ..Default::default() });
        daemon
    }

    #[test]
    fn the_state_names_each_screens_adaptive_sync_mode_and_capability() {
        let mut daemon = daemon_with_head(Cfg::default());
        let value = daemon.head_value(&daemon.heads[0]);
        assert_eq!(value["VRR_MODE"], json!("off"), "in no list is off");
        assert!(value.get("VRR_CAPABLE").is_none(), "unknown is left out");
        daemon.cfg.vrr_auto = vec!["DP-2".into()];
        assert_eq!(daemon.head_value(&daemon.heads[0])["VRR_MODE"], json!("auto"));
        assert_eq!(value["CURRENT"]["VRR"], json!(true), "VRR is what the screen does right now");
        daemon.cfg.vrr_always = vec!["DP-2".into()];
        daemon.heads[0].vrr_capable = Some(false);
        let value = daemon.head_value(&daemon.heads[0]);
        assert_eq!((value["VRR_MODE"].clone(), value["VRR_CAPABLE"].clone()), (json!("always"), json!(false)));
        daemon.cfg.vrr_off = vec!["aw3225qf".into()];
        daemon.heads[0].vrr_capable = Some(true);
        let value = daemon.head_value(&daemon.heads[0]);
        assert_eq!((value["VRR_MODE"].clone(), value["VRR_CAPABLE"].clone()), (json!("off"), json!(true)));
        let reply = daemon.reply(true, true, Vec::new(), 0);
        assert_eq!(reply["CFG"]["VRR_ALWAYS"], json!(["DP-2"]));
        assert_eq!(reply["STATE"]["HEADS"][0]["VRR_MODE"], json!("off"));
    }

    /// What Global Settings → Login Screen saves (tessel-login-helper writes
    /// `login_displays::file_text`, pretty JSON) for a rotated side screen.
    const LOGIN_LAYOUT: &str = "{\n  \"PRIMARY\": \"DP-2\",\n  \"ARRANGE\": \"ROW\",\n  \"ALIGN\": \"MIDDLE\",\n  \"ORDER\": [\n    \"UGU UGREEN-UHD 0x01000E00 (HDMI-A-1)\",\n    \"Dell Inc. AW3225QF (DP-2)\"\n  ],\n  \"SCALE\": {\n    \"DP-2\": 1.25\n  },\n  \"MODE\": {\n    \"DP-2\": {\n      \"WIDTH\": 3840,\n      \"HEIGHT\": 2160,\n      \"HZ\": 59.94\n    }\n  },\n  \"TRANSFORM\": {\n    \"HDMI-A-1\": \"90\"\n  },\n  \"DISABLED\": null\n}\n";

    fn three_heads(cfg: &str) -> Daemon {
        let mut daemon = Daemon::new(Cfg::load(cfg).unwrap(), String::new());
        for (id, name, description) in [(1, "DP-2", "Dell Inc. AW3225QF (DP-2)"), (2, "HDMI-A-1", "Epson PJ 7 (HDMI-A-1)"), (3, "eDP-1", "BOE 0x0CBF (eDP-1)")] {
            daemon.heads.push(Head {
                id, name: name.into(), description: description.into(), make: "x".into(), modes: vec![Mode { id: id * 10, width: 1920, height: 1080, mhz: 60_000 }],
                cur: layout::State { enabled: true, mode: Some(id * 10), scale: 256, ..Default::default() }, ..Default::default()
            });
        }
        daemon
    }

    /// The compositor's side: it keeps the wishes and logs the requests.
    struct Compositor(RefCell<(Vec<Mirror>, Vec<String>)>, bool, &'static str);

    impl Compositor {
        fn request(&self, command: &str) -> std::io::Result<Reply> {
            let mut state = self.0.borrow_mut();
            state.1.push(command.to_owned());
            let mut error = String::new();
            if let [_, output, source] = command.split(' ').collect::<Vec<_>>()[..] {
                if source != "off" && !self.2.is_empty() {
                    error = self.2.into();
                } else {
                    state.0.retain(|mirror| mirror.output != output);
                    if source != "off" {
                        state.0.push(Mirror { output: output.into(), source: source.into(), active: true });
                    }
                }
            }
            Ok(Reply { supported: self.1, mirrors: if self.1 { state.0.clone() } else { Vec::new() }, error })
        }

        fn asked(&self) -> Vec<String> { std::mem::take(&mut self.0.borrow_mut().1) }
    }

    #[test]
    fn mirrors_are_asked_for_once_and_reported() {
        let wc = Compositor(Default::default(), true, "");
        let request = |command: &str| wc.request(command);
        let mut daemon = three_heads("MIRROR:\n  Epson PJ 7 (HDMI-A-1): Dell Inc. AW3225QF (DP-2)\n");
        assert!(daemon.sync_mirrors(&request));
        assert_eq!(wc.asked(), ["status", "mirror-output HDMI-A-1 DP-2"]);
        assert!(!daemon.sync_mirrors(&request), "only after a change");
        daemon.mirror_sync = true;
        assert!(!daemon.sync_mirrors(&request));
        assert_eq!(wc.asked(), ["status"], "it is as asked for");
        let reply = daemon.reply(true, true, Vec::new(), 0);
        assert_eq!(reply["STATE"]["MIRROR_SUPPORTED"], json!(true));
        assert_eq!(reply["STATE"]["HEADS"][1]["MIRROR"], json!("DP-2"));
        assert!(reply["STATE"]["HEADS"][0].get("MIRROR").is_none());
        assert_eq!(reply["CFG"]["MIRROR"], json!({"Epson PJ 7 (HDMI-A-1)": "Dell Inc. AW3225QF (DP-2)"}));
        // The row is the two others'; the mirror stays where the compositor says it is.
        layout::desire(&daemon.cfg, &mut daemon.heads, None);
        assert_eq!(daemon.heads.iter().map(|head| head.des.x).collect::<Vec<_>>(), [0, 0, 1920]);
        assert!(daemon.heads[1].mirroring);
        // Its source goes off: a screen of its own again.
        daemon.cfg = daemon.cfg.merged_set(&Partial::from_value(&json!({"DISABLED": {"DP-2": null}})));
        layout::desire(&daemon.cfg, &mut daemon.heads, None);
        assert_eq!((daemon.heads[1].mirroring, daemon.heads[1].des.x, daemon.heads[2].des.x), (false, 0, 1920));
        daemon.cfg = daemon.cfg.merged_del(&Partial::from_value(&json!({"MIRROR": {"Epson PJ 7 (HDMI-A-1)": ""}})));
        daemon.settings_changed_mirrors();
        assert!(daemon.sync_mirrors(&request));
        assert_eq!(wc.asked(), ["status", "mirror-output HDMI-A-1 off"]);
    }

    #[test]
    fn without_mirrors_or_support_nothing_is_asked_for() {
        let wc = Compositor(Default::default(), true, "");
        let mut daemon = three_heads("ARRANGE: ROW\n");
        assert!(!daemon.sync_mirrors(&|command| wc.request(command)));
        for _ in 0..3 {
            daemon.mirror_sync = true;
            assert!(!daemon.sync_mirrors(&|command| wc.request(command)));
        }
        assert_eq!(wc.asked(), ["status"], "once, for the window");
        // An older tessel-wc, or none at all: an ordinary layout.
        let old = Compositor(Default::default(), false, "");
        let mut daemon = three_heads("MIRROR:\n  HDMI-A-1: DP-2\n");
        assert!(!daemon.sync_mirrors(&|command| old.request(command)));
        assert_eq!((old.asked(), daemon.mirror_supported), (vec!["status".to_owned()], Some(false)));
        daemon.mirror_sync = true;
        assert!(!daemon.sync_mirrors(&|_| Err(std::io::ErrorKind::NotFound.into())));
        layout::desire(&daemon.cfg, &mut daemon.heads, None);
        assert_eq!(daemon.heads.iter().map(|head| head.des.x).collect::<Vec<_>>(), [0, 1920, 3840]);
    }

    #[test]
    fn a_refused_mirror_is_not_asked_for_again_until_something_changes() {
        let wc = Compositor(Default::default(), true, "The display refused to show the picture.");
        let mut daemon = three_heads("MIRROR:\n  HDMI-A-1: DP-2\nCALLBACK_CMD: \"\"\n");
        for _ in 0..3 {
            daemon.mirror_sync = true;
            assert!(!daemon.sync_mirrors(&|command| wc.request(command)));
        }
        assert_eq!(wc.asked(), ["status", "mirror-output HDMI-A-1 DP-2", "status", "status"]);
        daemon.heads.pop();
        daemon.mirror_sync = true;
        daemon.sync_mirrors(&|command| wc.request(command));
        assert_eq!(wc.asked().len(), 2, "another monitor was unplugged");
        daemon.settings_changed_mirrors();
        daemon.sync_mirrors(&|command| wc.request(command));
        assert_eq!(wc.asked().len(), 2, "other settings");
    }

    #[test]
    fn the_login_screen_layout_file_is_read_as_cfg_yaml() {
        let cfg = login_screen_cfg(LOGIN_LAYOUT).unwrap();
        assert_eq!((cfg.arrange, cfg.align), (config::Arrange::Row, config::Align::Middle));
        assert_eq!(cfg.order, ["UGU UGREEN-UHD 0x01000E00 (HDMI-A-1)", "Dell Inc. AW3225QF (DP-2)"]);
        assert_eq!(cfg.scales, vec![("DP-2".to_owned(), 1.25)]);
        assert_eq!(cfg.modes, vec![("DP-2".to_owned(), config::ModeChoice::Size { width: 3840, height: 2160, mhz: Some(59_940) })]);
        assert_eq!(cfg.transforms, vec![("HDMI-A-1".to_owned(), 1)]);
        assert!(cfg.disabled.is_empty(), "DISABLED: null turns the lid rule off, as in cfg.yaml");
        assert!(login_screen_cfg("{\"TRANSFORM\": ").is_err());
        assert!(login_screen_cfg("[1, 2]").is_err());
    }

    #[test]
    fn the_login_screen_layout_never_brings_a_callback_or_adaptive_sync() {
        // The helper refuses these keys; even a hand-edited file cannot use them.
        let text = "{\"CALLBACK_CMD\": \"touch /tmp/owned\", \"VRR_ALWAYS\": [\"DP-2\"], \"VRR_OFF\": [\"x\"], \"LOG_THRESHOLD\": \"DEBUG\"}";
        let cfg = login_screen_cfg(text).unwrap();
        assert_eq!((cfg.callback.as_str(), cfg.vrr_always.len(), cfg.vrr_off.len(), cfg.threshold), ("", 0, 0, Level::Warning));
        let file = login_screen_cfg("").unwrap();
        assert_eq!(file.callback, "", "not even the default notification");
        let mut daemon = Daemon::for_login_screen(cfg);
        assert!(daemon.login_screen && !daemon.vrr_sync);
        daemon.cfg.callback = "touch /nonexistent-tessel-test/owned".into();
        daemon.callback(Level::Error, "x");
        daemon.vrr_sync = true;
        daemon.heads.push(Head { id: 1, name: "DP-2".into(), ..Default::default() });
        daemon.sync_adaptive_sync();
        assert!(daemon.vrr_sync, "rc.xml is not looked at");
        daemon.reload();
        daemon.write_config();
        assert_eq!(daemon.file_text, "", "cfg.yaml is neither read nor written");
    }

    #[test]
    fn the_login_screen_plans_the_rotated_layout() {
        let mut daemon = Daemon::for_login_screen(login_screen_cfg(LOGIN_LAYOUT).unwrap());
        let mode = |id, width, height, mhz| Mode { id, width, height, mhz };
        let head = |id, name: &str, description: &str, modes: Vec<Mode>| Head {
            id, name: name.into(), description: description.into(), preferred: Some(modes[0].id), width_mm: 600, height_mm: 340,
            cur: layout::State { enabled: true, mode: Some(modes[0].id), scale: 256, ..Default::default() }, modes, ..Default::default()
        };
        daemon.heads = vec![
            head(1, "DP-2", "Dell Inc. AW3225QF (DP-2)", vec![mode(20, 3840, 2160, 239_990), mode(21, 3840, 2160, 59_940)]),
            head(2, "HDMI-A-1", "UGU UGREEN-UHD 0x01000E00 (HDMI-A-1)", vec![mode(10, 1920, 1080, 60_000)]),
        ];
        layout::desire(&daemon.cfg, &mut daemon.heads, None);
        let (dell, side) = (&daemon.heads[0], &daemon.heads[1]);
        assert_eq!((side.des.transform, side.des.x, side.scaled), (1, 0, (1080, 1920)), "the side screen turned, first in ORDER");
        assert_eq!((dell.des.mode, dell.des.scale, dell.des.x), (Some(21), 320, 1080));
        assert_eq!(layout::plan(&daemon.heads), layout::Plan::Mode(0), "the mode first, then positions and rotation");
    }

    #[test]
    fn capability_tests_answer_cancel_and_leave_changes_alone() {
        let mut daemon = daemon_with_head(Cfg::default());
        daemon.heads[0].vrr_probed = Some(10);
        daemon.delta = Delta::Probe(1, Some(10), 7);
        assert!(daemon.finish_probe(None));
        assert_eq!((daemon.probe_cancelled, daemon.heads[0].vrr_probed, daemon.delta), (Some(7), None, Delta::None),
                   "a cancelled test is tried again with a newer serial");
        assert_eq!(layout::vrr_probe_candidate(&daemon.heads), Some(0));
        daemon.delta = Delta::Probe(1, Some(10), 8);
        assert!(daemon.finish_probe(Some(false)));
        assert_eq!((daemon.heads[0].vrr_capable, daemon.probe_cancelled), (Some(false), None));
        daemon.delta = Delta::Probe(1, Some(10), 8);
        assert!(daemon.finish_probe(Some(true)));
        assert_eq!(daemon.heads[0].vrr_capable, Some(true));
        daemon.delta = Delta::Probe(99, None, 8);
        assert!(daemon.finish_probe(Some(true)), "a head that went away is ignored");
        daemon.delta = Delta::Mode(1, 10);
        assert!(!daemon.finish_probe(Some(true)), "the outcome of a real change is not a test's");
        assert_eq!(daemon.delta, Delta::Mode(1, 10));
    }

    #[test]
    fn saved_settings_follow_a_monitor_that_comes_back_on_another_connector() {
        let msi = "Micro-Star Int'l Co., Ltd. MAG 274Q X24 0x01010101";
        let file = format!("MODE:\n  {msi} (DP-2): {{WIDTH: 2560, HEIGHT: 1440, HZ: 239.97}}\nSCALE:\n  {msi} (DP-2): 1.5\nVRR_OFF:\n- {msi} (DP-2)\n");
        let mut daemon = Daemon::new(Cfg::load(&file).unwrap(), file.clone());
        let connect = |daemon: &mut Daemon, id: u32, connector: &str| {
            daemon.heads.push(Head {
                id, name: connector.into(), description: format!("{msi} ({connector})"), make: "Micro-Star Int'l Co., Ltd.".into(),
                model: "MAG 274Q X24".into(), serial: "0x01010101".into(), width_mm: 600, height_mm: 340,
                modes: vec![Mode { id: id * 10, width: 2560, height: 1440, mhz: 143_999 }, Mode { id: id * 10 + 1, width: 2560, height: 1440, mhz: 239_970 }],
                preferred: Some(id * 10), cur: layout::State { enabled: true, mode: Some(id * 10), scale: 256, ..Default::default() }, ..Default::default()
            });
        };
        connect(&mut daemon, 1, "DP-2");
        layout::desire(&daemon.cfg, &mut daemon.heads, None);
        assert_eq!((daemon.heads[0].des.mode, daemon.heads[0].des.scale), (Some(11), 384));
        // Unplugged (the head's finished event), then back on DP-7 after a reboot.
        daemon.heads.retain(|head| head.id != 1);
        connect(&mut daemon, 2, "DP-7");
        layout::desire(&daemon.cfg, &mut daemon.heads, None);
        assert_eq!((daemon.heads[0].des.mode, daemon.heads[0].des.scale), (Some(21), 384), "the DP-2 settings on DP-7");
        assert_eq!(layout::plan(&daemon.heads), Plan::Mode(0));
        let value = daemon.head_value(&daemon.heads[0]);
        assert_eq!((value["NAME"].clone(), value["VRR_MODE"].clone()), (json!("DP-7"), json!("off")));
        assert_eq!(value["DESIRED"]["MODE"]["REFRESH_MHZ"], json!(239_970));
        let modes = layout::vrr_modes(&daemon.cfg, &daemon.heads);
        assert_eq!(modes.into_iter().collect::<Vec<_>>(), [("DP-7".to_owned(), config::VrrMode::Off)], "rc.xml gets DP-7");
        // An identical second monitor on DP-2 takes the entries back: no guessing for twins.
        connect(&mut daemon, 3, "DP-2");
        layout::desire(&daemon.cfg, &mut daemon.heads, None);
        // (The twin has no entries of its own: its best mode, 240 Hz, and scale 1.)
        assert_eq!((daemon.heads[0].des.mode, daemon.heads[0].des.scale, daemon.heads[1].des.scale), (Some(21), 256, 384));
        assert_eq!(daemon.head_value(&daemon.heads[0])["VRR_MODE"], json!("off"));
        assert_eq!(daemon.file_text, file, "nothing is written by itself");
    }

    /// Issue #109: the DENON over HDMI is the primary. It is missing at login,
    /// comes back later, and after a reboot it is on another connector.
    #[test]
    fn the_xwayland_primary_follows_the_tv_and_waits_for_it() {
        use crate::primary;
        static COUNTER: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!("wd-primary-{}-{}", std::process::id(), COUNTER.fetch_add(1, std::sync::atomic::Ordering::SeqCst)));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("tessel-wc")).unwrap();
        let (environment, xinitrc, cfg_path) = (dir.join("tessel-wc/environment"), dir.join("tessel-wc/xinitrc"), dir.join("cfg.yaml"));
        let denon = "Denon Electronics (Europe) GmbH DENON-AVR 0x01010101";
        let iiyama = "Iiyama North America PL2792Q 1144";
        let reconfigured = std::cell::Cell::new(0);
        let reconfigure = || { reconfigured.set(reconfigured.get() + 1); (true, None) };
        let head = |id: u32, name: &str, identity: &str| Head {
            id, name: name.into(), description: format!("{identity} ({name})"), make: identity.split(' ').next().unwrap().into(),
            cur: layout::State { enabled: true, ..Default::default() }, ..Default::default()
        };
        // Saved by an older Displays: the connector only, in all three places.
        let callback = primary::compose_primary_callback("notify-send x", Some("HDMI-A-2"));
        let file = Cfg { callback: callback.clone(), ..Cfg::default() }.file_text();
        std::fs::write(&cfg_path, &file).unwrap();
        primary::write_labwc_primary_environment(&environment, Some("HDMI-A-2"));
        primary::write_labwc_primary_xinitrc(&xinitrc, Some("HDMI-A-2"));
        let mut daemon = Daemon::new(Cfg::load(&file).unwrap(), file.clone());
        let pass = |daemon: &mut Daemon, heads: Vec<Head>| {
            daemon.heads = heads;
            daemon.primary_sync = true;
            daemon.sync_primary(&environment, &cfg_path, &reconfigure);
            daemon.xwayland_primary.take()
        };
        let saved = |daemon: &Daemon| primary::parse_primary_callback(&daemon.cfg.callback).1.unwrap();
        let on_disk = || (primary::parse_primary_callback(&Cfg::load(&std::fs::read_to_string(&cfg_path).unwrap()).unwrap().callback).1.unwrap(),
                          primary::parse_labwc_primary_environment_identity(&std::fs::read_to_string(&environment).unwrap()).unwrap(),
                          std::fs::read_to_string(&xinitrc).unwrap());
        let ask = |output: &str| Some(Some(output.to_owned()));
        let stop = Some(None);
        let tv = |output: &str| primary::Primary { output: output.into(), identity: Some(denon.into()) };

        // The boot it was saved on: the TV is stamped where it is, XWayland asked.
        assert_eq!(pass(&mut daemon, vec![head(1, "DP-2", iiyama), head(2, "HDMI-A-2", denon)]), ask("HDMI-A-2"));
        assert_eq!(saved(&daemon), tv("HDMI-A-2"));
        let (cfg, env, x) = on_disk();
        assert_eq!((cfg, env), (tv("HDMI-A-2"), tv("HDMI-A-2")));
        assert!(x.contains(&format!("# output: HDMI-A-2\n# display: {denon}\n")), "{x}");
        assert_eq!(reconfigured.get(), 0, "stamping changes no variable");
        assert!(primary::parse_primary_callback(&daemon.cfg.callback).0 == "notify-send x", "the user's command stays");

        // Next boot the NVIDIA card is card1 and HDMI is unplugged at login.
        assert_eq!(pass(&mut daemon, vec![head(3, "DP-1", iiyama)]), stop, "nothing to make primary, tries stop");
        assert_eq!((saved(&daemon), on_disk().0), (tv("HDMI-A-2"), tv("HDMI-A-2")), "left as it was");
        // Something else on the TV's old connector does not take it over.
        assert_eq!(pass(&mut daemon, vec![head(3, "DP-1", iiyama), head(4, "HDMI-A-2", "Samsung Electric Company LS27 0x0001")]), stop);
        assert_eq!(saved(&daemon), tv("HDMI-A-2"));

        // HDMI plugged in: the TV is on HDMI-A-1 now.
        assert_eq!(pass(&mut daemon, vec![head(3, "DP-1", iiyama), head(5, "HDMI-A-1", denon)]), ask("HDMI-A-1"));
        assert_eq!(saved(&daemon), tv("HDMI-A-1"));
        let (cfg, env, x) = on_disk();
        assert_eq!((cfg, env), (tv("HDMI-A-1"), tv("HDMI-A-1")));
        assert!(x.contains("xrandr --output HDMI-A-1 --primary") && !x.contains("HDMI-A-2"), "{x}");
        assert_eq!(reconfigured.get(), 1, "tessel-wc reads the new SDL/Wine/Proton variables");
        assert_eq!(daemon.file_text, std::fs::read_to_string(&cfg_path).unwrap(), "our own write is not a change");
        // The same again: nothing written, XWayland checked again.
        let stamp = std::fs::metadata(&environment).unwrap().modified().unwrap();
        assert_eq!(pass(&mut daemon, vec![head(3, "DP-1", iiyama), head(5, "HDMI-A-1", denon)]), ask("HDMI-A-1"));
        assert_eq!((reconfigured.get(), std::fs::metadata(&environment).unwrap().modified().unwrap()), (1, stamp));
        // Turned off: kept, but not asked of XWayland.
        let mut off = head(5, "HDMI-A-1", denon);
        off.cur.enabled = false;
        assert_eq!(pass(&mut daemon, vec![head(3, "DP-1", iiyama), off]), stop);

        // A primary the Displays window has not had confirmed yet moves in memory only.
        daemon.cfg.callback = primary::compose_primary_callback_with("", Some("DP-7"), Some(iiyama));
        assert_eq!(pass(&mut daemon, vec![head(3, "DP-1", iiyama), head(5, "HDMI-A-1", denon)]), ask("DP-1"));
        assert_eq!((saved(&daemon).output, on_disk().0), ("DP-1".to_owned(), tv("HDMI-A-1")));

        // The login screen's daemon writes nothing.
        let mut login = Daemon::for_login_screen(Cfg { callback: callback.clone(), ..Cfg::default() });
        assert_eq!(pass(&mut login, vec![head(5, "HDMI-A-1", denon)]), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Every message the daemon can show, in every language, with its placeholders intact.
    const MESSAGES: [&str; 15] = [
        "{name}: could not show the picture of {source}.",
        "Display settings", "Display warning", "Display error", "Display changes applied.", "{name}: reapplying settings.",
        "{name}: {width}x{height} at {hz} Hz.",
        "{name}: scale {scale} at position {x}, {y}.", "{name}: off.", "Display changes were cancelled. Retrying (attempt {attempt}).",
        "Display changes were cancelled after {retries} retries.", "{name}: could not set {width}x{height} at {hz} Hz. Trying another mode.",
        "The compositor refused the display layout: {details}",
        "Could not write {path}: {error}", "Keeping the current display layout: {path} could not be read: {error}",
    ];

    fn placeholders(text: &str) -> std::collections::BTreeSet<&str> {
        text.split('{').skip(1).filter_map(|part| part.split_once('}').map(|(name, _)| name)).collect()
    }

    #[test]
    fn messages_are_translated_into_every_language() {
        let source = include_str!("mod.rs");
        for message in MESSAGES {
            assert!(source.matches(message).count() >= 2, "{message} is not used");
        }
        let directory = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../i18n/locale");
        let mut languages = 0;
        for entry in std::fs::read_dir(directory).unwrap() {
            let path = entry.unwrap().path();
            if path.file_stem().is_some_and(|stem| stem == "en") {
                continue;
            }
            languages += 1;
            let catalog: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
            for message in MESSAGES {
                let text = catalog[message].as_str().unwrap_or_else(|| panic!("{}: {message}", path.display()));
                assert_ne!(text, message, "{}", path.display());
                assert_eq!(placeholders(text), placeholders(message), "{}: {message}", path.display());
            }
        }
        assert_eq!(languages, 30);
    }
}
