//! Plain-Rust model of decoded IPP attribute groups plus the decoders that
//! turn one group into the crate's data types. No libcups here, so all of it
//! is unit-tested with hand-built groups.

use crate::backend::{Device, Driver, Job, JobState, Printer, PrinterState, Supply};

#[derive(Clone, Debug, PartialEq)]
pub enum IppValue {
    Int(i32),
    Bool(bool),
    Str(String),
    Range(i32, i32),
    /// No value / unknown / unsupported (`no-value`, `unknown`, …).
    None,
}

/// One attribute group of a response (one printer, one job, one device, …).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Attrs(pub Vec<(String, Vec<IppValue>)>);

impl Attrs {
    pub fn new() -> Self { Self::default() }

    /// Builder for tests: `Attrs::new().with("printer-name", [IppValue::Str("x".into())])`.
    pub fn with(mut self, name: &str, values: impl IntoIterator<Item = IppValue>) -> Self {
        self.push(name, values.into_iter().collect());
        self
    }

    pub fn push(&mut self, name: &str, values: Vec<IppValue>) {
        self.0.push((name.to_owned(), values));
    }

    pub fn is_empty(&self) -> bool { self.0.is_empty() }

    pub fn values(&self, name: &str) -> Option<&[IppValue]> {
        self.0.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_slice())
    }

    pub fn str(&self, name: &str) -> Option<&str> {
        match self.values(name)?.first()? {
            IppValue::Str(s) => Some(s),
            _ => None,
        }
    }

    pub fn string(&self, name: &str) -> String { self.str(name).unwrap_or_default().to_owned() }

    pub fn strs(&self, name: &str) -> Vec<String> {
        self.values(name).unwrap_or_default().iter().filter_map(|v| match v {
            IppValue::Str(s) => Some(s.clone()),
            _ => None,
        }).collect()
    }

    pub fn int(&self, name: &str) -> Option<i32> {
        match self.values(name)?.first()? {
            IppValue::Int(i) => Some(*i),
            _ => None,
        }
    }

    pub fn ints(&self, name: &str) -> Vec<i32> {
        self.values(name).unwrap_or_default().iter().filter_map(|v| match v {
            IppValue::Int(i) => Some(*i),
            _ => None,
        }).collect()
    }

    pub fn bool(&self, name: &str) -> Option<bool> {
        match self.values(name)?.first()? {
            IppValue::Bool(b) => Some(*b),
            _ => None,
        }
    }
}

/// `CUPS_PRINTER_DEFAULT` bit of `printer-type`.
pub const PRINTER_TYPE_DEFAULT: i32 = 0x0002_0000;

/// The last path segment of `ipp://host/printers/NAME` (percent-decoded).
pub fn queue_from_uri(uri: &str) -> String {
    let path = uri.split(['?', '#']).next().unwrap_or("");
    percent_decode(path.trim_end_matches('/').rsplit('/').next().unwrap_or(""))
}

