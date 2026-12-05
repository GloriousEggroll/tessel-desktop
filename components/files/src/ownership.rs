//! Automatic "take ownership" of a mounted Linux file system whose top folder
//! belongs to root (ext4 and friends keep ownership on disk, so a freshly
//! formatted drive mounted by UDisks2 under /run/media/<user>/ is not writable).
//! When a pane enters such a drive, Files asks UDisks2 for
//! Filesystem.TakeOwnership of the top folder only, once per mount and process.
//!
//! The pure parts (mountinfo parsing, the decision whether a mount qualifies,
//! matching a UDisks2 object to a mount point, classifying errors, the record
//! of attempts) are free functions; the system access sits behind
//! [`OwnershipBackend`] so tests can replace it with a fake: [`SystemOwnership`]
//! reads /proc/self/mountinfo, calls access(2) and stat(2), and talks to
//! UDisks2 on the system bus asynchronously.

use gtk::prelude::*;
use gtk::{gio, glib};
use std::cell::RefCell;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// File systems that store owners on disk and that UDisks2 can chown.
pub const OWNED_TYPES: [&str; 6] = ["ext2", "ext3", "ext4", "btrfs", "xfs", "f2fs"];

/// System mount points (and everything below them) are never taken.
const SYSTEM_MOUNTS: [&str; 13] = ["/boot", "/efi", "/usr", "/var", "/etc", "/opt", "/srv", "/root", "/sys", "/proc", "/dev", "/tmp", "/nix"];

const UDISKS: &str = "org.freedesktop.UDisks2";
const FILESYSTEM: &str = "org.freedesktop.UDisks2.Filesystem";
const BLOCK: &str = "org.freedesktop.UDisks2.Block";

/// One line of /proc/self/mountinfo.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MountEntry {
    /// The kernel's mount ID (first field); a new one for every mount, 0 when unknown.
    pub mount_id: u64,
    pub mount_point: PathBuf,
    pub fs_type: String,
    pub source: String,
    pub read_only: bool,
}

impl MountEntry {
    pub fn new(mount_point: impl Into<PathBuf>, fs_type: &str, source: &str, read_only: bool) -> Self {
        Self { mount_id: 0, mount_point: mount_point.into(), fs_type: fs_type.into(), source: source.into(), read_only }
    }

    pub fn with_id(self, mount_id: u64) -> Self {
        Self { mount_id, ..self }
    }
}

/// The UDisks2 file system object mounted at a mount point.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DriveFilesystem {
    pub object_path: String,
    /// The Block's IdLabel (may be empty).
    pub label: String,
}

/// Why TakeOwnership did not happen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OwnershipError {
    /// The authorization prompt was dismissed (or the call was cancelled).
    Cancelled,
    Failed(String),
}

/// What Files needs from the system; replaced by a fake in tests.
pub trait OwnershipBackend {
    /// The current mount table.
    fn mounts(&self) -> Vec<MountEntry>;
    /// `access(path, W_OK) == 0`.
    fn writable(&self, path: &Path) -> bool;
    /// The uid that owns `path`, if it can be stat'ed.
    fn owner_uid(&self, path: &Path) -> Option<u32>;
    /// Whether `path` is a directory (symlinks followed).
    fn is_dir(&self, path: &Path) -> bool;
    /// Whether `mount_point` is where removable media is mounted for a user:
    /// `/run/media/<user>/<name>` or `/media/<user>/<name>`. Only those are
    /// taken; the polkit rule (50-tessel-take-ownership.rules) allows the same
    /// without a password, so anything else would only bring a password prompt.
    fn media_folder(&self, mount_point: &Path) -> bool {
        is_media_folder(mount_point)
    }
    /// The UDisks2 file system mounted at `mount_point`, delivered on the main loop.
    fn find_filesystem(&self, mount_point: &Path, done: Box<dyn FnOnce(Option<DriveFilesystem>)>);
    /// `Filesystem.TakeOwnership({"recursive": recursive})`, delivered on the main loop.
    fn take_ownership(&self, filesystem: &DriveFilesystem, recursive: bool, done: Box<dyn FnOnce(Result<(), OwnershipError>)>);
}

