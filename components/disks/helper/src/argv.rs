//! The fixed command tables. Every program name and option comes from here;
//! the request supplies only numbers, device nodes the helper resolved itself,
//! and labels/names already checked by `fsinfo::check_label`.

use crate::run::{Cmd, OK0};
use tessel_disks_engine::caps::FsKind;
use tessel_disks_engine::model::{Flag, TableKind};

const OK01: &[i32] = &[0, 1];
/// blkid: 2 means "nothing found".
const OK02: &[i32] = &[0, 2];
const ANY: &[i32] = &[];

// ---- partition types ----------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PType {
    LinuxData,
    Swap,
    MsData,
    Luks,
    Lvm,
    Extended,
}

const GPT_LINUX: &str = "0FC63DAF-8483-4772-8E79-3D69D8477DE4";
const GPT_SWAP: &str = "0657FD6D-A4AB-43C4-84E5-0933C84B4F4F";
const GPT_ESP: &str = "C12A7328-F81F-11D2-BA4B-00A0C93EC93B";
const GPT_MSDATA: &str = "EBD0A0A2-B9E5-4433-87C0-68B6B72699C7";
const GPT_LUKS: &str = "CA7D7CCB-63ED-4C53-861C-1742536059CC";
const GPT_LVM: &str = "E6D6D379-F507-44C2-A23C-238F2A3DF928";
const GPT_BIOS_BOOT: &str = "21686148-6449-6E6F-744E-656564454649";
const GPT_MSRESERVED: &str = "E3C9E316-0B5C-4DB8-817D-F92DF00215AE";

/// The entry type a partition holding `fs` gets.
pub fn ptype_for(fs: &FsKind) -> PType {
    match fs {
        FsKind::Swap => PType::Swap,
        FsKind::Fat16 | FsKind::Fat32 | FsKind::Exfat | FsKind::Ntfs => PType::MsData,
        FsKind::Luks => PType::Luks,
        FsKind::LvmPv => PType::Lvm,
        _ => PType::LinuxData,
    }
}

/// The sfdisk type value (GPT GUID, or MS-DOS hex byte without "0x").
pub fn type_code(ptype: PType, table: TableKind, fs: &FsKind) -> Option<&'static str> {
    match table {
        TableKind::Gpt => Some(match ptype {
            PType::LinuxData => GPT_LINUX,
            PType::Swap => GPT_SWAP,
            PType::MsData => GPT_MSDATA,
            PType::Luks => GPT_LUKS,
            PType::Lvm => GPT_LVM,
            PType::Extended => return None,
        }),
        TableKind::Msdos => Some(match ptype {
            PType::LinuxData | PType::Luks => "83",
            PType::Swap => "82",
            PType::MsData => match fs {
                FsKind::Fat16 => "e",
                FsKind::Fat32 => "c",
                _ => "7",
            },
            PType::Lvm => "8e",
            PType::Extended => "5",
        }),
        TableKind::None => None,
    }
}

/// Whether an entry whose current type is `current` can stay as it is for a
/// new `fs`: the same type, a special Linux type (root, home, …) for a Linux
/// file system, or an EFI System / FAT-family entry for FAT.
pub fn keep_type(table: TableKind, current: &str, fs: &FsKind) -> bool {
    let wanted = ptype_for(fs);
    let Some(code) = type_code(wanted, table, fs) else { return true };
    let current = current.trim();
    match table {
        TableKind::Gpt => {
            let current = current.to_ascii_uppercase();
            if current == code {
                return true;
            }
            match wanted {
                PType::LinuxData => ![GPT_SWAP, GPT_ESP, GPT_MSDATA, GPT_LUKS, GPT_LVM, GPT_BIOS_BOOT, GPT_MSRESERVED].contains(&current.as_str())
                                    && current.len() == 36,
                PType::MsData => matches!(fs, FsKind::Fat16 | FsKind::Fat32) && current == GPT_ESP,
                _ => false,
            }
        }
        TableKind::Msdos => {
            let Ok(current) = u8::from_str_radix(current.trim_start_matches("0x"), 16) else { return false };
            if Ok(current) == u8::from_str_radix(code, 16) {
                return true;
            }
            matches!(fs, FsKind::Fat16 | FsKind::Fat32) && [0x01, 0x04, 0x06, 0x0b, 0x0c, 0x0e, 0xef].contains(&current)
        }
        TableKind::None => true,
    }
}

