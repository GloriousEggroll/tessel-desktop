//! Safe wrapper around libcups (all of the crate's `unsafe` lives here and in
//! `ffi.rs`) and the real [`PrintBackend`].
//!
//! Every operation opens its own `http_t` (closed when it ends) and installs
//! the password callback / user for the calling thread only for the length of
//! that operation, so the backend can be shared between worker threads
//! without relying on libcups' per-thread globals.

use crate::backend::*;
use crate::ffi::{self, http_t, ipp_attribute_t, ipp_t};
use crate::ipp::{self, Attrs, IppValue};
use crate::options::{self, EncodedDefault, PrinterOptions};
use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_int, c_void};
use std::sync::Mutex;
use tessel_core::tr;

/// Test pages tried in order: CUPS' banner test page, then the PDF one
/// (cups `datadir`; the PDF ships with cups-filters).
pub const TEST_PAGES: [(&str, &str); 2] = [("/usr/share/cups/data/testprint", "application/vnd.cups-banner"),
                                          ("/usr/share/cups/data/default-testpage.pdf", "application/pdf")];
const CONNECT_TIMEOUT_MS: c_int = 5000;
/// `timeout` for CUPS-Get-Devices, seconds.
pub const DEVICE_TIMEOUT: i32 = 8;

const PRINTER_ATTRIBUTES: [&str; 22] = [
    "printer-name", "printer-info", "printer-location", "printer-make-and-model", "device-uri", "printer-state",
    "printer-state-message", "printer-state-reasons", "printer-is-accepting-jobs", "printer-is-shared",
    "printer-is-temporary", "printer-type", "queued-job-count", "marker-names", "marker-types", "marker-levels",
    "marker-colors", "printer-uri-supported", "member-names", "printer-is-default", "printer-up-time", "printer-id",
];
const JOB_ATTRIBUTES: [&str; 10] = [
    "job-id", "job-printer-uri", "job-name", "job-originating-user-name", "job-state", "job-state-reasons",
    "job-k-octets", "job-media-sheets-completed", "time-at-creation", "time-at-completed",
];
const PPD_ATTRIBUTES: [&str; 5] = ["ppd-name", "ppd-make", "ppd-make-and-model", "ppd-natural-language", "ppd-device-id"];

fn cstring(text: &str) -> Result<CString, PrintError> {
    CString::new(text).map_err(|_| PrintError::Invalid(tr!("The text contains an invalid character.")))
}

/// Copy a C string libcups owns (may be NULL).
fn owned(ptr: *const c_char) -> String {
    if ptr.is_null() {
        String::new()
    } else {
        // SAFETY: libcups returns NUL-terminated strings valid until the next call on this thread.
        unsafe { CStr::from_ptr(ptr) }.to_string_lossy().into_owned()
    }
}

/// An owned `http_t`; closed on drop.
struct Http(*mut http_t);

impl Drop for Http {
    fn drop(&mut self) {
        // SAFETY: created by httpConnect2, closed exactly once.
        unsafe { ffi::httpClose(self.0) }
    }
}

/// An owned `ipp_t`; deleted on drop unless handed to cupsDoRequest.
struct Ipp(*mut ipp_t);

impl Drop for Ipp {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: we own this message.
            unsafe { ffi::ippDelete(self.0) }
        }
    }
}

impl Ipp {
    fn request(op: ffi::ipp_op_t) -> Self {
        // SAFETY: ippNewRequest allocates a fresh message (adds charset/language).
        Self(unsafe { ffi::ippNewRequest(op) })
    }

    fn into_raw(mut self) -> *mut ipp_t {
        std::mem::replace(&mut self.0, std::ptr::null_mut())
    }

    fn add_string(&mut self, group: ffi::ipp_tag_t, tag: ffi::ipp_tag_t, name: &str, value: &str) -> Result<(), PrintError> {
        let (name, value) = (cstring(name)?, cstring(value)?);
        // SAFETY: libcups copies name and value.
        unsafe { ffi::ippAddString(self.0, group, tag, name.as_ptr(), std::ptr::null(), value.as_ptr()) };
        Ok(())
    }

