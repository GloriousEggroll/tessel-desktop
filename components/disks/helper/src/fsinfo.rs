//! The helper's own file-system table: JSON ids, label limits and which
//! operations it knows how to run for each kind. Kept local (rather than using
//! `FsKind::id` and `caps::support`) so that the root helper's refusals do not
//! depend on the UI's support table.

use tessel_disks_engine::caps::FsKind;

/// `FsKind` from its JSON id ("ext4", "fat32", "swap", "luks", "lvm-pv",
/// "unformatted", "cleared", "unallocated", "unknown:<id>").
pub fn from_id(id: &str) -> Option<FsKind> {
    Some(match id {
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
        other => {
            let rest = other.strip_prefix("unknown:")?;
            if rest.len() > 64 || rest.chars().any(|c| c.is_control()) {
                return None;
            }
            FsKind::Unknown(rest.to_string())
        }
    })
}

pub fn id(fs: &FsKind) -> String {
    match fs {
        FsKind::Ext2 => "ext2".into(),
        FsKind::Ext3 => "ext3".into(),
        FsKind::Ext4 => "ext4".into(),
        FsKind::Btrfs => "btrfs".into(),
        FsKind::Xfs => "xfs".into(),
        FsKind::Fat16 => "fat16".into(),
        FsKind::Fat32 => "fat32".into(),
        FsKind::Exfat => "exfat".into(),
        FsKind::Ntfs => "ntfs".into(),
        FsKind::F2fs => "f2fs".into(),
        FsKind::Swap => "swap".into(),
        FsKind::Udf => "udf".into(),
        FsKind::Luks => "luks".into(),
        FsKind::LvmPv => "lvm-pv".into(),
        FsKind::Unformatted => "unformatted".into(),
        FsKind::Cleared => "cleared".into(),
        FsKind::Unallocated => "unallocated".into(),
        FsKind::Unknown(other) => format!("unknown:{other}"),
    }
}

/// Kinds `Format` (and the inside of `FormatEncrypted`) can create.
pub fn formattable(fs: &FsKind) -> bool {
    matches!(fs, FsKind::Ext2 | FsKind::Ext3 | FsKind::Ext4 | FsKind::Btrfs | FsKind::Xfs | FsKind::Fat16 | FsKind::Fat32 | FsKind::Exfat
                 | FsKind::Ntfs | FsKind::F2fs | FsKind::Swap | FsKind::Udf | FsKind::Cleared | FsKind::Unformatted)
}

/// File systems that can be grown while mounted.
pub fn grows_online(fs: &FsKind) -> bool { matches!(fs, FsKind::Ext2 | FsKind::Ext3 | FsKind::Ext4 | FsKind::Btrfs | FsKind::Xfs) }

/// What `ResizeFs` does for a kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resize {
    /// Grow and shrink to any size.
    Any,
    /// Grow to fill the partition only.
    FillOnly,
    /// Nothing to resize (no file system, or LUKS whose payload follows the partition).
    Nothing,
    Unsupported,
}

pub fn resize(fs: &FsKind) -> Resize {
    match fs {
        FsKind::Ext2 | FsKind::Ext3 | FsKind::Ext4 | FsKind::Ntfs | FsKind::Btrfs | FsKind::Swap | FsKind::LvmPv => Resize::Any,
        FsKind::Xfs | FsKind::F2fs => Resize::FillOnly,
        FsKind::Unformatted | FsKind::Cleared | FsKind::Luks | FsKind::Unknown(_) => Resize::Nothing,
        FsKind::Fat16 | FsKind::Fat32 | FsKind::Exfat | FsKind::Udf | FsKind::Unallocated => Resize::Unsupported,
    }
}

/// Whether `Check` is supported; `Some(false)` means "nothing to do".
pub fn check(fs: &FsKind) -> Option<bool> {
    match fs {
        FsKind::Ext2 | FsKind::Ext3 | FsKind::Ext4 | FsKind::Btrfs | FsKind::Xfs | FsKind::Fat16 | FsKind::Fat32 | FsKind::Exfat
        | FsKind::Ntfs | FsKind::F2fs => Some(true),
        FsKind::Swap | FsKind::Luks => Some(false),
        _ => None,
    }
}

/// Whether `NewUuid` is supported.
pub fn new_uuid(fs: &FsKind) -> bool {
    matches!(fs, FsKind::Ext2 | FsKind::Ext3 | FsKind::Ext4 | FsKind::Btrfs | FsKind::Xfs | FsKind::Fat16 | FsKind::Fat32 | FsKind::Exfat
                 | FsKind::Ntfs | FsKind::Swap)
}

