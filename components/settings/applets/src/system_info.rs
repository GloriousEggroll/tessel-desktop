//! System Information (KDE's "About this System", GNOME's About panel): the
//! Tessel version, the software it runs on and the hardware, read from
//! os-release, /proc and /sys. The device name comes from systemd-hostnamed
//! (org.freedesktop.hostname1) and Rename… changes it there: polkit asks for
//! the administrator password.
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gs_base::widgets::{label, label_with, status_text, Page};
use gs_base::{Host, SettingsPage};
use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use tessel_core::tr;

use crate::Factories;

/// The Tessel version shown in the header and the Desktop row.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// DMI values firmware vendors leave in place of a real name.
const PLACEHOLDERS: &[&str] = &["to be filled by o.e.m.", "system product name", "system manufacturer", "system version",
                                "default string", "not applicable", "not specified", "none", "o.e.m.", "oem",
                                "type1productconfigid", "0123456789", "x.x"];

/// Block devices that are not disks of their own (loop files, RAM, swap in
/// RAM, device-mapper and md volumes stacked on the real disks).
const VIRTUAL_DISKS: &[&str] = &["loop", "ram", "zram", "dm-", "md"];

/// Starts System Monitor (default: a gio subprocess, as the Displays page
/// starts HDR calibration).
pub type Launch = Rc<dyn Fn(&[String]) -> Result<(), String>>;

fn default_launch(command: &[String]) -> Result<(), String> {
    let args: Vec<&std::ffi::OsStr> = command.iter().map(std::ffi::OsStr::new).collect();
    gio::Subprocess::newv(&args, gio::SubprocessFlags::NONE).map(|_| ()).map_err(|e| e.message().to_owned())
}

pub const MONITOR_COMMAND: &[&str] = &["tessel-system-monitor"];
/// Only the shell's own services restart; applications run in their own systemd
/// units (started by the dock and shell), so they keep running.
pub const RESTART_COMMAND: &[&str] = &["systemctl", "--user", "--no-block", "try-restart",
                                       "tessel-dock.service", "tessel-shell.service", "tessel-notifications.service"];

/// `runner(argv, done)`: spawn and report (success, output); tests pass a fake.
pub type Runner = Rc<dyn Fn(Vec<String>, Box<dyn FnOnce(bool, String)>)>;

fn default_runner() -> Runner {
    Rc::new(|argv, done| {
        gs_base::widgets::spawn(&argv, Some(done), None);
    })
}

/// Everything `gather` reads, before translation and formatting.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct SystemInfo {
    pub hostname: String,
    pub os: String,
    /// os-release `LOGO=`, an icon name.
    pub os_logo: String,
    pub kernel: String,
    pub machine: String,
    pub vendor: String,
    pub model: String,
    pub cpu: String,
    pub cores: usize,
    /// Bytes.
    pub memory: u64,
    pub gpus: Vec<String>,
    /// Bytes, every non-removable disk together.
    pub disk: u64,
    pub firmware: String,
    /// `tessel-wc --version` (empty if it did not answer).
    pub labwc: String,
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).map(|text| text.trim().to_owned()).unwrap_or_default()
}

fn join_words(parts: &[&str]) -> String {
    parts.iter().filter(|p| !p.is_empty()).copied().collect::<Vec<_>>().join(" ")
}

/// `KEY=value` lines; quotes and shell escapes removed.
pub fn os_release(text: &str) -> Vec<(String, String)> {
    text.lines().filter_map(|line| {
        let (key, value) = line.trim().split_once('=')?;
        if key.is_empty() || key.starts_with('#') {
            return None;
        }
        let value = value.trim();
        let value = value.strip_prefix('"').and_then(|v| v.strip_suffix('"'))
            .or_else(|| value.strip_prefix('\'').and_then(|v| v.strip_suffix('\''))).unwrap_or(value);
        Some((key.to_owned(), value.replace("\\\"", "\"").replace("\\$", "$").replace("\\`", "`").replace("\\\\", "\\")))
    }).collect()
}

fn dmi(root: &Path, name: &str) -> String {
    let value = read(&root.join("sys/class/dmi/id").join(name));
    if PLACEHOLDERS.contains(&value.to_lowercase().as_str()) { String::new() } else { value }
}

/// `(model name, logical processors)` from /proc/cpuinfo.
pub fn cpu(text: &str) -> (String, usize) {
    let mut name = String::new();
    let mut count = 0;
    for line in text.lines() {
        let Some((key, value)) = line.split_once(':') else { continue };
        let (key, value) = (key.trim(), value.trim());
        if key == "processor" {
            count += 1;
        } else if name.is_empty() && ["model name", "Hardware", "Processor", "cpu model"].contains(&key) && !value.is_empty() {
            name = value.split_whitespace().collect::<Vec<_>>().join(" ");
        }
    }
    (name, count)
}

/// `MemTotal` in bytes.
pub fn memory(text: &str) -> u64 {
    text.lines().find_map(|line| line.strip_prefix("MemTotal:"))
        .and_then(|rest| rest.split_whitespace().next()?.parse::<u64>().ok()).map_or(0, |kib| kib * 1024)
}

/// Every non-removable disk in `/sys/block`, in bytes.
pub fn disk_capacity(root: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(root.join("sys/block")) else { return 0 };
    entries.flatten().filter(|entry| {
        let name = entry.file_name().to_string_lossy().into_owned();
        !VIRTUAL_DISKS.iter().any(|prefix| name.starts_with(prefix)) && read(&entry.path().join("removable")) != "1"
    }).filter_map(|entry| read(&entry.path().join("size")).parse::<u64>().ok()).map(|sectors| sectors * 512).sum()
}

/// One GPU: `(vendor id, device id)` from sysfs, or the driver of a non-PCI one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Gpu {
    Pci(u16, u16),
    Driver(String),
}

fn hex_id(text: &str) -> Option<u16> {
    u16::from_str_radix(text.trim().trim_start_matches("0x"), 16).ok()
}

/// The GPUs behind `/sys/class/drm/card*/device`, each device once.
pub fn gpu_ids(root: &Path) -> Vec<Gpu> {
    let drm = root.join("sys/class/drm");
    let mut cards: Vec<(u32, PathBuf)> = std::fs::read_dir(&drm).map(|entries| entries.flatten().filter_map(|entry| {
        // card0, card1…; card0-DP-1 and the like are its connectors.
        let number = entry.file_name().to_string_lossy().strip_prefix("card")?.parse::<u32>().ok()?;
        Some((number, entry.path().join("device")))
    }).collect()).unwrap_or_default();
    cards.sort();
    let mut seen = Vec::new();
    let mut gpus = Vec::new();
    for (_, device) in cards {
        let Ok(real) = device.canonicalize() else { continue };
        if seen.contains(&real) {
            continue;
        }
        seen.push(real);
        let gpu = match (hex_id(&read(&device.join("vendor"))), hex_id(&read(&device.join("device")))) {
            (Some(vendor), Some(id)) => Gpu::Pci(vendor, id),
            _ => {
                let driver = read(&device.join("uevent")).lines().find_map(|l| l.strip_prefix("DRIVER=").map(str::to_owned));
                // simpledrm is the firmware framebuffer, not a GPU.
                match driver.filter(|d| !d.is_empty() && d != "simpledrm") {
                    Some(driver) => Gpu::Driver(driver),
                    None => continue,
                }
            }
        };
        gpus.push(gpu);
    }
    gpus
}

