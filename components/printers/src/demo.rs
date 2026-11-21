//! A populated [`FakeBackend`] for isolated GUI tests and screenshots.
//! `tessel-printers` uses it instead of CUPS only when BOTH
//! `TESSEL_PRINTERS_FAKE=1` and `TESSEL_PRINTERS_UI_ISOLATED_TEST=1` are set
//! and `XDG_RUNTIME_DIR` is not the live session's (`/run/user/1000`), i.e.
//! inside the private nested compositor of tests/run_headless.sh.

use crate::backend::{Device, Driver, JobState, Printer, PrinterState, Supply};
use crate::options::{OptionChoice, PrinterOptions};
use crate::testing::FakeBackend;
use std::sync::Arc;

pub const FAKE_ENV: &str = "TESSEL_PRINTERS_FAKE";
pub const GUARD_ENV: &str = "TESSEL_PRINTERS_UI_ISOLATED_TEST";
/// File the primary instance appends shown views to (fake mode only).
pub const EVENT_LOG_ENV: &str = "TESSEL_PRINTERS_TEST_LOG";

/// Whether the fake print system may be used (see the module docs).
pub fn test_mode(get: impl Fn(&str) -> Option<String>) -> bool {
    let runtime = get("XDG_RUNTIME_DIR").unwrap_or_default();
    get(FAKE_ENV).as_deref() == Some("1") && get(GUARD_ENV).as_deref() == Some("1")
        && !runtime.is_empty() && runtime.trim_end_matches('/') != "/run/user/1000"
}

pub fn test_mode_from_env() -> bool {
    test_mode(|name| std::env::var(name).ok())
}

fn choice(supported: &[&str], default: &str) -> OptionChoice {
    OptionChoice { supported: supported.iter().map(|s| s.to_string()).collect(), default: Some(default.into()) }
}

fn supply(name: &str, kind: &str, level: u8, color: &str) -> Supply {
    Supply { name: name.into(), kind: kind.into(), level_percent: Some(level), color: Some(color.into()) }
}

