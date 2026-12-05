//! Block devices through /dev and /sys/class/block, and whether they are in
//! use (/proc/self/mountinfo, /proc/swaps, holders). The roots are fixed in
//! the shipped binary; only `cfg(test)` code builds others (fake trees with
//! disk-image files standing in for block devices).

use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::path::{Path, PathBuf};

type R<T> = Result<T, String>;

pub struct Roots {
    dev: PathBuf,
    sys: PathBuf,
    proc_: PathBuf,
    run: PathBuf,
    /// Tests: regular files stand in for block device nodes.
    images: bool,
    /// Re-read tables with partprobe/udevadm and check sysfs afterwards (off in tests).
    reread: bool,
}

impl Roots {
    pub fn system() -> Roots {
        Roots { dev: "/dev".into(), sys: "/sys".into(), proc_: "/proc".into(), run: "/run/tessel-disks-helper".into(), images: false, reread: true }
    }

    /// A fake tree under `base` (dev/, sys/class/block/, proc/, run/).
    #[cfg(test)]
    pub fn fake(base: &Path, images: bool) -> Roots {
        Roots { dev: base.join("dev"), sys: base.join("sys"), proc_: base.join("proc"), run: base.join("run/tessel-disks-helper"), images, reread: false }
    }

    pub fn rereads(&self) -> bool { self.reread }

    pub fn run_dir(&self) -> &Path { &self.run }

    pub fn mapper(&self, name: &str) -> PathBuf { self.dev.join("mapper").join(name) }

    fn class_block(&self) -> PathBuf { self.sys.join("class/block") }
}

/// A kernel block device: sysfs directory, `major:minor`, and the /dev node.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub sys: PathBuf,
    pub majmin: String,
    pub node: PathBuf,
}

impl Entry {
    /// The kernel's name for it, as mountinfo and /proc/swaps show it.
    pub fn dev_path(&self) -> String { format!("/dev/{}", self.name) }

    pub fn node_str(&self) -> String { self.node.to_string_lossy().into_owned() }
}

fn valid_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 64 && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// `/dev/<name>` → `<name>`; nothing else is accepted (no "..", no subdirectories).
pub fn name_from_path(path: &str) -> R<String> {
    match path.strip_prefix("/dev/") {
        Some(name) if valid_name(name) => Ok(name.to_string()),
        _ => Err(format!("{path:?} is not a /dev/<name> block device path")),
    }
}

pub fn read_text(path: &Path) -> R<String> {
    std::fs::read_to_string(path).map(|s| s.trim().to_string()).map_err(|e| format!("cannot read {}: {e}", path.display()))
}

pub fn read_u64(path: &Path) -> R<u64> {
    let text = read_text(path)?;
    text.parse().map_err(|_| format!("{}: not a number: {text:?}", path.display()))
}

fn parse_majmin(text: &str) -> Option<(u64, u64)> {
    let (major, minor) = text.split_once(':')?;
    Some((major.parse().ok()?, minor.parse().ok()?))
}

/// The sysfs side of `/sys/class/block/<name>`.
pub fn entry(roots: &Roots, name: &str) -> R<Entry> {
    if !valid_name(name) {
        return Err(format!("invalid block device name {name:?}"));
    }
    let sys = roots.class_block().join(name);
    if !sys.is_dir() {
        return Err(format!("/dev/{name} is not a block device known to the kernel"));
    }
    let majmin = read_text(&sys.join("dev"))?;
    if parse_majmin(&majmin).is_none() {
        return Err(format!("/dev/{name}: invalid device number {majmin:?}"));
    }
    Ok(Entry { name: name.to_string(), sys, majmin, node: roots.dev.join(name) })
}

/// The /dev node exists, is not a symlink, and is the block device sysfs names
/// (a regular image file in tests).
pub fn check_node(roots: &Roots, entry: &Entry) -> R<()> {
    let meta = std::fs::symlink_metadata(&entry.node).map_err(|e| format!("{}: {e}", entry.dev_path()))?;
    let kind = meta.file_type();
    if kind.is_block_device() {
        let (major, minor) = parse_majmin(&entry.majmin).ok_or("invalid device number")?;
        let rdev = meta.rdev();
        if libc::major(rdev) as u64 != major || libc::minor(rdev) as u64 != minor {
            return Err(format!("{} is not the device the kernel calls {}", entry.dev_path(), entry.name));
        }
        return Ok(());
    }
    if roots.images && kind.is_file() {
        return Ok(());
    }
    Err(format!("{} is not a block device", entry.dev_path()))
}

