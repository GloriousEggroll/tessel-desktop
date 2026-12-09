//! Devices from UDisks2 (system bus, no password needed) and the immediate
//! actions (mount, unmount, swap, unlock, lock, power off), which UDisks2
//! authorises through polkit. Behind `Backend` so tests inject a fake.

use gtk::{gio, glib};
use gtk::prelude::*;
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;
use tessel_disks_engine::caps::FsKind;
use tessel_disks_engine::model::{Device, Encryption, Flag, Partition, Role, TableKind};

pub const BUS_NAME: &str = "org.freedesktop.UDisks2";
pub const ROOT: &str = "/org/freedesktop/UDisks2";
const BLOCK: &str = "org.freedesktop.UDisks2.Block";
const PARTITION: &str = "org.freedesktop.UDisks2.Partition";
const TABLE: &str = "org.freedesktop.UDisks2.PartitionTable";
const FILESYSTEM: &str = "org.freedesktop.UDisks2.Filesystem";
const SWAPSPACE: &str = "org.freedesktop.UDisks2.Swapspace";
const ENCRYPTED: &str = "org.freedesktop.UDisks2.Encrypted";
const DRIVE: &str = "org.freedesktop.UDisks2.Drive";
const LOOP: &str = "org.freedesktop.UDisks2.Loop";

/// An immediate action on a block device, named by its kernel path
/// (`/dev/sda2`, or the cleartext `/dev/dm-0` of an open LUKS container).
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    Mount(String),
    Unmount(String),
    SwapOn(String),
    SwapOff(String),
    Unlock { path: String, passphrase: String },
    Lock(String),
    /// Power off the drive holding this whole-disk device.
    PowerOff(String),
    /// `Filesystem.TakeOwnership` of a mounted file system (`recursive`: everything inside too).
    TakeOwnership { path: String, recursive: bool },
}

impl std::fmt::Display for Action {
    /// Never shows the passphrase.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Action::Mount(p) => write!(f, "mount {p}"),
            Action::Unmount(p) => write!(f, "unmount {p}"),
            Action::SwapOn(p) => write!(f, "swapon {p}"),
            Action::SwapOff(p) => write!(f, "swapoff {p}"),
            Action::Unlock { path, .. } => write!(f, "unlock {path}"),
            Action::Lock(p) => write!(f, "lock {p}"),
            Action::PowerOff(p) => write!(f, "power-off {p}"),
            Action::TakeOwnership { path, recursive } => write!(f, "take-ownership {path}{}", if *recursive { " (recursive)" } else { "" }),
        }
    }
}

pub type ScanDone = Box<dyn FnOnce(Result<Vec<Device>, String>)>;
pub type ActDone = Box<dyn FnOnce(Result<(), String>)>;

pub trait Backend {
    /// Read every device. New partitions get ids of at least `id_floor`
    /// (above every id the queue has handed out). Completes on the GTK thread.
    fn scan(&self, id_floor: u64, done: ScanDone);
    fn act(&self, action: Action, done: ActDone);
    /// `changed` runs (possibly often) when UDisks2 reports a change.
    fn watch(&self, changed: Rc<dyn Fn()>);
}

/// Stable partition ids: keyed by (device path, start) across refreshes.
#[derive(Default, Debug)]
pub struct IdAllocator {
    map: HashMap<(String, u64), u64>,
    next: u64,
}

impl IdAllocator {
    pub fn id(&mut self, device: &str, start: u64, floor: u64) -> u64 {
        self.next = self.next.max(floor).max(1);
        if let Some(id) = self.map.get(&(device.to_owned(), start)) {
            return *id;
        }
        let id = self.next;
        self.next += 1;
        self.map.insert((device.to_owned(), start), id);
        id
    }
}

/// `GetManagedObjects` as maps: object path → interface → property → value.
pub type Objects = BTreeMap<String, BTreeMap<String, HashMap<String, glib::Variant>>>;

/// Parse the `a{oa{sa{sv}}}` reply (the tuple's first child, or the dict itself).
pub fn parse_objects(reply: &glib::Variant) -> Objects {
    let dict = if reply.type_().is_tuple() && reply.n_children() == 1 { reply.child_value(0) } else { reply.clone() };
    let mut objects = Objects::new();
    for i in 0..dict.n_children() {
        let entry = dict.child_value(i);
        let path = entry.child_value(0).str().unwrap_or_default().to_owned();
        let interfaces = entry.child_value(1);
        let mut map = BTreeMap::new();
        for j in 0..interfaces.n_children() {
            let iface = interfaces.child_value(j);
            let name = iface.child_value(0).str().unwrap_or_default().to_owned();
            let props = iface.child_value(1);
            let mut properties = HashMap::new();
            for k in 0..props.n_children() {
                let prop = props.child_value(k);
                let key = prop.child_value(0).str().unwrap_or_default().to_owned();
                let value = prop.child_value(1);
                let value = value.as_variant().unwrap_or(value);
                properties.insert(key, value);
            }
            map.insert(name, properties);
        }
        objects.insert(path, map);
    }
    objects
}

