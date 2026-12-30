//! Device connected/disconnected sounds (issue #99), played without a notification.
//!
//! Two read-only sources, no new dependencies:
//! * USB: the kernel's uevent netlink broadcast (`NETLINK_KOBJECT_UEVENT`,
//!   group 1, open to unprivileged listeners). Only `usb_device` add/remove
//!   events count, so one physical device is one event however many
//!   interfaces, input, hidraw, js, sd or sg nodes it brings. Controllers,
//!   headsets, drives, webcams on USB all qualify.
//! * Bluetooth: BlueZ's `org.bluez.Device1` `Connected` property changes on
//!   the system bus (signal subscription only; nothing is ever called).
//!
//! Never a sound for: devices present at start (the kernel only reports
//! changes; a re-announced present device is ignored), virtual devices
//! (`/devices/virtual`, so uinput, Steam's virtual gamepads, virtual keyboards
//! never reach the `usb` subsystem anyway), hubs and root hubs, devices on a
//! port the firmware marks `fixed` (internal webcams, Bluetooth adapters,
//! card readers), synthetic `udevadm trigger` events (`SYNTH_UUID`), the first
//! seconds after start, suspend and the seconds after resume (logind
//! `PrepareForSleep`), the same device again within [`DEVICE_DEBOUNCE`], and
//! more than one sound per direction within [`COALESCE`] (a USB-C dock).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::sound::Kind;

pub const STARTUP_GRACE: Duration = Duration::from_secs(5);
pub const RESUME_QUIET: Duration = Duration::from_secs(10);
pub const COALESCE: Duration = Duration::from_millis(1500);
pub const DEVICE_DEBOUNCE: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Action {
    Added,
    Removed,
}

impl Action {
    pub fn kind(self) -> Kind {
        match self {
            Action::Added => Kind::DeviceAdded,
            Action::Removed => Kind::DeviceRemoved,
        }
    }
}

/// One kernel uevent.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Uevent {
    pub action: String,
    pub devpath: String,
    pub props: HashMap<String, String>,
}

impl Uevent {
    fn get(&self, key: &str) -> &str { self.props.get(key).map_or("", String::as_str) }
}

/// Parse `action@devpath\0KEY=VALUE\0…`; udev's own `libudev` messages are not kernel events.
pub fn parse_uevent(buffer: &[u8]) -> Option<Uevent> {
    let mut fields = buffer.split(|b| *b == 0).filter(|f| !f.is_empty()).map(|f| String::from_utf8_lossy(f).into_owned());
    let header = fields.next()?;
    let (action, devpath) = header.split_once('@')?;
    if action.is_empty() || !devpath.starts_with('/') {
        return None;
    }
    let props: HashMap<String, String> = fields.filter_map(|f| f.split_once('=').map(|(k, v)| (k.to_owned(), v.to_owned()))).collect();
    let action = props.get("ACTION").cloned().unwrap_or_else(|| action.to_owned());
    let devpath = props.get("DEVPATH").cloned().unwrap_or_else(|| devpath.to_owned());
    Some(Uevent { action, devpath, props })
}

/// USB devices under a sysfs root (`/sys`, or a fake tree in tests).
pub struct Usb {
    sys: PathBuf,
    present: HashSet<String>,
    /// Hubs and devices on fixed ports: never a sound, also not when removed.
    ignored: HashSet<String>,
}

fn read_attribute(dir: &Path, name: &str) -> String {
    std::fs::read_to_string(dir.join(name)).map(|s| s.trim().to_owned()).unwrap_or_default()
}

impl Usb {
    /// Remember the devices present now.
    pub fn new(sys: &Path) -> Self {
        let mut usb = Self { sys: sys.to_path_buf(), present: HashSet::new(), ignored: HashSet::new() };
        let root = std::fs::canonicalize(sys).unwrap_or_else(|_| sys.to_path_buf());
        let Ok(entries) = std::fs::read_dir(sys.join("bus/usb/devices")) else { return usb };
        for entry in entries.flatten() {
            // Interfaces are "1-2:1.0"; devices "1-2", "1-2.3" and root hubs "usb1".
            if entry.file_name().to_string_lossy().contains(':') {
                continue;
            }
            let Ok(real) = std::fs::canonicalize(entry.path()) else { continue };
            let Ok(relative) = real.strip_prefix(&root) else { continue };
            let devpath = format!("/{}", relative.to_string_lossy());
            if usb.quiet_device(&real, "") {
                usb.ignored.insert(devpath.clone());
            }
            usb.present.insert(devpath);
        }
        usb
    }