/// `(vendor, device)` names from a pci.ids database.
pub fn pci_names(text: &str, vendor: u16, device: u16) -> (Option<String>, Option<String>) {
    let (vendor_key, device_key) = (format!("{vendor:04x}"), format!("{device:04x}"));
    let mut vendor_name = None;
    for line in text.lines() {
        if line.starts_with('#') || line.is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix('\t') {
            if vendor_name.is_some() && !rest.starts_with('\t') {
                if let Some(name) = rest.strip_prefix(device_key.as_str()).and_then(|n| n.strip_prefix("  ")) {
                    return (vendor_name, Some(name.to_owned()));
                }
            }
        } else if vendor_name.is_some() || line.starts_with("C ") {
            break;
        } else if let Some(name) = line.strip_prefix(vendor_key.as_str()).and_then(|n| n.strip_prefix("  ")) {
            vendor_name = Some(name.to_owned());
        }
    }
    (vendor_name, None)
}

fn bracketed(text: &str) -> Option<&str> {
    let start = text.rfind('[')?;
    text[start + 1..].strip_suffix(']').filter(|inner| !inner.is_empty())
}

/// "Advanced Micro Devices, Inc. [AMD/ATI]" → "AMD", "NVIDIA Corporation" → "NVIDIA".
pub fn short_vendor(vendor: &str) -> String {
    if let Some(inner) = bracketed(vendor) {
        return inner.split('/').next().unwrap_or(inner).to_owned();
    }
    let mut name = vendor.trim();
    for suffix in [" Corporation", " Corp.", " Corp", ", Inc.", " Inc.", " Inc", " Co., Ltd.", " Ltd.", " Limited"] {
        name = name.strip_suffix(suffix).unwrap_or(name);
    }
    name.trim_end_matches(',').to_owned()
}

/// "AMD" + "Navi 48 [Radeon RX 9070/9070 XT/9070 GRE]" → "AMD Radeon RX 9070/9070 XT/9070 GRE".
pub fn gpu_name(vendor: Option<&str>, device: Option<&str>, ids: (u16, u16)) -> String {
    let Some(device) = device else {
        let prefix = vendor.map(short_vendor).unwrap_or_default();
        return join_words(&[&prefix, &format!("{:04x}:{:04x}", ids.0, ids.1)]);
    };
    let model = bracketed(device).unwrap_or(device);
    let vendor = vendor.map(short_vendor).unwrap_or_default();
    if model.to_lowercase().starts_with(&vendor.to_lowercase()) { model.to_owned() } else { join_words(&[&vendor, model]) }
}

/// The installed pci.ids (hwdata, else the older misc location).
pub fn pci_ids(root: &Path) -> String {
    ["usr/share/hwdata/pci.ids", "usr/share/misc/pci.ids"].iter()
        .find_map(|path| std::fs::read_to_string(root.join(path)).ok()).unwrap_or_default()
}

impl SystemInfo {
    /// Read everything below `root` (`/` for this computer). Blocking: the
    /// page calls it on a worker thread; pci.ids alone is a few megabytes.
    pub fn gather(root: &Path) -> SystemInfo {
        let release = ["etc/os-release", "usr/lib/os-release"].iter().map(|p| read(&root.join(p)))
            .find(|text| !text.is_empty()).map(|text| os_release(&text)).unwrap_or_default();
        let value = |key: &str| release.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone()).unwrap_or_default();
        let os = match value("PRETTY_NAME") {
            pretty if !pretty.is_empty() => pretty,
            _ => join_words(&[&value("NAME"), &value("VERSION")]),
        };
        let hostname = match read(&root.join("proc/sys/kernel/hostname")) {
            name if !name.is_empty() => name,
            _ => read(&root.join("etc/hostname")),
        };
        let machine = match read(&root.join("proc/sys/kernel/arch")) {
            arch if !arch.is_empty() => arch,
            _ if root == Path::new("/") => std::env::consts::ARCH.to_owned(),
            _ => String::new(),
        };
        // Desktop boards often leave the product empty; the board names it then.
        let (mut vendor, mut model) = (dmi(root, "sys_vendor"), join_words(&[&dmi(root, "product_name"), &dmi(root, "product_version")]));
        if model.is_empty() {
            // (board_version is mostly "Rev 1.xx" or similar filler.)
            model = dmi(root, "board_name");
            if vendor.is_empty() {
                vendor = dmi(root, "board_vendor");
            }
        }
        let (cpu, cores) = cpu(&read(&root.join("proc/cpuinfo")));
        let gpus = gpu_ids(root);
        let database = if gpus.iter().any(|g| matches!(g, Gpu::Pci(..))) { pci_ids(root) } else { String::new() };
        let gpus = gpus.into_iter().map(|gpu| match gpu {
            Gpu::Pci(vendor, device) => {
                let (vendor_name, device_name) = pci_names(&database, vendor, device);
                gpu_name(vendor_name.as_deref(), device_name.as_deref(), (vendor, device))
            }
            Gpu::Driver(driver) => driver,
        }).collect();
        SystemInfo {
            hostname, os, os_logo: value("LOGO"), kernel: read(&root.join("proc/sys/kernel/osrelease")), machine,
            vendor, model, cpu, cores, memory: memory(&read(&root.join("proc/meminfo"))), gpus,
            disk: disk_capacity(root), firmware: join_words(&[&dmi(root, "bios_vendor"), &dmi(root, "bios_version")]),
            labwc: String::new(),
        }
    }
}

/// "tessel-wc 0.20.2 (+xwayland …)" → "0.20.2".
pub fn labwc_version_from(output: &str) -> String {
    let mut words = output.split_whitespace();
    while let Some(word) = words.next() {
        if word == "tessel-wc" {
            return words.next().unwrap_or_default().to_owned();
        }
    }
    String::new()
}

/// `tessel-wc --version` (blocking; worker thread only).
pub fn labwc_version() -> String {
    std::process::Command::new("tessel-wc").arg("--version").stdin(std::process::Stdio::null()).output().ok()
        .map(|out| labwc_version_from(&String::from_utf8_lossy(&out.stdout))).unwrap_or_default()
}

pub fn gtk_version() -> String {
    format!("{}.{}.{}", gtk::major_version(), gtk::minor_version(), gtk::micro_version())
}

fn word_size(machine: &str) -> Option<String> {
    match machine {
        "x86_64" | "aarch64" | "arm64" | "ppc64" | "ppc64le" | "riscv64" | "s390x" | "loongarch64" | "mips64"
        | "sparc64" => Some(tr!("64-bit")),
        "i386" | "i486" | "i586" | "i686" | "x86" | "arm" | "armv6l" | "armv7l" | "armv8l" | "riscv32" | "mips" => Some(tr!("32-bit")),
        _ => None,
    }
}

/// The two cards of the page (the first field of each [`rows`] entry).
pub const SOFTWARE: &str = "Software";
pub const HARDWARE: &str = "Hardware";

