use super::*;
use crate::caps::*;

fn every_kind() -> Vec<FsKind> {
    let mut v: Vec<FsKind> = FsKind::FORMATTABLE.to_vec();
    v.extend([FsKind::Luks, FsKind::LvmPv, FsKind::Unformatted, FsKind::Unallocated, FsKind::Unknown("zfs_member".into())]);
    v
}

#[test]
fn display_names_as_gparted() {
    let names: Vec<String> = FsKind::FORMATTABLE.iter().map(FsKind::display_name).collect();
    assert_eq!(names, ["ext2", "ext3", "ext4", "btrfs", "xfs", "fat16", "fat32", "exfat", "ntfs", "f2fs", "linux-swap", "udf", "cleared"]);
    assert_eq!(FsKind::LvmPv.display_name(), "lvm2 pv");
    assert_eq!(FsKind::Luks.display_name(), "luks");
    assert_eq!(FsKind::Unformatted.display_name(), "unformatted");
    assert_eq!(FsKind::Unallocated.display_name(), "unallocated");
    assert_eq!(FsKind::Unknown("zfs_member".into()).display_name(), "unknown");
    assert_eq!(FsKind::Unknown("extended".into()).display_name(), "extended");
}

#[test]
fn ids_round_trip() {
    for fs in every_kind() {
        assert_eq!(FsKind::from_id(&fs.id()), fs, "{fs:?}");
    }
    assert_eq!(FsKind::Swap.id(), "swap");
    assert_eq!(FsKind::LvmPv.id(), "lvm-pv");
    assert_eq!(FsKind::Unknown("x".into()).id(), "unknown:x");
    assert_eq!(FsKind::from_id("reiserfs"), FsKind::Unknown("reiserfs".into()));
    // An unknown kind named like a known one stays unknown.
    assert_eq!(FsKind::from_id(&FsKind::Unknown("ext4".into()).id()), FsKind::Unknown("ext4".into()));
}

#[test]
fn from_udisks_ids() {
    let cases = [
        ("vfat", "FAT32", FsKind::Fat32),
        ("vfat", "FAT16", FsKind::Fat16),
        ("vfat", "FAT12", FsKind::Fat16),
        ("vfat", "", FsKind::Fat32),
        ("ext2", "1.0", FsKind::Ext2),
        ("ext3", "1.0", FsKind::Ext3),
        ("ext4", "1.0", FsKind::Ext4),
        ("btrfs", "1", FsKind::Btrfs),
        ("xfs", "", FsKind::Xfs),
        ("exfat", "1.0", FsKind::Exfat),
        ("ntfs", "", FsKind::Ntfs),
        ("f2fs", "", FsKind::F2fs),
        ("swap", "1", FsKind::Swap),
        ("udf", "2.01", FsKind::Udf),
        ("crypto_LUKS", "2", FsKind::Luks),
        ("LVM2_member", "LVM2 001", FsKind::LvmPv),
        ("", "", FsKind::Unformatted),
        ("zfs_member", "5000", FsKind::Unknown("zfs_member".into())),
    ];
    for (t, v, want) in cases {
        assert_eq!(FsKind::from_udisks(t, v), want, "{t} {v}");
    }
}

#[test]
fn colours_are_rgb() {
    for fs in every_kind() {
        let c = fs.colour();
        assert!(c.len() == 7 && c.starts_with('#') && c[1..].chars().all(|ch| ch.is_ascii_hexdigit()), "{fs:?} {c}");
    }
    assert_eq!(FsKind::Ext4.colour(), "#4b6983");
    assert_eq!(FsKind::Unallocated.colour(), "#a9a9a9");
    assert_ne!(FsKind::Ext2.colour(), FsKind::Ext4.colour());
    assert_ne!(FsKind::Fat16.colour(), FsKind::Fat32.colour());
}

#[test]
fn tools_with_and_has() {
    let t = Tools::with(&["parted", "mkfs.ext4"]);
    assert!(t.has("parted"));
    assert!(!t.has("mkfs.xfs"));
}