    fn add_strings(&mut self, group: ffi::ipp_tag_t, tag: ffi::ipp_tag_t, name: &str, values: &[&str]) -> Result<(), PrintError> {
        let name = cstring(name)?;
        let owned: Vec<CString> = values.iter().map(|v| cstring(v)).collect::<Result<_, _>>()?;
        let pointers: Vec<*const c_char> = owned.iter().map(|v| v.as_ptr()).collect();
        // SAFETY: libcups copies every value; the arrays outlive the call.
        unsafe { ffi::ippAddStrings(self.0, group, tag, name.as_ptr(), pointers.len() as c_int, std::ptr::null(), pointers.as_ptr()) };
        Ok(())
    }

    fn add_integer(&mut self, group: ffi::ipp_tag_t, tag: ffi::ipp_tag_t, name: &str, value: i32) -> Result<(), PrintError> {
        let name = cstring(name)?;
        // SAFETY: plain value copy.
        unsafe { ffi::ippAddInteger(self.0, group, tag, name.as_ptr(), value) };
        Ok(())
    }

    fn add_boolean(&mut self, group: ffi::ipp_tag_t, name: &str, value: bool) -> Result<(), PrintError> {
        let name = cstring(name)?;
        // SAFETY: plain value copy.
        unsafe { ffi::ippAddBoolean(self.0, group, name.as_ptr(), value as c_char) };
        Ok(())
    }

    /// Every attribute group with tag `group`, split at separators.
    fn groups(&self, group: ffi::ipp_tag_t) -> Vec<Attrs> {
        let mut out = Vec::new();
        let mut current = Attrs::new();
        let mut current_group = ffi::IPP_TAG_ZERO;
        // SAFETY: iterating our own message; attribute pointers stay valid while `self` lives.
        let mut attr = unsafe { ffi::ippFirstAttribute(self.0) };
        while !attr.is_null() {
            let name = unsafe { ffi::ippGetName(attr) };
            let tag = unsafe { ffi::ippGetGroupTag(attr) };
            if name.is_null() || tag != current_group {
                if current_group == group && !current.is_empty() {
                    out.push(std::mem::take(&mut current));
                }
                current = Attrs::new();
                current_group = if name.is_null() { ffi::IPP_TAG_ZERO } else { tag };
            }
            if !name.is_null() && tag == group {
                current.push(&owned(name), values(attr));
            }
            attr = unsafe { ffi::ippNextAttribute(self.0) };
        }
        if current_group == group && !current.is_empty() {
            out.push(current);
        }
        out
    }
}

fn values(attr: *mut ipp_attribute_t) -> Vec<IppValue> {
    // SAFETY: `attr` belongs to a live message (see `groups`).
    unsafe {
        let count = ffi::ippGetCount(attr).max(0);
        let tag = ffi::ippGetValueTag(attr);
        match tag {
            ffi::IPP_TAG_INTEGER | ffi::IPP_TAG_ENUM => (0..count).map(|i| IppValue::Int(ffi::ippGetInteger(attr, i))).collect(),
            ffi::IPP_TAG_BOOLEAN => (0..count).map(|i| IppValue::Bool(ffi::ippGetBoolean(attr, i) != 0)).collect(),
            ffi::IPP_TAG_RANGE => (0..count).map(|i| {
                let mut upper = 0;
                let lower = ffi::ippGetRange(attr, i, &mut upper);
                IppValue::Range(lower, upper)
            }).collect(),
            ffi::IPP_TAG_TEXT | ffi::IPP_TAG_NAME | ffi::IPP_TAG_KEYWORD | ffi::IPP_TAG_URI | ffi::IPP_TAG_URISCHEME
            | ffi::IPP_TAG_CHARSET | ffi::IPP_TAG_LANGUAGE | ffi::IPP_TAG_MIMETYPE | ffi::IPP_TAG_TEXTLANG
            | ffi::IPP_TAG_NAMELANG => (0..count).map(|i| IppValue::Str(owned(ffi::ippGetString(attr, i, std::ptr::null_mut())))).collect(),
            0x10..=0x1f => vec![IppValue::None],
            _ => {
                // Octet strings, dates, resolutions, collections: their text form.
                let mut buffer = vec![0 as c_char; 1024];
                let length = ffi::ippAttributeString(attr, buffer.as_mut_ptr(), buffer.len());
                if length >= buffer.len() {
                    buffer = vec![0; length + 1];
                    ffi::ippAttributeString(attr, buffer.as_mut_ptr(), buffer.len());
                }
                vec![IppValue::Str(owned(buffer.as_ptr()))]
            }
        }
    }
}

/// Per-operation authentication state handed to libcups as `user_data`.
struct AuthContext {
    authenticator: Option<Authenticator>,
    attempts: u32,
    password: Option<CString>,
    username: Option<CString>,
    gave_up: bool,
}