/// `[(group, English title, value)]`, in page order. Rows the computer does
/// not report (a VM without DMI names) are left out; the rest say Unknown.
pub fn rows(info: &SystemInfo, gtk: &str) -> Vec<(&'static str, &'static str, String)> {
    let unknown = |text: String| if text.is_empty() { tr!("Unknown") } else { text };
    let kernel = match word_size(&info.machine) {
        Some(bits) if !info.kernel.is_empty() => format!("{} ({bits})", info.kernel),
        _ if !info.machine.is_empty() && !info.kernel.is_empty() => format!("{} ({})", info.kernel, info.machine),
        _ => info.kernel.clone(),
    };
    let labwc = if info.labwc.is_empty() { "tessel-wc".to_owned() } else { format!("tessel-wc {}", info.labwc) };
    let cpu = match (info.cpu.as_str(), info.cores) {
        ("", _) => String::new(),
        (name, 0) => name.to_owned(),
        (name, cores) => format!("{name} × {cores}"),
    };
    let memory = if info.memory > 0 { glib::format_size_full(info.memory, glib::FormatSizeFlags::IEC_UNITS).to_string() } else { String::new() };
    let disk = if info.disk > 0 { glib::format_size(info.disk).to_string() } else { String::new() };
    let mut rows = vec![
        (SOFTWARE, "Operating system", unknown(info.os.clone())),
        (SOFTWARE, "Kernel version", unknown(kernel)),
        (SOFTWARE, "Desktop environment", format!("Tessel {VERSION}")),
        (SOFTWARE, "Windowing system", format!("Wayland ({labwc})")),
        (SOFTWARE, "GTK version", gtk.to_owned()),
    ];
    if !info.vendor.is_empty() {
        rows.push((HARDWARE, "Manufacturer", info.vendor.clone()));
    }
    if !info.model.is_empty() {
        rows.push((HARDWARE, "Model", info.model.clone()));
    }
    rows.push((HARDWARE, "Processor", unknown(cpu)));
    rows.push((HARDWARE, "Memory", unknown(memory)));
    rows.push((HARDWARE, "Graphics", unknown(info.gpus.join("\n"))));
    rows.push((HARDWARE, "Disk capacity", unknown(disk)));
    if !info.firmware.is_empty() {
        rows.push((HARDWARE, "Firmware", info.firmware.clone()));
    }
    rows
}

/// The plain text "Copy to Clipboard" puts on the clipboard (KDE style:
/// one translated "Title: value" line each).
pub fn plain_text(info: &SystemInfo, gtk: &str) -> String {
    let mut lines = vec![format!("{}: {}", tr!("Device name"), if info.hostname.is_empty() { tr!("Unknown") } else { info.hostname.clone() })];
    lines.extend(rows(info, gtk).into_iter().map(|(_, title, value)| format!("{}: {}", tr!(title), value.replace('\n', "; "))));
    lines.join("\n") + "\n"
}

// ------------------------------------------------------------ device name

pub const HOSTNAME1: &str = "org.freedesktop.hostname1";
pub const HOSTNAME1_PATH: &str = "/org/freedesktop/hostname1";
/// The longest static hostname: one DNS label.
pub const STATIC_HOSTNAME_MAX: usize = 63;
/// The longest device name the entry takes (hostnamed's limit for the pretty name).
pub const PRETTY_HOSTNAME_MAX: i32 = 64;

/// The names systemd-hostnamed reports.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HostNames {
    /// `PrettyHostname`: free-form, shown to people ("Tom’s Laptop").
    pub pretty: String,
    /// `StaticHostname`: /etc/hostname.
    pub static_name: String,
    /// `Hostname`: the kernel's (transient) hostname.
    pub hostname: String,
}

impl HostNames {
    /// From the `a{sv}` of `Properties.GetAll`.
    pub fn from_properties(properties: &glib::Variant) -> HostNames {
        let dict = glib::VariantDict::new(Some(properties));
        let get = |key: &str| dict.lookup::<String>(key).ok().flatten().unwrap_or_default().trim().to_owned();
        HostNames { pretty: get("PrettyHostname"), static_name: get("StaticHostname"), hostname: get("Hostname") }
    }

    /// What the page calls the device: the pretty name, else a hostname.
    pub fn device_name(&self) -> &str {
        [&self.pretty, &self.static_name, &self.hostname].into_iter().find(|name| !name.is_empty()).map_or("", |name| name.as_str())
    }

    /// The name other computers see on the network.
    pub fn network_name(&self) -> &str {
        if self.hostname.is_empty() { &self.static_name } else { &self.hostname }
    }
}

/// The static hostname for a device name, as GNOME derives it: transliterated
/// to ASCII, apostrophes dropped, lower case, every run of other characters one
/// hyphen, no hyphen at either end, at most 63 characters. `None` when nothing
/// usable is left ("日本"): the static hostname is then left as it is.
pub fn static_hostname(pretty: &str) -> Option<String> {
    use glib::translate::{from_glib_full, ToGlibPtr};
    let source: glib::translate::Stash<*const std::ffi::c_char, str> = pretty.to_glib_none();
    // SAFETY: both strings are NUL-terminated for the call; the result is newly allocated.
    let ascii: glib::GString = unsafe { from_glib_full(glib::ffi::g_str_to_ascii(source.0, c"C".as_ptr())) };
    let mut name = String::new();
    for c in ascii.chars() {
        if c == '\'' || c == '`' {
            continue;
        }
        if c.is_ascii_alphanumeric() {
            name.push(c.to_ascii_lowercase());
        } else if !name.ends_with('-') {
            name.push('-');
        }
    }
    let mut name = name.trim_matches('-').to_owned();
    if name.len() > STATIC_HOSTNAME_MAX {
        name.truncate(STATIC_HOSTNAME_MAX);
        name = name.trim_end_matches('-').to_owned();
    }
    (!name.is_empty()).then_some(name)
}

/// hostnamed / polkit answers that mean "not allowed" (including a dismissed password prompt).
const DENIED: &[&str] = &["org.freedesktop.DBus.Error.AccessDenied", "org.freedesktop.DBus.Error.InteractiveAuthorizationRequired",
                          "org.freedesktop.PolicyKit1.Error.NotAuthorized", "org.freedesktop.PolicyKit1.Error.Cancelled"];
const UNAVAILABLE: &[&str] = &["org.freedesktop.DBus.Error.ServiceUnknown", "org.freedesktop.DBus.Error.NameHasNoOwner",
                               "org.freedesktop.DBus.Error.UnknownMethod", "org.freedesktop.DBus.Error.UnknownObject"];

/// The message for a failed rename.
pub fn rename_error_text(error: &glib::Error) -> String {
    let remote = gio::DBusError::remote_error(error).map(|name| name.to_string()).unwrap_or_default();
    if error.matches(gio::IOErrorEnum::Cancelled) || DENIED.contains(&remote.as_str()) {
        return tr!("The device was not renamed: the password was not entered, or you are not allowed to rename it.");
    }
    if UNAVAILABLE.contains(&remote.as_str()) {
        return tr!("The device cannot be renamed because the hostname service (systemd-hostnamed) is not available.");
    }
    let mut error = error.clone();
    gio::DBusError::strip_remote_error(&mut error);
    tr!("The device could not be renamed: {error}", error = error.message())
}