type Props = HashMap<String, glib::Variant>;

fn string(props: &Props, key: &str) -> String {
    props.get(key).and_then(|v| v.str().map(str::to_owned)).unwrap_or_default()
}

/// `ay` with a trailing NUL (Device, MountPoints entries).
fn bytestring(value: &glib::Variant) -> String {
    let bytes = value.fixed_array::<u8>().map(|b| b.to_vec()).unwrap_or_default();
    let bytes = bytes.split(|b| *b == 0).next().unwrap_or_default();
    String::from_utf8_lossy(bytes).into_owned()
}

fn bytes_prop(props: &Props, key: &str) -> String { props.get(key).map(bytestring).unwrap_or_default() }

fn u64_prop(props: &Props, key: &str) -> u64 { props.get(key).and_then(|v| v.get::<u64>()).unwrap_or(0) }

fn u32_prop(props: &Props, key: &str) -> u32 { props.get(key).and_then(|v| v.get::<u32>()).unwrap_or(0) }

fn bool_prop(props: &Props, key: &str) -> bool { props.get(key).and_then(|v| v.get::<bool>()).unwrap_or(false) }

fn object_prop(props: &Props, key: &str) -> String {
    props.get(key).and_then(|v| v.str().map(str::to_owned)).filter(|p| p != "/").unwrap_or_default()
}

fn mount_points(props: Option<&Props>) -> Vec<String> {
    let Some(value) = props.and_then(|p| p.get("MountPoints")) else { return Vec::new() };
    (0..value.n_children()).map(|i| bytestring(&value.child_value(i))).filter(|p| !p.is_empty()).collect()
}

/// Partition flags as parted names them, from the GPT type GUID / MS-DOS type
/// byte and the UDisks2 `Flags` bits.
pub fn decode_flags(table: TableKind, type_id: &str, bits: u64) -> Vec<Flag> {
    let mut flags = Vec::new();
    let type_id = type_id.to_ascii_lowercase();
    match table {
        TableKind::Gpt => {
            match type_id.as_str() {
                "c12a7328-f81f-11d2-ba4b-00a0c93ec93b" => flags.extend([Flag::Boot, Flag::Esp]),
                "21686148-6449-6e6f-744e-656564454649" => flags.push(Flag::BiosGrub),
                "e3c9e316-0b5c-4db8-817d-f92df00215ae" => flags.push(Flag::MsftReserved),
                "ebd0a0a2-b9e5-4433-87c0-68b6b72699c7" => flags.push(Flag::MsftData),
                "e6d6d379-f507-44c2-a23c-238f2a3df928" => flags.push(Flag::Lvm),
                "a19d880f-05fc-4d3b-a006-743f0f84911e" => flags.push(Flag::Raid),
                "0657fd6d-a4ab-43c4-84e5-0933c84b4f4f" => flags.push(Flag::Swap),
                "de94bba4-06d1-4d40-a16a-bfd50179d6ac" => flags.push(Flag::Diag),
                _ => {}
            }
            if bits & (1 << 2) != 0 {
                flags.push(Flag::LegacyBoot);
            }
            if bits & (1 << 62) != 0 {
                flags.push(Flag::Hidden);
            }
            if bits & (1 << 63) != 0 {
                flags.push(Flag::NoAutomount);
            }
        }
        TableKind::Msdos => {
            if bits & 0x80 != 0 {
                flags.push(Flag::Boot);
            }
            let byte = u8::from_str_radix(type_id.trim_start_matches("0x"), 16).unwrap_or(0);
            match byte {
                0xef => flags.push(Flag::Esp),
                0x8e => flags.push(Flag::Lvm),
                0xfd => flags.push(Flag::Raid),
                0x82 => flags.push(Flag::Swap),
                0x27 => flags.push(Flag::Diag),
                0x0c | 0x0e | 0x0f => flags.push(Flag::Lba),
                0x11 | 0x14 | 0x16 | 0x17 | 0x1b | 0x1c | 0x1e => flags.push(Flag::Hidden),
                _ => {}
            }
        }
        TableKind::None => {}
    }
    flags.sort();
    flags.dedup();
    flags
}