// --------------------------------------------------------------- pure parts

/// Undo the octal escapes of mountinfo fields (`\040` space, `\011` tab,
/// `\012` newline, `\134` backslash).
pub fn unescape_mount_field(field: &str) -> String {
    let bytes = field.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 3 < bytes.len() && bytes[i + 1..i + 4].iter().all(|b| (b'0'..=b'7').contains(b)) {
            let value = (bytes[i + 1] - b'0') as u32 * 64 + (bytes[i + 2] - b'0') as u32 * 8 + (bytes[i + 3] - b'0') as u32;
            if value <= 0xff {
                out.push(value as u8);
                i += 4;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn has_option(options: &str, name: &str) -> bool {
    options.split(',').any(|option| option == name)
}

/// Parse /proc/self/mountinfo: `id parent maj:min root mount-point options
/// [optional fields...] - fstype source super-options`. Malformed lines are skipped.
pub fn parse_mountinfo(text: &str) -> Vec<MountEntry> {
    text.lines().filter_map(|line| {
        let fields: Vec<&str> = line.split(' ').collect();
        if fields.len() < 10 {
            return None;
        }
        let separator = fields.iter().skip(6).position(|f| *f == "-")? + 6;
        let fs_type = fields.get(separator + 1)?;
        let source = fields.get(separator + 2)?;
        let super_options = fields.get(separator + 3).copied().unwrap_or("");
        let read_only = has_option(fields[5], "ro") || has_option(super_options, "ro");
        let mount_id = fields[0].parse().unwrap_or(0);
        Some(MountEntry::new(unescape_mount_field(fields[4]), &unescape_mount_field(fs_type), &unescape_mount_field(source), read_only)
            .with_id(mount_id))
    }).collect()
}

/// The mount that holds `path`: the longest mount point that is an ancestor of
/// (or equal to) `path`; for stacked mounts on one point the last one wins.
pub fn mount_for<'a>(path: &Path, mounts: &'a [MountEntry]) -> Option<&'a MountEntry> {
    let mut best: Option<&MountEntry> = None;
    for entry in mounts {
        if path.starts_with(&entry.mount_point)
            && best.map_or(true, |b| entry.mount_point.components().count() >= b.mount_point.components().count()) {
            best = Some(entry);
        }
    }
    best
}

/// Mount points that belong to the system rather than to a data drive.
pub fn is_system_mount(mount_point: &Path, home: &Path) -> bool {
    mount_point == Path::new("/") || mount_point == Path::new("/home") || home.starts_with(mount_point)
        || SYSTEM_MOUNTS.iter().any(|system| mount_point.starts_with(system))
}

/// A drive that holds an installed system (an `etc` and a `usr` directory at
/// its top) is left alone: its root-owned top folder is meant to stay so.
/// `/run/media/<user>/<name>` or `/media/<user>/<name>`, nothing deeper.
pub fn is_media_folder(mount_point: &Path) -> bool {
    use std::path::Component;
    let parts: Vec<Component> = mount_point.components().collect();
    let normal = |c: &Component| matches!(c, Component::Normal(_));
    match parts.as_slice() {
        [Component::RootDir, Component::Normal(run), Component::Normal(media), user, name] =>
            *run == "run" && *media == "media" && normal(user) && normal(name),
        [Component::RootDir, Component::Normal(media), user, name] => *media == "media" && normal(user) && normal(name),
        _ => false,
    }
}

pub fn looks_like_os_root(mount_point: &Path, is_dir: impl Fn(&Path) -> bool) -> bool {
    is_dir(&mount_point.join("etc")) && is_dir(&mount_point.join("usr"))
}

/// Whether a pane showing `path` should take ownership of its drive, and of
/// which mount: a local Linux file system (OWNED_TYPES), mounted read-write,
/// not a system mount, mounted in a removable-media folder (see
/// [`OwnershipBackend::media_folder`]), outside the home folder, whose top folder is not
/// writable, belongs to root (never to another user) and does not look like
/// an operating system's root. Whether UDisks2 knows the mount is checked later.
pub fn ownership_candidate(path: &Path, home: &Path, mounts: &[MountEntry], system: &dyn OwnershipBackend) -> Option<MountEntry> {
    if path.starts_with(home) {
        return None;
    }
    let mount = mount_for(path, mounts)?;
    if !OWNED_TYPES.contains(&mount.fs_type.as_str()) || mount.read_only || is_system_mount(&mount.mount_point, home)
        || !system.media_folder(&mount.mount_point) {
        return None;
    }
    if system.writable(&mount.mount_point) || system.owner_uid(&mount.mount_point) != Some(0)
        || looks_like_os_root(&mount.mount_point, |p| system.is_dir(p)) {
        return None;
    }
    Some(mount.clone())
}

thread_local! {
    /// Mounts this Files process already tried (or is trying) to take.
    static ATTEMPTED: RefCell<HashSet<(u64, PathBuf, String)>> = RefCell::new(HashSet::new());
}

/// Record an attempt for `mount`; false when this process already made one.
/// Keyed by mount ID, mount point and source, so a remount is a new attempt
/// while moving around, other panes and windows, or a dismissed prompt are not.
pub fn claim_attempt(mount: &MountEntry) -> bool {
    ATTEMPTED.with(|attempted| attempted.borrow_mut().insert((mount.mount_id, mount.mount_point.clone(), mount.source.clone())))
}

fn bytestring(value: &glib::Variant) -> Vec<u8> {
    let mut bytes = value.fixed_array::<u8>().map(<[u8]>::to_vec).unwrap_or_default();
    while bytes.last() == Some(&0) {
        bytes.pop();
    }
    bytes
}

/// Find the Filesystem object mounted at `mount_point` in the reply of
/// ObjectManager.GetManagedObjects (`a{oa{sa{sv}}}`, or that wrapped in a tuple).
pub fn filesystem_for_mount(objects: &glib::Variant, mount_point: &Path) -> Option<DriveFilesystem> {
    use std::os::unix::ffi::OsStrExt;
    let objects = if objects.is_container() && objects.type_().is_tuple() { objects.child_value(0) } else { objects.clone() };
    let wanted = mount_point.as_os_str().as_bytes();
    for entry in objects.iter() {
        let object_path = entry.child_value(0).str().unwrap_or_default().to_string();
        let interfaces = entry.child_value(1);
        let mut found = false;
        let mut label = String::new();
        for interface in interfaces.iter() {
            let name = interface.child_value(0).str().unwrap_or_default().to_string();
            let properties = glib::VariantDict::new(Some(&interface.child_value(1)));
            if name == FILESYSTEM {
                if let Some(points) = properties.lookup_value("MountPoints", None) {
                    found = points.iter().any(|point| bytestring(&point) == wanted);
                }
            } else if name == BLOCK {
                label = properties.lookup_value("IdLabel", None).and_then(|v| v.str().map(str::to_string)).unwrap_or_default();
            }
        }
        if found {
            return Some(DriveFilesystem { object_path, label });
        }
    }
    None
}

/// Sort a failed call: a dismissed polkit prompt or a cancelled call is not an error to show.
pub fn classify_error(remote_name: Option<&str>, cancelled: bool, message: &str) -> OwnershipError {
    if cancelled || remote_name.is_some_and(|name| name.ends_with(".NotAuthorizedDismissed") || name.ends_with(".Cancelled")) {
        OwnershipError::Cancelled
    } else {
        OwnershipError::Failed(message.to_string())
    }
}

fn error_of(mut error: glib::Error) -> OwnershipError {
    let remote = gio::DBusError::remote_error(&error).map(|n| n.to_string());
    gio::DBusError::strip_remote_error(&mut error);
    classify_error(remote.as_deref(), error.matches(gio::IOErrorEnum::Cancelled), error.message())
}

// ---------------------------------------------------------- system backend

/// The real system: /proc/self/mountinfo, access(2), stat(2) and UDisks2 on the system bus.
pub struct SystemOwnership;

impl OwnershipBackend for SystemOwnership {
    fn mounts(&self) -> Vec<MountEntry> {
        std::fs::read_to_string("/proc/self/mountinfo").map(|text| parse_mountinfo(&text)).unwrap_or_default()
    }

    fn writable(&self, path: &Path) -> bool {
        use std::os::unix::ffi::OsStrExt;
        std::ffi::CString::new(path.as_os_str().as_bytes()).is_ok_and(|c| unsafe { libc::access(c.as_ptr(), libc::W_OK) } == 0)
    }

    fn owner_uid(&self, path: &Path) -> Option<u32> {
        use std::os::unix::fs::MetadataExt;
        std::fs::metadata(path).ok().map(|metadata| metadata.uid())
    }

    fn is_dir(&self, path: &Path) -> bool {
        path.is_dir()
    }

    fn find_filesystem(&self, mount_point: &Path, done: Box<dyn FnOnce(Option<DriveFilesystem>)>) {
        let mount_point = mount_point.to_path_buf();
        gio::bus_get(gio::BusType::System, None::<&gio::Cancellable>, move |bus| {
            let Ok(bus) = bus else { return done(None) };
            bus.call(Some(UDISKS), "/org/freedesktop/UDisks2", "org.freedesktop.DBus.ObjectManager", "GetManagedObjects", None,
                     glib::VariantTy::new("(a{oa{sa{sv}}})").ok(), gio::DBusCallFlags::NONE, 10_000, None::<&gio::Cancellable>,
                     move |reply| done(reply.ok().and_then(|reply| filesystem_for_mount(&reply, &mount_point))));
        });
    }

    fn take_ownership(&self, filesystem: &DriveFilesystem, recursive: bool, done: Box<dyn FnOnce(Result<(), OwnershipError>)>) {
        let object_path = filesystem.object_path.clone();
        gio::bus_get(gio::BusType::System, None::<&gio::Cancellable>, move |bus| {
            let bus = match bus {
                Ok(bus) => bus,
                Err(error) => return done(Err(error_of(error))),
            };
            let options = glib::VariantDict::new(None);
            options.insert_value("recursive", &recursive.to_variant());
            let parameters = glib::Variant::tuple_from_iter([options.end()]);
            // Recursive chown of a large drive takes as long as it takes.
            bus.call(Some(UDISKS), &object_path, FILESYSTEM, "TakeOwnership", Some(&parameters), None,
                     gio::DBusCallFlags::ALLOW_INTERACTIVE_AUTHORIZATION, i32::MAX, None::<&gio::Cancellable>,
                     move |reply| done(reply.map(|_| ()).map_err(error_of)));
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MOUNTINFO: &str = "\
22 1 0:21 / / rw,relatime shared:1 - btrfs /dev/nvme0n1p3 rw,seclabel,compress=zstd:1,subvol=/root
23 22 0:21 /home /home rw,relatime shared:2 - btrfs /dev/nvme0n1p3 rw,subvol=/home
24 22 259:2 / /boot rw,relatime shared:3 - ext4 /dev/nvme0n1p2 rw
25 24 259:1 / /boot/efi rw,relatime shared:4 - vfat /dev/nvme0n1p1 rw,fmask=0077
26 22 0:30 / /run/user/1000 rw,nosuid,nodev,relatime shared:5 - tmpfs tmpfs rw,size=1000k,mode=700
40 22 8:17 / /run/media/me/Data rw,nosuid,nodev,relatime shared:60 - ext4 /dev/sdb1 rw,seclabel
41 22 8:33 / /run/media/me/My\\040Drive rw,nosuid,nodev,relatime shared:61 master:7 - xfs /dev/sdc1 rw
42 22 8:49 / /run/media/me/Stick rw,nosuid,nodev,relatime shared:62 - vfat /dev/sdd1 rw,uid=1000,gid=1000
43 22 8:65 / /run/media/me/Backup ro,nosuid,nodev,relatime shared:63 - ext4 /dev/sde1 ro
44 22 8:81 / /mnt/archive rw,relatime shared:64 - btrfs /dev/sdf1 rw,subvol=/
garbage line
";

    fn mounts() -> Vec<MountEntry> {
        parse_mountinfo(MOUNTINFO)
    }

    #[test]
    fn mountinfo_fields_escapes_and_read_only() {
        let mounts = mounts();
        assert_eq!(mounts.len(), 10);
        assert_eq!(mounts[0], MountEntry::new("/", "btrfs", "/dev/nvme0n1p3", false).with_id(22));
        assert_eq!(mounts[5], MountEntry::new("/run/media/me/Data", "ext4", "/dev/sdb1", false).with_id(40));
        // Optional fields (master:7) before the separator are skipped; \040 is a space.
        assert_eq!(mounts[6], MountEntry::new("/run/media/me/My Drive", "xfs", "/dev/sdc1", false).with_id(41));
        assert!(mounts[8].read_only);
        assert_eq!(unescape_mount_field(r"a\011b\134c\012"), "a\tb\\c\n");
        assert_eq!(unescape_mount_field(r"tail\04"), r"tail\04");
    }

    #[test]
    fn super_block_read_only_counts() {
        let mounts = parse_mountinfo("50 22 8:1 / /run/media/me/X rw,relatime - ext4 /dev/sdg1 ro,seclabel\n");
        assert!(mounts[0].read_only);
    }

    #[test]
    fn longest_and_last_mount_wins() {
        let mounts = mounts();
        assert_eq!(mount_for(Path::new("/run/media/me/Data/photos"), &mounts).unwrap().source, "/dev/sdb1");
        assert_eq!(mount_for(Path::new("/boot/efi/EFI"), &mounts).unwrap().fs_type, "vfat");
        assert_eq!(mount_for(Path::new("/run/media/me/Database"), &mounts).unwrap().mount_point, Path::new("/"));
        let stacked = vec![MountEntry::new("/", "btrfs", "a", false), MountEntry::new("/mnt/x", "ext4", "b", false),
                           MountEntry::new("/mnt/x", "xfs", "c", false)];
        assert_eq!(mount_for(Path::new("/mnt/x/y"), &stacked).unwrap().source, "c");
    }

    /// Folder facts for the decision: writable paths, owners (root unless
    /// listed; `None` for paths that cannot be stat'ed) and directories.
    #[derive(Default)]
    struct Probe {
        writable: Vec<PathBuf>,
        owners: Vec<(PathBuf, Option<u32>)>,
        dirs: Vec<PathBuf>,
    }

    impl Probe {
        fn writable(path: &str) -> Self {
            Self { writable: vec![PathBuf::from(path)], ..Self::default() }
        }
    }

    impl OwnershipBackend for Probe {
        fn mounts(&self) -> Vec<MountEntry> {
            Vec::new()
        }
        fn writable(&self, path: &Path) -> bool {
            self.writable.iter().any(|p| p == path)
        }
        fn owner_uid(&self, path: &Path) -> Option<u32> {
            self.owners.iter().find(|(p, _)| p == path).map_or(Some(0), |(_, uid)| *uid)
        }
        fn is_dir(&self, path: &Path) -> bool {
            self.dirs.iter().any(|p| p == path)
        }
        fn find_filesystem(&self, _: &Path, done: Box<dyn FnOnce(Option<DriveFilesystem>)>) {
            done(None)
        }
        fn take_ownership(&self, _: &DriveFilesystem, _: bool, done: Box<dyn FnOnce(Result<(), OwnershipError>)>) {
            done(Err(OwnershipError::Cancelled))
        }
    }

    #[test]
    fn decision_offers_only_unwritable_linux_data_drives() {
        let mounts = mounts();
        let home = Path::new("/home/me");
        let nothing_writable = Probe::default();
        let offer = |path: &str| ownership_candidate(Path::new(path), home, &mounts, &nothing_writable).map(|m| m.mount_point);
        assert_eq!(offer("/run/media/me/Data"), Some(PathBuf::from("/run/media/me/Data")));
        assert_eq!(offer("/run/media/me/Data/a/b"), Some(PathBuf::from("/run/media/me/Data")));
        assert_eq!(offer("/run/media/me/My Drive/x"), Some(PathBuf::from("/run/media/me/My Drive")));
        // Outside /run/media/<user>/ and /media/<user>/ (fstab mounts such as /mnt/...): never.
        assert_eq!(offer("/mnt/archive"), None);
        // vfat (uid= mount), read-only, tmpfs, the root, /home, /boot are never offered.
        assert_eq!(offer("/run/media/me/Stick"), None);
        assert_eq!(offer("/run/media/me/Backup/dir"), None);
        assert_eq!(offer("/run/user/1000"), None);
        assert_eq!(offer("/usr/share"), None);
        assert_eq!(offer("/"), None);
        assert_eq!(offer("/home"), None);
        assert_eq!(offer("/boot"), None);
        // Inside the home folder: never.
        assert_eq!(offer("/home/me/Documents"), None);
        let home_on_drive = Path::new("/run/media/me/Data/me");
        assert_eq!(ownership_candidate(Path::new("/run/media/me/Data/me/x"), home_on_drive, &mounts, &nothing_writable), None);
        // A writable top folder: nothing to fix. Only the mount root's access counts.
        let data_writable = Probe::writable("/run/media/me/Data");
        assert_eq!(ownership_candidate(Path::new("/run/media/me/Data/sub"), home, &mounts, &data_writable), None);
        let only_sub_writable = Probe::writable("/run/media/me/Data/sub");
        assert!(ownership_candidate(Path::new("/run/media/me/Data/sub"), home, &mounts, &only_sub_writable).is_some());
    }

    #[test]
    fn only_a_root_owned_top_folder_is_taken() {
        let mounts = mounts();
        let home = Path::new("/home/me");
        let owned_by = |uid: Option<u32>| Probe { owners: vec![(PathBuf::from("/run/media/me/Data"), uid)], ..Probe::default() };
        let take = |probe: &Probe| ownership_candidate(Path::new("/run/media/me/Data/a"), home, &mounts, probe).map(|m| m.source);
        assert_eq!(take(&owned_by(Some(0))), Some("/dev/sdb1".to_string()));
        // Another user's drive, or one that cannot be stat'ed: never.
        assert_eq!(take(&owned_by(Some(1000))), None);
        assert_eq!(take(&owned_by(Some(1001))), None);
        assert_eq!(take(&owned_by(None)), None);
        // Only the mount root's owner counts.
        let sub_owned = Probe { owners: vec![(PathBuf::from("/run/media/me/Data/a"), Some(1000))], ..Probe::default() };
        assert!(take(&sub_owned).is_some());
    }

    #[test]
    fn an_operating_system_root_is_left_alone() {
        let mounts = mounts();
        let home = Path::new("/home/me");
        let dirs = |names: &[&str]| Probe { dirs: names.iter().map(|n| Path::new("/run/media/me/Data").join(n)).collect(), ..Probe::default() };
        let take = |probe: &Probe| ownership_candidate(Path::new("/run/media/me/Data"), home, &mounts, probe).is_some();
        assert!(!take(&dirs(&["etc", "usr"])));
        assert!(!take(&dirs(&["etc", "usr", "home", "var"])));
        // One of the two is not enough (a data drive may have an "etc" folder).
        assert!(take(&dirs(&["etc"])));
        assert!(take(&dirs(&["usr"])));
        assert!(take(&dirs(&["Etc", "Usr", "photos"])));
        // Deeper folders do not count.
        let nested = Probe { dirs: vec![PathBuf::from("/run/media/me/Data/backup/etc"), PathBuf::from("/run/media/me/Data/backup/usr")],
                             ..Probe::default() };
        assert!(take(&nested));
        assert!(looks_like_os_root(Path::new("/mnt/x"), |p| p.ends_with("etc") || p.ends_with("usr")));
        assert!(!looks_like_os_root(Path::new("/mnt/x"), |p| p.ends_with("etc")));
    }

    #[test]
    fn one_attempt_per_mount() {
        let data = MountEntry::new("/run/media/me/UnitData", "ext4", "/dev/sdx1", false).with_id(70);
        assert!(claim_attempt(&data));
        assert!(!claim_attempt(&data));
        assert!(!claim_attempt(&data.clone()));
        // Mounted again (new mount ID), or another drive on the same point: a new attempt.
        assert!(claim_attempt(&data.clone().with_id(71)));
        assert!(!claim_attempt(&data.clone().with_id(71)));
        assert!(claim_attempt(&MountEntry::new("/run/media/me/UnitData", "ext4", "/dev/sdy1", false).with_id(70)));
        assert!(claim_attempt(&MountEntry::new("/run/media/me/UnitOther", "ext4", "/dev/sdx1", false).with_id(70)));
    }

    #[test]
    fn media_folders() {
        for yes in ["/run/media/me/Data", "/run/media/me/My Drive", "/media/me/Stick"] {
            assert!(is_media_folder(Path::new(yes)), "{yes}");
        }
        for no in ["/run/media/me", "/run/media/me/a/b", "/run/media", "/media/me", "/media/me/a/b", "/mnt/archive",
                   "/run/media/me/../x", "/run/media/./x", "/", "/home/me/media/me/x", "run/media/me/x"] {
            assert!(!is_media_folder(Path::new(no)), "{no}");
        }
    }

    #[test]
    fn system_mounts() {
        let home = Path::new("/home/me");
        for system in ["/", "/home", "/boot", "/boot/efi", "/var/lib/x", "/usr", "/tmp", "/home/me"] {
            assert!(is_system_mount(Path::new(system), home), "{system}");
        }
        for data in ["/run/media/me/Data", "/mnt/archive", "/data", "/home/me/mnt"] {
            assert!(!is_system_mount(Path::new(data), home), "{data}");
        }
    }

    fn managed_objects() -> glib::Variant {
        let text = "({objectpath '/org/freedesktop/UDisks2/block_devices/sdb1': {'org.freedesktop.UDisks2.Block': {'IdLabel': <'Data'>, 'IdType': <'ext4'>}, \
            'org.freedesktop.UDisks2.Filesystem': {'MountPoints': <[b'/run/media/me/Data']>}}, \
            '/org/freedesktop/UDisks2/block_devices/sdc1': {'org.freedesktop.UDisks2.Filesystem': {'MountPoints': <[b'/srv/x', b'/run/media/me/My Drive']>}, \
            'org.freedesktop.UDisks2.Block': {'IdLabel': <''>}}, \
            '/org/freedesktop/UDisks2/block_devices/sdd': {'org.freedesktop.UDisks2.Block': {'IdLabel': <'Whole'>}}, \
            '/org/freedesktop/UDisks2/drives/X': {'org.freedesktop.UDisks2.Drive': {'Model': <'X'>}}},)";
        glib::Variant::parse(Some(glib::VariantTy::new("(a{oa{sa{sv}}})").unwrap()), text).unwrap()
    }

    #[test]
    fn udisks_object_matching() {
        let objects = managed_objects();
        assert_eq!(filesystem_for_mount(&objects, Path::new("/run/media/me/Data")),
                   Some(DriveFilesystem { object_path: "/org/freedesktop/UDisks2/block_devices/sdb1".into(), label: "Data".into() }));
        let drive = filesystem_for_mount(&objects.child_value(0), Path::new("/run/media/me/My Drive")).unwrap();
        assert_eq!(drive.object_path, "/org/freedesktop/UDisks2/block_devices/sdc1");
        assert_eq!(drive.label, "");
        assert_eq!(filesystem_for_mount(&objects, Path::new("/run/media/me/Dat")), None);
        assert_eq!(filesystem_for_mount(&objects, Path::new("/run/media/me/Other")), None);
    }

    #[test]
    fn dismissed_authorization_is_not_an_error() {
        assert_eq!(classify_error(Some("org.freedesktop.UDisks2.Error.NotAuthorizedDismissed"), false, "x"), OwnershipError::Cancelled);
        assert_eq!(classify_error(None, true, "x"), OwnershipError::Cancelled);
        assert_eq!(classify_error(Some("org.freedesktop.UDisks2.Error.NotAuthorizedCanObtain"), false, "Not authorized"),
                   OwnershipError::Failed("Not authorized".into()));
        assert_eq!(classify_error(Some("org.freedesktop.UDisks2.Error.Failed"), false, "Error changing ownership"),
                   OwnershipError::Failed("Error changing ownership".into()));
    }
}