// ---- tables -------------------------------------------------------------

pub fn wipefs(node: &str) -> Cmd { Cmd::new(&["wipefs", "-a", node]) }

pub fn sfdisk_label(disk: &str, table: TableKind) -> Option<Cmd> {
    let label = match table {
        TableKind::Gpt => "gpt",
        TableKind::Msdos => "dos",
        TableKind::None => return None,
    };
    Some(Cmd::new(&["sfdisk", "--no-reread", "--wipe", "always", disk]).text(format!("label: {label}\n")))
}

/// Start and size in logical sectors.
pub fn sfdisk_append(disk: &str, start: u64, size: u64, type_code: &str) -> Cmd {
    Cmd::new(&["sfdisk", "--no-reread", "--append", disk]).text(format!("start={start}, size={size}, type={type_code}\n"))
}

pub fn sfdisk_delete(disk: &str, number: u32) -> Cmd { Cmd::new(&["sfdisk", "--no-reread", "--delete", disk, &number.to_string()]) }

/// New bounds of entry `number`, in logical sectors (type, name and UUID are kept).
pub fn sfdisk_bounds(disk: &str, number: u32, start: u64, size: u64) -> Cmd {
    Cmd::new(&["sfdisk", "--no-reread", "-N", &number.to_string(), disk]).text(format!("start={start}, size={size}\n"))
}

pub fn sfdisk_get_type(disk: &str, number: u32) -> Cmd { Cmd::new(&["sfdisk", "--part-type", disk, &number.to_string()]) }

pub fn sfdisk_set_type(disk: &str, number: u32, code: &str) -> Cmd {
    Cmd::new(&["sfdisk", "--no-reread", "--part-type", disk, &number.to_string(), code])
}

/// GPT partition name (sfdisk takes it as one argument; parted re-splits words).
pub fn sfdisk_name(disk: &str, number: u32, name: &str) -> Cmd {
    Cmd::new(&["sfdisk", "--no-reread", "--part-label", disk, &number.to_string(), name])
}

pub fn sfdisk_json(disk: &str) -> Cmd { Cmd::new(&["sfdisk", "--json", disk]) }

pub fn parted_flag(disk: &str, number: u32, flag: Flag, on: bool) -> Cmd {
    Cmd::new(&["parted", "-s", disk, "set", &number.to_string(), flag.parted_name(), if on { "on" } else { "off" }])
}

pub fn partprobe(disk: &str) -> Cmd { Cmd::new(&["partprobe", disk]).ok(ANY) }

pub fn udevadm_settle() -> Cmd { Cmd::new(&["udevadm", "settle", "--timeout=30"]).ok(ANY) }

pub fn blkid(node: &str) -> Cmd { Cmd::new(&["blkid", "-p", "-o", "export", node]).ok(OK02) }

// ---- file systems -------------------------------------------------------