/// Host lookups the conversion needs; tests pass fixed answers.
pub struct ScanEnv<'a> {
    /// Used bytes of a mounted file system (statvfs on a mount point).
    pub usage: &'a dyn Fn(&str) -> Option<u64>,
    /// `(logical, physical)` sector size of a whole-disk device.
    pub sectors: &'a dyn Fn(&str) -> (u64, u64),
}

/// Kernel paths not shown: RAM disks, zram, device-mapper, snap and empty loops, mmc boot areas.
pub fn hidden_device(path: &str, objects: &Objects, object: &str, size: u64) -> bool {
    if size == 0 || path.is_empty() {
        return true;
    }
    let name = path.trim_start_matches("/dev/");
    if name.starts_with("ram") || name.starts_with("zram") || name.starts_with("dm-") || name.starts_with("sr") && size == 0 {
        return true;
    }
    if name.starts_with("mmcblk") && (name.contains("boot") || name.contains("rpmb")) {
        return true;
    }
    if name.starts_with("loop") {
        let backing = objects.get(object).and_then(|o| o.get(LOOP)).map(|l| bytes_prop(l, "BackingFile")).unwrap_or_default();
        if backing.is_empty() || backing.contains("/snap/") || backing.ends_with(".snap") || backing.contains("/snapd/") {
            return true;
        }
    }
    false
}

fn build_partition(object: &str, objects: &Objects, table: TableKind, device: &str, ids: &mut IdAllocator, floor: u64, env: &ScanEnv)
                   -> Partition {
    let ifaces = &objects[object];
    let empty = Props::new();
    let block = ifaces.get(BLOCK).unwrap_or(&empty);
    let part = ifaces.get(PARTITION);
    let (start, size, role, number, name, type_id, flags) = match part {
        Some(p) => {
            let number = u32_prop(p, "Number");
            let role = if bool_prop(p, "IsContainer") {
                Role::Extended
            } else if table == TableKind::Msdos && (bool_prop(p, "IsContained") || number >= 5) {
                Role::Logical
            } else {
                Role::Primary
            };
            let type_id = string(p, "Type");
            let flags = decode_flags(table, &type_id, u64_prop(p, "Flags"));
            (u64_prop(p, "Offset"), u64_prop(p, "Size"), role, Some(number), string(p, "Name"), type_id, flags)
        }
        None => (0, u64_prop(block, "Size"), Role::WholeDisk, None, String::new(), String::new(), Vec::new()),
    };
    let fs = if role == Role::Extended { FsKind::Unformatted } else { FsKind::from_udisks(&string(block, "IdType"), &string(block, "IdVersion")) };
    let points = mount_points(ifaces.get(FILESYSTEM));
    let used = points.first().and_then(|p| (env.usage)(p));
    let encryption = ifaces.get(ENCRYPTED).map(|enc| {
        let clear = object_prop(enc, "CleartextDevice");
        match objects.get(&clear) {
            Some(inner) => {
                let inner_block = inner.get(BLOCK).unwrap_or(&empty);
                let inner_points = mount_points(inner.get(FILESYSTEM));
                Encryption {
                    open: true,
                    cleartext_path: Some(bytes_prop(inner_block, "Device")).filter(|p| !p.is_empty()),
                    inner_fs: Some(FsKind::from_udisks(&string(inner_block, "IdType"), &string(inner_block, "IdVersion"))),
                    inner_label: string(inner_block, "IdLabel"),
                    inner_uuid: string(inner_block, "IdUUID"),
                    inner_used: inner_points.first().and_then(|p| (env.usage)(p)),
                    inner_mount_points: inner_points,
                }
            }
            None => Encryption::default(),
        }
    });
    Partition {
        id: ids.id(device, start, floor),
        role,
        number,
        path: Some(bytes_prop(block, "Device")).filter(|p| !p.is_empty()),
        object_path: object.to_owned(),
        start,
        size,
        fs,
        label: string(block, "IdLabel"),
        uuid: string(block, "IdUUID"),
        name,
        flags,
        type_id,
        mount_points: points,
        used,
        minimum: None,
        swap_active: ifaces.get(SWAPSPACE).is_some_and(|s| bool_prop(s, "Active")),
        encryption,
        children: Vec::new(),
    }
}

