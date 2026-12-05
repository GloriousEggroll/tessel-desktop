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

impl TableKind {
    /// JSON name: "gpt", "msdos", "none".
    pub fn id(self) -> &'static str {
        match self {
            TableKind::Gpt => "gpt",
            TableKind::Msdos => "msdos",
            TableKind::None => "none",
        }
    }

    pub fn from_id(id: &str) -> Option<TableKind> {
        match id {
            "gpt" => Some(TableKind::Gpt),
            "msdos" => Some(TableKind::Msdos),
            "none" => Some(TableKind::None),
            _ => None,
        }
    }
}

/// Kernel path of partition `number` of the whole-disk `device`
/// (`/dev/sda` + 2 → `/dev/sda2`, `/dev/nvme0n1` + 2 → `/dev/nvme0n1p2`).
pub fn partition_path(device: &str, number: u32) -> String {
    if device.ends_with(|c: char| c.is_ascii_digit()) { format!("{device}p{number}") } else { format!("{device}{number}") }
}

impl Device {
    /// First byte a partition may use (GPT and MS-DOS: 1 MiB, as parted and
    /// fdisk align the first partition; `None` table: 0).
    pub fn first_usable(&self) -> u64 {
        match self.table {
            TableKind::Gpt | TableKind::Msdos => MIB,
            TableKind::None => 0,
        }
    }

    /// One past the last byte a partition may use (GPT: the backup header's
    /// 33 sectors at the end are reserved; MS-DOS and `None`: the device size).
    pub fn last_usable(&self) -> u64 {
        match self.table {
            TableKind::Gpt => self.size.saturating_sub(33 * self.logical_sector.max(1)),
            TableKind::Msdos | TableKind::None => self.size,
        }
    }

    /// Partitions and the free space between them, in start order, with
    /// unallocated gaps smaller than 1 MiB left out. Inside an extended
    /// partition the gaps go into its `children` (as `Role::Unallocated`).
    ///
    /// Free space inside an extended partition is the room a new logical
    /// partition can really use: the 1 MiB in front of every logical (its EBR)
    /// belongs to that logical, so a gap runs from the previous boundary
    /// (extended start or previous logical's end) + 1 MiB to the next logical's
    /// start − 1 MiB (or the extended end).
    pub fn layout(&self) -> Vec<Partition> {
        let mut parts: Vec<&Partition> = self.partitions.iter().collect();
        parts.sort_by_key(|p| p.start);
        let mut out = Vec::new();
        let mut cursor = self.first_usable();
        for p in parts {
            if p.start > cursor && p.start - cursor >= MIB {
                out.push(Partition::unallocated(cursor, p.start - cursor, false));
            }
            let mut q = p.clone();
            if q.role == Role::Extended {
                q.children = extended_layout(p);
            }
            out.push(q);
            cursor = cursor.max(p.end());
        }
        let last = self.last_usable();
        if last > cursor && last - cursor >= MIB {
            out.push(Partition::unallocated(cursor, last - cursor, false));
        }
        out
    }

    /// The partition with this id anywhere (including logicals).
    pub fn find(&self, id: u64) -> Option<&Partition> {
        self.partitions.iter().flat_map(|p| std::iter::once(p).chain(p.children.iter())).find(|p| p.id == id && !p.is_free())
    }

    /// Snapshot for the helper's `expect` check:
    /// `{"path","size","logical_sector","table":"gpt|msdos|none","partitions":[{"number","start","size","fs","children":[…]}]}`.
    ///
    /// `number` is `null` when the partition has none (a `Role::WholeDisk` file
    /// system); `fs` is `FsKind::id()`; `children` (the logicals of an extended
    /// partition) is always present, `[]` for other partitions.
    pub fn to_json(&self) -> Value {
        fn part(p: &Partition) -> Value {
            serde_json::json!({
                "number": p.number,
                "start": p.start,
                "size": p.size,
                "fs": p.fs.id(),
                "children": p.children.iter().filter(|c| !c.is_free()).map(part).collect::<Vec<_>>(),
            })
        }
        serde_json::json!({
            "path": self.path,
            "size": self.size,
            "logical_sector": self.logical_sector,
            "table": self.table.id(),
            "partitions": self.partitions.iter().filter(|p| !p.is_free()).map(part).collect::<Vec<_>>(),
        })
    }

    /// The `to_json` snapshot read back (only the fields `to_json` writes; the rest default).
    ///
    /// Roles are derived: no table → `WholeDisk`; entries in `children` →
    /// `Logical`; on MS-DOS a top-level entry with children (or fs
    /// "unknown:extended") → `Extended`; everything else → `Primary`.
    /// `physical_sector` is set to `logical_sector`.
    pub fn from_json(value: &Value) -> Option<Device> {
        let o = value.as_object()?;
        let table = TableKind::from_id(o.get("table")?.as_str()?)?;
        let logical_sector = o.get("logical_sector")?.as_u64()?;
        fn part(v: &Value, table: TableKind, logical: bool) -> Option<Partition> {
            let o = v.as_object()?;
            let number = match o.get("number") {
                None | Some(Value::Null) => None,
                Some(n) => Some(u32::try_from(n.as_u64()?).ok()?),
            };
            let start = o.get("start")?.as_u64()?;
            let size = o.get("size")?.as_u64()?;
            let fs = FsKind::from_id(o.get("fs")?.as_str()?);
            let children = match o.get("children") {
                None | Some(Value::Null) => Vec::new(),
                Some(c) => c.as_array()?.iter().map(|c| part(c, table, true)).collect::<Option<Vec<_>>>()?,
            };
            if logical && !children.is_empty() {
                return None;
            }
            let role = if table == TableKind::None {
                Role::WholeDisk
            } else if logical {
                Role::Logical
            } else if table == TableKind::Msdos && (!children.is_empty() || fs == FsKind::Unknown("extended".into())) {
                Role::Extended
            } else {
                Role::Primary
            };
            let mut p = Partition::unallocated(start, size, false);
            p.role = role;
            p.number = number;
            p.fs = fs;
            p.children = children;
            Some(p)
        }
        let partitions = o.get("partitions")?.as_array()?.iter().map(|p| part(p, table, false)).collect::<Option<Vec<_>>>()?;
        Some(Device {
            path: o.get("path")?.as_str()?.to_string(),
            object_path: String::new(),
            model: String::new(),
            serial: String::new(),
            size: o.get("size")?.as_u64()?,
            logical_sector,
            physical_sector: logical_sector,
            table,
            removable: false,
            read_only: false,
            partitions,
        })
    }
}

/// Logicals of `ext` with the free room between them (see `Device::layout`).
fn extended_layout(ext: &Partition) -> Vec<Partition> {
    let mut kids: Vec<&Partition> = ext.children.iter().filter(|c| !c.is_free()).collect();
    kids.sort_by_key(|c| c.start);
    let mut out = Vec::new();
    let mut boundary = ext.start;
    for c in kids {
        let free_start = boundary + MIB;
        let free_end = c.start.saturating_sub(MIB);
        if free_end > free_start && free_end - free_start >= MIB {
            out.push(Partition::unallocated(free_start, free_end - free_start, true));
        }
        out.push(c.clone());
        boundary = boundary.max(c.end());
    }
    let free_start = boundary + MIB;
    if ext.end() > free_start && ext.end() - free_start >= MIB {
        out.push(Partition::unallocated(free_start, ext.end() - free_start, true));
    }
    out
}