/// `Properties.GetAll` of hostname1 on the system bus (in the headless tests, the private bus).
pub fn read_host_names(done: impl FnOnce(Result<HostNames, glib::Error>) + 'static) {
    gio::bus_get(gio::BusType::System, gio::Cancellable::NONE, move |bus| {
        let bus = match bus {
            Ok(bus) => bus,
            Err(error) => return done(Err(error)),
        };
        bus.call(Some(HOSTNAME1), HOSTNAME1_PATH, "org.freedesktop.DBus.Properties", "GetAll", Some(&(HOSTNAME1,).to_variant()),
                 Some(glib::VariantTy::new("(a{sv})").unwrap()), gio::DBusCallFlags::NONE, 10_000, gio::Cancellable::NONE,
                 move |reply| done(reply.map(|reply| HostNames::from_properties(&reply.child_value(0)))));
    });
}

/// `SetPrettyHostname(pretty, interactive)`, then `SetStaticHostname(static,
/// interactive)` unless `static_name` is `None`. Interactive: polkit asks for
/// the administrator password, so there is no timeout.
pub fn set_host_names(pretty: String, static_name: Option<String>, done: impl FnOnce(Result<(), glib::Error>) + 'static) {
    fn call(bus: &gio::DBusConnection, method: &str, value: &str, done: impl FnOnce(Result<(), glib::Error>) + 'static) {
        bus.call(Some(HOSTNAME1), HOSTNAME1_PATH, HOSTNAME1, method, Some(&(value, true).to_variant()), None,
                 gio::DBusCallFlags::ALLOW_INTERACTIVE_AUTHORIZATION, i32::MAX, gio::Cancellable::NONE,
                 move |reply| done(reply.map(|_| ())));
    }
    gio::bus_get(gio::BusType::System, gio::Cancellable::NONE, move |bus| {
        let bus = match bus {
            Ok(bus) => bus,
            Err(error) => return done(Err(error)),
        };
        let second = bus.clone();
        call(&bus, "SetPrettyHostname", &pretty, move |result| match (result, static_name) {
            (Ok(()), Some(name)) => call(&second, "SetStaticHostname", &name, done),
            (result, _) => done(result),
        });
    });
}

/// The Rename… dialog: the new name, the network name it gives, Cancel / Rename.
pub struct RenameDialog {
    pub window: gtk::Window,
    pub entry: gtk::Entry,
    pub network: gtk::Label,
    pub message: gtk::Label,
    pub cancel: gtk::Button,
    pub rename: gtk::Button,
    pub busy: Rc<Cell<bool>>,
    current: String,
}

