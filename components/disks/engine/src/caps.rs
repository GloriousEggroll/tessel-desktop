//! File systems and what can be done with each, given the installed tools
//! (GParted's "File System Support" table).

use std::collections::BTreeSet;

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum FsKind {
    Ext2,
    Ext3,
    Ext4,
    Btrfs,
    Xfs,
    Fat16,
    Fat32,
    Exfat,
    Ntfs,
    F2fs,
    Swap,
    Udf,
    /// LUKS container (see `model::Encryption` for what is inside).
    Luks,
    LvmPv,
    /// A partition with no file system signature.
    Unformatted,
    /// "Format to cleared": signatures wiped.
    Cleared,
    /// Free space.
    Unallocated,
    /// Something blkid/UDisks2 named that this table does not know (`IdType`).
    Unknown(String),
}

impl FsKind {
    /// The kinds "Format to" offers, in menu order.
    pub const FORMATTABLE: [FsKind; 13] = [FsKind::Ext2, FsKind::Ext3, FsKind::Ext4, FsKind::Btrfs, FsKind::Xfs, FsKind::Fat16, FsKind::Fat32,
                                           FsKind::Exfat, FsKind::Ntfs, FsKind::F2fs, FsKind::Swap, FsKind::Udf, FsKind::Cleared];

    /// Display name as GParted shows it ("ext4", "fat32", "linux-swap", "unformatted", "unallocated", …).
    pub fn display_name(&self) -> String { todo!("engine worker") }

    /// Stable JSON name used in steps and snapshots ("ext4", "fat32", "swap", "luks", "lvm-pv",
    /// "unformatted", "cleared", "unallocated", "unknown:<id>").
    pub fn id(&self) -> String { todo!("engine worker") }

    pub fn from_id(id: &str) -> FsKind { todo!("engine worker") }

    /// From UDisks2 `IdType`/`IdVersion` ("vfat" + "FAT16"/"FAT32", "ext4", "swap",
    /// "crypto_LUKS", "LVM2_member", "" for none, …).
    pub fn from_udisks(id_type: &str, id_version: &str) -> FsKind { todo!("engine worker") }

    /// Colour of the bar segment and list swatch, `#rrggbb` (GParted's palette:
    /// ext* blue shades, btrfs orange, xfs yellow-brown, fat green, ntfs teal, swap red,
    /// luks purple, unallocated grey, …).
    pub fn colour(&self) -> &'static str { todo!("engine worker") }
}

/// Programs found in `PATH` (only the names in `KNOWN_TOOLS` are looked for).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Tools(pub BTreeSet<String>);

/// Every program the support table can use.
pub const KNOWN_TOOLS: &[&str] = &[
    "parted", "sfdisk", "wipefs", "partprobe", "udevadm", "blkid",
    "mkfs.ext2", "mkfs.ext3", "mkfs.ext4", "e2fsck", "resize2fs", "tune2fs", "e2label", "dumpe2fs",
    "mkfs.btrfs", "btrfs", "btrfstune",
    "mkfs.xfs", "xfs_repair", "xfs_growfs", "xfs_admin", "xfs_db",
    "mkfs.fat", "fsck.fat", "fatlabel", "mlabel",
    "mkfs.exfat", "fsck.exfat", "exfatlabel", "tune.exfat",
    "mkfs.ntfs", "ntfsresize", "ntfslabel", "ntfsfix",
    "mkfs.f2fs", "fsck.f2fs", "resize.f2fs", "f2fslabel",
    "mkswap", "swaplabel",
    "mkudffs", "udflabel",
    "cryptsetup", "pvresize", "pvs",
];

impl Tools {
    /// Looks each `KNOWN_TOOLS` name up in `PATH` (and /usr/sbin, /sbin).
    pub fn detect() -> Tools { todo!("engine worker") }

    pub fn with(names: &[&str]) -> Tools { Tools(names.iter().map(|n| n.to_string()).collect()) }

    pub fn has(&self, name: &str) -> bool { self.0.contains(name) }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Support {
    pub create: bool,
    pub grow: bool,
    /// Grow while mounted (ext*, btrfs, xfs).
    pub grow_online: bool,
    pub shrink: bool,
    /// Shrink while mounted (btrfs only).
    pub shrink_online: bool,
    /// Moving needs only the helper's block copy; false for kinds that cannot be moved safely.
    pub moves: bool,
    pub copy: bool,
    pub check: bool,
    pub label: bool,
    pub label_online: bool,
    pub uuid: bool,
    /// Longest label accepted (0: no label).
    pub label_max: usize,
    pub min_size: u64,
    pub max_size: u64,
    /// Programs that would enable more of the above (shown as "install …").
    pub missing: Vec<&'static str>,
}

/// What can be done with `fs` given `tools`. Pure: no lookups of its own.
pub fn support(fs: &FsKind, tools: &Tools) -> Support { todo!("engine worker") }