/// `mkfs` for `fs` (`None` for Cleared/Unformatted: wipefs only).
/// `whole_device`: the target is a disk without a table.
pub fn mkfs(fs: &FsKind, label: &str, node: &str, whole_device: bool, logical_sector: u64) -> Option<Cmd> {
    let mut argv: Vec<String> = Vec::new();
    let mut push = |items: &[&str]| argv.extend(items.iter().map(|s| s.to_string()));
    let labelled = !label.is_empty();
    match fs {
        FsKind::Ext2 | FsKind::Ext3 | FsKind::Ext4 => {
            push(&[match fs {
                FsKind::Ext2 => "mkfs.ext2",
                FsKind::Ext3 => "mkfs.ext3",
                _ => "mkfs.ext4",
            }, "-F"]);
            if labelled {
                push(&["-L", label]);
            }
        }
        FsKind::Btrfs => {
            push(&["mkfs.btrfs", "-f"]);
            if labelled {
                push(&["-L", label]);
            }
        }
        FsKind::Xfs => {
            push(&["mkfs.xfs", "-f"]);
            if labelled {
                push(&["-L", label]);
            }
        }
        FsKind::Fat16 | FsKind::Fat32 => {
            push(&["mkfs.fat", "-F", if *fs == FsKind::Fat16 { "16" } else { "32" }]);
            if whole_device {
                push(&["-I"]);
            }
            if labelled {
                push(&["-n", label]);
            }
        }
        FsKind::Exfat => {
            push(&["mkfs.exfat"]);
            if labelled {
                push(&["-L", label]);
            }
        }
        FsKind::Ntfs => {
            push(&["mkfs.ntfs", "-Q", "-F"]);
            if labelled {
                push(&["-L", label]);
            }
        }
        FsKind::F2fs => {
            push(&["mkfs.f2fs", "-f"]);
            if labelled {
                push(&["-l", label]);
            }
        }
        FsKind::Swap => {
            push(&["mkswap"]);
            if labelled {
                push(&["-L", label]);
            }
        }
        FsKind::Udf => {
            let blocksize = format!("--blocksize={logical_sector}");
            push(&["mkudffs", "--utf8", "--media-type=hd", &blocksize]);
            if labelled {
                let label = format!("--label={label}");
                push(&[&label]);
            }
        }
        _ => return None,
    }
    argv.push(node.to_string());
    Some(Cmd { argv, input: crate::run::Input::Null, ok: OK0 })
}

pub fn luks_format(node: &str, secret: &[u8]) -> Cmd {
    Cmd::new(&["cryptsetup", "luksFormat", "--type", "luks2", "--batch-mode", "--key-file=-", node]).secret(secret)
}

pub fn luks_open(node: &str, name: &str, secret: &[u8]) -> Cmd {
    Cmd::new(&["cryptsetup", "open", "--type", "luks2", "--key-file=-", node, name]).secret(secret)
}

pub fn luks_close(name: &str) -> Cmd { Cmd::new(&["cryptsetup", "close", name]) }

pub fn e2fsck_force(node: &str) -> Cmd { Cmd::new(&["e2fsck", "-f", "-y", "-v", node]).ok(OK01) }

/// `size`: bytes (rounded down to KiB); `None`: fill. `offline`: show progress.
pub fn resize2fs(node: &str, size: Option<u64>, offline: bool) -> Cmd {
    let mut argv = vec!["resize2fs".to_string()];
    if offline {
        argv.push("-p".into());
    }
    argv.push(node.into());
    if let Some(size) = size {
        argv.push(format!("{}K", size / 1024));
    }
    Cmd { argv, input: crate::run::Input::Null, ok: OK0 }
}

pub fn ntfsresize(node: &str, size: Option<u64>, dry_run: bool) -> Cmd {
    let mut argv: Vec<String> = ["ntfsresize", "--force", "--force"].iter().map(|s| s.to_string()).collect();
    if dry_run {
        argv.push("--no-action".into());
    }
    if let Some(size) = size {
        argv.push("--size".into());
        argv.push(size.to_string());
    }
    argv.push(node.into());
    Cmd { argv, input: crate::run::Input::Null, ok: OK0 }
}

/// Repairs what ntfsfix can and clears the volume's dirty flag when the volume
/// is consistent. ntfsfix and ntfsresize otherwise leave NTFS marked dirty
/// ("run chkdsk"), and the kernel's ntfs3 driver then refuses to mount it.
pub fn ntfsfix_clear(node: &str) -> Cmd { Cmd::new(&["ntfsfix", "-d", node]) }

pub fn btrfs_resize(devid: u64, size: Option<u64>, mount_point: &str) -> Cmd {
    let amount = match size {
        Some(size) => format!("{devid}:{size}"),
        None => format!("{devid}:max"),
    };
    Cmd::new(&["btrfs", "filesystem", "resize", &amount, mount_point])
}