    fn quiet_device(&self, dir: &Path, kind: &str) -> bool {
        // Class 9 is a hub (TYPE is class/subclass/protocol in decimal).
        kind.split('/').next() == Some("9") || read_attribute(dir, "bDeviceClass") == "09"
            || read_attribute(dir, "removable") == "fixed"
    }

    pub fn present(&self) -> &HashSet<String> { &self.present }

    /// The device and direction of a sound-worthy USB event.
    pub fn event(&mut self, event: &Uevent) -> Option<(String, Action)> {
        if event.get("SUBSYSTEM") != "usb" || event.get("DEVTYPE") != "usb_device" || event.props.contains_key("SYNTH_UUID") {
            return None;
        }
        let devpath = event.devpath.clone();
        if devpath.starts_with("/devices/virtual/") || devpath.contains("..") {
            return None;
        }
        match event.action.as_str() {
            "add" => {
                if !self.present.insert(devpath.clone()) {
                    return None;
                }
                let dir = self.sys.join(devpath.trim_start_matches('/'));
                if self.quiet_device(&dir, event.get("TYPE")) {
                    self.ignored.insert(devpath);
                    return None;
                }
                Some((devpath, Action::Added))
            }
            "remove" => {
                self.present.remove(&devpath);
                if self.ignored.remove(&devpath) || event.get("TYPE").split('/').next() == Some("9") {
                    return None;
                }
                Some((devpath, Action::Removed))
            }
            _ => None,
        }
    }
}

/// `Connected` from a BlueZ `PropertiesChanged(s interface, a{sv} changed, as invalidated)`.
pub fn bluez_connected(parameters: &glib::Variant) -> Option<bool> {
    if parameters.type_().as_str() != "(sa{sv}as)" || parameters.child_value(0).str() != Some("org.bluez.Device1") {
        return None;
    }
    glib::VariantDict::new(Some(&parameters.child_value(1))).lookup_value("Connected", Some(glib::VariantTy::BOOLEAN))
        .and_then(|v| v.get::<bool>())
}

/// Turns device events into at most one sound per plug or unplug.
pub struct DeviceFilter {
    started: Instant,
    sleeping: bool,
    quiet_until: Option<Instant>,
    last_sound: HashMap<Action, Instant>,
    devices: HashMap<String, Instant>,
}

impl DeviceFilter {
    pub fn new(now: Instant) -> Self {
        Self { started: now, sleeping: false, quiet_until: None, last_sound: HashMap::new(), devices: HashMap::new() }
    }

    /// logind `PrepareForSleep(true)` before suspend, `(false)` after resume.
    pub fn sleep(&mut self, sleeping: bool, now: Instant) {
        self.sleeping = sleeping;
        if !sleeping {
            self.quiet_until = Some(now + RESUME_QUIET);
        }
    }

    /// Whether `key` doing `action` at `now` gets a sound.
    pub fn accept(&mut self, key: &str, action: Action, now: Instant) -> bool {
        self.devices.retain(|_, seen| now.saturating_duration_since(*seen) < DEVICE_DEBOUNCE);
        let recent = self.devices.insert(key.to_owned(), now).is_some();
        if now.saturating_duration_since(self.started) < STARTUP_GRACE || self.sleeping
            || self.quiet_until.is_some_and(|until| now < until) || recent {
            return false;
        }
        if self.last_sound.get(&action).is_some_and(|last| now.saturating_duration_since(*last) < COALESCE) {
            return false;
        }
        self.last_sound.insert(action, now);
        true
    }
}

mod netlink {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