impl RenameDialog {
    fn new(parent: Option<&gtk::Window>, current: &str) -> Rc<RenameDialog> {
        let window = gtk::Window::builder().title(tr!("Rename This Device")).modal(true).default_width(420).build();
        window.set_transient_for(parent);
        window.add_css_class("system-page");
        let content = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(10)
            .margin_top(18).margin_bottom(18).margin_start(18).margin_end(18).build();
        window.set_child(Some(&content));
        content.append(&label(&tr!("The device name is shown to other computers and Bluetooth devices. Renaming it needs the administrator password."), Some("detail")));
        let title = tr!("Device name");
        content.append(&label(&title, None));
        let entry = gtk::Entry::builder().text(current).max_length(PRETTY_HOSTNAME_MAX).activates_default(true).build();
        entry.update_property(&[gtk::accessible::Property::Label(&title)]);
        content.append(&entry);
        let network = label("", Some("detail"));
        content.append(&network);
        let message = label("", Some("detail"));
        content.append(&message);
        let buttons = gtk::Box::builder().spacing(8).halign(gtk::Align::End).build();
        let cancel = gtk::Button::with_label(&tr!("Cancel"));
        let rename = gtk::Button::builder().label(tr!("Rename")).sensitive(false).build();
        rename.add_css_class("suggested-action");
        buttons.append(&cancel);
        buttons.append(&rename);
        content.append(&buttons);
        window.set_default_widget(Some(&rename));
        let this = Rc::new(RenameDialog { window, entry, network, message, cancel, rename, busy: Rc::default(), current: current.to_owned() });
        let window = this.window.clone();
        this.cancel.connect_clicked(move |_| window.close());
        let weak = Rc::downgrade(&this);
        this.entry.connect_changed(move |_| if let Some(dialog) = weak.upgrade() { dialog.validate() });
        let busy = this.busy.clone();
        this.window.connect_close_request(move |_| if busy.get() { glib::Propagation::Stop } else { glib::Propagation::Proceed });
        let (busy, window) = (this.busy.clone(), this.window.clone());
        let keys = gtk::EventControllerKey::new();
        keys.connect_key_pressed(move |_, key, _, _| {
            if key == gdk::Key::Escape && !busy.get() {
                window.close();
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        this.window.add_controller(keys);
        this.validate();
        this
    }

    /// The trimmed new name.
    pub fn name(&self) -> String {
        self.entry.text().trim().to_owned()
    }

    pub fn validate(&self) {
        let name = self.name();
        self.network.set_text(&match static_hostname(&name) {
            _ if name.is_empty() => String::new(),
            Some(network) => tr!("Network name: {name}", name = network.as_str()),
            None => tr!("The network name stays the same."),
        });
        status_text(&self.message, "", None);
        self.rename.set_sensitive(!self.busy.get() && !name.is_empty() && name != self.current);
    }

    fn set_busy(&self, busy: bool) {
        self.busy.set(busy);
        self.entry.set_sensitive(!busy);
        self.cancel.set_sensitive(!busy);
        if busy {
            self.rename.set_sensitive(false);
            status_text(&self.message, &tr!("Renaming…"), None);
        } else {
            self.validate();
        }
    }
}

/// The Tessel logo: the data file when installed (or in the source tree),
/// else the `tessel` icon, else a computer.
pub fn logo_files() -> Vec<PathBuf> {
    vec![tessel_core::paths::data_home().join("icons/hicolor/scalable/apps/tessel.svg"),
         PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../data/tessel-logo.svg"))]
}

fn has_icon(name: &str) -> bool {
    !name.is_empty() && gdk::Display::default().is_some_and(|display| gtk::IconTheme::for_display(&display).has_icon(name))
}

fn logo() -> gtk::Image {
    let image = match logo_files().into_iter().find(|path| path.is_file()) {
        Some(path) => gtk::Image::from_file(path),
        None => gtk::Image::from_icon_name(if has_icon("tessel") { "tessel" } else { "computer-symbolic" }),
    };
    image.set_pixel_size(96);
    image
}

/// `page.controller` of the System Information page.
pub struct SystemInfoPage {
    pub page: Page,
    pub info: std::cell::RefCell<Option<SystemInfo>>,
    pub logo: gtk::Image,
    pub device_name: gtk::Label,
    pub device_card: gtk::Box,
    /// Rename… (sensitive once hostnamed has answered).
    pub rename: gtk::Button,
    /// The network (kernel) hostname, shown when it differs from the device name.
    pub network_name: gtk::Label,
    pub network_row: gtk::Box,
    /// Rename results ("This device is now called …", errors).
    pub rename_status: gtk::Label,
    /// hostnamed's names once read.
    pub names: RefCell<Option<HostNames>>,
    pub rename_dialog: RefCell<Option<Rc<RenameDialog>>>,
    pub software: gtk::Box,
    pub hardware: gtk::Box,
    pub copy: gtk::Button,
    pub monitor: gtk::Button,
    pub status: gtk::Label,
    pub shell_group: gtk::Box,
    pub restart: gtk::Button,
    pub restart_status: gtk::Label,
    launch: Launch,
    runner: Runner,
}

fn value_label(text: &str) -> gtk::Label {
    let value = label_with(text, None, true);
    value.set_xalign(1.0);
    value.set_justify(gtk::Justification::Right);
    value.set_selectable(true);
    // Shares the row with its title instead of shrinking to the longest word.
    value.set_hexpand(true);
    value
}

impl SystemInfoPage {
    pub fn new(root: PathBuf, launch: Option<Launch>, runner: Option<Runner>) -> Rc<SystemInfoPage> {
        let page = Page::new("system-info-page", &tr!("System Information"), &tr!("Information about this computer and its software."),
                             Some("computer-symbolic"));
        let hero = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(4).halign(gtk::Align::Center)
            .margin_top(6).margin_bottom(6).build();
        let logo = logo();
        hero.append(&logo);
        let name = gtk::Label::new(Some("Tessel"));
        name.add_css_class("title-1");
        hero.append(&name);
        hero.append(&gtk::Label::builder().label(tr!("Version {value1}", value1 = VERSION)).css_classes(["detail"]).build());
        page.content.append(&hero);
        let device_card = page.group(None, None, None);
        let device_name = value_label(&tr!("Loading…"));
        let rename = gtk::Button::builder().label(tr!("Rename…")).sensitive(false).build();
        let device_line = gtk::Box::builder().spacing(12).hexpand(true).build();
        device_line.append(&device_name);
        device_line.append(&rename);
        Page::row(&device_card, &tr!("Device name"), Some(device_line.upcast_ref()), None);
        device_name.update_property(&[gtk::accessible::Property::Label(&tr!("Device name"))]);
        let network_name = value_label("");
        let network_row = Page::row(&device_card, &tr!("Network name"), Some(network_name.upcast_ref()), None);
        network_row.set_visible(false);
        let rename_status = label("", Some("detail"));
        rename_status.set_visible(false);
        device_card.append(&rename_status);
        let software = page.group(Some(&tr!(SOFTWARE)), None, None);
        let hardware = page.group(Some(&tr!(HARDWARE)), None, None);
        for card in [&software, &hardware] {
            card.append(&label(&tr!("Loading…"), Some("detail")));
        }
        let actions = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        let copy = gtk::Button::builder().label(tr!("Copy to Clipboard")).sensitive(false).build();
        let monitor = gtk::Button::builder().label(tr!("Open System Monitor")).build();
        for button in [&copy, &monitor] {
            button.add_css_class("pill");
            actions.append(button);
        }
        page.content.append(&actions);
        let status = label("", Some("detail"));
        page.content.append(&status);
        let shell_group = page.group(Some(&tr!("Desktop shell")),
            Some(&tr!("Restart the dock, the desktop shell and notifications if they stop responding. Open applications keep running.")), None);
        let restart = gtk::Button::builder().label(tr!("Restart Desktop Shell…")).halign(gtk::Align::Start).build();
        restart.add_css_class("pill");
        shell_group.append(&restart);
        let restart_status = label("", Some("detail"));
        shell_group.append(&restart_status);
        let this = Rc::new(SystemInfoPage { page, info: Default::default(), logo, device_name, device_card, rename, network_name,
                                            network_row, rename_status, names: RefCell::default(), rename_dialog: RefCell::default(),
                                            software, hardware,
                                            copy, monitor, status, shell_group, restart, restart_status,
                                            launch: launch.unwrap_or_else(|| Rc::new(default_launch)),
                                            runner: runner.unwrap_or_else(default_runner) });
        let weak = Rc::downgrade(&this);
        this.rename.connect_clicked(move |_| if let Some(this) = weak.upgrade() { this.open_rename() });
        this.refresh_names();
        let weak = Rc::downgrade(&this);
        this.restart.connect_clicked(move |_| if let Some(this) = weak.upgrade() { this.confirm_restart() });
        let weak = Rc::downgrade(&this);
        this.copy.connect_clicked(move |_| if let Some(this) = weak.upgrade() { this.copy_text() });
        let weak = Rc::downgrade(&this);
        this.monitor.connect_clicked(move |_| if let Some(this) = weak.upgrade() { this.open_monitor() });
        let weak = Rc::downgrade(&this);
        // tessel-wc --version only describes the running compositor, not `root`.
        let live = root == Path::new("/");
        this.page.run(move || {
            let mut info = SystemInfo::gather(&root);
            if live {
                info.labwc = labwc_version();
            }
            Ok(info)
        }, move |result| if let Some(this) = weak.upgrade() { this.loaded(result) });
        this
    }

    fn loaded(&self, result: Result<SystemInfo, String>) {
        for card in [&self.software, &self.hardware] {
            tessel_gtk::utils::remove_children(card);
        }
        let info = match result {
            Ok(info) => info,
            Err(error) => {
                self.software.append(&label(&tr!("System information could not be read: {value1}", value1 = error), Some("error")));
                return;
            }
        };
        self.info.replace(Some(info.clone()));
        self.show_names();
        for (group, title, value) in rows(&info, &gtk_version()) {
            let card = if group == SOFTWARE { &self.software } else { &self.hardware };
            let value_widget: gtk::Widget = if title == "Operating system" && has_icon(&info.os_logo) {
                let line = gtk::Box::builder().spacing(8).hexpand(true).halign(gtk::Align::End).build();
                line.append(&gtk::Image::builder().icon_name(info.os_logo.as_str()).pixel_size(24).build());
                line.append(&value_label(&value));
                line.upcast()
            } else {
                value_label(&value).upcast()
            };
            let row = Page::row(card, &tr!(title), Some(&value_widget), None);
            row.set_widget_name(title);
        }
        self.copy.set_sensitive(true);
    }

    /// The device name shown: hostnamed's, else the one read from `root`.
    pub fn shown_name(&self) -> String {
        let names = self.names.borrow();
        match names.as_ref().map(HostNames::device_name).filter(|name| !name.is_empty()) {
            Some(name) => name.to_owned(),
            None => self.info.borrow().as_ref().map(|info| info.hostname.clone()).unwrap_or_default(),
        }
    }

    fn show_names(&self) {
        let loaded = self.names.borrow().is_some() || self.info.borrow().is_some();
        if !loaded {
            return;
        }
        let shown = self.shown_name();
        self.device_name.set_text(&if shown.is_empty() { tr!("Unknown") } else { shown.clone() });
        let network = self.names.borrow().as_ref().map(|names| names.network_name().to_owned()).unwrap_or_default();
        self.network_name.set_text(&network);
        self.network_row.set_visible(!network.is_empty() && network != shown);
    }

    /// Read hostnamed's names again (after a rename and at start).
    pub fn refresh_names(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        read_host_names(move |result| {
            let Some(this) = weak.upgrade() else { return };
            if this.page.closed() {
                return;
            }
            match result {
                Ok(names) => {
                    this.names.replace(Some(names));
                    this.rename.set_sensitive(true);
                    this.rename.set_tooltip_text(None);
                }
                Err(error) => {
                    this.rename.set_sensitive(false);
                    this.rename.set_tooltip_text(Some(&rename_error_text(&error)));
                }
            }
            this.show_names();
        });
    }

    pub fn open_rename(self: &Rc<Self>) {
        if let Some(dialog) = self.rename_dialog.borrow().as_ref() {
            dialog.window.present();
            return;
        }
        let parent = self.page.widget.root().and_downcast::<gtk::Window>();
        let current = self.names.borrow().as_ref().map(|names| names.device_name().to_owned()).unwrap_or_else(|| self.shown_name());
        let dialog = RenameDialog::new(parent.as_ref(), &current);
        let weak = Rc::downgrade(self);
        dialog.rename.connect_clicked(move |_| if let Some(this) = weak.upgrade() { this.submit_rename() });
        let weak = Rc::downgrade(self);
        // (Not `destroy`: the page holds the window, so it is only disposed after this.
        // Runs after the dialog's own handler, which keeps a busy dialog open.)
        dialog.window.connect_close_request(move |_| {
            if let Some(this) = weak.upgrade() {
                this.rename_dialog.replace(None);
            }
            glib::Propagation::Proceed
        });
        self.rename_dialog.replace(Some(dialog.clone()));
        dialog.window.present();
        dialog.entry.grab_focus();
    }

    /// Rename to the dialog's name: pretty name, then the static hostname derived from it.
    pub fn submit_rename(self: &Rc<Self>) {
        let Some(dialog) = self.rename_dialog.borrow().clone() else { return };
        let name = dialog.name();
        if name.is_empty() || dialog.busy.get() {
            return;
        }
        dialog.set_busy(true);
        let weak = Rc::downgrade(self);
        let static_name = static_hostname(&name);
        set_host_names(name.clone(), static_name, move |result| {
            let Some(this) = weak.upgrade() else { return };
            if this.page.closed() {
                return;
            }
            dialog.set_busy(false);
            match result {
                Ok(()) => {
                    this.rename_dialog.replace(None);
                    dialog.window.close();
                    this.rename_status.set_visible(true);
                    status_text(&this.rename_status, &tr!("This device is now called {name}.", name = name.as_str()), None);
                }
                Err(error) => status_text(&dialog.message, &rename_error_text(&error), Some("error")),
            }
            // Partly applied (the pretty name only) shows too.
            this.refresh_names();
        });
    }

    pub fn text(&self) -> String {
        let Some(mut info) = self.info.borrow().clone() else { return String::new() };
        info.hostname = self.shown_name();
        plain_text(&info, &gtk_version())
    }

    pub fn copy_text(&self) {
        self.page.widget.clipboard().set_text(&self.text());
        status_text(&self.status, &tr!("Copied to the clipboard."), None);
    }

    pub fn confirm_restart(self: &Rc<Self>) {
        let dialog = gtk::AlertDialog::builder().message(tr!("Restart the desktop shell?"))
            .detail(tr!("The dock, panel and notifications will briefly disappear. Open applications and unsaved work are not affected."))
            .buttons([tr!("Cancel"), tr!("Restart")]).cancel_button(0).default_button(0).build();
        let weak = Rc::downgrade(self);
        let parent = self.page.widget.root().and_downcast::<gtk::Window>();
        dialog.choose(parent.as_ref(), gio::Cancellable::NONE, move |choice| {
            if choice == Ok(1) {
                if let Some(this) = weak.upgrade() {
                    this.restart_shell();
                }
            }
        });
    }

    pub fn restart_shell(self: &Rc<Self>) {
        self.restart.set_sensitive(false);
        status_text(&self.restart_status, &tr!("Restarting the desktop shell…"), None);
        let weak = Rc::downgrade(self);
        (self.runner)(RESTART_COMMAND.iter().map(|s| s.to_string()).collect(), Box::new(move |okay, output| {
            let Some(this) = weak.upgrade() else { return };
            if this.page.closed() {
                return;
            }
            this.restart.set_sensitive(true);
            if okay {
                status_text(&this.restart_status, &tr!("The desktop shell was restarted."), None);
            } else {
                let detail = output.trim();
                let detail = if detail.is_empty() { tr!("Unknown error") } else { detail.to_owned() };
                status_text(&this.restart_status, &tr!("The desktop shell could not be restarted: {value1}", value1 = detail), Some("error"));
            }
        }));
    }

    pub fn open_monitor(&self) {
        let command: Vec<String> = MONITOR_COMMAND.iter().map(|s| s.to_string()).collect();
        match (self.launch)(&command) {
            Ok(()) => status_text(&self.status, "", None),
            Err(error) => status_text(&self.status, &tr!("Could not open System Monitor: {value1}", value1 = error), Some("error")),
        }
    }
}

pub(crate) fn build(_host: &Host, factories: &Factories) -> Result<SettingsPage, String> {
    let root = factories.system_root.clone().unwrap_or_else(|| PathBuf::from("/"));
    let controller = SystemInfoPage::new(root, factories.system_launch.clone(), factories.system_runner.clone());
    let weak = Rc::downgrade(&controller);
    let page = SettingsPage::new(controller.page.widget.clone()).with_close(move || if let Some(c) = weak.upgrade() {
        c.page.close();
        let dialog = c.rename_dialog.take();
        if let Some(dialog) = dialog {
            dialog.window.destroy();
        }
    });
    page.add_target("device_name", &controller.device_card);
    page.add_target("rename", &controller.rename);
    page.add_target("software", &controller.software);
    page.add_target("hardware", &controller.hardware);
    page.add_target("restart", &controller.restart);
    page.add_target("copy", &controller.copy);
    page.add_target("monitor", &controller.monitor);
    page.set_controller(controller);
    Ok(page)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("gs-applets-unit-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn put(root: &Path, path: &str, text: &str) {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    const PCI_IDS: &str = "# pci.ids\n1002  Advanced Micro Devices, Inc. [AMD/ATI]\n\t13c0  Granite Ridge [Radeon Graphics]\n\
        \t7550  Navi 48 [Radeon RX 9070/9070 XT/9070 GRE]\n\t\t1002 0b36  Reference\n10de  NVIDIA Corporation\n\
        \t2882  AD107 [GeForce RTX 4060]\n8086  Intel Corporation\n\t7d55  Meteor Lake-P [Intel Arc Graphics]\nC 03  Display controller\n";

    /// A desktop: two AMD GPUs (one twice, through a connector-less alias),
    /// three NVMe disks among loop/zram/dm volumes and a USB stick, and an
    /// ASUS board whose product names are placeholders.
    fn fake_root(name: &str) -> PathBuf {
        let root = scratch(name);
        put(&root, "etc/os-release", "NAME=\"Nobara Linux\"\nVERSION=\"44 (KDE)\"\nPRETTY_NAME=\"Nobara Linux 44 (KDE Plasma Desktop Edition)\"\nLOGO=nobara-logo-icon\n# c\n");
        put(&root, "proc/sys/kernel/hostname", "lalatina\n");
        put(&root, "proc/sys/kernel/osrelease", "7.3.0-203.nobara.fc44.x86_64\n");
        put(&root, "proc/sys/kernel/arch", "x86_64\n");
        put(&root, "proc/cpuinfo", "processor\t: 0\nmodel name\t: AMD  Ryzen 9 9950X3D 16-Core Processor\n\nprocessor\t: 1\nmodel name\t: AMD Ryzen 9 9950X3D 16-Core Processor\n");
        put(&root, "proc/meminfo", "MemTotal:       65536000 kB\nMemFree:  1 kB\n");
        for (file, value) in [("sys_vendor", "ASUS"), ("product_name", "System Product Name"), ("product_version", "System Version"),
                              ("board_vendor", "ASUSTeK COMPUTER INC."), ("board_name", "ROG STRIX X870-A GAMING WIFI"),
                              ("board_version", "Rev 1.xx"), ("bios_vendor", "American Megatrends Inc."), ("bios_version", "2503")] {
            put(&root, &format!("sys/class/dmi/id/{file}"), &format!("{value}\n"));
        }
        put(&root, "sys/devices/pci/0000:03:00.0/vendor", "0x1002\n");
        put(&root, "sys/devices/pci/0000:03:00.0/device", "0x7550\n");
        put(&root, "sys/devices/pci/0000:75:00.0/vendor", "0x1002\n");
        put(&root, "sys/devices/pci/0000:75:00.0/device", "0x13c0\n");
        put(&root, "sys/devices/platform/simple-framebuffer.0/uevent", "DRIVER=simpledrm\n");
        for (card, device) in [("card1", "pci/0000:03:00.0"), ("card0", "pci/0000:75:00.0"), ("card2", "pci/0000:03:00.0"),
                               ("card3", "platform/simple-framebuffer.0"), ("card0-DP-1", "pci/0000:75:00.0")] {
            std::fs::create_dir_all(root.join("sys/class/drm").join(card)).unwrap();
            std::os::unix::fs::symlink(root.join("sys/devices").join(device), root.join("sys/class/drm").join(card).join("device")).unwrap();
        }
        put(&root, "usr/share/hwdata/pci.ids", PCI_IDS);
        for (disk, removable, sectors) in [("nvme0n1", "0", "1000"), ("nvme1n1", "0", "1000"), ("sda", "0", "48"), ("sdb", "1", "9999"),
                                           ("loop0", "0", "777"), ("zram0", "0", "777"), ("dm-0", "0", "777"), ("ram0", "0", "777")] {
            put(&root, &format!("sys/block/{disk}/removable"), removable);
            put(&root, &format!("sys/block/{disk}/size"), sectors);
        }
        root
    }

    #[test]
    fn gather_reads_every_source_below_the_root() {
        let root = fake_root("gather");
        let info = SystemInfo::gather(&root);
        assert_eq!(info, SystemInfo {
            hostname: "lalatina".into(), os: "Nobara Linux 44 (KDE Plasma Desktop Edition)".into(), os_logo: "nobara-logo-icon".into(),
            kernel: "7.3.0-203.nobara.fc44.x86_64".into(), machine: "x86_64".into(), vendor: "ASUS".into(),
            model: "ROG STRIX X870-A GAMING WIFI".into(), cpu: "AMD Ryzen 9 9950X3D 16-Core Processor".into(), cores: 2,
            memory: 65536000 * 1024, gpus: vec!["AMD Radeon Graphics".into(), "AMD Radeon RX 9070/9070 XT/9070 GRE".into()],
            disk: (1000 + 1000 + 48) * 512, firmware: "American Megatrends Inc. 2503".into(), labwc: String::new(),
        });
    }

    #[test]
    fn missing_sources_leave_values_empty_and_rows_unknown() {
        let root = scratch("empty");
        put(&root, "usr/lib/os-release", "NAME=Fedora\nVERSION=44\n");
        put(&root, "etc/hostname", "box\n");
        let info = SystemInfo::gather(&root);
        assert_eq!(info, SystemInfo { os: "Fedora 44".into(), hostname: "box".into(), ..Default::default() });
        let rows = rows(&info, "4.20.1");
        let titles: Vec<&str> = rows.iter().map(|r| r.1).collect();
        // No DMI names, no firmware: those rows are left out rather than Unknown.
        assert_eq!(titles, ["Operating system", "Kernel version", "Desktop environment", "Windowing system", "GTK version",
                            "Processor", "Memory", "Graphics", "Disk capacity"]);
        assert_eq!(rows[1].2, "Unknown");
        assert_eq!(rows[3].2, "Wayland (tessel-wc)");
        assert!(rows[5..].iter().all(|r| r.2 == "Unknown"));
    }

    #[test]
    fn pci_ids_lookup_and_names() {
        assert_eq!(pci_names(PCI_IDS, 0x1002, 0x7550),
                   (Some("Advanced Micro Devices, Inc. [AMD/ATI]".into()), Some("Navi 48 [Radeon RX 9070/9070 XT/9070 GRE]".into())));
        // A device id of another vendor, or the subsystem line, never matches.
        assert_eq!(pci_names(PCI_IDS, 0x10de, 0x7550), (Some("NVIDIA Corporation".into()), None));
        assert_eq!(pci_names(PCI_IDS, 0x1002, 0x0b36).1, None);
        assert_eq!(pci_names(PCI_IDS, 0xffff, 0x0001), (None, None));
        assert_eq!(gpu_name(Some("NVIDIA Corporation"), Some("AD107 [GeForce RTX 4060]"), (0x10de, 0x2882)), "NVIDIA GeForce RTX 4060");
        assert_eq!(gpu_name(Some("Intel Corporation"), Some("Meteor Lake-P [Intel Arc Graphics]"), (0x8086, 0x7d55)), "Intel Arc Graphics");
        assert_eq!(gpu_name(Some("Intel Corporation"), None, (0x8086, 0x1234)), "Intel 8086:1234");
        assert_eq!(gpu_name(None, None, (0x1af4, 0x1050)), "1af4:1050");
        assert_eq!(short_vendor("Silicon Motion, Inc."), "Silicon Motion");
        // Without a database the ids are shown.
        let root = fake_root("no-pci-ids");
        std::fs::remove_file(root.join("usr/share/hwdata/pci.ids")).unwrap();
        assert_eq!(SystemInfo::gather(&root).gpus, ["1002:13c0", "1002:7550"]);
        put(&root, "usr/share/misc/pci.ids", PCI_IDS);
        assert_eq!(SystemInfo::gather(&root).gpus[1], "AMD Radeon RX 9070/9070 XT/9070 GRE");
    }

    #[test]
    fn parsers() {
        assert_eq!(os_release("A=\"x \\\"y\\\"\"\nB='z'\n#C=1\nD=plain\n"),
                   [("A".to_owned(), "x \"y\"".to_owned()), ("B".into(), "z".into()), ("D".into(), "plain".into())]);
        assert_eq!(cpu("Processor\t: ARMv8\nprocessor : 0\nprocessor : 1\nprocessor : 2\n"), ("ARMv8".into(), 3));
        assert_eq!(memory("MemFree: 1 kB\nMemTotal: 2048 kB\n"), 2048 * 1024);
        assert_eq!(memory(""), 0);
        assert_eq!(labwc_version_from("tessel-wc 0.20.2 (+xwayland +nls +rsvg +libsfdo) wlroots-0.20.2\n"), "0.20.2");
        assert_eq!(labwc_version_from(""), "");
    }

    #[test]
    fn rows_and_plain_text() {
        let mut info = SystemInfo::gather(&fake_root("rows"));
        info.labwc = "0.20.2".into();
        let rows = rows(&info, "4.20.1");
        let find = |title: &str| rows.iter().find(|r| r.1 == title).map(|r| r.2.clone()).unwrap();
        assert_eq!(find("Kernel version"), "7.3.0-203.nobara.fc44.x86_64 (64-bit)");
        assert_eq!(find("Desktop environment"), format!("Tessel {VERSION}"));
        assert_eq!(find("Windowing system"), "Wayland (tessel-wc 0.20.2)");
        assert_eq!(find("GTK version"), "4.20.1");
        assert_eq!(find("Processor"), "AMD Ryzen 9 9950X3D 16-Core Processor × 2");
        assert_eq!(find("Memory"), glib::format_size_full(65536000 * 1024, glib::FormatSizeFlags::IEC_UNITS).to_string());
        assert!(find("Memory").ends_with("GiB"));
        assert_eq!(find("Graphics"), "AMD Radeon Graphics\nAMD Radeon RX 9070/9070 XT/9070 GRE");
        assert_eq!(find("Firmware"), "American Megatrends Inc. 2503");
        assert_eq!(rows.iter().filter(|r| r.0 == SOFTWARE).count(), 5);
        let text = plain_text(&info, "4.20.1");
        assert!(text.starts_with("Device name: lalatina\nOperating system: Nobara Linux 44 (KDE Plasma Desktop Edition)\n"), "{text}");
        assert!(text.contains("\nGraphics: AMD Radeon Graphics; AMD Radeon RX 9070/9070 XT/9070 GRE\n"), "{text}");
        assert!(text.ends_with("Firmware: American Megatrends Inc. 2503\n"));
        assert_eq!(text.lines().count(), rows.len() + 1);
        info.machine = "riscv128".into();
        assert_eq!(super::rows(&info, "4").iter().find(|r| r.1 == "Kernel version").unwrap().2, "7.3.0-203.nobara.fc44.x86_64 (riscv128)");
    }

    #[test]
    fn static_hostname_is_derived_like_gnome() {
        assert_eq!(static_hostname("Tom's Laptop").as_deref(), Some("toms-laptop"));
        assert_eq!(static_hostname("  --My__Gaming  PC!--  ").as_deref(), Some("my-gaming-pc"));
        assert_eq!(static_hostname("Café Déjà Vu").as_deref(), Some("cafe-deja-vu"));
        assert_eq!(static_hostname("lalatina").as_deref(), Some("lalatina"));
        assert_eq!(static_hostname("Box 2.0").as_deref(), Some("box-2-0"));
        // Nothing ASCII is left: the static hostname is not changed.
        assert_eq!(static_hostname("日本"), None);
        assert_eq!(static_hostname("  --  "), None);
        assert_eq!(static_hostname(""), None);
        // At most 63 characters, and the cut never leaves a hyphen at the end.
        assert_eq!(static_hostname(&"A".repeat(100)).unwrap(), "a".repeat(63));
        assert_eq!(static_hostname(&format!("{} b", "a".repeat(62))).unwrap(), "a".repeat(62));
        for name in ["Tom's Laptop", "Café", "x y z", &"Q-".repeat(60)] {
            let derived = static_hostname(name).unwrap();
            assert!(derived.len() <= STATIC_HOSTNAME_MAX && !derived.starts_with('-') && !derived.ends_with('-'), "{derived}");
            assert!(derived.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'), "{derived}");
        }
    }

    #[test]
    fn host_names_and_rename_errors() {
        let dict = glib::VariantDict::new(None);
        dict.insert("PrettyHostname", "Tom’s Laptop");
        dict.insert("StaticHostname", "toms-laptop");
        dict.insert("Hostname", "toms-laptop");
        dict.insert("Chassis", "laptop");
        let names = HostNames::from_properties(&dict.end());
        assert_eq!(names, HostNames { pretty: "Tom’s Laptop".into(), static_name: "toms-laptop".into(), hostname: "toms-laptop".into() });
        assert_eq!((names.device_name(), names.network_name()), ("Tom’s Laptop", "toms-laptop"));
        let bare = HostNames { static_name: "box".into(), ..Default::default() };
        assert_eq!((bare.device_name(), bare.network_name()), ("box", "box"));
        assert_eq!(HostNames::default().device_name(), "");
        let denied = rename_error_text(&gio::DBusError::new_for_dbus_error("org.freedesktop.DBus.Error.AccessDenied", "Access denied"));
        assert!(denied.contains("not allowed"), "{denied}");
        let polkit = rename_error_text(&gio::DBusError::new_for_dbus_error("org.freedesktop.PolicyKit1.Error.Cancelled", "x"));
        assert_eq!(polkit, denied);
        let missing = rename_error_text(&gio::DBusError::new_for_dbus_error("org.freedesktop.DBus.Error.ServiceUnknown", "x"));
        assert!(missing.contains("systemd-hostnamed"), "{missing}");
        let other = rename_error_text(&gio::DBusError::new_for_dbus_error("org.freedesktop.DBus.Error.InvalidArgs", "Invalid static hostname '-x'"));
        assert_eq!(other, "The device could not be renamed: Invalid static hostname '-x'");
    }

    #[test]
    fn placeholders_are_skipped() {
        let root = scratch("oem");
        for (file, value) in [("sys_vendor", "To Be Filled By O.E.M."), ("product_name", "Default string"), ("board_vendor", "Framework"),
                              ("board_name", "FRANMECP01"), ("bios_vendor", "INSYDE Corp."), ("bios_version", "03.05")] {
            put(&root, &format!("sys/class/dmi/id/{file}"), value);
        }
        let info = SystemInfo::gather(&root);
        assert_eq!((info.vendor.as_str(), info.model.as_str(), info.firmware.as_str()), ("Framework", "FRANMECP01", "INSYDE Corp. 03.05"));
        put(&root, "sys/class/dmi/id/sys_vendor", "LENOVO");
        put(&root, "sys/class/dmi/id/product_name", "21KC");
        put(&root, "sys/class/dmi/id/product_version", "ThinkPad X1 Carbon Gen 12");
        let info = SystemInfo::gather(&root);
        assert_eq!((info.vendor.as_str(), info.model.as_str()), ("LENOVO", "21KC ThinkPad X1 Carbon Gen 12"));
    }
}