extern "C" fn password_callback(prompt: *const c_char, _http: *mut http_t, _method: *const c_char,
                                       resource: *const c_char, user_data: *mut c_void) -> *const c_char {
    if user_data.is_null() {
        return std::ptr::null();
    }
    // SAFETY: user_data is the AuthContext installed by `Session::open` for this thread,
    // alive until the guard that uninstalls the callback is dropped.
    let context = unsafe { &mut *(user_data as *mut AuthContext) };
    let answer = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let authenticator = context.authenticator.clone()?;
        if context.attempts >= MAX_AUTH_ATTEMPTS {
            context.gave_up = true;
            return None;
        }
        context.attempts += 1;
        let request = AuthRequest {
            prompt: owned(prompt),
            resource: owned(resource),
            // SAFETY: plain libcups getter.
            username_hint: owned(unsafe { ffi::cupsUser() }),
            attempt: context.attempts,
        };
        let credentials = authenticator(&request)?;
        let username = CString::new(credentials.username).ok()?;
        let password = CString::new(credentials.password).ok()?;
        if !username.as_bytes().is_empty() {
            // libcups builds "user:password" from cupsUser() after this callback returns.
            // SAFETY: libcups copies the name into its thread globals.
            unsafe { ffi::cupsSetUser(username.as_ptr()) };
        }
        context.username = Some(username);
        context.password = Some(password);
        context.password.as_ref().map(|p| p.as_ptr())
    }));
    match answer {
        Ok(Some(pointer)) => pointer,
        _ => std::ptr::null(),
    }
}

/// Restores this thread's libcups password callback and user when dropped.
struct CallbackGuard;

impl Drop for CallbackGuard {
    fn drop(&mut self) {
        // SAFETY: reset the thread-local libcups state we changed.
        unsafe {
            ffi::cupsSetPasswordCB2(None, std::ptr::null_mut());
            ffi::cupsSetUser(std::ptr::null());
        }
    }
}

/// One connection + auth context for one backend operation.
struct Session {
    // Field order = drop order: close the connection before the callback goes away.
    http: Http,
    _guard: CallbackGuard,
    context: Box<AuthContext>,
}

impl Session {
    fn have_authenticator(&self) -> bool { self.context.authenticator.is_some() }

    fn error(&self) -> PrintError {
        // SAFETY: thread-local status of the last libcups request on this thread.
        let (status, message) = unsafe { (ffi::cupsLastError(), owned(ffi::cupsLastErrorString())) };
        if self.context.gave_up {
            return PrintError::Cancelled;
        }
        PrintError::from_ipp(status, &message, self.have_authenticator())
    }

    fn last_status(&self) -> ffi::ipp_status_t {
        // SAFETY: thread-local status of the last libcups request on this thread.
        unsafe { ffi::cupsLastError() }
    }

    fn user(&self) -> String {
        // SAFETY: plain libcups getter.
        owned(unsafe { ffi::cupsUser() })
    }

    fn new_request(&self, op: ffi::ipp_op_t, target_name: &str, target: &str) -> Result<Ipp, PrintError> {
        let mut request = Ipp::request(op);
        if request.0.is_null() {
            return Err(PrintError::Other("ippNewRequest failed".into()));
        }
        if !target_name.is_empty() {
            request.add_string(ffi::IPP_TAG_OPERATION, ffi::IPP_TAG_URI, target_name, target)?;
        }
        let user = self.user();
        if !user.is_empty() {
            request.add_string(ffi::IPP_TAG_OPERATION, ffi::IPP_TAG_NAME, "requesting-user-name", &user)?;
        }
        Ok(request)
    }