pub fn btrfs_dump_super(node: &str) -> Cmd { Cmd::new(&["btrfs", "inspect-internal", "dump-super", node]) }

pub fn mount(fstype: &str, node: &str, dir: &str) -> Cmd { Cmd::new(&["mount", "-t", fstype, "-o", "nosuid,nodev,noexec", node, dir]) }

pub fn umount(dir: &str) -> Cmd { Cmd::new(&["umount", dir]) }

pub fn xfs_growfs(mount_point: &str) -> Cmd { Cmd::new(&["xfs_growfs", mount_point]) }

pub fn resize_f2fs(node: &str) -> Cmd { Cmd::new(&["resize.f2fs", node]) }

/// Re-create swap keeping its label and UUID; `size` bytes (KiB blocks) or fill.
pub fn mkswap_keep(node: &str, label: &str, uuid: &str, size: Option<u64>) -> Cmd {
    let mut argv = vec!["mkswap".to_string()];
    if !label.is_empty() {
        argv.extend(["-L".to_string(), label.to_string()]);
    }
    if !uuid.is_empty() {
        argv.extend(["-U".to_string(), uuid.to_string()]);
    }
    argv.push(node.into());
    if let Some(size) = size {
        argv.push((size / 1024).to_string());
    }
    Cmd { argv, input: crate::run::Input::Null, ok: OK0 }
}

pub fn pvresize(node: &str, size: Option<u64>) -> Cmd {
    let mut argv: Vec<String> = vec!["pvresize".into(), "--yes".into()];
    if let Some(size) = size {
        argv.extend(["--setphysicalvolumesize".to_string(), format!("{size}b")]);
    }
    argv.push(node.into());
    Cmd { argv, input: crate::run::Input::Null, ok: OK0 }
}

pub fn check(fs: &FsKind, node: &str) -> Option<Cmd> {
    Some(match fs {
        FsKind::Ext2 | FsKind::Ext3 | FsKind::Ext4 => e2fsck_force(node),
        FsKind::Btrfs => Cmd::new(&["btrfs", "check", node]),
        FsKind::Xfs => Cmd::new(&["xfs_repair", "-v", node]),
        FsKind::Fat16 | FsKind::Fat32 => Cmd::new(&["fsck.fat", "-a", "-w", "-v", node]).ok(OK01),
        FsKind::Exfat => Cmd::new(&["fsck.exfat", "-y", node]).ok(OK01),
        FsKind::Ntfs => ntfsfix_clear(node),
        FsKind::F2fs => Cmd::new(&["fsck.f2fs", "-a", "-f", node]),
        _ => return None,
    })
}

pub fn set_label(fs: &FsKind, node: &str, label: &str) -> Option<Cmd> {
    Some(match fs {
        FsKind::Ext2 | FsKind::Ext3 | FsKind::Ext4 => Cmd::new(&["e2label", node, label]),
        FsKind::Btrfs => Cmd::new(&["btrfs", "filesystem", "label", node, label]),
        FsKind::Xfs if label.is_empty() => Cmd::new(&["xfs_admin", "-L", "--", node]),
        FsKind::Xfs => Cmd::new(&["xfs_admin", "-L", label, node]),
        FsKind::Fat16 | FsKind::Fat32 if label.is_empty() => Cmd::new(&["fatlabel", "-r", node]),
        FsKind::Fat16 | FsKind::Fat32 => Cmd::new(&["fatlabel", node, label]),
        FsKind::Exfat => Cmd::new(&["exfatlabel", node, label]),
        FsKind::Ntfs => Cmd::new(&["ntfslabel", "--force", node, label]),
        FsKind::F2fs => Cmd::new(&["f2fslabel", node, label]),
        FsKind::Swap => Cmd::new(&["swaplabel", "-L", label, node]),
        FsKind::Udf => Cmd::new(&["udflabel", node, label]),
        _ => return None,
    })
}