/// The model of every shown whole-disk device, sorted by path.
pub fn devices_from_objects(objects: &Objects, ids: &mut IdAllocator, floor: u64, env: &ScanEnv) -> Vec<Device> {
    let mut devices = Vec::new();
    for (object, ifaces) in objects {
        let Some(block) = ifaces.get(BLOCK) else { continue };
        if ifaces.contains_key(PARTITION) || !object_prop(block, "CryptoBackingDevice").is_empty() {
            continue;
        }
        let path = bytes_prop(block, "Device");
        let size = u64_prop(block, "Size");
        if hidden_device(&path, objects, object, size) {
            continue;
        }
        let drive = objects.get(&object_prop(block, "Drive")).and_then(|d| d.get(DRIVE));
        let table = match ifaces.get(TABLE).map(|t| string(t, "Type")) {
            Some(t) if t == "gpt" => TableKind::Gpt,
            Some(t) if t == "dos" => TableKind::Msdos,
            _ => TableKind::None,
        };
        let mut partitions: Vec<Partition> = Vec::new();
        if ifaces.contains_key(TABLE) {
            let mut found: Vec<Partition> = objects.iter()
                .filter(|(_, i)| i.get(PARTITION).is_some_and(|p| object_prop(p, "Table") == *object))
                .map(|(o, _)| build_partition(o, objects, table, &path, ids, floor, env))
                .collect();
            found.sort_by_key(|p| p.start);
            let (logicals, others): (Vec<_>, Vec<_>) = found.into_iter().partition(|p| p.role == Role::Logical);
            partitions = others;
            for logical in logicals {
                match partitions.iter_mut().find(|p| p.role == Role::Extended && p.start <= logical.start && logical.start < p.end()) {
                    Some(extended) => extended.children.push(logical),
                    None => partitions.push(logical),
                }
            }
            partitions.sort_by_key(|p| p.start);
        } else if !string(block, "IdType").is_empty() {
            partitions.push(build_partition(object, objects, TableKind::None, &path, ids, floor, env));
        }
        let (logical_sector, physical_sector) = (env.sectors)(&path);
        devices.push(Device {
            object_path: object.clone(),
            model: drive.map(|d| [string(d, "Vendor"), string(d, "Model")].iter().filter(|s| !s.is_empty()).cloned().collect::<Vec<_>>().join(" "))
                .unwrap_or_default(),
            serial: drive.map(|d| string(d, "Serial")).unwrap_or_default(),
            size,
            logical_sector,
            physical_sector,
            table,
            removable: drive.is_some_and(|d| bool_prop(d, "Removable") || bool_prop(d, "MediaRemovable")),
            read_only: bool_prop(block, "ReadOnly"),
            partitions,
            path,
        });
    }
    devices.sort_by(|a, b| a.path.cmp(&b.path));
    devices
}

/// Block object path for a kernel path, and the drive object of a whole disk.
pub fn object_index(objects: &Objects) -> HashMap<String, (String, String)> {
    objects.iter().filter_map(|(object, ifaces)| {
        let block = ifaces.get(BLOCK)?;
        Some((bytes_prop(block, "Device"), (object.clone(), object_prop(block, "Drive"))))
    }).collect()
}

/// Used bytes of the file system mounted at `mount_point`.
pub fn statvfs_used(mount_point: &str) -> Option<u64> {
    let path = std::ffi::CString::new(mount_point).ok()?;
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(path.as_ptr(), &mut stat) } != 0 {
        return None;
    }
    Some((stat.f_blocks as u64).saturating_sub(stat.f_bfree as u64) * stat.f_frsize as u64)
}

/// Sector sizes from sysfs (read-only), 512 when unknown.
pub fn sysfs_sectors(path: &str) -> (u64, u64) {
    let name = path.trim_start_matches("/dev/");
    let read = |file: &str| std::fs::read_to_string(format!("/sys/class/block/{name}/queue/{file}")).ok()
        .and_then(|t| t.trim().parse::<u64>().ok()).filter(|v| *v > 0).unwrap_or(512);
    (read("logical_block_size"), read("physical_block_size"))
}

/// The real backend on the system bus.
#[derive(Default)]
pub struct LiveBackend {
    inner: Rc<LiveInner>,
}

#[derive(Default)]
struct LiveInner {
    connection: RefCell<Option<gio::DBusConnection>>,
    index: RefCell<HashMap<String, (String, String)>>,
    ids: RefCell<IdAllocator>,
    subscriptions: RefCell<Vec<gio::SignalSubscription>>,
}

async fn system_bus(inner: &LiveInner) -> Result<gio::DBusConnection, String> {
    if let Some(connection) = inner.connection.borrow().clone() {
        return Ok(connection);
    }
    let connection = gio::bus_get_future(gio::BusType::System).await.map_err(|e| e.to_string())?;
    inner.connection.replace(Some(connection.clone()));
    Ok(connection)
}

fn empty_options() -> glib::Variant { glib::VariantDict::new(None).end() }