#[test]
fn detect_in_directories() {
    use std::os::unix::fs::PermissionsExt;
    // Scratch space next to the test binary (inside the target directory), not TMPDIR.
    let exe = std::env::current_exe().unwrap();
    let dir = exe.parent().unwrap().join(format!("disks-engine-detect-{}", std::process::id()));
    let a = dir.join("a");
    let b = dir.join("b");
    std::fs::create_dir_all(&a).unwrap();
    std::fs::create_dir_all(&b).unwrap();
    let write = |path: std::path::PathBuf, mode: u32| {
        std::fs::write(&path, "#!/bin/false\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    write(a.join("parted"), 0o755);
    write(a.join("mkfs.ext4"), 0o644); // not executable
    write(b.join("mkfs.xfs"), 0o700);
    write(b.join("not-a-known-tool"), 0o755);
    std::fs::create_dir_all(b.join("btrfs")).unwrap(); // a directory, not a program
    std::os::unix::fs::symlink(b.join("mkfs.xfs"), b.join("xfs_repair")).unwrap();
    let found = Tools::detect_in(&[a.clone(), b.clone(), dir.join("missing"), "relative".into()]);
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(found, Tools::with(&["parted", "mkfs.xfs", "xfs_repair"]));
    assert_eq!(Tools::detect_in(&[]), Tools::default());
}

#[test]
fn support_with_every_tool() {
    let t = all_tools();
    let ext4 = support(&FsKind::Ext4, &t);
    assert!(ext4.create && ext4.grow && ext4.grow_online && ext4.shrink && !ext4.shrink_online);
    assert!(ext4.moves && ext4.copy && ext4.check && ext4.label && ext4.label_online && ext4.uuid);
    assert_eq!(ext4.label_max, 16);
    assert!(ext4.missing.is_empty());

    let btrfs = support(&FsKind::Btrfs, &t);
    assert!(btrfs.grow_online && btrfs.shrink_online && btrfs.check && btrfs.uuid);
    assert_eq!(btrfs.min_size, 256 * MIB);

    let xfs = support(&FsKind::Xfs, &t);
    assert!(xfs.create && xfs.grow && xfs.grow_online && !xfs.shrink && xfs.check && xfs.label && !xfs.label_online);
    assert_eq!((xfs.min_size, xfs.label_max), (300 * MIB, 12));

    for fat in [FsKind::Fat16, FsKind::Fat32] {
        let s = support(&fat, &t);
        assert!(s.create && !s.grow && !s.shrink && s.moves && s.copy && s.check && s.label && s.uuid);
        assert_eq!(s.label_max, 11);
        assert!(s.missing.is_empty());
    }
    assert_eq!(support(&FsKind::Fat32, &t).min_size, 33 * MIB);
    assert_eq!(support(&FsKind::Fat16, &t).max_size, 4 * GIB);

    let exfat = support(&FsKind::Exfat, &t);
    assert!(exfat.create && !exfat.grow && !exfat.shrink && exfat.moves && exfat.label && exfat.uuid);

    let ntfs = support(&FsKind::Ntfs, &t);
    assert!(ntfs.grow && ntfs.shrink && !ntfs.grow_online && ntfs.check && ntfs.label && ntfs.uuid);

    let f2fs = support(&FsKind::F2fs, &t);
    assert!(f2fs.create && f2fs.grow && !f2fs.shrink && !f2fs.uuid);

    let swap = support(&FsKind::Swap, &t);
    assert!(swap.create && swap.grow && swap.shrink && !swap.grow_online && !swap.check && swap.label && swap.uuid);
    assert_eq!(swap.min_size, 40 * 1024);

    let udf = support(&FsKind::Udf, &t);
    assert!(udf.create && !udf.grow && udf.label && !udf.check);

    let luks = support(&FsKind::Luks, &t);
    assert_eq!(luks, Support { moves: true, copy: true, max_size: u64::MAX, ..Support::default() });

    let unknown = support(&FsKind::Unknown("zfs_member".into()), &t);
    assert!(unknown.moves && unknown.copy && !unknown.grow && !unknown.create && !unknown.label);

    let pv = support(&FsKind::LvmPv, &t);
    assert!(pv.moves && pv.copy && pv.grow && pv.shrink && !pv.create && !pv.label);

    for kind in [FsKind::Unformatted, FsKind::Cleared] {
        let s = support(&kind, &Tools::default());
        assert!(s.create && s.grow && s.shrink && s.moves && s.copy && !s.label && !s.check);
        assert!(s.missing.is_empty());
    }

    let free = support(&FsKind::Unallocated, &t);
    assert!(!free.moves && !free.copy && !free.create);
}

#[test]
fn support_without_tools_lists_missing() {
    let none = Tools::default();
    let ext4 = support(&FsKind::Ext4, &none);
    assert!(!ext4.create && !ext4.grow && !ext4.shrink && !ext4.check && !ext4.label && !ext4.uuid);
    assert!(ext4.moves && ext4.copy, "block copies need no tool");
    assert_eq!(ext4.missing, ["mkfs.ext4", "resize2fs", "e2fsck", "e2label", "tune2fs"]);

    // xfs cannot shrink with any tool, so nothing is listed for it.
    assert_eq!(support(&FsKind::Xfs, &none).missing, ["mkfs.xfs", "xfs_growfs", "xfs_repair", "xfs_admin"]);
    assert_eq!(support(&FsKind::Fat32, &none).missing, ["mkfs.fat", "fsck.fat", "fatlabel", "mlabel"]);
    assert_eq!(support(&FsKind::Ntfs, &none).missing, ["mkfs.ntfs", "ntfsresize", "ntfslabel"]);
    assert_eq!(support(&FsKind::Swap, &none).missing, ["mkswap", "swaplabel"]);
    assert_eq!(support(&FsKind::LvmPv, &none).missing, ["pvresize"]);
    assert!(support(&FsKind::Luks, &none).missing.is_empty());

    // Partial tool sets.
    let t = Tools::with(&["mkfs.ext4", "resize2fs", "tune2fs"]);
    let ext4 = support(&FsKind::Ext4, &t);
    assert!(ext4.create && ext4.grow_online && !ext4.grow && !ext4.shrink && ext4.label && ext4.uuid);
    assert_eq!(ext4.missing, ["e2fsck"]);
    let t = Tools::with(&["mlabel"]);
    let fat = support(&FsKind::Fat16, &t);
    assert!(fat.label && fat.uuid);
    assert_eq!(fat.missing, ["mkfs.fat", "fsck.fat"]);
    let t = Tools::with(&["ntfsfix"]);
    let ntfs = support(&FsKind::Ntfs, &t);
    assert!(ntfs.check && !ntfs.grow);
}

#[test]
fn every_tool_named_is_known() {
    for fs in every_kind() {
        for name in support(&fs, &Tools::default()).missing {
            assert!(KNOWN_TOOLS.contains(&name), "{name}");
        }
    }
}