/// `uuid`: a fresh random UUID (swap); `serial`: 8 random hex digits (exFAT).
pub fn new_uuid(fs: &FsKind, node: &str, uuid: &str, serial: &str) -> Option<Cmd> {
    Some(match fs {
        FsKind::Ext2 | FsKind::Ext3 | FsKind::Ext4 => Cmd::new(&["tune2fs", "-U", "random", node]),
        FsKind::Btrfs => Cmd::new(&["btrfstune", "-f", "-u", node]),
        FsKind::Xfs => Cmd::new(&["xfs_admin", "-U", "generate", node]),
        FsKind::Fat16 | FsKind::Fat32 => Cmd::new(&["fatlabel", "-i", "-r", node]),
        FsKind::Exfat => Cmd::new(&["tune.exfat", "-I", &format!("0x{serial}"), node]),
        FsKind::Ntfs => Cmd::new(&["ntfslabel", "--force", "--new-serial", node]),
        FsKind::Swap => Cmd::new(&["swaplabel", "-U", uuid, node]),
        _ => return None,
    })
}

// ---- probing ------------------------------------------------------------

pub fn dumpe2fs(node: &str) -> Cmd { Cmd::new(&["dumpe2fs", "-h", node]) }
pub fn resize2fs_min(node: &str) -> Cmd { Cmd::new(&["resize2fs", "-P", node]) }
pub fn ntfs_info(node: &str) -> Cmd { Cmd::new(&["ntfsresize", "--info", "--force", "--no-action", node]) }
pub fn xfs_db(node: &str) -> Cmd { Cmd::new(&["xfs_db", "-r", "-c", "sb", "-c", "print", node]) }
pub fn fsck_fat_info(node: &str) -> Cmd { Cmd::new(&["fsck.fat", "-n", "-v", node]).ok(OK01) }
pub fn dump_exfat(node: &str) -> Cmd { Cmd::new(&["dump.exfat", node]) }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn types() {
        assert_eq!(type_code(ptype_for(&FsKind::Ext4), TableKind::Gpt, &FsKind::Ext4), Some(GPT_LINUX));
        assert_eq!(type_code(ptype_for(&FsKind::Fat32), TableKind::Msdos, &FsKind::Fat32), Some("c"));
        assert_eq!(type_code(ptype_for(&FsKind::Ntfs), TableKind::Msdos, &FsKind::Ntfs), Some("7"));
        assert_eq!(type_code(PType::Extended, TableKind::Gpt, &FsKind::Ext4), None);
        assert_eq!(type_code(PType::Extended, TableKind::Msdos, &FsKind::Ext4), Some("5"));
        assert_eq!(type_code(ptype_for(&FsKind::Luks), TableKind::Gpt, &FsKind::Luks), Some(GPT_LUKS));
        assert_eq!(type_code(ptype_for(&FsKind::Luks), TableKind::Msdos, &FsKind::Luks), Some("83"));
        // Linux root GUID stays for ext4; becomes Linux data only from a non-Linux type.
        assert!(keep_type(TableKind::Gpt, "4f68bce3-e8cd-4db1-96e7-fbcaf984b709", &FsKind::Ext4));
        assert!(!keep_type(TableKind::Gpt, GPT_SWAP, &FsKind::Ext4));
        assert!(keep_type(TableKind::Gpt, GPT_ESP, &FsKind::Fat32));
        assert!(!keep_type(TableKind::Gpt, GPT_ESP, &FsKind::Ntfs));
        assert!(!keep_type(TableKind::Gpt, GPT_LINUX, &FsKind::Swap));
        assert!(keep_type(TableKind::Msdos, "c", &FsKind::Fat32));
        assert!(keep_type(TableKind::Msdos, "ef", &FsKind::Fat16));
        assert!(!keep_type(TableKind::Msdos, "83", &FsKind::Fat16));
        assert!(!keep_type(TableKind::Msdos, "82", &FsKind::Ext4));
        assert!(keep_type(TableKind::Msdos, "0x83", &FsKind::Ext4));
        assert!(!keep_type(TableKind::Msdos, "junk", &FsKind::Ext4));
    }

    fn line(cmd: Option<Cmd>) -> String { cmd.map(|c| c.display()).unwrap_or_default() }

    #[test]
    fn golden_mkfs() {
        let n = "/dev/sda2";
        let cases: Vec<(FsKind, &str, bool, &str)> = vec![
            (FsKind::Ext2, "Data", false, "mkfs.ext2 -F -L Data /dev/sda2"),
            (FsKind::Ext3, "", false, "mkfs.ext3 -F /dev/sda2"),
            (FsKind::Ext4, "My Data", false, "mkfs.ext4 -F -L 'My Data' /dev/sda2"),
            (FsKind::Btrfs, "b", false, "mkfs.btrfs -f -L b /dev/sda2"),
            (FsKind::Xfs, "x", false, "mkfs.xfs -f -L x /dev/sda2"),
            (FsKind::Fat16, "F", false, "mkfs.fat -F 16 -n F /dev/sda2"),
            (FsKind::Fat32, "EFI", true, "mkfs.fat -F 32 -I -n EFI /dev/sda2"),
            (FsKind::Exfat, "e", false, "mkfs.exfat -L e /dev/sda2"),
            (FsKind::Ntfs, "Win", false, "mkfs.ntfs -Q -F -L Win /dev/sda2"),
            (FsKind::F2fs, "f", false, "mkfs.f2fs -f -l f /dev/sda2"),
            (FsKind::Swap, "sw", false, "mkswap -L sw /dev/sda2"),
            (FsKind::Udf, "u", false, "mkudffs --utf8 --media-type=hd --blocksize=512 --label=u /dev/sda2"),
            (FsKind::Cleared, "", false, ""),
            (FsKind::Unformatted, "", false, ""),
            (FsKind::Luks, "", false, ""),
            (FsKind::LvmPv, "", false, ""),
        ];
        for (fs, label, whole, expected) in cases {
            assert_eq!(line(mkfs(&fs, label, n, whole, 512)), expected, "{fs:?}");
        }
    }

    #[test]
    fn golden_check_label_uuid() {
        let n = "/dev/sdb1";
        let check_cases = [
            (FsKind::Ext4, "e2fsck -f -y -v /dev/sdb1"),
            (FsKind::Btrfs, "btrfs check /dev/sdb1"),
            (FsKind::Xfs, "xfs_repair -v /dev/sdb1"),
            (FsKind::Fat32, "fsck.fat -a -w -v /dev/sdb1"),
            (FsKind::Exfat, "fsck.exfat -y /dev/sdb1"),
            (FsKind::Ntfs, "ntfsfix -d /dev/sdb1"),
            (FsKind::F2fs, "fsck.f2fs -a -f /dev/sdb1"),
            (FsKind::Swap, ""),
            (FsKind::Udf, ""),
        ];
        for (fs, expected) in check_cases {
            assert_eq!(line(check(&fs, n)), expected, "{fs:?}");
        }
        let label_cases = [
            (FsKind::Ext3, "L", "e2label /dev/sdb1 L"),
            (FsKind::Btrfs, "L", "btrfs filesystem label /dev/sdb1 L"),
            (FsKind::Xfs, "L", "xfs_admin -L L /dev/sdb1"),
            (FsKind::Xfs, "", "xfs_admin -L -- /dev/sdb1"),
            (FsKind::Fat16, "L", "fatlabel /dev/sdb1 L"),
            (FsKind::Fat32, "", "fatlabel -r /dev/sdb1"),
            (FsKind::Exfat, "L", "exfatlabel /dev/sdb1 L"),
            (FsKind::Ntfs, "L", "ntfslabel --force /dev/sdb1 L"),
            (FsKind::F2fs, "L", "f2fslabel /dev/sdb1 L"),
            (FsKind::Swap, "L", "swaplabel -L L /dev/sdb1"),
            (FsKind::Udf, "L", "udflabel /dev/sdb1 L"),
            (FsKind::Luks, "L", ""),
        ];
        for (fs, label, expected) in label_cases {
            assert_eq!(line(set_label(&fs, n, label)), expected, "{fs:?}");
        }
        let uuid = "0b1c2d3e-0000-4000-8000-000000000000";
        let uuid_cases = [
            (FsKind::Ext4, "tune2fs -U random /dev/sdb1".to_string()),
            (FsKind::Btrfs, "btrfstune -f -u /dev/sdb1".into()),
            (FsKind::Xfs, "xfs_admin -U generate /dev/sdb1".into()),
            (FsKind::Fat32, "fatlabel -i -r /dev/sdb1".into()),
            (FsKind::Exfat, "tune.exfat -I 0x1234abcd /dev/sdb1".into()),
            (FsKind::Ntfs, "ntfslabel --force --new-serial /dev/sdb1".into()),
            (FsKind::Swap, format!("swaplabel -U {uuid} /dev/sdb1")),
            (FsKind::F2fs, String::new()),
        ];
        for (fs, expected) in uuid_cases {
            assert_eq!(line(new_uuid(&fs, n, uuid, "1234abcd")), expected, "{fs:?}");
        }
    }

    #[test]
    fn golden_tables_and_resize() {
        assert_eq!(sfdisk_label("/dev/sda", TableKind::Gpt).unwrap().display(), "sfdisk --no-reread --wipe always /dev/sda <<< 'label: gpt'");
        assert_eq!(sfdisk_label("/dev/sda", TableKind::Msdos).unwrap().display(), "sfdisk --no-reread --wipe always /dev/sda <<< 'label: dos'");
        assert!(sfdisk_label("/dev/sda", TableKind::None).is_none());
        assert_eq!(sfdisk_append("/dev/sda", 2048, 4096, "83").display(), "sfdisk --no-reread --append /dev/sda <<< 'start=2048, size=4096, type=83'");
        assert_eq!(sfdisk_delete("/dev/sda", 3).display(), "sfdisk --no-reread --delete /dev/sda 3");
        assert_eq!(sfdisk_bounds("/dev/sda", 3, 1, 2).display(), "sfdisk --no-reread -N 3 /dev/sda <<< 'start=1, size=2'");
        assert_eq!(sfdisk_name("/dev/sda", 1, "EFI system").display(), "sfdisk --no-reread --part-label /dev/sda 1 'EFI system'");
        assert_eq!(parted_flag("/dev/sda", 1, Flag::Esp, true).display(), "parted -s /dev/sda set 1 esp on");
        assert_eq!(parted_flag("/dev/sda", 2, Flag::LegacyBoot, false).display(), "parted -s /dev/sda set 2 legacy_boot off");
        assert_eq!(resize2fs("/dev/sda2", Some(10 * 1024 * 1024 + 512), true).display(), "resize2fs -p /dev/sda2 10240K");
        assert_eq!(resize2fs("/dev/sda2", None, false).display(), "resize2fs /dev/sda2");
        assert_eq!(ntfsresize("/dev/sda2", Some(1000), true).display(), "ntfsresize --force --force --no-action --size 1000 /dev/sda2");
        assert_eq!(ntfsresize("/dev/sda2", None, false).display(), "ntfsresize --force --force /dev/sda2");
        assert_eq!(btrfs_resize(1, None, "/run/x").display(), "btrfs filesystem resize 1:max /run/x");
        assert_eq!(btrfs_resize(2, Some(4096), "/run/x").display(), "btrfs filesystem resize 2:4096 /run/x");
        assert_eq!(mkswap_keep("/dev/sda3", "s", "u", Some(8192)).display(), "mkswap -L s -U u /dev/sda3 8");
        assert_eq!(mkswap_keep("/dev/sda3", "", "", None).display(), "mkswap /dev/sda3");
        assert_eq!(pvresize("/dev/sda4", Some(1 << 30)).display(), "pvresize --yes --setphysicalvolumesize 1073741824b /dev/sda4");
        assert_eq!(pvresize("/dev/sda4", None).display(), "pvresize --yes /dev/sda4");
        assert_eq!(luks_format("/dev/sda5", b"pw").display(), "cryptsetup luksFormat --type luks2 --batch-mode --key-file=- /dev/sda5");
    }
}