    const NETLINK_KOBJECT_UEVENT: libc::c_int = 15;
    /// The kernel's own uevents (group 2 is udev's re-broadcast).
    const KERNEL_GROUP: u32 = 1;

    pub fn open() -> std::io::Result<OwnedFd> {
        // SAFETY: plain socket calls on a descriptor this function owns.
        unsafe {
            let fd = libc::socket(libc::AF_NETLINK, libc::SOCK_DGRAM | libc::SOCK_CLOEXEC | libc::SOCK_NONBLOCK, NETLINK_KOBJECT_UEVENT);
            if fd < 0 {
                return Err(std::io::Error::last_os_error());
            }
            let fd = OwnedFd::from_raw_fd(fd);
            let mut address: libc::sockaddr_nl = std::mem::zeroed();
            address.nl_family = libc::AF_NETLINK as libc::sa_family_t;
            address.nl_groups = KERNEL_GROUP;
            let size = std::mem::size_of::<libc::sockaddr_nl>() as libc::socklen_t;
            if libc::bind(fd.as_raw_fd(), &address as *const libc::sockaddr_nl as *const libc::sockaddr, size) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(fd)
        }
    }

    /// The next message from the kernel (port id 0), `None` when drained.
    pub fn receive(fd: &OwnedFd, buffer: &mut [u8]) -> Option<Option<usize>> {
        // SAFETY: recvfrom into a buffer and address of the given sizes.
        unsafe {
            let mut address: libc::sockaddr_nl = std::mem::zeroed();
            let mut size = std::mem::size_of::<libc::sockaddr_nl>() as libc::socklen_t;
            let count = libc::recvfrom(fd.as_raw_fd(), buffer.as_mut_ptr().cast(), buffer.len(), 0,
                                       &mut address as *mut libc::sockaddr_nl as *mut libc::sockaddr, &mut size);
            if count < 0 {
                return None;
            }
            // Only the kernel may speak here; anything else is dropped.
            Some((address.nl_pid == 0 && address.nl_groups == KERNEL_GROUP).then_some(count as usize))
        }
    }
}

struct MonitorInner {
    on_event: Box<dyn Fn(Action)>,
    usb: std::cell::RefCell<Usb>,
    filter: std::cell::RefCell<DeviceFilter>,
    socket: std::cell::RefCell<Option<std::os::fd::OwnedFd>>,
    source: std::cell::RefCell<Option<glib::SourceId>>,
    system: std::cell::RefCell<Option<(gio::DBusConnection, Vec<gio::SignalSubscriptionId>)>>,
    cancel: gio::Cancellable,
}

/// Watches USB and Bluetooth devices for the life of the notification service.
#[derive(Clone)]
pub struct DeviceMonitor(std::rc::Rc<MonitorInner>);