pub fn is_partition(entry: &Entry) -> bool { entry.sys.join("partition").exists() }

/// A whole disk (not a partition) named by `/dev/<name>`, with its node checked.
pub fn disk(roots: &Roots, path: &str) -> R<Entry> {
    let entry = entry(roots, &name_from_path(path)?)?;
    if is_partition(&entry) {
        return Err(format!("{path} is a partition, not a whole disk"));
    }
    check_node(roots, &entry)?;
    Ok(entry)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DiskInfo {
    pub size: u64,
    pub logical_sector: u64,
    pub read_only: bool,
}

pub fn disk_info(entry: &Entry) -> R<DiskInfo> {
    let size = read_u64(&entry.sys.join("size"))?.checked_mul(512).ok_or("device size overflows")?;
    let logical_sector = read_u64(&entry.sys.join("queue/logical_block_size"))?;
    if !matches!(logical_sector, 512 | 1024 | 2048 | 4096) {
        return Err(format!("{}: unsupported logical sector size {logical_sector}", entry.dev_path()));
    }
    let read_only = entry.sys.join("ro").exists() && read_text(&entry.sys.join("ro"))? != "0";
    Ok(DiskInfo { size, logical_sector, read_only })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SysPart {
    pub number: u32,
    pub entry: Entry,
    /// Bytes from the start of the disk.
    pub start: u64,
    pub size: u64,
}

fn sys_part(roots: &Roots, disk: &Entry, name: &str) -> R<Option<SysPart>> {
    let dir = disk.sys.join(name);
    if !dir.join("partition").exists() {
        return Ok(None);
    }
    let number: u32 = read_text(&dir.join("partition"))?.parse().map_err(|_| format!("{name}: invalid partition number"))?;
    if name != format!("{}{number}", disk.name) && name != format!("{}p{number}", disk.name) {
        return Err(format!("unexpected partition name {name} on {}", disk.dev_path()));
    }
    let entry = entry(roots, name)?;
    let start = read_u64(&dir.join("start"))? * 512;
    let size = read_u64(&dir.join("size"))? * 512;
    Ok(Some(SysPart { number, entry, start, size }))
}

/// The kernel's partitions of `disk`, by number.
pub fn partitions(roots: &Roots, disk: &Entry) -> R<Vec<SysPart>> {
    let mut parts = Vec::new();
    let dir = std::fs::read_dir(&disk.sys).map_err(|e| format!("cannot read {}: {e}", disk.sys.display()))?;
    for item in dir {
        let item = item.map_err(|e| e.to_string())?;
        let Some(name) = item.file_name().to_str().map(str::to_string) else { continue };
        if !name.starts_with(&disk.name) || !valid_name(&name) {
            continue;
        }
        if let Some(part) = sys_part(roots, disk, &name)? {
            parts.push(part);
        }
    }
    parts.sort_by_key(|p| p.number);
    if parts.windows(2).any(|w| w[0].number == w[1].number) {
        return Err(format!("{}: duplicate partition numbers", disk.dev_path()));
    }
    Ok(parts)
}

/// Partition `number` of `disk` (`<disk>N` or `<disk>pN`, whose `partition` file says N).
pub fn partition(roots: &Roots, disk: &Entry, number: u32) -> R<SysPart> {
    for name in [format!("{}{number}", disk.name), format!("{}p{number}", disk.name)] {
        if let Some(part) = sys_part(roots, disk, &name)? {
            if part.number == number {
                return Ok(part);
            }
        }
    }
    Err(format!("{} has no partition {number}", disk.dev_path()))
}

// ---- in use -------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mount {
    pub majmin: String,
    pub point: String,
    pub source: String,
}

/// `\040` and friends in mountinfo and /proc/swaps.
fn unescape(field: &str) -> String {
    let bytes = field.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 3 < bytes.len() && bytes[i + 1..i + 4].iter().all(|b| (b'0'..=b'7').contains(b)) {
            out.push(((bytes[i + 1] - b'0') << 6) | ((bytes[i + 2] - b'0') << 3) | (bytes[i + 3] - b'0'));
            i += 4;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Every mount in this mount namespace. Unreadable: refuse (fail closed).
pub fn mounts(roots: &Roots) -> R<Vec<Mount>> {
    let text = std::fs::read_to_string(roots.proc_.join("self/mountinfo")).map_err(|e| format!("cannot read the mount table: {e}"))?;
    let mut mounts = Vec::new();
    for line in text.lines() {
        let Some((left, right)) = line.split_once(" - ") else { continue };
        let left: Vec<&str> = left.split(' ').collect();
        let right: Vec<&str> = right.split(' ').collect();
        if left.len() < 5 || right.len() < 2 {
            return Err("unreadable mount table".into());
        }
        mounts.push(Mount { majmin: left[2].to_string(), point: unescape(left[4]), source: unescape(right[1]) });
    }
    Ok(mounts)
}

/// Active swap areas (file names as /proc/swaps shows them).
pub fn swaps(roots: &Roots) -> R<Vec<String>> {
    let text = std::fs::read_to_string(roots.proc_.join("swaps")).map_err(|e| format!("cannot read the swap table: {e}"))?;
    Ok(text.lines().skip(1).filter_map(|l| l.split_whitespace().next()).map(unescape).collect())
}

/// Whether a /dev path names `entry` (directly, or through a symlink such as /dev/disk/by-uuid/…).
fn refers_to(roots: &Roots, path: &str, entry: &Entry) -> bool {
    if path == entry.dev_path() {
        return true;
    }
    let Some(rest) = path.strip_prefix("/dev/") else { return false };
    let candidate = roots.dev.join(rest);
    match (std::fs::canonicalize(&candidate), std::fs::canonicalize(&entry.node)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

pub fn mount_points(roots: &Roots, entry: &Entry, mounts: &[Mount]) -> Vec<String> {
    mounts.iter().filter(|m| m.majmin == entry.majmin || refers_to(roots, &m.source, entry)).map(|m| m.point.clone()).collect()
}

pub fn holders(entry: &Entry) -> R<Vec<String>> {
    let dir = entry.sys.join("holders");
    let Ok(items) = std::fs::read_dir(&dir) else { return Ok(Vec::new()) };
    let mut names = Vec::new();
    for item in items {
        names.push(item.map_err(|e| e.to_string())?.file_name().to_string_lossy().into_owned());
    }
    names.sort();
    Ok(names)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Use {
    Free,
    /// Mounted at these points (and nothing else).
    Mounted(Vec<String>),
    /// Active swap or held by device-mapper/md (open LUKS, active LVM, RAID).
    Busy(String),
}

pub fn usage(roots: &Roots, entry: &Entry) -> R<Use> {
    let holders = holders(entry)?;
    if !holders.is_empty() {
        return Ok(Use::Busy(format!("{} is in use by {} (open encryption, active LVM or RAID)", entry.dev_path(), holders.join(", "))));
    }
    if swaps(roots)?.iter().any(|s| refers_to(roots, s, entry)) {
        return Ok(Use::Busy(format!("{} is active swap", entry.dev_path())));
    }
    let points = mount_points(roots, entry, &mounts(roots)?);
    Ok(if points.is_empty() { Use::Free } else { Use::Mounted(points) })
}

/// Refuses unless `entry` is not mounted, not swap and has no holders.
pub fn ensure_free(roots: &Roots, entry: &Entry) -> R<()> {
    match usage(roots, entry)? {
        Use::Free => Ok(()),
        Use::Mounted(points) => Err(format!("{} is mounted at {}", entry.dev_path(), points.join(", "))),
        Use::Busy(reason) => Err(reason),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::Tree;

    #[test]
    fn names() {
        assert_eq!(name_from_path("/dev/sda"), Ok("sda".into()));
        assert_eq!(name_from_path("/dev/nvme0n1"), Ok("nvme0n1".into()));
        for bad in ["/dev/../etc/passwd", "/dev/disk/by-id/x", "dev/sda", "/dev/", "/dev/sda ", "/dev/.", "/dev/..", "/sys/sda", "/dev//sda"] {
            assert!(name_from_path(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn disks_and_partitions() {
        let t = Tree::new("sysfs");
        t.disk("sda", "8:0", 64 << 20, 512);
        t.part("sda", "sda1", 1, "8:1", 1 << 20, 8 << 20, true);
        t.part("sda", "sda2", 2, "8:2", 9 << 20, 8 << 20, false);
        t.disk("nvme0n1", "259:0", 64 << 20, 4096);
        t.part("nvme0n1", "nvme0n1p1", 1, "259:1", 1 << 20, 1 << 20, true);
        let r = &t.roots;
        let d = disk(r, "/dev/sda").unwrap();
        assert_eq!(disk_info(&d).unwrap(), DiskInfo { size: 64 << 20, logical_sector: 512, read_only: false });
        let parts = partitions(r, &d).unwrap();
        assert_eq!(parts.iter().map(|p| (p.number, p.start, p.size)).collect::<Vec<_>>(), vec![(1, 1 << 20, 8 << 20), (2, 9 << 20, 8 << 20)]);
        assert_eq!(partition(r, &d, 2).unwrap().entry.name, "sda2");
        assert!(partition(r, &d, 3).is_err());
        let n = disk(r, "/dev/nvme0n1").unwrap();
        assert_eq!(partition(r, &n, 1).unwrap().entry.name, "nvme0n1p1");
        assert_eq!(disk_info(&n).unwrap().logical_sector, 4096);
        // A partition given as a device.
        assert!(disk(r, "/dev/sda1").unwrap_err().contains("partition"));
        // Not in sysfs.
        assert!(disk(r, "/dev/sdz").is_err());
        // In sysfs but no node.
        t.sys_only_disk("sdb", "8:16");
        assert!(disk(r, "/dev/sdb").is_err());
        // A symlink in /dev.
        std::os::unix::fs::symlink(t.base.join("dev/sda"), t.base.join("dev/sdc")).unwrap();
        t.sys_only_disk("sdc", "8:32");
        assert!(disk(r, "/dev/sdc").unwrap_err().contains("not a block device"));
        // A partition whose `partition` file disagrees with its name.
        t.part("sda", "sda3", 4, "8:3", 20 << 20, 1 << 20, false);
        assert!(partitions(r, &d).is_err());
    }

    #[test]
    fn regular_files_refused_without_test_images() {
        let t = Tree::new("noimg");
        t.disk("sda", "8:0", 1 << 20, 512);
        let strict = Roots::fake(&t.base, false);
        assert!(disk(&strict, "/dev/sda").unwrap_err().contains("not a block device"));
        assert!(disk(&t.roots, "/dev/sda").is_ok());
    }

    #[test]
    fn real_block_device_number_must_match() {
        // /dev/null is a character device; a real block device under /dev is
        // not touched (only stat'ed) if one exists.
        let t = Tree::new("rdev");
        t.sys_only_disk("sda", "8:0");
        std::os::unix::fs::symlink("/dev/null", t.base.join("dev/sda")).unwrap();
        assert!(disk(&Roots::fake(&t.base, false), "/dev/sda").is_err());
    }

    #[test]
    fn usage_checks() {
        let t = Tree::new("usage");
        t.disk("sda", "8:0", 64 << 20, 512);
        t.part("sda", "sda1", 1, "8:1", 1 << 20, 8 << 20, true);
        t.part("sda", "sda2", 2, "8:2", 9 << 20, 8 << 20, true);
        t.part("sda", "sda3", 3, "8:3", 17 << 20, 8 << 20, true);
        t.part("sda", "sda4", 4, "8:4", 25 << 20, 8 << 20, true);
        t.part("sda", "sda5", 5, "8:5", 33 << 20, 8 << 20, true);
        let r = &t.roots;
        let d = disk(r, "/dev/sda").unwrap();
        let p = |n| partition(r, &d, n).unwrap().entry;
        // By major:minor.
        t.mount("36 25 8:1 / /mnt/my\\040data rw,relatime shared:1 - ext4 /dev/sda1 rw");
        // btrfs: anonymous device number, matched by source.
        t.mount("37 25 0:52 / /home rw - btrfs /dev/sda2 rw,subvol=/home");
        // By a symlinked source path.
        std::fs::create_dir_all(t.base.join("dev/disk/by-uuid")).unwrap();
        std::os::unix::fs::symlink("../../sda5", t.base.join("dev/disk/by-uuid/1234")).unwrap();
        t.mount("38 25 0:60 / /srv rw - xfs /dev/disk/by-uuid/1234 rw");
        t.swap("/dev/sda3");
        t.holder("sda4", "dm-0");
        assert_eq!(usage(r, &p(1)).unwrap(), Use::Mounted(vec!["/mnt/my data".into()]));
        assert_eq!(usage(r, &p(2)).unwrap(), Use::Mounted(vec!["/home".into()]));
        assert!(matches!(usage(r, &p(3)).unwrap(), Use::Busy(m) if m.contains("swap")));
        assert!(matches!(usage(r, &p(4)).unwrap(), Use::Busy(m) if m.contains("dm-0")));
        assert_eq!(usage(r, &p(5)).unwrap(), Use::Mounted(vec!["/srv".into()]));
        assert_eq!(usage(r, &d).unwrap(), Use::Free);
        assert!(ensure_free(r, &p(1)).is_err());
        assert!(ensure_free(r, &d).is_ok());
        // An unreadable mount table refuses.
        std::fs::remove_file(t.base.join("proc/self/mountinfo")).unwrap();
        assert!(ensure_free(r, &d).is_err());
    }
}
