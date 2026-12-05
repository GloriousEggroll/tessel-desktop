//! Devices and partitions, in bytes. Shared contract: the UI fills it from
//! UDisks2, the queue simulates changes on copies of it, and the helper
//! compares `Device::to_json` snapshots with the real device.

use crate::caps::FsKind;
use serde_json::Value;

pub const KIB: u64 = 1 << 10;
pub const MIB: u64 = 1 << 20;
pub const GIB: u64 = 1 << 30;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TableKind {
    Gpt,
    Msdos,
    /// No partition table: blank, or a file system on the whole device.
    None,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Role {
    Primary,
    Extended,
    Logical,
    /// Free space (never stored in `Device::partitions`; produced by `Device::layout`).
    Unallocated,
    /// A file system on a device without a partition table.
    WholeDisk,
}

/// Partition flags, named as `parted` names them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Flag {
    Boot,
    Esp,
    BiosGrub,
    LegacyBoot,
    MsftData,
    MsftReserved,
    Hidden,
    Lvm,
    Raid,
    Swap,
    Diag,
    Lba,
    NoAutomount,
}

impl Flag {
    pub const ALL: [Flag; 13] = [Flag::Boot, Flag::Esp, Flag::BiosGrub, Flag::LegacyBoot, Flag::MsftData, Flag::MsftReserved, Flag::Hidden,
                                 Flag::Lvm, Flag::Raid, Flag::Swap, Flag::Diag, Flag::Lba, Flag::NoAutomount];

    /// parted's name ("boot", "esp", "bios_grub", "legacy_boot", "msftdata", "msftres",
    /// "hidden", "lvm", "raid", "swap", "diag", "lba", "no_automount").
    pub fn parted_name(self) -> &'static str {
        match self {
            Flag::Boot => "boot",
            Flag::Esp => "esp",
            Flag::BiosGrub => "bios_grub",
            Flag::LegacyBoot => "legacy_boot",
            Flag::MsftData => "msftdata",
            Flag::MsftReserved => "msftres",
            Flag::Hidden => "hidden",
            Flag::Lvm => "lvm",
            Flag::Raid => "raid",
            Flag::Swap => "swap",
            Flag::Diag => "diag",
            Flag::Lba => "lba",
            Flag::NoAutomount => "no_automount",
        }
    }

    pub fn from_parted_name(name: &str) -> Option<Flag> { Flag::ALL.into_iter().find(|f| f.parted_name() == name) }

    /// Whether the flag exists on this table type (parted's table).
    pub fn available_on(self, table: TableKind) -> bool {
        match table {
            TableKind::Gpt => !matches!(self, Flag::Lba),
            TableKind::Msdos => !matches!(self, Flag::BiosGrub | Flag::MsftReserved | Flag::NoAutomount),
            TableKind::None => false,
        }
    }
}

/// LUKS on a partition. `inner_*` describe the opened (cleartext) device.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Encryption {
    pub open: bool,
    /// `/dev/mapper/…` or `/dev/dm-N` while open.
    pub cleartext_path: Option<String>,
    pub inner_fs: Option<FsKind>,
    pub inner_label: String,
    pub inner_uuid: String,
    pub inner_mount_points: Vec<String>,
    pub inner_used: Option<u64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Partition {
    /// Stable within one app session: assigned at scan, new ones get fresh ids
    /// from the queue. Operations refer to partitions by id.
    pub id: u64,
    pub role: Role,
    /// Table entry number (1-based); `None` for unallocated space and new
    /// partitions before Apply numbers them.
    pub number: Option<u32>,
    /// Kernel device path, `None` for unallocated space and partitions not yet created.
    pub path: Option<String>,
    /// UDisks2 object path of the block, for immediate actions ("" if none).
    pub object_path: String,
    /// Offset from the start of the device, bytes.
    pub start: u64,
    pub size: u64,
    pub fs: FsKind,
    pub label: String,
    pub uuid: String,
    /// GPT partition name.
    pub name: String,
    pub flags: Vec<Flag>,
    /// GPT type GUID or MS-DOS type byte ("0x83"), as UDisks2 reports it.
    pub type_id: String,
    pub mount_points: Vec<String>,
    /// Bytes used by the file system, when known.
    pub used: Option<u64>,
    /// Smallest size the file system can be shrunk to, when probed.
    pub minimum: Option<u64>,
    pub swap_active: bool,
    pub encryption: Option<Encryption>,
    /// Logical partitions inside an extended one.
    pub children: Vec<Partition>,
}

impl Partition {
    pub fn end(&self) -> u64 { self.start + self.size }

    pub fn is_free(&self) -> bool { self.role == Role::Unallocated }

    /// Mounted, active swap, open LUKS, or an extended partition holding a busy logical.
    pub fn busy(&self) -> bool {
        !self.mount_points.is_empty() || self.swap_active || self.encryption.as_ref().is_some_and(|e| e.open)
            || self.children.iter().any(Partition::busy)
    }

    pub fn unallocated(start: u64, size: u64, inside_extended: bool) -> Partition {
        Partition {
            id: 0,
            role: Role::Unallocated,
            number: None,
            path: None,
            object_path: String::new(),
            start,
            size,
            fs: FsKind::Unallocated,
            label: String::new(),
            uuid: String::new(),
            name: String::new(),
            flags: Vec::new(),
            type_id: if inside_extended { "logical-free".into() } else { String::new() },
            mount_points: Vec::new(),
            used: None,
            minimum: None,
            swap_active: false,
            encryption: None,
            children: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Device {
    /// `/dev/sda`, `/dev/nvme0n1`.
    pub path: String,
    /// UDisks2 object path of the whole-disk block.
    pub object_path: String,
    pub model: String,
    pub serial: String,
    pub size: u64,
    pub logical_sector: u64,
    pub physical_sector: u64,
    pub table: TableKind,
    pub removable: bool,
    pub read_only: bool,
    /// Partitions in start order (extended ones hold their logicals in `children`).
    /// For `TableKind::None` with a file system: one `Role::WholeDisk` entry.
    pub partitions: Vec<Partition>,
}

impl Device {
    /// First byte a partition may use (GPT and MS-DOS: 1 MiB, as parted and
    /// fdisk align the first partition; `None` table: 0).
    pub fn first_usable(&self) -> u64 { todo!("engine worker") }

    /// One past the last byte a partition may use (GPT: the backup header's
    /// 33 sectors at the end are reserved; MS-DOS and `None`: the device size).
    pub fn last_usable(&self) -> u64 { todo!("engine worker") }

    /// Partitions and the free space between them, in start order, with
    /// unallocated gaps smaller than 1 MiB left out. Inside an extended
    /// partition the gaps go into its `children` (as `Role::Unallocated`).
    pub fn layout(&self) -> Vec<Partition> { todo!("engine worker") }

    /// The partition with this id anywhere (including logicals).
    pub fn find(&self, id: u64) -> Option<&Partition> { todo!("engine worker") }

    /// Snapshot for the helper's `expect` check:
    /// `{"path","size","logical_sector","table":"gpt|msdos|none","partitions":[{"number","start","size","fs","children":[…]}]}`.
    pub fn to_json(&self) -> Value { todo!("engine worker") }

    /// The `to_json` snapshot read back (only the fields `to_json` writes; the rest default).
    pub fn from_json(value: &Value) -> Option<Device> { todo!("engine worker") }
}