    fn send(&self, request: Ipp, resource: &str, file: Option<&str>) -> Result<Ipp, PrintError> {
        let resource = cstring(resource)?;
        let file = file.map(cstring).transpose()?;
        let raw = request.into_raw();
        // SAFETY: cupsDoRequest/cupsDoFileRequest take ownership of `raw` (they always
        // ippDelete it); the response, if any, is ours.
        let response = Ipp(unsafe {
            match &file {
                Some(file) => ffi::cupsDoFileRequest(self.http.0, raw, resource.as_ptr(), file.as_ptr()),
                None => ffi::cupsDoRequest(self.http.0, raw, resource.as_ptr()),
            }
        });
        // SAFETY: thread-local status of the request just made.
        let status = unsafe { ffi::cupsLastError() };
        if response.0.is_null() || status > 0x00FF {
            return Err(self.error());
        }
        Ok(response)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Server {
    /// `cupsServer()` / `ippPort()` / `cupsEncryption()` (client.conf, `CUPS_SERVER`).
    Default,
    Explicit { host: String, port: i32 },
}

/// The real CUPS backend.
pub struct CupsBackend {
    server: Server,
    authenticator: Mutex<Option<Authenticator>>,
}

impl Default for CupsBackend {
    fn default() -> Self { Self::new() }
}

impl CupsBackend {
    /// The user's configured CUPS server (normally the local domain socket).
    pub fn new() -> Self {
        Self { server: Server::Default, authenticator: Mutex::new(None) }
    }

    /// A specific server: a domain socket path (`/run/cups/cups.sock`) or `host[:port]`.
    pub fn with_server(server: &str) -> Self {
        let server = if server.starts_with('/') {
            Server::Explicit { host: server.to_owned(), port: 631 }
        } else {
            match server.rsplit_once(':') {
                Some((host, port)) if !host.is_empty() && !host.ends_with(':') && port.parse::<u16>().is_ok() => {
                    Server::Explicit { host: host.to_owned(), port: port.parse::<i32>().unwrap_or(631) }
                }
                _ => Server::Explicit { host: server.to_owned(), port: 631 },
            }
        };
        Self { server, authenticator: Mutex::new(None) }
    }

    /// The host (or socket path) and port this backend connects to.
    pub fn server(&self) -> (String, i32) {
        match &self.server {
            // SAFETY: plain libcups getters (thread-local).
            Server::Default => unsafe { (owned(ffi::cupsServer()), ffi::ippPort()) },
            Server::Explicit { host, port } => (host.clone(), *port),
        }
    }

    /// Install (or remove) the password callback used when cupsd asks for one.
    pub fn set_authenticator(&self, authenticator: Option<Authenticator>) {
        *self.authenticator.lock().unwrap_or_else(|e| e.into_inner()) = authenticator;
    }

    pub fn with_authenticator(self, authenticator: Authenticator) -> Self {
        self.set_authenticator(Some(authenticator));
        self
    }

    fn connect(&self) -> Option<Http> {
        let (host, port, encryption) = match &self.server {
            // SAFETY: plain libcups getters.
            Server::Default => unsafe { (owned(ffi::cupsServer()), ffi::ippPort(), ffi::cupsEncryption()) },
            Server::Explicit { host, port } => (host.clone(), *port, ffi::HTTP_ENCRYPTION_IF_REQUESTED),
        };
        let host = CString::new(host).ok()?;
        // SAFETY: host outlives the call; NULL addrlist lets libcups resolve; blocking mode.
        let http = unsafe {
            ffi::httpConnect2(host.as_ptr(), port, std::ptr::null_mut(), ffi::AF_UNSPEC, encryption, 1,
                              CONNECT_TIMEOUT_MS, std::ptr::null_mut())
        };
        (!http.is_null()).then_some(Http(http))
    }

    fn open(&self) -> Result<Session, PrintError> {
        let authenticator = self.authenticator.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let mut context = Box::new(AuthContext { authenticator, attempts: 0, password: None, username: None, gave_up: false });
        let pointer = &mut *context as *mut AuthContext as *mut c_void;
        // SAFETY: the callback reads `context` only while this Session (which owns the
        // Box, so the pointer is stable) is alive; the guard uninstalls it on drop.
        unsafe { ffi::cupsSetPasswordCB2(Some(password_callback), pointer) };
        let guard = CallbackGuard;
        let http = self.connect().ok_or(PrintError::ServerUnavailable)?;
        Ok(Session { http, _guard: guard, context })
    }

    fn printer_op(&self, op: ffi::ipp_op_t, name: &str, resource: &str,
                  extra: impl FnOnce(&mut Ipp) -> Result<(), PrintError>) -> Result<(), PrintError> {
        let session = self.open()?;
        let mut request = session.new_request(op, "printer-uri", &ipp::printer_uri(name))?;
        extra(&mut request)?;
        session.send(request, resource, None).map(drop)
    }

    fn job_op(&self, op: ffi::ipp_op_t, id: i32, extra: impl FnOnce(&mut Ipp) -> Result<(), PrintError>) -> Result<(), PrintError> {
        let session = self.open()?;
        let mut request = session.new_request(op, "job-uri", &ipp::job_uri(id))?;
        extra(&mut request)?;
        session.send(request, "/jobs/", None).map(drop)
    }

    fn modify(&self, name: &str, extra: impl FnOnce(&mut Ipp) -> Result<(), PrintError>) -> Result<(), PrintError> {
        self.printer_op(ffi::IPP_OP_CUPS_ADD_MODIFY_PRINTER, name, "/admin/", extra)
    }

    fn default_printer(&self, session: &Session) -> Option<String> {
        let mut request = session.new_request(ffi::IPP_OP_CUPS_GET_DEFAULT, "", "").ok()?;
        request.add_strings(ffi::IPP_TAG_OPERATION, ffi::IPP_TAG_KEYWORD, "requested-attributes", &["printer-name"]).ok()?;
        match session.send(request, "/", None) {
            Ok(response) => Some(response.groups(ffi::IPP_TAG_PRINTER).first().map(|a| a.string("printer-name")).unwrap_or_default()),
            Err(PrintError::NotFound) => Some(String::new()),
            Err(_) => None,
        }
    }
}

fn not_found_is_empty<T>(result: Result<Vec<T>, PrintError>) -> Result<Vec<T>, PrintError> {
    match result {
        Err(PrintError::NotFound) => Ok(Vec::new()),
        other => other,
    }
}

/// Sort drivers so the ones closest to `filter` come first (stable otherwise).
pub fn rank_drivers(filter: &str, drivers: &mut [Driver]) {
    let wanted = normalize_model(filter);
    if wanted.is_empty() {
        return;
    }
    let score = |driver: &Driver| -> usize {
        let model = normalize_model(&driver.make_model);
        if model == wanted {
            return 1000;
        }
        let shared = model.split(' ').zip(wanted.split(' ')).take_while(|(a, b)| a == b).count();
        shared * 10 + usize::from(model.starts_with(&wanted) || wanted.starts_with(&model)) * 5
    };
    drivers.sort_by_key(|driver| std::cmp::Reverse(score(driver)));
}

impl PrintBackend for CupsBackend {
    fn server_available(&self) -> bool {
        self.connect().is_some()
    }

    fn printers(&self) -> Result<Vec<Printer>, PrintError> {
        let session = self.open()?;
        let default = self.default_printer(&session);
        let mut request = session.new_request(ffi::IPP_OP_CUPS_GET_PRINTERS, "", "")?;
        request.add_strings(ffi::IPP_TAG_OPERATION, ffi::IPP_TAG_KEYWORD, "requested-attributes", &PRINTER_ATTRIBUTES)?;
        let response = not_found_is_empty(session.send(request, "/", None).map(|r| r.groups(ffi::IPP_TAG_PRINTER)))?;
        Ok(response.iter().map(|attrs| ipp::printer_from(attrs, default.as_deref())).collect())
    }

    fn jobs(&self, which: WhichJobs, only_mine: bool) -> Result<Vec<Job>, PrintError> {
        let session = self.open()?;
        let mut request = session.new_request(ffi::IPP_OP_GET_JOBS, "printer-uri", "ipp://localhost/")?;
        request.add_string(ffi::IPP_TAG_OPERATION, ffi::IPP_TAG_KEYWORD, "which-jobs", which.keyword())?;
        request.add_boolean(ffi::IPP_TAG_OPERATION, "my-jobs", only_mine)?;
        request.add_strings(ffi::IPP_TAG_OPERATION, ffi::IPP_TAG_KEYWORD, "requested-attributes", &JOB_ATTRIBUTES)?;
        let groups = not_found_is_empty(session.send(request, "/", None).map(|r| r.groups(ffi::IPP_TAG_JOB)))?;
        Ok(groups.iter().map(ipp::job_from).filter(|job| job.id > 0).collect())
    }

    fn cancel_job(&self, id: i32) -> Result<(), PrintError> { self.job_op(ffi::IPP_OP_CANCEL_JOB, id, |_| Ok(())) }
    fn hold_job(&self, id: i32) -> Result<(), PrintError> { self.job_op(ffi::IPP_OP_HOLD_JOB, id, |_| Ok(())) }
    fn release_job(&self, id: i32) -> Result<(), PrintError> { self.job_op(ffi::IPP_OP_RELEASE_JOB, id, |_| Ok(())) }
    fn restart_job(&self, id: i32) -> Result<(), PrintError> { self.job_op(ffi::IPP_OP_RESTART_JOB, id, |_| Ok(())) }

    fn move_job(&self, id: i32, printer: &str) -> Result<(), PrintError> {
        self.job_op(ffi::IPP_OP_CUPS_MOVE_JOB, id, |request| {
            request.add_string(ffi::IPP_TAG_JOB, ffi::IPP_TAG_URI, "job-printer-uri", &ipp::printer_uri(printer))
        })
    }

    fn cancel_all_jobs(&self, printer: &str) -> Result<(), PrintError> {
        // Purge-Jobs with purge-jobs=false cancels every job but keeps the history.
        self.printer_op(ffi::IPP_OP_PURGE_JOBS, printer, "/admin/", |request| {
            request.add_boolean(ffi::IPP_TAG_OPERATION, "purge-jobs", false)
        })
    }

    fn pause_printer(&self, name: &str) -> Result<(), PrintError> {
        self.printer_op(ffi::IPP_OP_PAUSE_PRINTER, name, "/admin/", |_| Ok(()))
    }

    fn resume_printer(&self, name: &str) -> Result<(), PrintError> {
        self.printer_op(ffi::IPP_OP_RESUME_PRINTER, name, "/admin/", |_| Ok(()))
    }

    fn set_accepting(&self, name: &str, accepting: bool) -> Result<(), PrintError> {
        let op = if accepting { ffi::IPP_OP_CUPS_ACCEPT_JOBS } else { ffi::IPP_OP_CUPS_REJECT_JOBS };
        self.printer_op(op, name, "/admin/", |_| Ok(()))
    }

    fn set_default(&self, name: &str) -> Result<(), PrintError> {
        self.printer_op(ffi::IPP_OP_CUPS_SET_DEFAULT, name, "/admin/", |_| Ok(()))
    }

    fn set_shared(&self, name: &str, shared: bool) -> Result<(), PrintError> {
        self.modify(name, |request| request.add_boolean(ffi::IPP_TAG_PRINTER, "printer-is-shared", shared))
    }

    fn set_details(&self, name: &str, description: &str, location: &str) -> Result<(), PrintError> {
        self.modify(name, |request| {
            request.add_string(ffi::IPP_TAG_PRINTER, ffi::IPP_TAG_TEXT, "printer-info", description)?;
            request.add_string(ffi::IPP_TAG_PRINTER, ffi::IPP_TAG_TEXT, "printer-location", location)
        })
    }

    fn delete_printer(&self, name: &str) -> Result<(), PrintError> {
        self.printer_op(ffi::IPP_OP_CUPS_DELETE_PRINTER, name, "/admin/", |_| Ok(()))
    }

    fn add_printer(&self, add: &AddPrinter) -> Result<(), PrintError> {
        validate_add(add)?;
        self.modify(&add.name, |request| {
            request.add_string(ffi::IPP_TAG_PRINTER, ffi::IPP_TAG_URI, "device-uri", &add.device_uri)?;
            request.add_string(ffi::IPP_TAG_PRINTER, ffi::IPP_TAG_NAME, "ppd-name", add.driver.ppd_name())?;
            request.add_string(ffi::IPP_TAG_PRINTER, ffi::IPP_TAG_TEXT, "printer-info", &add.description)?;
            request.add_string(ffi::IPP_TAG_PRINTER, ffi::IPP_TAG_TEXT, "printer-location", &add.location)?;
            request.add_boolean(ffi::IPP_TAG_PRINTER, "printer-is-shared", add.shared)?;
            request.add_integer(ffi::IPP_TAG_PRINTER, ffi::IPP_TAG_ENUM, "printer-state", 3)?;
            request.add_boolean(ffi::IPP_TAG_PRINTER, "printer-is-accepting-jobs", true)
        })
    }

    fn devices(&self) -> Result<Vec<Device>, PrintError> {
        let session = self.open()?;
        let mut request = session.new_request(ffi::IPP_OP_CUPS_GET_DEVICES, "", "")?;
        request.add_integer(ffi::IPP_TAG_OPERATION, ffi::IPP_TAG_INTEGER, "timeout", DEVICE_TIMEOUT)?;
        let groups = not_found_is_empty(session.send(request, "/", None).map(|r| r.groups(ffi::IPP_TAG_PRINTER)))?;
        Ok(sort_and_dedup_devices(groups.iter().map(ipp::device_from).collect()))
    }

    fn drivers(&self, filter: &str) -> Result<Vec<Driver>, PrintError> {
        let session = self.open()?;
        let mut request = session.new_request(ffi::IPP_OP_CUPS_GET_PPDS, "", "")?;
        request.add_strings(ffi::IPP_TAG_OPERATION, ffi::IPP_TAG_KEYWORD, "requested-attributes", &PPD_ATTRIBUTES)?;
        let make = driver_make(filter);
        if let Some(make) = &make {
            request.add_string(ffi::IPP_TAG_OPERATION, ffi::IPP_TAG_TEXT, "ppd-make", make)?;
        }
        let groups = not_found_is_empty(session.send(request, "/", None).map(|r| r.groups(ffi::IPP_TAG_PRINTER)))?;
        let mut drivers: Vec<Driver> = groups.iter().map(ipp::driver_from).filter(|d| !d.ppd_name.is_empty()).collect();
        rank_drivers(filter, &mut drivers);
        Ok(drivers)
    }

    fn options(&self, name: &str) -> Result<PrinterOptions, PrintError> {
        let session = self.open()?;
        let mut request = session.new_request(ffi::IPP_OP_GET_PRINTER_ATTRIBUTES, "printer-uri", &ipp::printer_uri(name))?;
        request.add_strings(ffi::IPP_TAG_OPERATION, ffi::IPP_TAG_KEYWORD, "requested-attributes", &options::REQUESTED)?;
        let response = session.send(request, "/", None)?;
        Ok(response.groups(ffi::IPP_TAG_PRINTER).first().map(PrinterOptions::from_attrs).unwrap_or_default())
    }

    fn set_default_options(&self, name: &str, values: &[(String, String)]) -> Result<(), PrintError> {
        let mut encoded = Vec::new();
        for (option, value) in values {
            let valid = valid_option_name(option).then(|| options::encode_default(option, value)).flatten();
            let Some(value) = valid else {
                return Err(PrintError::Invalid(tr!("“{option}” cannot be set as a default.", option = option.as_str())));
            };
            encoded.push((format!("{option}-default"), value));
        }
        if encoded.is_empty() {
            return Ok(());
        }
        self.modify(name, |request| {
            for (attribute, value) in &encoded {
                match value {
                    EncodedDefault::Enum(v) => request.add_integer(ffi::IPP_TAG_PRINTER, ffi::IPP_TAG_ENUM, attribute, *v)?,
                    EncodedDefault::Integer(v) => request.add_integer(ffi::IPP_TAG_PRINTER, ffi::IPP_TAG_INTEGER, attribute, *v)?,
                    EncodedDefault::Keyword(v) => request.add_string(ffi::IPP_TAG_PRINTER, ffi::IPP_TAG_KEYWORD, attribute, v)?,
                }
            }
            Ok(())
        })
    }

    fn print_test_page(&self, name: &str) -> Result<i32, PrintError> {
        let candidates: Vec<(&str, &str)> = TEST_PAGES.iter().copied().filter(|(file, _)| std::path::Path::new(file).is_file()).collect();
        if candidates.is_empty() {
            return Err(PrintError::NotPossible(tr!("The CUPS test page is not installed.")));
        }
        let session = self.open()?;
        let resource = format!("/printers/{}", ipp::percent_encode(name));
        let mut last = PrintError::NotPossible(String::new());
        // CUPS' banner test page first (what its web interface prints); queues
        // whose filters cannot convert banners get the PDF test page instead.
        for (file, format) in candidates {
            let mut request = session.new_request(ffi::IPP_OP_PRINT_JOB, "printer-uri", &ipp::printer_uri(name))?;
            request.add_string(ffi::IPP_TAG_OPERATION, ffi::IPP_TAG_NAME, "job-name", &tr!("Test Page"))?;
            request.add_string(ffi::IPP_TAG_OPERATION, ffi::IPP_TAG_MIMETYPE, "document-format", format)?;
            match session.send(request, &resource, Some(file)) {
                Ok(response) => {
                    return response.groups(ffi::IPP_TAG_JOB).first().and_then(|attrs| attrs.int("job-id"))
                        .ok_or_else(|| PrintError::Other("no job-id in the Print-Job response".into()));
                }
                Err(error) if session.last_status() == ffi::IPP_STATUS_ERROR_DOCUMENT_FORMAT_NOT_SUPPORTED => last = error,
                Err(error) => return Err(error),
            }
        }
        Err(last)
    }
}

/// `ppd-make` for a driver filter: its first word (`Hewlett-Packard` → `HP`).
pub fn driver_make(filter: &str) -> Option<String> {
    let first = filter.split_whitespace().next()?;
    Some(match first.to_ascii_lowercase().as_str() {
        "hewlett-packard" | "hewlett" => "HP".to_owned(),
        _ => first.to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_parsing() {
        assert_eq!(CupsBackend::with_server("/run/x.sock").server(), ("/run/x.sock".into(), 631));
        assert_eq!(CupsBackend::with_server("print.example:8631").server(), ("print.example".into(), 8631));
        assert_eq!(CupsBackend::with_server("print.example").server(), ("print.example".into(), 631));
    }

    #[test]
    fn driver_filter_helpers() {
        assert_eq!(driver_make("Hewlett-Packard LaserJet"), Some("HP".into()));
        assert_eq!(driver_make("  Brother HL "), Some("Brother".into()));
        assert_eq!(driver_make(""), None);
        let driver = |m: &str| Driver { ppd_name: m.into(), make: String::new(), make_model: m.into(), language: String::new(), device_id: String::new() };
        let mut list = vec![driver("HP DeskJet 500"), driver("HP LaserJet 4"), driver("HP LaserJet 4 Plus"), driver("HP LaserJet 4, hpcups")];
        rank_drivers("HP LaserJet 4", &mut list);
        assert_eq!(list[0].make_model, "HP LaserJet 4");
        assert_eq!(list[1].make_model, "HP LaserJet 4, hpcups");
        assert_eq!(list[3].make_model, "HP DeskJet 500");
    }

    #[test]
    fn password_callback_limits_attempts_and_cancels() {
        use std::sync::atomic::{AtomicU32, Ordering};
        let calls = std::sync::Arc::new(AtomicU32::new(0));
        let counter = calls.clone();
        let authenticator: Authenticator = std::sync::Arc::new(move |request: &AuthRequest| {
            counter.fetch_add(1, Ordering::SeqCst);
            assert_eq!(request.prompt, "Password? ");
            assert_eq!(request.resource, "/admin/");
            Some(Credentials { username: String::new(), password: format!("wrong{}", request.attempt) })
        });
        let mut context = AuthContext { authenticator: Some(authenticator), attempts: 0, password: None, username: None, gave_up: false };
        let prompt = CString::new("Password? ").unwrap();
        let resource = CString::new("/admin/").unwrap();
        let call = |context: &mut AuthContext| {
            let answer = password_callback(prompt.as_ptr(), std::ptr::null_mut(), std::ptr::null(), resource.as_ptr(),
                                           context as *mut AuthContext as *mut c_void);
            (!answer.is_null()).then(|| owned(answer))
        };
        for attempt in 1..=MAX_AUTH_ATTEMPTS {
            assert_eq!(call(&mut context), Some(format!("wrong{attempt}")));
        }
        assert_eq!(call(&mut context), None, "a fourth prompt is refused");
        assert!(context.gave_up);
        assert_eq!(calls.load(Ordering::SeqCst), MAX_AUTH_ATTEMPTS);
        let mut cancelling = AuthContext { authenticator: Some(std::sync::Arc::new(|_: &AuthRequest| None)), attempts: 0,
                                           password: None, username: None, gave_up: false };
        assert_eq!(call(&mut cancelling), None);
        assert!(!cancelling.gave_up);
        let mut none = AuthContext { authenticator: None, attempts: 0, password: None, username: None, gave_up: false };
        assert_eq!(call(&mut none), None);
        assert_eq!(none.attempts, 0);
        let panicking: Authenticator = std::sync::Arc::new(|_: &AuthRequest| panic!("UI bug"));
        let mut boom = AuthContext { authenticator: Some(panicking), attempts: 0, password: None, username: None, gave_up: false };
        assert_eq!(call(&mut boom), None, "a panicking authenticator cancels instead of unwinding into C");
        drop(CallbackGuard);
    }

    #[test]
    fn unavailable_socket_fails_closed() {
        // A socket path that cannot exist: no connection, every call reports it.
        let path = std::env::temp_dir().join(format!("tessel-printers-missing-{}/none.sock", std::process::id()));
        let backend = CupsBackend::with_server(path.to_str().unwrap());
        assert!(!backend.server_available());
        assert_eq!(backend.printers(), Err(PrintError::ServerUnavailable));
        assert_eq!(backend.cancel_job(1), Err(PrintError::ServerUnavailable));
    }
}