pub fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() && bytes[i + 1].is_ascii_hexdigit() && bytes[i + 2].is_ascii_hexdigit() {
            let hex = |b: u8| (b as char).to_digit(16).unwrap_or(0) as u8;
            out.push(hex(bytes[i + 1]) * 16 + hex(bytes[i + 2]));
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Percent-encode everything but RFC 3986 unreserved characters.
pub fn percent_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

pub fn printer_uri(name: &str) -> String { format!("ipp://localhost/printers/{}", percent_encode(name)) }
pub fn job_uri(id: i32) -> String { format!("ipp://localhost/jobs/{id}") }

pub fn printer_state(value: Option<i32>) -> PrinterState {
    match value {
        Some(4) => PrinterState::Printing,
        Some(5) => PrinterState::Stopped,
        _ => PrinterState::Idle,
    }
}

pub fn job_state(value: Option<i32>) -> JobState {
    match value {
        Some(4) => JobState::Held,
        Some(5) => JobState::Processing,
        Some(6) => JobState::Stopped,
        Some(7) => JobState::Canceled,
        Some(8) => JobState::Aborted,
        Some(9) => JobState::Completed,
        _ => JobState::Pending,
    }
}

/// Supplies from the parallel `marker-*` arrays.
pub fn supplies(attrs: &Attrs) -> Vec<Supply> {
    let names = attrs.strs("marker-names");
    let kinds = attrs.strs("marker-types");
    let levels = attrs.ints("marker-levels");
    let colors = attrs.strs("marker-colors");
    names.into_iter().enumerate().map(|(i, name)| Supply {
        name,
        kind: kinds.get(i).cloned().unwrap_or_default(),
        level_percent: levels.get(i).and_then(|level| u8::try_from(*level).ok()).filter(|level| *level <= 100),
        color: colors.get(i).filter(|c| !c.is_empty() && c.as_str() != "none").cloned(),
    }).collect()
}

/// One `CUPS-Get-Printers` group; `default_name` from `CUPS-Get-Default`.
pub fn printer_from(attrs: &Attrs, default_name: Option<&str>) -> Printer {
    let name = attrs.string("printer-name");
    let type_default = attrs.int("printer-type").is_some_and(|t| t & PRINTER_TYPE_DEFAULT != 0);
    Printer {
        is_default: default_name.map(|d| d == name).unwrap_or(type_default),
        description: attrs.string("printer-info"),
        location: attrs.string("printer-location"),
        make_model: attrs.string("printer-make-and-model"),
        device_uri: attrs.string("device-uri"),
        state: printer_state(attrs.int("printer-state")),
        state_message: attrs.string("printer-state-message"),
        reasons: attrs.strs("printer-state-reasons").into_iter().filter(|r| r != "none" && !r.is_empty()).collect(),
        accepting: attrs.bool("printer-is-accepting-jobs").unwrap_or(false),
        shared: attrs.bool("printer-is-shared").unwrap_or(false),
        temporary: attrs.bool("printer-is-temporary").unwrap_or(false),
        queued_jobs: attrs.int("queued-job-count").unwrap_or(0).max(0) as u32,
        supplies: supplies(attrs),
        name,
    }
}

pub fn job_from(attrs: &Attrs) -> Job {
    let positive = |name: &str| attrs.int(name).filter(|v| *v > 0).map(i64::from);
    Job {
        id: attrs.int("job-id").unwrap_or(0),
        printer: queue_from_uri(attrs.str("job-printer-uri").unwrap_or("")),
        title: attrs.string("job-name"),
        user: attrs.string("job-originating-user-name"),
        state: job_state(attrs.int("job-state")),
        state_reasons: attrs.strs("job-state-reasons").into_iter().filter(|r| r != "none" && !r.is_empty()).collect(),
        size_kb: attrs.int("job-k-octets").unwrap_or(0).max(0) as u32,
        pages_completed: attrs.int("job-media-sheets-completed").map(|v| v.max(0) as u32),
        created: positive("time-at-creation").unwrap_or(0),
        completed: positive("time-at-completed"),
    }
}

pub fn device_from(attrs: &Attrs) -> Device {
    Device {
        uri: attrs.string("device-uri"),
        class: attrs.string("device-class"),
        info: attrs.string("device-info"),
        make_model: attrs.string("device-make-and-model"),
        device_id: attrs.string("device-id"),
        location: attrs.string("device-location"),
    }
}

pub fn driver_from(attrs: &Attrs) -> Driver {
    Driver {
        ppd_name: attrs.string("ppd-name"),
        make: attrs.string("ppd-make"),
        make_model: attrs.string("ppd-make-and-model"),
        language: attrs.strs("ppd-natural-language").into_iter().next().unwrap_or_default(),
        device_id: attrs.string("ppd-device-id"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &str) -> IppValue { IppValue::Str(v.into()) }

    #[test]
    fn uri_helpers_round_trip() {
        assert_eq!(queue_from_uri("ipp://localhost/printers/HP_LaserJet"), "HP_LaserJet");
        assert_eq!(queue_from_uri("ipp://localhost/printers/a%20b/"), "a b");
        assert_eq!(queue_from_uri("ipp://localhost/classes/office?x=1"), "office");
        assert_eq!(printer_uri("Büro-1"), "ipp://localhost/printers/B%C3%BCro-1");
        assert_eq!(queue_from_uri(&printer_uri("Büro-1")), "Büro-1");
        assert_eq!(percent_decode("100%"), "100%");
        assert_eq!(percent_decode("%4"), "%4");
        assert_eq!(job_uri(7), "ipp://localhost/jobs/7");
    }

    #[test]
    fn printer_group_decodes_every_field() {
        let attrs = Attrs::new()
            .with("printer-name", [s("HP")])
            .with("printer-info", [s("Office HP")])
            .with("printer-location", [s("Hall")])
            .with("printer-make-and-model", [s("HP LaserJet")])
            .with("device-uri", [s("ipp://hp.local/ipp/print")])
            .with("printer-state", [IppValue::Int(5)])
            .with("printer-state-message", [s("Out of paper")])
            .with("printer-state-reasons", [s("media-empty-error"), s("paused")])
            .with("printer-is-accepting-jobs", [IppValue::Bool(true)])
            .with("printer-is-shared", [IppValue::Bool(false)])
            .with("printer-is-temporary", [IppValue::Bool(true)])
            .with("printer-type", [IppValue::Int(PRINTER_TYPE_DEFAULT | 4)])
            .with("queued-job-count", [IppValue::Int(2)])
            .with("marker-names", [s("Black"), s("Cyan")])
            .with("marker-types", [s("toner"), s("toner")])
            .with("marker-levels", [IppValue::Int(42), IppValue::Int(-1)])
            .with("marker-colors", [s("#000000")]);
        let printer = printer_from(&attrs, None);
        assert_eq!(printer.name, "HP");
        assert_eq!(printer.description, "Office HP");
        assert_eq!(printer.state, PrinterState::Stopped);
        assert_eq!(printer.reasons, vec!["media-empty-error", "paused"]);
        assert!(printer.accepting && !printer.shared && printer.temporary && printer.is_default);
        assert_eq!(printer.queued_jobs, 2);
        assert_eq!(printer.supplies.len(), 2);
        assert_eq!(printer.supplies[0], Supply { name: "Black".into(), kind: "toner".into(), level_percent: Some(42), color: Some("#000000".into()) });
        assert_eq!(printer.supplies[1].level_percent, None);
        assert_eq!(printer.supplies[1].color, None);
        // An explicit CUPS-Get-Default answer wins over the printer-type bit.
        assert!(!printer_from(&attrs, Some("Other")).is_default);
        let none = Attrs::new().with("printer-name", [s("x")]).with("printer-state-reasons", [s("none")]);
        let printer = printer_from(&none, None);
        assert!(printer.reasons.is_empty());
        assert_eq!(printer.state, PrinterState::Idle);
        assert!(!printer.is_default);
    }

    #[test]
    fn job_group_decodes_states_and_optional_fields() {
        let attrs = Attrs::new()
            .with("job-id", [IppValue::Int(12)])
            .with("job-printer-uri", [s("ipp://localhost/printers/HP")])
            .with("job-name", [s("report.pdf")])
            .with("job-originating-user-name", [s("alice")])
            .with("job-state", [IppValue::Int(9)])
            .with("job-state-reasons", [s("job-completed-successfully")])
            .with("job-k-octets", [IppValue::Int(33)])
            .with("time-at-creation", [IppValue::Int(1000)])
            .with("time-at-completed", [IppValue::Int(1010)]);
        let job = job_from(&attrs);
        assert_eq!((job.id, job.printer.as_str(), job.title.as_str(), job.user.as_str()), (12, "HP", "report.pdf", "alice"));
        assert_eq!(job.state, JobState::Completed);
        assert_eq!(job.size_kb, 33);
        assert_eq!(job.pages_completed, None);
        assert_eq!((job.created, job.completed), (1000, Some(1010)));
        for (value, state) in [(3, JobState::Pending), (4, JobState::Held), (5, JobState::Processing), (6, JobState::Stopped),
                               (7, JobState::Canceled), (8, JobState::Aborted)] {
            assert_eq!(job_state(Some(value)), state);
        }
        let pending = job_from(&Attrs::new().with("job-id", [IppValue::Int(1)]).with("time-at-completed", [IppValue::None]));
        assert_eq!(pending.completed, None);
        assert_eq!(pending.state, JobState::Pending);
    }

    #[test]
    fn device_and_driver_groups_decode() {
        let device = device_from(&Attrs::new().with("device-uri", [s("usb://HP/LJ")]).with("device-class", [s("direct")])
            .with("device-info", [s("HP LJ")]).with("device-make-and-model", [s("HP LaserJet")])
            .with("device-id", [s("MFG:HP;MDL:LaserJet;")]).with("device-location", [s("")]));
        assert_eq!(device.uri, "usb://HP/LJ");
        assert_eq!(device.class, "direct");
        assert_eq!(device.device_id, "MFG:HP;MDL:LaserJet;");
        let driver = driver_from(&Attrs::new().with("ppd-name", [s("drv:///sample.drv/laserjet.ppd")])
            .with("ppd-make", [s("HP")]).with("ppd-make-and-model", [s("HP LaserJet Series PCL 4/5")])
            .with("ppd-natural-language", [s("en"), s("de")]));
        assert_eq!(driver.ppd_name, "drv:///sample.drv/laserjet.ppd");
        assert_eq!(driver.language, "en");
        assert_eq!(driver.make, "HP");
    }
}