impl DeviceMonitor {
    #[allow(deprecated)] // signal_subscribe, as elsewhere in Tessel
    pub fn start(on_event: impl Fn(Action) + 'static) -> Self {
        use std::os::fd::AsRawFd;
        let monitor = Self(std::rc::Rc::new(MonitorInner {
            on_event: Box::new(on_event), usb: std::cell::RefCell::new(Usb::new(Path::new("/sys"))),
            filter: std::cell::RefCell::new(DeviceFilter::new(Instant::now())), socket: Default::default(),
            source: Default::default(), system: Default::default(), cancel: gio::Cancellable::new(),
        }));
        match netlink::open() {
            Ok(socket) => {
                let weak = std::rc::Rc::downgrade(&monitor.0);
                let id = tessel_core::glib_compat::unix_fd_add_local(socket.as_raw_fd(), glib::IOCondition::IN, move |_, _| {
                    match weak.upgrade() {
                        Some(inner) => {
                            DeviceMonitor(inner).read_uevents();
                            glib::ControlFlow::Continue
                        }
                        None => glib::ControlFlow::Break,
                    }
                });
                monitor.0.socket.replace(Some(socket));
                monitor.0.source.replace(Some(id));
            }
            Err(error) => glib::g_debug!("tessel-notifications", "no USB device sounds: {error}"),
        }
        let weak = std::rc::Rc::downgrade(&monitor.0);
        gio::bus_get(gio::BusType::System, Some(&monitor.0.cancel), move |bus| {
            let (Some(inner), Ok(bus)) = (weak.upgrade(), bus) else { return };
            bus.set_exit_on_close(false);
            let this = std::rc::Rc::downgrade(&inner);
            let bluez = bus.signal_subscribe(Some("org.bluez"), Some("org.freedesktop.DBus.Properties"), Some("PropertiesChanged"),
                None, Some("org.bluez.Device1"), gio::DBusSignalFlags::NONE, move |_, _, path, _, _, parameters| {
                    if let (Some(inner), Some(connected)) = (this.upgrade(), bluez_connected(parameters)) {
                        DeviceMonitor(inner).device(&format!("bluetooth:{path}"), if connected { Action::Added } else { Action::Removed });
                    }
                });
            let this = std::rc::Rc::downgrade(&inner);
            let sleep = bus.signal_subscribe(Some("org.freedesktop.login1"), Some("org.freedesktop.login1.Manager"),
                Some("PrepareForSleep"), Some("/org/freedesktop/login1"), None, gio::DBusSignalFlags::NONE,
                move |_, _, _, _, _, parameters| {
                    if let (Some(inner), Some((sleeping,))) = (this.upgrade(), parameters.get::<(bool,)>()) {
                        inner.filter.borrow_mut().sleep(sleeping, Instant::now());
                    }
                });
            inner.system.replace(Some((bus, vec![bluez, sleep])));
        });
        monitor
    }

    fn read_uevents(&self) {
        let mut buffer = vec![0u8; 16384];
        loop {
            let received = {
                let socket = self.0.socket.borrow();
                let Some(socket) = socket.as_ref() else { return };
                netlink::receive(socket, &mut buffer)
            };
            match received {
                None => return,
                Some(None) => continue,
                Some(Some(count)) => {
                    let event = parse_uevent(&buffer[..count]).and_then(|e| self.0.usb.borrow_mut().event(&e));
                    if let Some((key, action)) = event {
                        self.device(&format!("usb:{key}"), action);
                    }
                }
            }
        }
    }

    fn device(&self, key: &str, action: Action) {
        if self.0.filter.borrow_mut().accept(key, action, Instant::now()) {
            (self.0.on_event)(action);
        }
    }

