//! The print-system interface the UI, the monitor and the status stream use,
//! its plain data types, errors, authentication hooks and the pure helpers
//! around them (queue names, device sorting, driver matching).
//!
//! Every [`PrintBackend`] call blocks (the CUPS implementation does network /
//! socket I/O); call it from a worker thread, never from the GTK main loop.

use crate::options::PrinterOptions;
use serde_json::{json, Value};
use std::sync::Arc;
use tessel_core::tr;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PrinterState {
    Idle,
    Printing,
    Stopped,
}

impl PrinterState {
    pub fn keyword(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Printing => "printing",
            Self::Stopped => "stopped",
        }
    }

    pub fn label(self) -> String {
        match self {
            Self::Idle => tr!("Ready"),
            Self::Printing => tr!("Printing"),
            Self::Stopped => tr!("Stopped"),
        }
    }
}

/// One ink/toner/waste supply (`marker-*` attributes).
#[derive(Clone, Debug, PartialEq)]
pub struct Supply {
    pub name: String,
    /// `marker-types` keyword (`toner`, `ink`, `ink-cartridge`, `waste-toner`, …).
    pub kind: String,
    /// 0–100; `None` when the printer reports -1/-2/-3 (unknown) or nothing.
    pub level_percent: Option<u8>,
    /// `#RRGGBB` (or `#RRGGBB#RRGGBB` for multi-colour cartridges) when reported.
    pub color: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Printer {
    /// CUPS queue name (the identifier for every call).
    pub name: String,
    /// `printer-info`, the human name ("Office printer"); may be empty.
    pub description: String,
    pub location: String,
    pub make_model: String,
    pub device_uri: String,
    pub state: PrinterState,
    pub state_message: String,
    /// `printer-state-reasons` without `none`.
    pub reasons: Vec<String>,
    pub accepting: bool,
    /// Server default (`CUPS-Get-Default`).
    pub is_default: bool,
    pub shared: bool,
    /// Auto-created temporary (driverless) queue.
    pub temporary: bool,
    pub queued_jobs: u32,
    pub supplies: Vec<Supply>,
}

impl Printer {
    /// Bare printer with the given queue name (idle, accepting); handy for tests.
    pub fn named(name: &str) -> Self {
        Self { name: name.into(), description: String::new(), location: String::new(), make_model: String::new(),
               device_uri: String::new(), state: PrinterState::Idle, state_message: String::new(), reasons: Vec::new(),
               accepting: true, is_default: false, shared: false, temporary: false, queued_jobs: 0, supplies: Vec::new() }
    }

    /// `printer-info` when set, else the queue name.
    pub fn display_name(&self) -> &str {
        if self.description.trim().is_empty() { &self.name } else { &self.description }
    }