/// Three printers (one default and printing, one colour inkjet, one paused
/// with a problem), a few jobs, discoverable devices and drivers.
pub fn demo_backend() -> Arc<FakeBackend> {
    let fake = FakeBackend::new();
    let user = fake.state().user.clone();
    let mut office = Printer::named("Office_LaserJet");
    office.description = "Office LaserJet".into();
    office.location = "Second floor".into();
    office.make_model = "HP LaserJet Pro M404n".into();
    office.device_uri = "ipp://laserjet.local/ipp/print".into();
    office.is_default = true;
    office.state = PrinterState::Printing;
    office.supplies = vec![supply("Black Toner", "toner", 62, "#000000")];
    fake.insert_printer(office);
    let mut photo = Printer::named("Photo");
    photo.description = "Photo Printer".into();
    photo.make_model = "Epson ET-2720 Series".into();
    photo.device_uri = "usb://EPSON/ET-2720%20Series?serial=X5Y1".into();
    photo.supplies = vec![supply("Cyan", "ink", 80, "#00ffff"), supply("Magenta", "ink", 45, "#ff00ff"),
                          supply("Yellow", "ink", 12, "#ffff00"), supply("Black", "ink", 70, "#000000")];
    fake.insert_printer(photo);
    let mut labels = Printer::named("Labels");
    labels.description = "Label Writer".into();
    labels.make_model = "DYMO LabelWriter 450".into();
    labels.device_uri = "smb://bob:hunter2@fileserver/labels".into();
    labels.state = PrinterState::Stopped;
    labels.reasons = vec!["paused".into(), "media-empty-error".into()];
    fake.insert_printer(labels);
    let report = fake.add_job("Office_LaserJet", "Quarterly report.pdf", &user, JobState::Processing);
    fake.state().jobs.iter_mut().filter(|j| j.id == report).for_each(|j| {
        j.pages_completed = Some(3);
        j.size_kb = 845;
    });
    fake.add_job("Office_LaserJet", "Boarding pass.pdf", &user, JobState::Pending);
    fake.add_job("Photo", "Holiday photo.jpg", "alice", JobState::Held);
    let done = fake.add_job("Photo", "Invitation.odt", &user, JobState::Pending);
    fake.finish_job(done, JobState::Completed, &[]);
    fake.set_options("Office_LaserJet", PrinterOptions {
        media: choice(&["na_letter_8.5x11in", "iso_a4_210x297mm", "na_legal_8.5x14in"], "iso_a4_210x297mm"),
        sides: choice(&["one-sided", "two-sided-long-edge", "two-sided-short-edge"], "one-sided"),
        color_mode: choice(&["monochrome"], "monochrome"),
        quality: choice(&["draft", "normal", "high"], "normal"),
    });
    let device = |uri: &str, class: &str, info: &str, make_model: &str, id: &str| Device {
        uri: uri.into(), class: class.into(), info: info.into(), make_model: make_model.into(), device_id: id.into(),
        location: String::new(),
    };
    fake.set_devices(vec![
        device("ipps://brother.local:443/ipp/print", "network", "Brother HL-L2350DW", "Brother HL-L2350DW series", ""),
        device("usb://Canon/PIXMA%20TS5050?serial=1", "direct", "Canon PIXMA TS5050", "Canon PIXMA TS5050",
               "MFG:Canon;MDL:PIXMA TS5050;SN:1;"),
        device("socket://192.168.1.40", "network", "Kyocera ECOSYS", "Kyocera ECOSYS P2040dn", ""),
        device("ipp", "network", "Internet Printing Protocol (ipp)", "Unknown", ""),
    ]);
    let driver = |ppd: &str, make: &str, model: &str| Driver { ppd_name: ppd.into(), make: make.into(), make_model: model.into(),
                                                              language: "en".into(), device_id: String::new() };
    fake.set_drivers(vec![
        driver("canon-ts5000.ppd", "Canon", "Canon PIXMA TS5050"),
        driver("canon-generic.ppd", "Canon", "Canon IJ Generic"),
        driver("kyocera-p2040.ppd", "Kyocera", "Kyocera ECOSYS P2040dn"),
        driver("generic-pcl.ppd", "Generic", "Generic PCL Laser Printer"),
    ]);
    fake.clear_calls();
    Arc::new(fake)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::PrintBackend;

    #[test]
    fn fake_mode_needs_both_switches_and_a_private_runtime_dir() {
        let env = |pairs: &'static [(&'static str, &'static str)]| move |name: &str| {
            pairs.iter().find(|(k, _)| *k == name).map(|(_, v)| v.to_string())
        };
        assert!(test_mode(env(&[(FAKE_ENV, "1"), (GUARD_ENV, "1"), ("XDG_RUNTIME_DIR", "/run/user/1000/cbt/x/rt")])));
        assert!(!test_mode(env(&[(FAKE_ENV, "1"), ("XDG_RUNTIME_DIR", "/run/user/1000/cbt/x/rt")])));
        assert!(!test_mode(env(&[(GUARD_ENV, "1"), ("XDG_RUNTIME_DIR", "/run/user/1000/cbt/x/rt")])));
        assert!(!test_mode(env(&[(FAKE_ENV, "1"), (GUARD_ENV, "1"), ("XDG_RUNTIME_DIR", "/run/user/1000")])));
        assert!(!test_mode(env(&[(FAKE_ENV, "1"), (GUARD_ENV, "1"), ("XDG_RUNTIME_DIR", "/run/user/1000/")])));
        assert!(!test_mode(env(&[(FAKE_ENV, "1"), (GUARD_ENV, "1")])));
        assert!(!test_mode(env(&[(FAKE_ENV, "yes"), (GUARD_ENV, "1"), ("XDG_RUNTIME_DIR", "/tmp/x")])));
    }

    #[test]
    fn demo_world_is_populated() {
        let fake = demo_backend();
        assert_eq!(fake.printers().unwrap().len(), 3);
        assert_eq!(fake.jobs(crate::backend::WhichJobs::Active, false).unwrap().len(), 3);
        assert_eq!(fake.devices().unwrap().len(), 4);
        assert!(fake.calls().len() == 3);
    }
}