    pub fn close(&self) {
        use gio::prelude::*;
        self.0.cancel.cancel();
        if let Some(id) = self.0.source.take() {
            id.remove();
        }
        self.0.socket.take();
        if let Some((bus, ids)) = self.0.system.take() {
            for id in ids {
                #[allow(deprecated)]
                bus.signal_unsubscribe(id);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/test-scratch")
            .join(format!("notify-devices-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A fake `/sys` USB device: its folder, attributes and bus link.
    fn device(sys: &Path, devpath: &str, class: &str, removable: &str) {
        let dir = sys.join(devpath.trim_start_matches('/'));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("bDeviceClass"), format!("{class}\n")).unwrap();
        std::fs::write(dir.join("removable"), format!("{removable}\n")).unwrap();
        let bus = sys.join("bus/usb/devices");
        std::fs::create_dir_all(&bus).unwrap();
        let name = devpath.rsplit('/').next().unwrap();
        let _ = std::os::unix::fs::symlink(&dir, bus.join(name));
    }

    fn uevent(action: &str, devpath: &str, extra: &[&str]) -> Vec<u8> {
        let mut text = format!("{action}@{devpath}\0ACTION={action}\0DEVPATH={devpath}\0SEQNUM=5\0");
        for field in extra {
            text.push_str(field);
            text.push('\0');
        }
        text.into_bytes()
    }

    fn usb_event(action: &str, devpath: &str, kind: &str) -> Uevent {
        let ty = format!("TYPE={kind}");
        parse_uevent(&uevent(action, devpath, &["SUBSYSTEM=usb", "DEVTYPE=usb_device", &ty])).unwrap()
    }

    const PAD: &str = "/devices/pci0000:00/0000:00:14.0/usb1/1-2";
    const HUB: &str = "/devices/pci0000:00/0000:00:14.0/usb1/1-3";
    const CAMERA: &str = "/devices/pci0000:00/0000:00:14.0/usb1/1-5";
    const PRESENT: &str = "/devices/pci0000:00/0000:00:14.0/usb1/1-4";

    #[test]
    fn uevents_parse_and_udev_messages_do_not() {
        let event = parse_uevent(&uevent("add", PAD, &["SUBSYSTEM=usb", "DEVTYPE=usb_device", "PRODUCT=45e/2ea/408"])).unwrap();
        assert_eq!((event.action.as_str(), event.devpath.as_str(), event.get("PRODUCT")), ("add", PAD, "45e/2ea/408"));
        assert_eq!(parse_uevent(b"libudev\0\xfe\xed\xca\xfe"), None);
        assert_eq!(parse_uevent(b""), None);
        assert_eq!(parse_uevent(b"add@relative\0"), None);
    }

    #[test]
    fn only_real_removable_usb_devices_count_once() {
        let sys = scratch("usb");
        device(&sys, "/devices/pci0000:00/0000:00:14.0/usb1", "09", "unknown");
        device(&sys, PRESENT, "00", "removable");
        device(&sys, CAMERA, "ef", "fixed");
        let mut usb = Usb::new(&sys);
        assert_eq!(usb.present().len(), 3, "{:?}", usb.present());
        assert!(usb.present().contains(PRESENT));
        // A controller plugged in: one event for the device; its interface,
        // input, js and hidraw nodes are other subsystems or devtypes.
        device(&sys, PAD, "00", "removable");
        assert_eq!(usb.event(&usb_event("add", PAD, "0/0/0")), Some((PAD.to_owned(), Action::Added)));
        let interface = parse_uevent(&uevent("add", &format!("{PAD}/1-2:1.0"), &["SUBSYSTEM=usb", "DEVTYPE=usb_interface"])).unwrap();
        assert_eq!(usb.event(&interface), None);
        let input = parse_uevent(&uevent("add", &format!("{PAD}/1-2:1.0/input/input30/js0"), &["SUBSYSTEM=input"])).unwrap();
        assert_eq!(usb.event(&input), None);
        assert_eq!(usb.event(&usb_event("bind", PAD, "0/0/0")), None);
        // Announced again while present (no remove in between): nothing.
        assert_eq!(usb.event(&usb_event("add", PAD, "0/0/0")), None);
        assert_eq!(usb.event(&usb_event("remove", PAD, "0/0/0")), Some((PAD.to_owned(), Action::Removed)));
        // Present at start and unplugged: a sound; plugged back: a sound.
        assert_eq!(usb.event(&usb_event("remove", PRESENT, "0/0/0")), Some((PRESENT.to_owned(), Action::Removed)));
        assert_eq!(usb.event(&usb_event("add", PRESENT, "0/0/0")), Some((PRESENT.to_owned(), Action::Added)));
        // Hubs: by TYPE and by sysfs class, in both directions.
        device(&sys, HUB, "09", "removable");
        assert_eq!(usb.event(&usb_event("add", HUB, "9/0/1")), None);
        assert_eq!(usb.event(&usb_event("remove", HUB, "9/0/1")), None);
        assert_eq!(usb.event(&usb_event("add", HUB, "0/0/0")), None, "class 09 in sysfs");
        assert_eq!(usb.event(&usb_event("remove", HUB, "0/0/0")), None);
        // Fixed ports (internal camera): neither its reset at resume nor its removal.
        assert_eq!(usb.event(&usb_event("remove", CAMERA, "239/2/1")), None);
        assert_eq!(usb.event(&usb_event("add", CAMERA, "239/2/1")), None);
        // Virtual devices and synthetic (udevadm trigger) events.
        let vhci = "/devices/virtual/usb/usb9/9-1";
        assert_eq!(usb.event(&usb_event("add", vhci, "0/0/0")), None);
        let synthetic = parse_uevent(&uevent("add", "/devices/x/usb2/2-1", &["SUBSYSTEM=usb", "DEVTYPE=usb_device", "SYNTH_UUID=0"])).unwrap();
        assert_eq!(usb.event(&synthetic), None);
        let _ = std::fs::remove_dir_all(sys);
    }

    #[test]
    fn virtual_input_devices_never_reach_the_usb_filter() {
        let sys = scratch("virtual");
        let mut usb = Usb::new(&sys);
        assert!(usb.present().is_empty(), "no sysfs: nothing present");
        // uinput (Steam's virtual gamepads, tessel-wc/wtype virtual keyboards).
        for devpath in ["/devices/virtual/input/input99", "/devices/virtual/input/input99/event21", "/devices/virtual/misc/uinput"] {
            for subsystem in ["SUBSYSTEM=input", "SUBSYSTEM=misc", "SUBSYSTEM=usb"] {
                let event = parse_uevent(&uevent("add", devpath, &[subsystem, "DEVTYPE=usb_device"])).unwrap();
                assert_eq!(usb.event(&event), None, "{devpath} {subsystem}");
            }
        }
        let _ = std::fs::remove_dir_all(sys);
    }

    #[test]
    fn filter_skips_startup_resume_repeats_and_bursts() {
        let start = Instant::now();
        let mut filter = DeviceFilter::new(start);
        let at = |ms: u64| start + Duration::from_millis(ms);
        // Session start: devices settling are silent.
        assert!(!filter.accept("usb:a", Action::Added, at(100)));
        assert!(!filter.accept("usb:b", Action::Added, at(4900)));
        assert!(filter.accept("usb:c", Action::Added, at(6000)));
        // The same device's quick unplug/replug: one sound.
        assert!(!filter.accept("usb:c", Action::Removed, at(6500)));
        assert!(!filter.accept("usb:c", Action::Added, at(7000)));
        assert!(filter.accept("usb:c", Action::Removed, at(9500)), "debounce is per device and short");
        // A dock bringing five devices at once: one sound.
        assert!(filter.accept("usb:d1", Action::Added, at(20_000)));
        for (i, ms) in [20_050, 20_100, 20_400, 21_000].into_iter().enumerate() {
            assert!(!filter.accept(&format!("usb:d{}", i + 2), Action::Added, at(ms)));
        }
        // A different direction is a different sound.
        assert!(filter.accept("bluetooth:/org/bluez/hci0/dev_1", Action::Removed, at(21_100)));
        // Suspend: devices leaving and coming back are silent until RESUME_QUIET after resume.
        filter.sleep(true, at(30_000));
        assert!(!filter.accept("usb:e", Action::Removed, at(30_100)));
        filter.sleep(false, at(60_000));
        assert!(!filter.accept("usb:f", Action::Added, at(60_500)));
        assert!(!filter.accept("usb:g", Action::Removed, at(69_900)));
        assert!(filter.accept("usb:h", Action::Added, at(70_000)));
    }

    #[test]
    fn bluez_connected_changes() {
        use glib::prelude::*;
        let changed = |interface: &str, props: Vec<(&str, glib::Variant)>| {
            let dict = glib::VariantDict::new(None);
            for (k, v) in props {
                dict.insert_value(k, &v);
            }
            glib::Variant::tuple_from_iter([interface.to_variant(), dict.end(), Vec::<String>::new().to_variant()])
        };
        assert_eq!(bluez_connected(&changed("org.bluez.Device1", vec![("Connected", true.to_variant())])), Some(true));
        assert_eq!(bluez_connected(&changed("org.bluez.Device1", vec![("Connected", false.to_variant()), ("RSSI", (-40i16).to_variant())])),
                   Some(false));
        assert_eq!(bluez_connected(&changed("org.bluez.Device1", vec![("RSSI", (-40i16).to_variant())])), None);
        assert_eq!(bluez_connected(&changed("org.bluez.MediaControl1", vec![("Connected", true.to_variant())])), None);
        assert_eq!(bluez_connected(&changed("org.bluez.Device1", vec![("Connected", "yes".to_variant())])), None);
        assert_eq!(bluez_connected(&(1u32,).to_variant()), None);
    }
}