/// Method parameters from already-built values. A Rust tuple holding a
/// `glib::Variant` serialises it boxed (`(v)`), which UDisks2 rejects for its
/// `(a{sv})` options; this keeps each value's own type.
fn args(values: impl IntoIterator<Item = glib::Variant>) -> glib::Variant { glib::Variant::tuple_from_iter(values) }

impl Backend for LiveBackend {
    fn scan(&self, id_floor: u64, done: ScanDone) {
        let inner = self.inner.clone();
        glib::MainContext::default().spawn_local(async move {
            let result = async {
                let connection = system_bus(&inner).await?;
                let reply = connection.call_future(Some(BUS_NAME), ROOT, "org.freedesktop.DBus.ObjectManager", "GetManagedObjects", None,
                                                   Some(glib::VariantTy::new("(a{oa{sa{sv}}})").unwrap()), gio::DBusCallFlags::NONE, 30_000)
                    .await.map_err(|e| e.to_string())?;
                let objects = parse_objects(&reply);
                inner.index.replace(object_index(&objects));
                let env = ScanEnv { usage: &statvfs_used, sectors: &sysfs_sectors };
                Ok(devices_from_objects(&objects, &mut inner.ids.borrow_mut(), id_floor, &env))
            }.await;
            done(result);
        });
    }

    fn act(&self, action: Action, done: ActDone) {
        let inner = self.inner.clone();
        glib::MainContext::default().spawn_local(async move {
            let result = async {
                let connection = system_bus(&inner).await?;
                let lookup = |path: &str| inner.index.borrow().get(path).cloned()
                    .ok_or_else(|| tessel_core::tr!("{device} is not known to UDisks2. Refresh and try again.", device = path));
                let (object, interface, method, parameters) = match &action {
                    Action::Mount(p) => (lookup(p)?.0, FILESYSTEM, "Mount", args([empty_options()])),
                    Action::Unmount(p) => (lookup(p)?.0, FILESYSTEM, "Unmount", args([empty_options()])),
                    Action::SwapOn(p) => (lookup(p)?.0, SWAPSPACE, "Start", args([empty_options()])),
                    Action::SwapOff(p) => (lookup(p)?.0, SWAPSPACE, "Stop", args([empty_options()])),
                    Action::Unlock { path, passphrase } => (lookup(path)?.0, ENCRYPTED, "Unlock", args([passphrase.as_str().to_variant(), empty_options()])),
                    Action::Lock(p) => (lookup(p)?.0, ENCRYPTED, "Lock", args([empty_options()])),
                    Action::TakeOwnership { path, recursive } => {
                        let options = glib::VariantDict::new(None);
                        options.insert("recursive", *recursive);
                        (lookup(path)?.0, FILESYSTEM, "TakeOwnership", args([options.end()]))
                    }
                    Action::PowerOff(p) => {
                        let drive = lookup(p)?.1;
                        if drive.is_empty() || drive == "/" {
                            return Err(tessel_core::tr!("{device} has no drive that can be powered off.", device = p.as_str()));
                        }
                        (drive, DRIVE, "PowerOff", args([empty_options()]))
                    }
                };
                // Long timeout: polkit may be waiting for the user's password.
                connection.call_future(Some(BUS_NAME), &object, interface, method, Some(&parameters), None, gio::DBusCallFlags::ALLOW_INTERACTIVE_AUTHORIZATION,
                                       600_000).await.map(|_| ()).map_err(|mut error| {
                    gio::DBusError::strip_remote_error(&mut error);
                    error.message().to_owned()
                })
            }.await;
            done(result);
        });
    }

    fn watch(&self, changed: Rc<dyn Fn()>) {
        let inner = self.inner.clone();
        glib::MainContext::default().spawn_local(async move {
            let Ok(connection) = system_bus(&inner).await else { return };
            let callback = changed.clone();
            let subscription = connection.subscribe_to_signal(Some(BUS_NAME), None, None, None, None, gio::DBusSignalFlags::NONE, move |signal| {
                if matches!(signal.signal_name, "InterfacesAdded" | "InterfacesRemoved" | "PropertiesChanged") {
                    callback();
                }
            });
            inner.subscriptions.borrow_mut().push(subscription);
        });
    }
}

#[cfg(test)]
mod parameter_tests {
    use super::*;

    #[test]
    fn udisks_options_keep_their_dictionary_type() {
        assert_eq!(args([empty_options()]).type_().as_str(), "(a{sv})", "Mount, Unmount, Lock, PowerOff, swap");
        assert_eq!(args(["secret".to_variant(), empty_options()]).type_().as_str(), "(sa{sv})", "Unlock");
        assert_eq!((empty_options(),).to_variant().type_().as_str(), "(v)", "why args() exists");
    }
}