/// Longest label: `(limit, counted in bytes)`; `None`: labels are not supported.
pub fn label_limit(fs: &FsKind) -> Option<(usize, bool)> {
    Some(match fs {
        FsKind::Ext2 | FsKind::Ext3 | FsKind::Ext4 => (16, true),
        FsKind::Btrfs => (255, true),
        FsKind::Xfs => (12, true),
        FsKind::Fat16 | FsKind::Fat32 => (11, true),
        FsKind::Exfat => (15, false),
        FsKind::Ntfs => (128, false),
        FsKind::F2fs => (512, false),
        FsKind::Swap => (16, true),
        FsKind::Udf => (63, false),
        _ => return None,
    })
}

/// Checks a label for `fs`: within the limit, no control characters, and not
/// starting with '-' (labels are passed as plain arguments).
pub fn check_label(fs: &FsKind, label: &str) -> Result<(), String> {
    let Some((limit, bytes)) = label_limit(fs) else {
        return if label.is_empty() { Ok(()) } else { Err(format!("{} file systems have no label", id(fs))) };
    };
    let length = if bytes { label.len() } else { label.chars().count() };
    if length > limit {
        return Err(format!("the label is longer than {limit} {} for {}", if bytes { "bytes" } else { "characters" }, id(fs)));
    }
    plain_text(label, "label")
}

/// No control characters, no leading '-'.
pub fn plain_text(text: &str, what: &str) -> Result<(), String> {
    if text.chars().any(|c| c.is_control()) {
        return Err(format!("the {what} contains control characters"));
    }
    if text.starts_with('-') {
        return Err(format!("the {what} must not start with '-'"));
    }
    Ok(())
}

/// Loose comparison of an expected kind with blkid's `TYPE`: false only when
/// both name a known file system and they differ.
pub fn blkid_matches(expected: &str, blkid_type: Option<&str>) -> bool {
    let Some(expected) = from_id(expected) else { return true };
    let family = |fs: &FsKind| -> Option<&'static str> {
        Some(match fs {
            FsKind::Ext2 | FsKind::Ext3 | FsKind::Ext4 => "ext",
            FsKind::Fat16 | FsKind::Fat32 => "vfat",
            FsKind::Btrfs => "btrfs",
            FsKind::Xfs => "xfs",
            FsKind::Exfat => "exfat",
            FsKind::Ntfs => "ntfs",
            FsKind::F2fs => "f2fs",
            FsKind::Swap => "swap",
            FsKind::Udf => "udf",
            FsKind::Luks => "crypto_LUKS",
            FsKind::LvmPv => "LVM2_member",
            _ => return None,
        })
    };
    let Some(want) = family(&expected) else { return true };
    let Some(found) = blkid_type else { return true };
    let found = match found {
        "ext2" | "ext3" | "ext4" | "ext4dev" | "jbd" => "ext",
        "vfat" | "msdos" => "vfat",
        other => other,
    };
    // Only compare when blkid names a kind this table knows.
    let known = ["ext", "vfat", "btrfs", "xfs", "exfat", "ntfs", "f2fs", "swap", "udf", "crypto_LUKS", "LVM2_member"];
    !known.contains(&found) || found == want
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_round_trip() {
        for fs in FsKind::FORMATTABLE.iter().chain([FsKind::Luks, FsKind::LvmPv, FsKind::Unformatted, FsKind::Unallocated,
                                                    FsKind::Unknown("zfs_member".into())].iter()) {
            assert_eq!(from_id(&id(fs)).as_ref(), Some(fs));
        }
        assert_eq!(from_id("linux-swap"), None);
        assert_eq!(from_id("EXT4"), None);
        assert_eq!(from_id("unknown:a\nb"), None);
    }

    #[test]
    fn labels() {
        assert!(check_label(&FsKind::Ext4, "Data").is_ok());
        assert!(check_label(&FsKind::Ext4, "0123456789abcdefg").is_err());
        assert!(check_label(&FsKind::Fat32, "-rf").is_err());
        assert!(check_label(&FsKind::Xfs, "a\nb").is_err());
        assert!(check_label(&FsKind::Luks, "x").is_err());
        assert!(check_label(&FsKind::Cleared, "").is_ok());
        assert!(check_label(&FsKind::Exfat, "ééééééééééééééé").is_ok());
    }

    #[test]
    fn loose_fs_match() {
        assert!(blkid_matches("ext4", Some("ext3")));
        assert!(blkid_matches("fat32", Some("vfat")));
        assert!(!blkid_matches("ext4", Some("xfs")));
        assert!(blkid_matches("ext4", None));
        assert!(blkid_matches("unknown:zfs", Some("xfs")));
        assert!(blkid_matches("ext4", Some("zfs_member")));
        assert!(!blkid_matches("luks", Some("ext4")));
    }
}
