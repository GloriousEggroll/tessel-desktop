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
    pub fn display_name(&self) -> String {
        match self {
            FsKind::Swap => "linux-swap".to_string(),
            FsKind::LvmPv => "lvm2 pv".to_string(),
            FsKind::Unknown(id) if id == "extended" => "extended".to_string(),
            FsKind::Unknown(_) => "unknown".to_string(),
            other => other.id(),
        }
    }

    /// Stable JSON name used in steps and snapshots ("ext4", "fat32", "swap", "luks", "lvm-pv",
    /// "unformatted", "cleared", "unallocated", "unknown:<id>").
    pub fn id(&self) -> String {
        match self {
            FsKind::Ext2 => "ext2",
            FsKind::Ext3 => "ext3",
            FsKind::Ext4 => "ext4",
            FsKind::Btrfs => "btrfs",
            FsKind::Xfs => "xfs",
            FsKind::Fat16 => "fat16",
            FsKind::Fat32 => "fat32",
            FsKind::Exfat => "exfat",
            FsKind::Ntfs => "ntfs",
            FsKind::F2fs => "f2fs",
            FsKind::Swap => "swap",
            FsKind::Udf => "udf",
            FsKind::Luks => "luks",
            FsKind::LvmPv => "lvm-pv",
            FsKind::Unformatted => "unformatted",
            FsKind::Cleared => "cleared",
            FsKind::Unallocated => "unallocated",
            FsKind::Unknown(id) => return format!("unknown:{id}"),
        }
        .to_string()
    }

    /// Inverse of `id`; any other string becomes `Unknown` (with an "unknown:" prefix stripped).
    pub fn from_id(id: &str) -> FsKind {
        match id {
            "ext2" => FsKind::Ext2,
            "ext3" => FsKind::Ext3,
            "ext4" => FsKind::Ext4,
            "btrfs" => FsKind::Btrfs,
            "xfs" => FsKind::Xfs,
            "fat16" => FsKind::Fat16,
            "fat32" => FsKind::Fat32,
            "exfat" => FsKind::Exfat,
            "ntfs" => FsKind::Ntfs,
            "f2fs" => FsKind::F2fs,
            "swap" => FsKind::Swap,
            "udf" => FsKind::Udf,
            "luks" => FsKind::Luks,
            "lvm-pv" => FsKind::LvmPv,
            "unformatted" => FsKind::Unformatted,
            "cleared" => FsKind::Cleared,
            "unallocated" => FsKind::Unallocated,
            other => FsKind::Unknown(other.strip_prefix("unknown:").unwrap_or(other).to_string()),
        }
    }

    /// From UDisks2 `IdType`/`IdVersion` ("vfat" + "FAT16"/"FAT32", "ext4", "swap",
    /// "crypto_LUKS", "LVM2_member", "" for none, …).
    pub fn from_udisks(id_type: &str, id_version: &str) -> FsKind {
        match id_type {
            "" => FsKind::Unformatted,
            // FAT12 and FAT16 are both shown as fat16 (GParted); an unknown version as fat32.
            "vfat" | "fat" => match id_version.to_ascii_uppercase().as_str() {
                "FAT12" | "FAT16" => FsKind::Fat16,
                _ => FsKind::Fat32,
            },
            "ext2" => FsKind::Ext2,
            "ext3" => FsKind::Ext3,
            "ext4" => FsKind::Ext4,
            "btrfs" => FsKind::Btrfs,
            "xfs" => FsKind::Xfs,
            "exfat" => FsKind::Exfat,
            "ntfs" | "ntfs3" => FsKind::Ntfs,
            "f2fs" => FsKind::F2fs,
            "swap" => FsKind::Swap,
            "udf" => FsKind::Udf,
            "crypto_LUKS" => FsKind::Luks,
            "LVM2_member" => FsKind::LvmPv,
            other => FsKind::Unknown(other.to_string()),
        }
    }

    /// Colour of the bar segment and list swatch, `#rrggbb` (GParted's palette:
    /// ext* blue shades, btrfs orange, xfs yellow-brown, fat green, ntfs teal, swap red,
    /// luks purple, unallocated grey, …).
    pub fn colour(&self) -> &'static str {
        match self {
            FsKind::Ext2 => "#9db8d2",
            FsKind::Ext3 => "#7590ae",
            FsKind::Ext4 => "#4b6983",
            FsKind::Btrfs => "#e58749",
            FsKind::Xfs => "#eed680",
            FsKind::Fat16 => "#00ff00",
            FsKind::Fat32 => "#18d918",
            FsKind::Exfat => "#2e8b57",
            FsKind::Ntfs => "#42e5ac",
            FsKind::F2fs => "#df9a12",
            FsKind::Swap => "#c1665a",
            FsKind::Udf => "#105210",
            FsKind::Luks => "#625b81",
            FsKind::LvmPv => "#b39169",
            FsKind::Unformatted | FsKind::Cleared => "#000000",
            FsKind::Unallocated => "#a9a9a9",
            FsKind::Unknown(id) if id == "extended" => "#7dfcfe",
            FsKind::Unknown(_) => "#000000",
        }
    }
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
    pub fn detect() -> Tools {
        let mut dirs: Vec<std::path::PathBuf> = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
        for extra in ["/usr/sbin", "/sbin"] {
            dirs.push(extra.into());
        }
        Tools::detect_in(&dirs)
    }

    /// `detect` over an explicit list of directories: a `KNOWN_TOOLS` name counts
    /// when `dir/name` is a regular file (after symlinks) with an execute bit.
    pub fn detect_in(dirs: &[std::path::PathBuf]) -> Tools {
        use std::os::unix::fs::PermissionsExt;
        let found = KNOWN_TOOLS.iter().filter(|name| {
            dirs.iter().filter(|d| d.is_absolute()).any(|d| {
                std::fs::metadata(d.join(name)).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
            })
        });
        Tools(found.map(|n| n.to_string()).collect())
    }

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
pub fn support(fs: &FsKind, tools: &Tools) -> Support {
    let mut n = Need { tools, missing: Vec::new() };
    let mut s = Support { max_size: u64::MAX, ..Support::default() };
    let block_copy = |s: &mut Support| {
        s.moves = true;
        s.copy = true;
    };
    match fs {
        FsKind::Ext2 | FsKind::Ext3 | FsKind::Ext4 => {
            let mkfs = match fs {
                FsKind::Ext2 => "mkfs.ext2",
                FsKind::Ext3 => "mkfs.ext3",
                _ => "mkfs.ext4",
            };
            s.create = n.has(mkfs);
            // Offline resizing needs a forced check first (resize2fs refuses otherwise).
            let resize = n.has("resize2fs");
            let fsck = n.has("e2fsck");
            s.grow = resize & fsck;
            s.shrink = resize & fsck;
            s.grow_online = resize;
            s.check = fsck;
            s.label = n.any(&["e2label", "tune2fs"]);
            s.label_online = s.label;
            s.uuid = n.has("tune2fs");
            s.label_max = 16;
            block_copy(&mut s);
            (s.min_size, s.max_size) = match fs {
                FsKind::Ext2 => (MIB, 16 * TIB),
                FsKind::Ext3 => (8 * MIB, 16 * TIB),
                _ => (8 * MIB, 1 << 60),
            };
        }
        FsKind::Btrfs => {
            s.create = n.has("mkfs.btrfs");
            let btrfs = n.has("btrfs");
            s.grow = btrfs;
            s.grow_online = btrfs;
            s.shrink = btrfs;
            s.shrink_online = btrfs;
            s.check = btrfs;
            s.label = btrfs;
            s.label_online = btrfs;
            s.uuid = n.has("btrfstune");
            s.label_max = 255;
            block_copy(&mut s);
            s.min_size = 256 * MIB;
        }
        FsKind::Xfs => {
            s.create = n.has("mkfs.xfs");
            // xfs_growfs works on a mounted file system only; the helper mounts it temporarily.
            s.grow = n.has("xfs_growfs");
            s.grow_online = s.grow;
            s.check = n.has("xfs_repair");
            s.label = n.has("xfs_admin");
            s.uuid = s.label;
            s.label_max = 12;
            block_copy(&mut s);
            s.min_size = 300 * MIB;
        }
        FsKind::Fat16 | FsKind::Fat32 => {
            // Resizing FAT needs a tool outside KNOWN_TOOLS (GParted uses libparted's fat code).
            s.create = n.has("mkfs.fat");
            s.check = n.has("fsck.fat");
            s.label = n.any(&["fatlabel", "mlabel"]);
            s.uuid = n.any(&["mlabel", "fatlabel"]);
            s.label_max = 11;
            block_copy(&mut s);
            (s.min_size, s.max_size) = if *fs == FsKind::Fat16 { (16 * MIB, 4 * GIB) } else { (33 * MIB, 16 * TIB) };
        }
        FsKind::Exfat => {
            s.create = n.has("mkfs.exfat");
            s.check = n.has("fsck.exfat");
            s.label = n.any(&["exfatlabel", "tune.exfat"]);
            s.uuid = n.has("tune.exfat");
            s.label_max = 15;
            block_copy(&mut s);
            s.min_size = MIB;
        }
        FsKind::Ntfs => {
            s.create = n.has("mkfs.ntfs");
            let resize = n.has("ntfsresize");
            s.grow = resize;
            s.shrink = resize;
            s.check = n.any(&["ntfsresize", "ntfsfix"]);
            s.label = n.has("ntfslabel");
            s.uuid = s.label;
            s.label_max = 128;
            block_copy(&mut s);
            (s.min_size, s.max_size) = (2 * MIB, 256 * TIB);
        }
        FsKind::F2fs => {
            s.create = n.has("mkfs.f2fs");
            s.grow = n.has("resize.f2fs");
            s.check = n.has("fsck.f2fs");
            s.label = n.has("f2fslabel");
            s.label_max = 512;
            block_copy(&mut s);
            (s.min_size, s.max_size) = (40 * MIB, 16 * TIB);
        }
        FsKind::Swap => {
            // Resizing swap is recreating it (the helper keeps UUID and label).
            let mkswap = n.has("mkswap");
            s.create = mkswap;
            s.grow = mkswap;
            s.shrink = mkswap;
            s.label = n.has("swaplabel");
            s.uuid = s.label;
            s.label_max = 15;
            block_copy(&mut s);
            s.min_size = 40 * KIB;
        }
        FsKind::Udf => {
            s.create = n.has("mkudffs");
            s.label = n.has("udflabel");
            s.uuid = s.label;
            s.label_max = 126;
            block_copy(&mut s);
            (s.min_size, s.max_size) = (MIB, 16 * TIB);
        }
        FsKind::LvmPv => {
            let pvresize = n.has("pvresize");
            s.grow = pvresize;
            s.shrink = pvresize;
            block_copy(&mut s);
            s.min_size = 8 * MIB;
        }
        FsKind::Luks | FsKind::Unknown(_) => block_copy(&mut s),
        FsKind::Unformatted | FsKind::Cleared => {
            s.create = true;
            s.grow = true;
            s.shrink = true;
            block_copy(&mut s);
            s.min_size = MIB;
        }
        FsKind::Unallocated => s.max_size = 0,
    }
    s.missing = n.missing;
    s
}

const KIB: u64 = 1 << 10;
const MIB: u64 = 1 << 20;
const GIB: u64 = 1 << 30;
const TIB: u64 = 1 << 40;

/// Tool lookups that remember what was missing (each name once).
struct Need<'a> {
    tools: &'a Tools,
    missing: Vec<&'static str>,
}

impl Need<'_> {
    fn has(&mut self, name: &'static str) -> bool {
        let found = self.tools.has(name);
        if !found && !self.missing.contains(&name) {
            self.missing.push(name);
        }
        found
    }

    /// Any of the alternatives; when none is installed the first is reported missing.
    fn any(&mut self, names: &[&'static str]) -> bool {
        if names.iter().any(|n| self.tools.has(n)) {
            return true;
        }
        self.has(names[0])
    }
}