    pub fn to_json(&self) -> Value {
        json!({
            "name": self.name, "description": self.description, "location": self.location,
            "make_model": self.make_model, "device_uri": self.device_uri, "state": self.state.keyword(),
            "state_message": self.state_message, "reasons": self.reasons, "accepting": self.accepting,
            "is_default": self.is_default, "shared": self.shared, "temporary": self.temporary,
            "queued_jobs": self.queued_jobs,
            "supplies": self.supplies.iter().map(|s| json!({"name": s.name, "kind": s.kind,
                "level_percent": s.level_percent, "color": s.color})).collect::<Vec<_>>(),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum JobState {
    Pending,
    Held,
    Processing,
    Stopped,
    Canceled,
    Aborted,
    Completed,
}

impl JobState {
    /// Still in the queue (CUPS `which-jobs=not-completed`).
    pub fn is_active(self) -> bool {
        matches!(self, Self::Pending | Self::Held | Self::Processing | Self::Stopped)
    }

    pub fn keyword(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Held => "held",
            Self::Processing => "processing",
            Self::Stopped => "stopped",
            Self::Canceled => "canceled",
            Self::Aborted => "aborted",
            Self::Completed => "completed",
        }
    }

    pub fn label(self) -> String {
        match self {
            Self::Pending => tr!("Waiting"),
            Self::Held => tr!("On hold"),
            Self::Processing => tr!("Printing"),
            Self::Stopped => tr!("Stopped"),
            Self::Canceled => tr!("Cancelled"),
            Self::Aborted => tr!("Failed"),
            Self::Completed => tr!("Completed"),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Job {
    pub id: i32,
    /// Queue name the job is on.
    pub printer: String,
    pub title: String,
    pub user: String,
    pub state: JobState,
    pub state_reasons: Vec<String>,
    pub size_kb: u32,
    pub pages_completed: Option<u32>,
    /// Unix seconds.
    pub created: i64,
    pub completed: Option<i64>,
}

impl Job {
    pub fn to_json(&self) -> Value {
        json!({"id": self.id, "printer": self.printer, "title": self.title, "user": self.user,
               "state": self.state.keyword(), "state_reasons": self.state_reasons, "size_kb": self.size_kb,
               "pages_completed": self.pages_completed, "created": self.created, "completed": self.completed})
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WhichJobs {
    Active,
    Completed,
    All,
}

impl WhichJobs {
    pub fn keyword(self) -> &'static str {
        match self {
            Self::Active => "not-completed",
            Self::Completed => "completed",
            Self::All => "all",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DriverChoice {
    /// Driverless IPP Everywhere (`ppd-name=everywhere`, needs an ipp/ipps device URI).
    Everywhere,
    /// A `ppd-name` from [`PrintBackend::drivers`].
    Ppd(String),
    /// Raw queue (deprecated by CUPS, still works; data goes to the device unchanged).
    Raw,
}

impl DriverChoice {
    pub fn ppd_name(&self) -> &str {
        match self {
            Self::Everywhere => "everywhere",
            Self::Ppd(name) => name,
            Self::Raw => "raw",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AddPrinter {
    pub name: String,
    pub device_uri: String,
    pub driver: DriverChoice,
    pub description: String,
    pub location: String,
    pub shared: bool,
}

/// One `CUPS-Get-Devices` entry.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Device {
    pub uri: String,
    /// `direct`, `network`, `file` or `serial`.
    pub class: String,
    pub info: String,
    pub make_model: String,
    /// IEEE 1284 device id (`MFG:…;MDL:…;`), often empty for network devices.
    pub device_id: String,
    pub location: String,
}

impl Device {
    pub fn scheme(&self) -> &str { self.uri.split(':').next().unwrap_or("") }

    /// IPP Everywhere / AirPrint capable: `ipp(s)://` or a DNS-SD `_ipp(s)._tcp` URI.
    pub fn driverless(&self) -> bool {
        match self.scheme() {
            "ipp" | "ipps" => true,
            "dnssd" => {
                let lower = crate::ipp::percent_decode(&self.uri).to_ascii_lowercase();
                lower.contains("._ipp._tcp") || lower.contains("._ipps._tcp")
            }
            _ => false,
        }
    }

    /// `MFG`/`MANUFACTURER` and `MDL`/`MODEL` from the IEEE 1284 id.
    pub fn id_field(&self, keys: &[&str]) -> Option<String> {
        device_id_field(&self.device_id, keys)
    }

    /// Best human label: info, else make and model, else the URI.
    pub fn label(&self) -> &str {
        if !self.info.trim().is_empty() { &self.info } else if !self.make_model.trim().is_empty() { &self.make_model } else { &self.uri }
    }

    /// Sort rank: network IPP (driverless) first, other network, USB, serial, file/other.
    pub fn rank(&self) -> u8 {
        match (self.class.as_str(), self.scheme()) {
            (_, "ipps") => 0,
            (_, "dnssd") if self.driverless() => 1,
            (_, "ipp") => 2,
            ("network", _) => 3,
            ("direct", _) => 4,
            ("serial", _) => 5,
            _ => 6,
        }
    }

    pub fn to_json(&self) -> Value {
        json!({"uri": self.uri, "class": self.class, "info": self.info, "make_model": self.make_model,
               "device_id": self.device_id, "location": self.location, "driverless": self.driverless()})
    }
}

pub fn device_id_field(device_id: &str, keys: &[&str]) -> Option<String> {
    device_id.split(';').find_map(|pair| {
        let (key, value) = pair.split_once(':')?;
        let key = key.trim();
        keys.iter().any(|k| k.eq_ignore_ascii_case(key)).then(|| value.trim().to_owned()).filter(|v| !v.is_empty())
    })
}

/// Sort devices (network IPP first, then by label) and drop duplicates: the
/// same URI twice, and the same physical printer (equal make/model + serial
/// or equal `info`) seen through several backends, keeping the best-ranked one.
pub fn sort_and_dedup_devices(devices: Vec<Device>) -> Vec<Device> {
    let mut devices = devices;
    devices.retain(|d| !d.uri.is_empty());
    devices.sort_by(|a, b| a.rank().cmp(&b.rank()).then_with(|| a.label().to_lowercase().cmp(&b.label().to_lowercase()))
        .then_with(|| a.uri.cmp(&b.uri)));
    let mut seen_uri = std::collections::HashSet::new();
    let mut seen_identity = std::collections::HashSet::new();
    let mut out = Vec::new();
    for device in devices {
        if !seen_uri.insert(device.uri.clone()) {
            continue;
        }
        // Only network/direct printers can be the same box behind several URIs;
        // generic entries such as "Internet Printing Protocol (ipp)" have no identity.
        if matches!(device.class.as_str(), "network" | "direct") {
            if let Some(identity) = device_identity(&device) {
                if !seen_identity.insert(identity) {
                    continue;
                }
            }
        }
        out.push(device);
    }
    out
}

fn device_identity(device: &Device) -> Option<String> {
    let serial = device.id_field(&["SN", "SERN", "SERIALNUMBER"]);
    let model = normalize_model(&device.make_model);
    if let Some(serial) = serial {
        return Some(format!("{model}|{serial}"));
    }
    // Two network URIs without a serial but with the same non-generic info
    // (DNS-SD instance name) are one printer.
    let info = device.info.trim();
    if device.class == "network" && !info.is_empty() && !model.is_empty() && model != "unknown" {
        return Some(format!("{model}|{}", info.to_lowercase()));
    }
    None
}

/// One `CUPS-Get-PPDs` entry.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Driver {
    pub ppd_name: String,
    pub make: String,
    pub make_model: String,
    pub language: String,
    /// `ppd-device-id` (IEEE 1284 MFG/MDL the PPD claims), often empty.
    pub device_id: String,
}

impl Driver {
    pub fn to_json(&self) -> Value {
        json!({"ppd_name": self.ppd_name, "make": self.make, "make_model": self.make_model,
               "language": self.language, "device_id": self.device_id})
    }
}

/// Lower-case, `Hewlett-Packard` → `hp`, driver suffixes (`, hpcups 3.2`,
/// ` - CUPS+Gutenprint …`, `Foomatic/…`, `(recommended)`) removed, only
/// letters/digits separated by single spaces.
pub fn normalize_model(text: &str) -> String {
    let mut text = text.to_lowercase();
    for cut in [",", " - ", " foomatic/", " (recommended)", " cups+gutenprint", " (en)"] {
        if let Some(at) = text.find(cut) {
            text.truncate(at);
        }
    }
    let text = text.replace("hewlett-packard", "hp").replace("hewlett packard", "hp");
    let mut out = String::new();
    for word in text.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()) {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    out
}

/// Index of the driver that best fits `device`, or `None` when nothing
/// matches well enough (then offer IPP Everywhere for driverless devices,
/// otherwise let the user pick).
pub fn best_driver(device: &Device, drivers: &[Driver]) -> Option<usize> {
    let device_model = device.id_field(&["MDL", "MODEL"]).map(|m| normalize_model(&m));
    let device_make = device.id_field(&["MFG", "MANUFACTURER"]).map(|m| normalize_model(&m));
    let make_model = normalize_model(&device.make_model);
    let make_model = if make_model.is_empty() || make_model == "unknown" {
        match (&device_make, &device_model) {
            (Some(make), Some(model)) if !model.starts_with(make.as_str()) => format!("{make} {model}"),
            (_, Some(model)) => model.clone(),
            _ => String::new(),
        }
    } else {
        make_model
    };
    let mut best: Option<(i32, usize)> = None;
    for (index, driver) in drivers.iter().enumerate() {
        let mut score = 0;
        let driver_model = normalize_model(&driver.make_model);
        if let Some(model) = &device_model {
            if let Some(ppd_model) = device_id_field(&driver.device_id, &["MDL", "MODEL"]) {
                if normalize_model(&ppd_model) == *model {
                    score = score.max(100);
                }
            }
        }
        if !make_model.is_empty() && !driver_model.is_empty() {
            if driver_model == make_model {
                score = score.max(90);
            } else if driver_model.starts_with(&make_model) || make_model.starts_with(&driver_model) {
                score = score.max(60);
            } else {
                // Shared leading words (same make, same series) count a little.
                let shared = driver_model.split(' ').zip(make_model.split(' ')).take_while(|(a, b)| a == b).count() as i32;
                if shared >= 2 {
                    score = score.max(20 + 10 * shared.min(3));
                }
            }
        }
        if score == 0 {
            continue;
        }
        let lower = driver.make_model.to_lowercase();
        if lower.contains("recommended") {
            score += 5;
        }
        if device.driverless() && (driver.ppd_name.starts_with("driverless:") || driver.ppd_name == "everywhere") {
            score += 8;
        }
        if driver.language.is_empty() || driver.language.starts_with("en") {
            score += 1;
        }
        if best.is_none_or(|(s, _)| score > s) {
            best = Some((score, index));
        }
    }
    best.filter(|(score, _)| *score >= 40).map(|(_, index)| index)
}

/// CUPS queue-name rules (cupsd/lpadmin `validate_name`): 1–127 bytes, no
/// control characters, space, DEL, `/ \ ? ' " # @`.
pub fn valid_queue_name(name: &str) -> bool {
    !name.is_empty() && name.len() < 128
        && name.chars().all(|c| !c.is_control() && !c.is_whitespace() && !matches!(c, '/' | '\\' | '?' | '\'' | '"' | '#' | '@'))
}

/// A valid queue name from a make-and-model or description:
/// `HP LaserJet Pro M404n` → `HP_LaserJet_Pro_M404n`.
pub fn suggest_queue_name(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        let valid = !c.is_control() && !c.is_whitespace() && !matches!(c, '/' | '\\' | '?' | '\'' | '"' | '#' | '@' | ',' | '(' | ')');
        if valid {
            out.push(c);
        } else if !out.ends_with('_') {
            out.push('_');
        }
    }
    let mut out = out.trim_matches(['_', '-', '.']).to_owned();
    while out.len() > 127 {
        out.pop();
    }
    let out = out.trim_end_matches(['_', '-', '.']).to_owned();
    if out.is_empty() { "Printer".into() } else { out }
}

/// [`suggest_queue_name`] made unique against existing queue names (`_2`, `_3`, …;
/// CUPS compares queue names case-insensitively).
pub fn unique_queue_name(text: &str, existing: &[String]) -> String {
    let base = suggest_queue_name(text);
    let taken = |name: &str| existing.iter().any(|e| e.eq_ignore_ascii_case(name));
    if !taken(&base) {
        return base;
    }
    (2..).map(|n| {
        let suffix = format!("_{n}");
        let mut stem = base.clone();
        while stem.len() + suffix.len() > 127 {
            stem.pop();
        }
        format!("{stem}{suffix}")
    }).find(|name| !taken(name)).expect("unbounded range")
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PrintError {
    /// The server refused (403/401 without credentials or no authenticator installed).
    NotAuthorized,
    /// The authenticator returned `None` (user cancelled the password dialog)
    /// or three password attempts failed.
    Cancelled,
    /// cupsd is not reachable.
    ServerUnavailable,
    /// No such printer / job.
    NotFound,
    /// The server says the operation is not possible in the current state
    /// (e.g. cancel a finished job); carries the server's text.
    NotPossible(String),
    /// Rejected locally before contacting the server (invalid queue name, …); translated text.
    Invalid(String),
    Other(String),
}

impl PrintError {
    /// Map an IPP status code + `cupsLastErrorString()`.
    pub fn from_ipp(status: i32, message: &str, have_authenticator: bool) -> Self {
        use crate::ffi::*;
        match status {
            IPP_STATUS_ERROR_FORBIDDEN | IPP_STATUS_ERROR_NOT_AUTHORIZED => Self::NotAuthorized,
            IPP_STATUS_ERROR_NOT_AUTHENTICATED | IPP_STATUS_ERROR_CUPS_AUTHENTICATION_CANCELED => {
                if have_authenticator { Self::Cancelled } else { Self::NotAuthorized }
            }
            IPP_STATUS_ERROR_NOT_FOUND | IPP_STATUS_ERROR_GONE => Self::NotFound,
            IPP_STATUS_ERROR_NOT_POSSIBLE | IPP_STATUS_ERROR_NOT_ACCEPTING_JOBS | IPP_STATUS_ERROR_BUSY
            | IPP_STATUS_ERROR_DOCUMENT_FORMAT_NOT_SUPPORTED => {
                Self::NotPossible(message.to_owned())
            }
            IPP_STATUS_ERROR_SERVICE_UNAVAILABLE => Self::ServerUnavailable,
            _ => Self::Other(if message.is_empty() { format!("IPP status 0x{status:04x}") } else { message.to_owned() }),
        }
    }
}

impl std::fmt::Display for PrintError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let text = match self {
            Self::NotAuthorized => tr!("You are not allowed to change this printer setting. An administrator password is needed."),
            Self::Cancelled => tr!("Authentication was cancelled."),
            Self::ServerUnavailable => tr!("The printing service is not running."),
            Self::NotFound => tr!("The printer or print job no longer exists."),
            Self::NotPossible(detail) if detail.trim().is_empty() => tr!("This cannot be done right now."),
            Self::NotPossible(detail) => tr!("This cannot be done right now: {detail}", detail = detail.as_str()),
            Self::Invalid(detail) => detail.clone(),
            Self::Other(detail) => tr!("The printing service reported an error: {detail}", detail = detail.as_str()),
        };
        f.write_str(&text)
    }
}

impl std::error::Error for PrintError {}

/// What libcups asks when the server wants a password.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuthRequest {
    /// libcups' prompt ("Password for alice on localhost? ").
    pub prompt: String,
    /// The HTTP resource being accessed (`/admin/`, `/jobs/`, …).
    pub resource: String,
    /// The user name libcups would send (`cupsUser()`, normally the login name).
    pub username_hint: String,
    /// 1, 2 or 3 within one operation; after the third failure the operation fails.
    pub attempt: u32,
}

#[derive(Clone, PartialEq, Eq)]
pub struct Credentials {
    pub username: String,
    pub password: String,
}

impl std::fmt::Debug for Credentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Credentials").field("username", &self.username).field("password", &"<hidden>").finish()
    }
}

/// Called on the worker thread that runs the operation; it may block (e.g.
/// wait for a dialog on the GTK main thread). `None` cancels the operation.
pub type Authenticator = Arc<dyn Fn(&AuthRequest) -> Option<Credentials> + Send + Sync>;

/// At most this many password prompts per operation.
pub const MAX_AUTH_ATTEMPTS: u32 = 3;

/// The print system. Object safe; share it as `Arc<dyn PrintBackend>`.
/// All methods block; [`PrintBackend::devices`] takes several seconds.
pub trait PrintBackend: Send + Sync {
    fn server_available(&self) -> bool;
    fn printers(&self) -> Result<Vec<Printer>, PrintError>;
    fn jobs(&self, which: WhichJobs, only_mine: bool) -> Result<Vec<Job>, PrintError>;
    fn cancel_job(&self, id: i32) -> Result<(), PrintError>;
    fn hold_job(&self, id: i32) -> Result<(), PrintError>;
    fn release_job(&self, id: i32) -> Result<(), PrintError>;
    /// Reprint a retained (completed/cancelled/aborted) job.
    fn restart_job(&self, id: i32) -> Result<(), PrintError>;
    fn move_job(&self, id: i32, printer: &str) -> Result<(), PrintError>;
    fn cancel_all_jobs(&self, printer: &str) -> Result<(), PrintError>;
    fn pause_printer(&self, name: &str) -> Result<(), PrintError>;
    fn resume_printer(&self, name: &str) -> Result<(), PrintError>;
    fn set_accepting(&self, name: &str, accepting: bool) -> Result<(), PrintError>;
    /// Server-wide default printer.
    fn set_default(&self, name: &str) -> Result<(), PrintError>;
    fn set_shared(&self, name: &str, shared: bool) -> Result<(), PrintError>;
    fn set_details(&self, name: &str, description: &str, location: &str) -> Result<(), PrintError>;
    fn delete_printer(&self, name: &str) -> Result<(), PrintError>;
    fn add_printer(&self, request: &AddPrinter) -> Result<(), PrintError>;
    /// `CUPS-Get-Devices`: slow (runs every backend, ~5–10 s). Sorted and de-duplicated.
    fn devices(&self) -> Result<Vec<Device>, PrintError>;
    /// `CUPS-Get-PPDs`; an empty filter lists every driver (can be thousands).
    fn drivers(&self, make_model_filter: &str) -> Result<Vec<Driver>, PrintError>;
    fn options(&self, name: &str) -> Result<PrinterOptions, PrintError>;
    /// `(option, value)` pairs such as `("media", "iso_a4_210x297mm")`,
    /// `("sides", "two-sided-long-edge")`, `("print-color-mode", "monochrome")`,
    /// `("print-quality", "high")`; stored as `<option>-default` on the queue.
    fn set_default_options(&self, name: &str, options: &[(String, String)]) -> Result<(), PrintError>;
    /// Prints CUPS' standard test page; returns the job id.
    fn print_test_page(&self, name: &str) -> Result<i32, PrintError>;
}

/// Validation shared by every backend for [`PrintBackend::add_printer`].
pub fn validate_add(request: &AddPrinter) -> Result<(), PrintError> {
    if !valid_queue_name(&request.name) {
        return Err(PrintError::Invalid(tr!("A printer name may not contain spaces, “/”, “#”, “@” or quotes, and must be shorter than 128 characters.")));
    }
    if request.device_uri.trim().is_empty() || !request.device_uri.contains(':') {
        return Err(PrintError::Invalid(tr!("Choose the printer’s connection.")));
    }
    if request.driver == DriverChoice::Everywhere && !matches!(request.device_uri.split(':').next(), Some("ipp" | "ipps" | "dnssd")) {
        return Err(PrintError::Invalid(tr!("Driverless printing needs a network (IPP) connection.")));
    }
    if let DriverChoice::Ppd(name) = &request.driver {
        if name.trim().is_empty() {
            return Err(PrintError::Invalid(tr!("Choose a driver.")));
        }
    }
    Ok(())
}

/// Option names accepted by `set_default_options` (keyword syntax).
pub fn valid_option_name(name: &str) -> bool {
    !name.is_empty() && name.len() < 64 && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !name.ends_with("-default") && !name.ends_with("-supported")
}

/// The login name job events compare against (`Job.user`).
pub fn login_name() -> String {
    glib::user_name().to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(uri: &str, class: &str, info: &str, make_model: &str, id: &str) -> Device {
        Device { uri: uri.into(), class: class.into(), info: info.into(), make_model: make_model.into(),
                 device_id: id.into(), location: String::new() }
    }

    fn driver(ppd: &str, make_model: &str, id: &str) -> Driver {
        Driver { ppd_name: ppd.into(), make: String::new(), make_model: make_model.into(), language: "en".into(),
                 device_id: id.into() }
    }

    #[test]
    fn queue_names_follow_cups_rules() {
        for good in ["HP_LaserJet", "Büro-Drucker", "a", "x.y-z_1", &"a".repeat(127)] {
            assert!(valid_queue_name(good), "{good}");
        }
        for bad in ["", "a b", "a/b", "a#b", "a@host", "a\\b", "a?b", "a'b", "a\"b", "tab\t", "\u{7f}", &"a".repeat(128)] {
            assert!(!valid_queue_name(bad), "{bad:?}");
        }
        assert_eq!(suggest_queue_name("HP LaserJet Pro M404n"), "HP_LaserJet_Pro_M404n");
        assert_eq!(suggest_queue_name("  Brother HL-L2350DW series (USB) "), "Brother_HL-L2350DW_series_USB");
        assert_eq!(suggest_queue_name("Canon/Office #2 @home"), "Canon_Office_2_home");
        assert_eq!(suggest_queue_name("///"), "Printer");
        assert_eq!(suggest_queue_name(""), "Printer");
        let long = suggest_queue_name(&"é".repeat(200));
        assert!(valid_queue_name(&long) && long.len() <= 127);
        for text in ["HP LaserJet", "x/y", "", "日本語 プリンタ"] {
            assert!(valid_queue_name(&suggest_queue_name(text)), "{text}");
        }
        let existing = vec!["hp_laserjet".to_string(), "HP_LaserJet_2".to_string()];
        assert_eq!(unique_queue_name("HP LaserJet", &existing), "HP_LaserJet_3");
        assert_eq!(unique_queue_name("Epson", &existing), "Epson");
    }

    #[test]
    fn driverless_detection_and_sorting() {
        assert!(device("ipp://p.local/ipp/print", "network", "", "", "").driverless());
        assert!(device("ipps://p.local:443/ipp/print", "network", "", "", "").driverless());
        assert!(device("dnssd://HP%20Office._ipp._tcp.local/?uuid=1", "network", "", "", "").driverless());
        assert!(!device("dnssd://HP%20Office._pdl-datastream._tcp.local/", "network", "", "", "").driverless());
        assert!(!device("usb://HP/LaserJet", "direct", "", "", "").driverless());
        assert!(!device("socket://10.0.0.2", "network", "", "", "").driverless());
        let list = vec![
            device("usb://HP/LaserJet?serial=1", "direct", "HP LaserJet", "HP LaserJet", "MFG:HP;MDL:LaserJet;SN:1;"),
            device("socket://10.0.0.2", "network", "HP LaserJet", "HP LaserJet", "MFG:HP;MDL:LaserJet;SN:1;"),
            device("serial:/dev/ttyS0", "serial", "Serial Port #1", "Unknown", ""),
            device("ipp", "network", "Internet Printing Protocol (ipp)", "Unknown", ""),
            device("ipps://office.local/ipp/print", "network", "Office", "Brother HL", ""),
            device("dnssd://Office._ipp._tcp.local/", "network", "Office", "Brother HL", ""),
            device("ipps://office.local/ipp/print", "network", "Office", "Brother HL", ""),
            device("lpd://q", "network", "LPD", "Unknown", ""),
        ];
        let sorted = sort_and_dedup_devices(list);
        let uris: Vec<&str> = sorted.iter().map(|d| d.uri.as_str()).collect();
        assert_eq!(uris, vec!["ipps://office.local/ipp/print", "ipp", "socket://10.0.0.2", "lpd://q", "serial:/dev/ttyS0"]);
    }

    #[test]
    fn best_driver_prefers_device_id_then_exact_model() {
        let drivers = vec![
            driver("drv:///generic.ppd", "Generic PCL 6 Printer", ""),
            driver("hp-laserjet_pro_m404.ppd", "HP LaserJet Pro M404-M405, hpcups 3.23", ""),
            driver("foo.ppd", "HP LaserJet Pro M404n Foomatic/pxlmono (recommended)", ""),
            driver("byid.ppd", "Something else entirely", "MFG:HP;MDL:LaserJet Pro M404n;"),
        ];
        let usb = device("usb://HP/LaserJet%20Pro%20M404n", "direct", "HP LaserJet Pro M404n", "HP LaserJet Pro M404n",
                         "MFG:HP;MDL:LaserJet Pro M404n;");
        assert_eq!(best_driver(&usb, &drivers), Some(3));
        let no_id = Device { device_id: String::new(), ..usb.clone() };
        assert_eq!(best_driver(&no_id, &drivers), Some(2));
        let hewlett = device("socket://x", "network", "", "Hewlett-Packard LaserJet Pro M404n", "");
        assert_eq!(best_driver(&hewlett, &drivers[..3]), Some(2));
        let unrelated = device("usb://Epson/ET", "direct", "", "EPSON ET-2720", "MFG:EPSON;MDL:ET-2720;");
        assert_eq!(best_driver(&unrelated, &drivers), None);
        assert_eq!(best_driver(&usb, &[]), None);
        // Make + model from the device id when make-and-model is unknown.
        let unknown = device("usb://x", "direct", "", "Unknown", "MFG:HP;MDL:LaserJet Pro M404n;");
        assert_eq!(best_driver(&unknown, &drivers[..3]), Some(2));
        assert_eq!(normalize_model("HP LaserJet Pro M404-M405, hpcups 3.23"), "hp laserjet pro m404 m405");
    }

    #[test]
    fn add_request_validation() {
        let mut request = AddPrinter { name: "Office".into(), device_uri: "ipp://p/ipp/print".into(), driver: DriverChoice::Everywhere,
                                       description: String::new(), location: String::new(), shared: false };
        assert_eq!(validate_add(&request), Ok(()));
        request.device_uri = "usb://HP/x".into();
        assert!(matches!(validate_add(&request), Err(PrintError::Invalid(_))));
        request.driver = DriverChoice::Raw;
        assert_eq!(validate_add(&request), Ok(()));
        request.name = "bad name".into();
        assert!(matches!(validate_add(&request), Err(PrintError::Invalid(_))));
        request.name = "ok".into();
        request.driver = DriverChoice::Ppd(" ".into());
        assert!(matches!(validate_add(&request), Err(PrintError::Invalid(_))));
        assert_eq!(DriverChoice::Ppd("x.ppd".into()).ppd_name(), "x.ppd");
        assert_eq!(DriverChoice::Everywhere.ppd_name(), "everywhere");
        assert_eq!(DriverChoice::Raw.ppd_name(), "raw");
        assert!(valid_option_name("print-color-mode") && !valid_option_name("media-default") && !valid_option_name("Media"));
    }

    #[test]
    fn ipp_status_mapping_and_messages() {
        use crate::ffi::*;
        assert_eq!(PrintError::from_ipp(IPP_STATUS_ERROR_FORBIDDEN, "Forbidden", false), PrintError::NotAuthorized);
        assert_eq!(PrintError::from_ipp(IPP_STATUS_ERROR_NOT_AUTHORIZED, "", true), PrintError::NotAuthorized);
        assert_eq!(PrintError::from_ipp(IPP_STATUS_ERROR_CUPS_AUTHENTICATION_CANCELED, "", true), PrintError::Cancelled);
        assert_eq!(PrintError::from_ipp(IPP_STATUS_ERROR_CUPS_AUTHENTICATION_CANCELED, "", false), PrintError::NotAuthorized);
        assert_eq!(PrintError::from_ipp(IPP_STATUS_ERROR_NOT_FOUND, "x", false), PrintError::NotFound);
        assert_eq!(PrintError::from_ipp(IPP_STATUS_ERROR_SERVICE_UNAVAILABLE, "x", false), PrintError::ServerUnavailable);
        assert_eq!(PrintError::from_ipp(IPP_STATUS_ERROR_NOT_POSSIBLE, "Job #3 is already completed", false),
                   PrintError::NotPossible("Job #3 is already completed".into()));
        assert_eq!(PrintError::from_ipp(IPP_STATUS_ERROR_INTERNAL, "boom", false), PrintError::Other("boom".into()));
        assert_eq!(PrintError::from_ipp(0x0500, "", false), PrintError::Other("IPP status 0x0500".into()));
        assert_eq!(PrintError::ServerUnavailable.to_string(), "The printing service is not running.");
        assert_eq!(PrintError::Other("boom".into()).to_string(), "The printing service reported an error: boom");
        assert_eq!(PrintError::NotPossible("x".into()).to_string(), "This cannot be done right now: x");
        assert!(!format!("{:?}", Credentials { username: "a".into(), password: "secret".into() }).contains("secret"));
    }

    #[test]
    fn state_helpers() {
        assert!(JobState::Held.is_active() && JobState::Stopped.is_active() && !JobState::Completed.is_active());
        assert_eq!(WhichJobs::Active.keyword(), "not-completed");
        let mut printer = Printer::named("q");
        assert_eq!(printer.display_name(), "q");
        printer.description = "Office".into();
        assert_eq!(printer.display_name(), "Office");
        assert_eq!(printer.to_json()["state"], "idle");
    }
}
