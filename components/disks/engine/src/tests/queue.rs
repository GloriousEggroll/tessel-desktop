use super::*;
use crate::model::{Encryption, Flag};
use crate::ops::*;
use crate::steps::PartKind;

fn settings(kind: PartKind, fs: FsKind) -> NewPartition {
    NewPartition { kind, fs, label: String::new(), name: String::new(), passphrase: None }
}

fn create(device: &str, start_mib: u64, size_mib: u64, kind: PartKind, fs: FsKind) -> Operation {
    Operation::Create { device: device.into(), start: m(start_mib), size: m(size_mib), settings: settings(kind, fs) }
}

fn queue() -> Queue { Queue::new(vec![sda(), sdb()]) }

fn sim<'a>(q: &'a Queue, id: u64) -> &'a Partition { q.simulated().iter().find_map(|d| d.find(id)).expect("partition") }

fn dev<'a>(q: &'a Queue, path: &str) -> &'a Device { q.simulated().iter().find(|d| d.path == path).unwrap() }

fn mount(q: Vec<Device>, id: u64) -> Vec<Device> {
    let mut q = q;
    for d in &mut q {
        for p in &mut d.partitions {
            if p.id == id {
                p.mount_points.push("/mnt".into());
            }
            for c in &mut p.children {
                if c.id == id {
                    c.mount_points.push("/mnt".into());
                }
            }
        }
    }
    q
}

// ---- Create ----

#[test]
fn create_on_gpt() {
    let mut q = queue();
    let mut s = settings(PartKind::Primary, FsKind::Ext4);
    s.label = "Data".into();
    s.name = "data".into();
    let id = q.push(Operation::Create { device: "/dev/sda".into(), start: m(4609), size: m(1024), settings: s }, &all_tools()).unwrap();
    assert_eq!(id, Some(14), "above the largest scanned id");
    let p = sim(&q, 14);
    assert_eq!((p.role, p.number, p.path.as_deref(), p.start, p.size), (Role::Primary, Some(3), None, m(4609), m(1024)));
    assert_eq!((p.fs.clone(), p.label.as_str(), p.name.as_str(), p.uuid.as_str(), p.used), (FsKind::Ext4, "Data", "data", "", Some(0)));
    assert_eq!(dev(&q, "/dev/sda").partitions.iter().map(|p| p.id).collect::<Vec<_>>(), [1, 2, 14]);
    assert_eq!(q.original()[0], sda(), "the scan is untouched");
    assert_eq!(q.operations().len(), 1);

    // Free space before the first partition: sorted in front, next free number.
    let mut d = sda();
    d.partitions.remove(0);
    let mut q = Queue::new(vec![d]);
    q.push(create("/dev/sda", 1, 100, PartKind::Primary, FsKind::Unformatted), &all_tools()).unwrap();
    let d = &q.simulated()[0];
    assert_eq!(d.partitions[0].number, Some(1));
    assert_eq!(d.partitions[0].used, None);
    assert_eq!(d.partitions[1].number, Some(2));
}

#[test]
fn gpt_takes_lowest_free_number() {
    let d = device("/dev/sda", TableKind::Gpt, 10 * GIB, vec![part(1, 1, 1, 100, FsKind::Ext4), part(2, 3, 200, 100, FsKind::Ext4)]);
    let mut q = Queue::new(vec![d]);
    let id = q.push(create("/dev/sda", 400, 100, PartKind::Primary, FsKind::Exfat), &all_tools()).unwrap().unwrap();
    assert_eq!(sim(&q, id).number, Some(2));
    let id = q.push(create("/dev/sda", 600, 100, PartKind::Primary, FsKind::Unformatted), &all_tools()).unwrap().unwrap();
    assert_eq!(sim(&q, id).number, Some(4));
}

#[test]
fn create_placement_refusals() {
    let mut q = queue();
    let t = all_tools();
    assert_eq!(q.push(create("/dev/sda", 4000, 1024, PartKind::Primary, FsKind::Ext4), &t), Err(Refusal::Overlaps));
    assert_eq!(q.push(create("/dev/sda", 0, 100, PartKind::Primary, FsKind::Ext4), &t), Err(Refusal::OutsideDevice));
    // GPT: the last 33 sectors are the backup table.
    assert_eq!(q.push(create("/dev/sda", 9216, 1024, PartKind::Primary, FsKind::Ext4), &t), Err(Refusal::OutsideDevice));
    assert!(q.push(create("/dev/sda", 9216, 1023, PartKind::Primary, FsKind::Ext4), &t).is_ok());
    assert!(matches!(q.push(Operation::Create { device: "/dev/sda".into(), start: m(5000) + 512, size: m(10), settings: settings(PartKind::Primary, FsKind::Ext4) }, &t), Err(Refusal::Other(_))));
    assert!(matches!(q.push(Operation::Create { device: "/dev/sda".into(), start: m(5000), size: m(10) + 4096, settings: settings(PartKind::Primary, FsKind::Ext4) }, &t), Err(Refusal::Other(_))));
    assert!(matches!(q.push(create("/dev/sda", 5000, 0, PartKind::Primary, FsKind::Ext4), &t), Err(Refusal::Other(_))));
    assert_eq!(q.push(create("/dev/sda", 5000, 100, PartKind::Extended, FsKind::Ext4), &t), Err(Refusal::Unsupported));
    assert_eq!(q.push(create("/dev/sda", 5000, 100, PartKind::Logical, FsKind::Ext4), &t), Err(Refusal::Unsupported));
    assert_eq!(q.push(create("/dev/nope", 5000, 100, PartKind::Primary, FsKind::Ext4), &t), Err(Refusal::NoSuchPartition));
    let nt = device("/dev/sdc", TableKind::None, GIB, vec![]);
    let mut q = Queue::new(vec![nt]);
    assert!(matches!(q.push(create("/dev/sdc", 1, 100, PartKind::Primary, FsKind::Ext4), &t), Err(Refusal::Other(_))));
    assert_eq!(q.operations().len(), 0);
}

#[test]
fn create_file_system_refusals() {
    let mut q = queue();
    let t = all_tools();
    assert_eq!(q.push(create("/dev/sda", 5000, 100, PartKind::Primary, FsKind::Btrfs), &t), Err(Refusal::TooSmall { minimum: m(256) }));
    assert_eq!(q.push(create("/dev/sda", 5000, 5000, PartKind::Primary, FsKind::Fat16), &t), Err(Refusal::TooLarge { maximum: 4 * GIB }));
    assert_eq!(q.push(create("/dev/sda", 5000, 100, PartKind::Primary, FsKind::Luks), &t), Err(Refusal::Unsupported));
    assert_eq!(q.push(create("/dev/sda", 5000, 100, PartKind::Primary, FsKind::LvmPv), &t), Err(Refusal::Unsupported));
    assert_eq!(q.push(create("/dev/sda", 5000, 100, PartKind::Primary, FsKind::Unknown("zfs".into())), &t), Err(Refusal::Unsupported));
    assert_eq!(q.push(create("/dev/sda", 5000, 100, PartKind::Primary, FsKind::Unallocated), &t), Err(Refusal::Unsupported));
    // Missing mkfs or parted.
    assert_eq!(q.push(create("/dev/sda", 5000, 100, PartKind::Primary, FsKind::Ext4), &Tools::with(&["parted"])), Err(Refusal::Unsupported));
    assert_eq!(q.push(create("/dev/sda", 5000, 100, PartKind::Primary, FsKind::Ext4), &Tools::with(&["mkfs.ext4"])), Err(Refusal::Unsupported));
    let mut s = settings(PartKind::Primary, FsKind::Fat32);
    s.label = "TWELVE CHARS".into();
    assert_eq!(q.push(Operation::Create { device: "/dev/sda".into(), start: m(5000), size: m(100), settings: s }, &t), Err(Refusal::LabelTooLong { maximum: 11 }));
    let mut s = settings(PartKind::Primary, FsKind::Unformatted);
    s.label = "x".into();
    assert_eq!(q.push(Operation::Create { device: "/dev/sda".into(), start: m(5000), size: m(100), settings: s }, &t), Err(Refusal::LabelTooLong { maximum: 0 }));
    let mut s = settings(PartKind::Primary, FsKind::Ext4);
    s.name = "n".repeat(37);
    assert_eq!(q.push(Operation::Create { device: "/dev/sda".into(), start: m(5000), size: m(100), settings: s.clone() }, &t), Err(Refusal::LabelTooLong { maximum: 36 }));
    s.name = "n".repeat(36);
    assert!(q.push(Operation::Create { device: "/dev/sda".into(), start: m(5000), size: m(100), settings: s }, &t).is_ok());
    // MS-DOS has no names.
    let mut s = settings(PartKind::Primary, FsKind::Ext4);
    s.name = "n".into();
    assert_eq!(q.push(Operation::Create { device: "/dev/sdb".into(), start: m(7000), size: m(100), settings: s }, &t), Err(Refusal::Unsupported));
}

#[test]
fn create_encrypted() {
    let mut q = queue();
    let t = all_tools();
    let mut s = settings(PartKind::Primary, FsKind::Ext4);
    s.label = "Secret".into();
    s.passphrase = Some("correct horse".into());
    let op = |s: NewPartition, size: u64| Operation::Create { device: "/dev/sda".into(), start: m(5000), size: m(size), settings: s };
    assert_eq!(q.push(op(s.clone(), 16), &t), Err(Refusal::TooSmall { minimum: m(24) }), "ext4 minimum + LUKS2 header");
    let no_cryptsetup: Vec<&str> = KNOWN_TOOLS.iter().copied().filter(|n| *n != "cryptsetup").collect();
    assert_eq!(q.push(op(s.clone(), 100), &Tools::with(&no_cryptsetup)), Err(Refusal::Unsupported));
    let mut cleared = s.clone();
    cleared.fs = FsKind::Cleared;
    assert_eq!(q.push(op(cleared, 100), &t), Err(Refusal::Unsupported));
    let mut empty = s.clone();
    empty.passphrase = Some(String::new());
    assert!(matches!(q.push(op(empty, 100), &t), Err(Refusal::Other(_))));
    let id = q.push(op(s, 100), &t).unwrap().unwrap();
    let p = sim(&q, id);
    assert_eq!(p.fs, FsKind::Luks);
    assert_eq!(p.label, "");
    let e = p.encryption.as_ref().unwrap();
    assert!(!e.open);
    assert_eq!((e.inner_fs.clone(), e.inner_label.as_str()), (Some(FsKind::Ext4), "Secret"));
}

#[test]
fn msdos_primary_and_extended_limits() {
    let mut q = queue();
    let t = all_tools();
    // A primary overlapping the extended partition.
    assert_eq!(q.push(create("/dev/sdb", 6000, 500, PartKind::Primary, FsKind::Ext4), &t), Err(Refusal::Overlaps));
    assert_eq!(q.push(create("/dev/sdb", 7000, 100, PartKind::Extended, FsKind::Unformatted), &t), Err(Refusal::TableFull));
    let a = q.push(create("/dev/sdb", 7000, 100, PartKind::Primary, FsKind::Ext4), &t).unwrap().unwrap();
    let b = q.push(create("/dev/sdb", 7200, 100, PartKind::Primary, FsKind::Ext4), &t).unwrap().unwrap();
    assert_eq!((sim(&q, a).number, sim(&q, b).number), (Some(3), Some(4)));
    assert_eq!(q.push(create("/dev/sdb", 7400, 100, PartKind::Primary, FsKind::Ext4), &t), Err(Refusal::TableFull));
    // Freed slot 1 is reused first.
    q.push(Operation::Delete { id: 10 }, &t).unwrap();
    let c = q.push(create("/dev/sdb", 7400, 100, PartKind::Primary, FsKind::Ext4), &t).unwrap().unwrap();
    assert_eq!(sim(&q, c).number, Some(1));
}

#[test]
fn msdos_new_extended_and_logicals() {
    let mut q = Queue::new(vec![device("/dev/sdc", TableKind::Msdos, 10 * GIB, vec![part(1, 1, 1, 100, FsKind::Ext4)])]);
    let t = all_tools();
    assert_eq!(q.push(create("/dev/sdc", 200, 100, PartKind::Logical, FsKind::Ext4), &t), Err(Refusal::TableFull), "no extended partition");
    let mut s = settings(PartKind::Extended, FsKind::Unformatted);
    s.passphrase = Some("x".into());
    assert_eq!(q.push(Operation::Create { device: "/dev/sdc".into(), start: m(101), size: m(1000), settings: s }, &t), Err(Refusal::Unsupported));
    let e = q.push(create("/dev/sdc", 101, 1000, PartKind::Extended, FsKind::Ext4), &t).unwrap().unwrap();
    let ext = sim(&q, e);
    assert_eq!((ext.role, ext.number, ext.fs.clone(), ext.used), (Role::Extended, Some(2), FsKind::Unformatted, None));
    // The first logical needs 1 MiB for its EBR.
    assert_eq!(q.push(create("/dev/sdc", 101, 100, PartKind::Logical, FsKind::Ext4), &t), Err(Refusal::Overlaps));
    let l1 = q.push(create("/dev/sdc", 102, 100, PartKind::Logical, FsKind::Ext4), &t).unwrap().unwrap();
    assert_eq!(sim(&q, l1).number, Some(5));
    // Right behind it: no room for the EBR.
    assert_eq!(q.push(create("/dev/sdc", 202, 100, PartKind::Logical, FsKind::Ext4), &t), Err(Refusal::Overlaps));
    let l2 = q.push(create("/dev/sdc", 203, 100, PartKind::Logical, FsKind::Ext4), &t).unwrap().unwrap();
    assert_eq!(sim(&q, l2).number, Some(6));
    // Ends where the extended one ends: fine; past it: a logical outside the extended one.
    assert_eq!(q.push(create("/dev/sdc", 1000, 102, PartKind::Logical, FsKind::Ext4), &t), Err(Refusal::TableFull));
    assert_eq!(q.push(create("/dev/sdc", 1200, 100, PartKind::Logical, FsKind::Ext4), &t), Err(Refusal::TableFull));
    let l3 = q.push(create("/dev/sdc", 1001, 100, PartKind::Logical, FsKind::Ext4), &t).unwrap().unwrap();
    assert_eq!(sim(&q, l3).number, Some(7));
    // A primary inside the extended one overlaps it.
    assert_eq!(q.push(create("/dev/sdc", 500, 100, PartKind::Primary, FsKind::Ext4), &t), Err(Refusal::Overlaps));
    assert_eq!(dev(&q, "/dev/sdc").partitions.len(), 2);
}

#[test]
fn logical_inserted_before_others_renumbers_them() {
    let mut q = queue();
    let id = q.push(create("/dev/sdb", 2100, 500, PartKind::Logical, FsKind::Ext4), &all_tools()).unwrap().unwrap();
    let ext = &dev(&q, "/dev/sdb").partitions[1];
    let numbers: Vec<(u64, Option<u32>, Option<&str>)> = ext.children.iter().map(|c| (c.id, c.number, c.path.as_deref())).collect();
    assert_eq!(numbers, [(12, Some(5), Some("/dev/sdb5")), (id, Some(6), None), (13, Some(7), Some("/dev/sdb7"))]);
    // Touching the next logical's EBR.
    let mut q = queue();
    assert_eq!(q.push(create("/dev/sdb", 2100, 900, PartKind::Logical, FsKind::Ext4), &all_tools()), Err(Refusal::Overlaps));
    assert!(q.push(create("/dev/sdb", 2100, 899, PartKind::Logical, FsKind::Ext4), &all_tools()).is_ok());
}

#[test]
fn read_only_refuses_everything() {
    let mut a = sda();
    a.read_only = true;
    let mut q = Queue::new(vec![a, sdb()]);
    let t = all_tools();
    let ops = [
        Operation::CreateTable { device: "/dev/sda".into(), table: TableKind::Gpt },
        create("/dev/sda", 5000, 100, PartKind::Primary, FsKind::Ext4),
        Operation::Delete { id: 2 },
        Operation::ResizeMove { id: 2, start: m(513), size: m(5000) },
        Operation::Paste { source: 10, device: "/dev/sda".into(), start: m(5000), size: m(1024), new_uuid: false },
        Operation::Format { id: 2, fs: FsKind::Xfs },
        Operation::Label { id: 2, label: "x".into() },
        Operation::Name { id: 2, name: "x".into() },
        Operation::NewUuid { id: 2 },
        Operation::Flags { id: 2, flags: vec![Flag::Boot] },
        Operation::Check { id: 2 },
    ];
    for op in ops {
        assert_eq!(q.push(op.clone(), &t), Err(Refusal::ReadOnly), "{op:?}");
    }
    // Reading from it is fine: paste a partition of the read-only disk elsewhere.
    assert!(q.push(Operation::Paste { source: 1, device: "/dev/sdb".into(), start: m(7000), size: m(512), new_uuid: false }, &t).is_ok());
}

#[test]
fn no_such_partition() {
    let mut q = queue();
    let t = all_tools();
    for op in [
        Operation::Delete { id: 99 },
        Operation::ResizeMove { id: 99, start: 0, size: 1 },
        Operation::Format { id: 99, fs: FsKind::Ext4 },
        Operation::Label { id: 99, label: String::new() },
        Operation::Name { id: 99, name: String::new() },
        Operation::NewUuid { id: 99 },
        Operation::Flags { id: 99, flags: vec![] },
        Operation::Check { id: 99 },
        Operation::Paste { source: 99, device: "/dev/sda".into(), start: m(5000), size: m(10), new_uuid: false },
        Operation::Paste { source: 1, device: "/dev/sdz".into(), start: m(5000), size: m(10), new_uuid: false },
        Operation::CreateTable { device: "/dev/sdz".into(), table: TableKind::Gpt },
        Operation::Delete { id: 0 },
    ] {
        assert_eq!(q.push(op.clone(), &t), Err(Refusal::NoSuchPartition), "{op:?}");
    }
}

// ---- Create table, delete ----

#[test]
fn create_table() {
    let t = all_tools();
    let mut q = Queue::new(vec![mount(vec![sda()], 1)].concat());
    assert_eq!(q.push(Operation::CreateTable { device: "/dev/sda".into(), table: TableKind::Msdos }, &t), Err(Refusal::Busy));
    let mut q = Queue::new(vec![sdb()]);
    // A busy logical makes the whole device busy.
    let mut q2 = Queue::new(mount(vec![sdb()], 13));
    assert_eq!(q2.push(Operation::CreateTable { device: "/dev/sdb".into(), table: TableKind::Gpt }, &t), Err(Refusal::Busy));
    assert_eq!(q.push(Operation::CreateTable { device: "/dev/sdb".into(), table: TableKind::None }, &t), Err(Refusal::Unsupported));
    assert_eq!(q.push(Operation::CreateTable { device: "/dev/sdb".into(), table: TableKind::Gpt }, &Tools::default()), Err(Refusal::Unsupported));
    q.push(Operation::CreateTable { device: "/dev/sdb".into(), table: TableKind::Gpt }, &t).unwrap();
    let d = &q.simulated()[0];
    assert_eq!((d.table, d.partitions.len()), (TableKind::Gpt, 0));
    // Old ids are gone; a new partition gets number 1 and an id above every scanned one.
    assert_eq!(q.push(Operation::Delete { id: 10 }, &t), Err(Refusal::NoSuchPartition));
    let id = q.push(create("/dev/sdb", 1, 100, PartKind::Primary, FsKind::Ext4), &t).unwrap().unwrap();
    assert_eq!(id, 14);
    assert_eq!(sim(&q, id).number, Some(1));

    // A whole-disk file system can be replaced by a table.
    let mut w = part(1, 1, 0, 1024, FsKind::Ext4);
    w.role = Role::WholeDisk;
    w.number = None;
    let mut q = Queue::new(vec![device("/dev/sdc", TableKind::None, GIB, vec![w])]);
    q.push(Operation::CreateTable { device: "/dev/sdc".into(), table: TableKind::Msdos }, &t).unwrap();
    assert!(q.simulated()[0].partitions.is_empty());
}

#[test]
fn delete() {
    let t = all_tools();
    let mut q = queue();
    assert!(matches!(q.push(Operation::Delete { id: 11 }, &t), Err(Refusal::Other(_))), "extended with logicals");
    assert_eq!(q.push(Operation::Delete { id: 2 }, &Tools::default()), Err(Refusal::Unsupported));
    q.push(Operation::Delete { id: 2 }, &t).unwrap();
    assert!(dev(&q, "/dev/sda").find(2).is_none());
    // Deleting the first logical renumbers the next one.
    q.push(Operation::Delete { id: 12 }, &t).unwrap();
    let l = sim(&q, 13);
    assert_eq!((l.number, l.path.as_deref()), (Some(5), Some("/dev/sdb5")));
    q.push(Operation::Delete { id: 13 }, &t).unwrap();
    q.push(Operation::Delete { id: 11 }, &t).unwrap();
    assert_eq!(dev(&q, "/dev/sdb").partitions.len(), 1);

    let mut q = Queue::new(mount(vec![sda(), sdb()], 2));
    assert_eq!(q.push(Operation::Delete { id: 2 }, &t), Err(Refusal::Busy));
    let mut q = Queue::new(mount(vec![sdb()], 12));
    assert_eq!(q.push(Operation::Delete { id: 12 }, &t), Err(Refusal::Busy));
    let mut d = sda();
    d.partitions[0].swap_active = true;
    let mut q = Queue::new(vec![d]);
    assert_eq!(q.push(Operation::Delete { id: 1 }, &t), Err(Refusal::Busy));

    let mut w = part(1, 1, 0, 1024, FsKind::Ext4);
    w.role = Role::WholeDisk;
    w.number = None;
    let mut q = Queue::new(vec![device("/dev/sdc", TableKind::None, GIB, vec![w])]);
    assert_eq!(q.push(Operation::Delete { id: 1 }, &t), Err(Refusal::Unsupported));
}

// ---- Resize / move ----

#[test]
fn shrink_checks_usage() {
    let t = all_tools();
    let mut q = queue();
    // 1 GiB used + 5 %: 1075.2 MiB, rounded up.
    assert_eq!(q.push(Operation::ResizeMove { id: 2, start: m(513), size: m(1070) }, &t), Err(Refusal::TooSmall { minimum: m(1076) }));
    q.push(Operation::ResizeMove { id: 2, start: m(513), size: m(2048) }, &t).unwrap();
    let p = sim(&q, 2);
    assert_eq!((p.start, p.size, p.used, p.number), (m(513), m(2048), Some(GIB), Some(2)));

    // A probed minimum wins over used.
    let mut d = sda();
    d.partitions[1].minimum = Some(m(3000));
    let mut q = Queue::new(vec![d.clone()]);
    assert_eq!(q.push(Operation::ResizeMove { id: 2, start: m(513), size: m(2048) }, &t), Err(Refusal::TooSmall { minimum: m(3000) }));
    // Unknown usage: probe first.
    d.partitions[1].minimum = None;
    d.partitions[1].used = None;
    let mut q = Queue::new(vec![d]);
    assert_eq!(q.push(Operation::ResizeMove { id: 2, start: m(513), size: m(2048) }, &t), Err(Refusal::UsageUnknown));
    // ... but growing is fine.
    assert!(q.push(Operation::ResizeMove { id: 2, start: m(513), size: m(5000) }, &t).is_ok());

    // The file system's own minimum.
    let mut d = device("/dev/sdc", TableKind::Gpt, 10 * GIB, vec![part(1, 1, 1, 1024, FsKind::Btrfs)]);
    d.partitions[0].used = Some(m(1));
    let mut q = Queue::new(vec![d]);
    assert_eq!(q.push(Operation::ResizeMove { id: 1, start: m(1), size: m(100) }, &t), Err(Refusal::TooSmall { minimum: m(256) }));

    // Swap and unformatted have no usage to keep.
    let mut d = device("/dev/sdc", TableKind::Gpt, 10 * GIB, vec![part(1, 1, 1, 1024, FsKind::Swap), part(2, 2, 2000, 1024, FsKind::Unformatted)]);
    d.partitions[0].used = None;
    d.partitions[1].used = None;
    let mut q = Queue::new(vec![d]);
    q.push(Operation::ResizeMove { id: 1, start: m(1), size: m(10) }, &t).unwrap();
    q.push(Operation::ResizeMove { id: 2, start: m(2000), size: m(1) }, &t).unwrap();
}

#[test]
fn resize_support_rules() {
    let t = all_tools();
    let d = device(
        "/dev/sdc",
        TableKind::Gpt,
        100 * GIB,
        vec![
            part(1, 1, 1, 1024, FsKind::Xfs),
            part(2, 2, 2000, 1024, FsKind::Fat32),
            part(3, 3, 4000, 1024, FsKind::Exfat),
            part(4, 4, 6000, 1024, FsKind::Luks),
            part(5, 5, 8000, 1024, FsKind::F2fs),
            part(6, 6, 10000, 1024, FsKind::Unknown("zfs_member".into())),
            part(7, 7, 12000, 1024, FsKind::LvmPv),
        ],
    );
    let mut q = Queue::new(vec![d]);
    let rm = |id, start, size| Operation::ResizeMove { id, start: m(start), size: m(size) };
    assert_eq!(q.push(rm(1, 1, 900), &t), Err(Refusal::Unsupported), "xfs cannot shrink");
    q.push(rm(1, 1, 1500), &t).unwrap();
    assert_eq!(q.push(rm(2, 2000, 1500), &t), Err(Refusal::Unsupported), "fat cannot grow");
    assert_eq!(q.push(rm(2, 2000, 900), &t), Err(Refusal::Unsupported), "fat cannot shrink");
    q.push(rm(2, 2500, 1024), &t).unwrap();
    assert_eq!(q.push(rm(3, 4000, 2000), &t), Err(Refusal::Unsupported));
    q.push(rm(3, 3600, 1024), &t).unwrap();
    assert_eq!(q.push(rm(4, 6000, 2000), &t), Err(Refusal::Unsupported));
    q.push(rm(4, 6100, 1024), &t).unwrap();
    assert_eq!(q.push(rm(5, 8000, 900), &t), Err(Refusal::Unsupported), "f2fs grows only");
    q.push(rm(5, 8000, 1500), &t).unwrap();
    assert_eq!(q.push(rm(6, 10000, 2000), &t), Err(Refusal::Unsupported));
    q.push(rm(6, 10100, 1024), &t).unwrap();
    q.push(rm(7, 12000, 900), &t).unwrap();
    // Without the tools.
    let mut q = Queue::new(vec![sda()]);
    assert_eq!(q.push(rm(2, 513, 5000), &Tools::with(&["parted"])), Err(Refusal::Unsupported));
    assert_eq!(q.push(rm(2, 513, 5000), &Tools::with(&["resize2fs", "e2fsck"])), Err(Refusal::Unsupported), "no parted");
    // Too large for the file system.
    let mut q = Queue::new(vec![device("/dev/sdc", TableKind::Gpt, 100 * GIB, vec![part(1, 1, 1, 1024, FsKind::Ntfs)])]);
    let ntfs_ok = q.push(rm(1, 1, 50 * 1024), &t);
    assert!(ntfs_ok.is_ok());
}

#[test]
fn resize_bounds_and_neighbours() {
    let t = all_tools();
    let mut q = queue();
    let rm = |id, start, size| Operation::ResizeMove { id, start: m(start), size: m(size) };
    assert!(matches!(q.push(rm(2, 513, 4096), &t), Err(Refusal::Other(_))), "no change");
    assert_eq!(q.push(rm(2, 500, 4096), &t), Err(Refusal::Overlaps), "into #1");
    assert_eq!(q.push(rm(2, 513, 10 * 1024), &t), Err(Refusal::OutsideDevice));
    assert_eq!(q.push(rm(2, 0, 4096), &t), Err(Refusal::OutsideDevice));
    assert!(matches!(q.push(Operation::ResizeMove { id: 2, start: m(600) + 512, size: m(4096) }, &t), Err(Refusal::Other(_))));
    // To the very end of the usable GPT area is fine (end aligned down).
    let last = 10 * GIB - 33 * 512;
    let end = align_down(last);
    q.push(Operation::ResizeMove { id: 2, start: m(513), size: end - m(513) }, &t).unwrap();
    // A neighbour created later limits the next resize.
    let mut q = queue();
    q.push(create("/dev/sda", 6000, 100, PartKind::Primary, FsKind::Ext4), &t).unwrap();
    assert_eq!(q.push(rm(2, 513, 6000), &t), Err(Refusal::Overlaps));
    q.push(rm(2, 513, 6000 - 513), &t).unwrap();

    // Logicals: within the extended one, keeping EBR room.
    let mut q = queue();
    assert_eq!(q.push(rm(12, 1025, 1024), &t), Err(Refusal::Overlaps), "own EBR");
    assert_eq!(q.push(rm(12, 1026, 1974), &t), Err(Refusal::Overlaps), "next logical's EBR");
    q.push(rm(12, 1026, 1973), &t).unwrap();
    assert_eq!(q.push(rm(13, 3000, 4000), &t), Err(Refusal::TableFull), "past the extended end");
    q.push(rm(13, 3000, 6145 - 3000), &t).unwrap();
    // Moving a logical keeps numbers.
    let mut q = queue();
    q.push(rm(13, 5000, 1000), &t).unwrap();
    assert_eq!(sim(&q, 13).number, Some(6));
}

#[test]
fn unaligned_old_bounds_may_stay() {
    let t = all_tools();
    // A legacy partition at sector 63 with an odd size.
    let mut p = part(1, 1, 0, 0, FsKind::Ext4);
    p.start = 63 * 512;
    p.size = m(500) + 7 * 512;
    p.used = Some(m(10));
    let mut q = Queue::new(vec![device("/dev/sdc", TableKind::Msdos, GIB, vec![p.clone()])]);
    // Same start, aligned end: allowed though the start is not aligned and before first_usable.
    q.push(Operation::ResizeMove { id: 1, start: 63 * 512, size: m(600) - 63 * 512 }, &t).unwrap();
    // Same end, start moved to an aligned place.
    let mut q = Queue::new(vec![device("/dev/sdc", TableKind::Msdos, GIB, vec![p.clone()])]);
    q.push(Operation::ResizeMove { id: 1, start: m(1), size: p.end() - m(1) }, &t).unwrap();
}

#[test]
fn busy_resize_rules() {
    let t = all_tools();
    let rm = |id, start, size| Operation::ResizeMove { id, start: m(start), size: m(size) };
    let mut q = Queue::new(mount(vec![sda()], 2));
    assert_eq!(q.push(rm(2, 513, 2048), &t), Err(Refusal::Busy), "shrink");
    assert_eq!(q.push(rm(2, 600, 4096), &t), Err(Refusal::Busy), "move");
    assert_eq!(q.push(rm(2, 600, 5000), &t), Err(Refusal::Busy), "move and grow");
    q.push(rm(2, 513, 5000), &t).unwrap(); // online grow of ext4
    let mut d = sda();
    d.partitions[1].fs = FsKind::Ntfs;
    let mut q = Queue::new(mount(vec![d], 2));
    assert_eq!(q.push(rm(2, 513, 5000), &t), Err(Refusal::Busy), "ntfs grows offline only");
    // btrfs: online shrink is not done (the helper refuses steps on mounted file systems except grow).
    let mut d = sda();
    d.partitions[1].fs = FsKind::Btrfs;
    let mut q = Queue::new(mount(vec![d], 2));
    assert_eq!(q.push(rm(2, 513, 2048), &t), Err(Refusal::Busy));
    q.push(rm(2, 513, 5000), &t).unwrap();
}

#[test]
fn extended_resize() {
    let t = all_tools();
    let rm = |id, start, size| Operation::ResizeMove { id, start: m(start), size: m(size) };
    let mut q = queue();
    assert_eq!(q.push(rm(11, 1025, 2900), &t), Err(Refusal::Overlaps), "would cut logical #6");
    let fixed_start = Err(Refusal::Other("the start of an extended partition cannot move while it holds logical partitions".into()));
    assert_eq!(q.push(rm(11, 1025 + 1, 5119), &t), fixed_start, "the EBR chain begins at the start");
    assert_eq!(q.push(rm(11, 1000, 5120), &t), Err(Refusal::Overlaps), "into #1");
    q.push(rm(11, 1025, 3975), &t).unwrap();
    q.push(rm(11, 1025, 8000), &t).unwrap();
    let e = sim(&q, 11);
    assert_eq!((e.start, e.size, e.children.len()), (m(1025), m(8000), 2));
    // Grows over free space only: a primary behind it blocks.
    let p = q.push(create("/dev/sdb", 9100, 100, PartKind::Primary, FsKind::Ext4), &t).unwrap().unwrap();
    assert_eq!(sim(&q, p).number, Some(3));
    assert_eq!(q.push(rm(11, 1025, 8100), &t), Err(Refusal::Overlaps));
    let mut q = Queue::new(mount(vec![sdb()], 12));
    assert_eq!(q.push(rm(11, 1025, 6000), &t), Err(Refusal::Busy));
    // Room in front (after deleting #1) does not let a non-empty extended partition move left,
    // and its limits keep the start; an empty one may move.
    let mut q = queue();
    q.push(Operation::Delete { id: 10 }, &t).unwrap();
    assert_eq!(q.push(rm(11, 1, 6144), &t), fixed_start);
    assert_eq!(q.resize_limits(11, &t).map(|l| l.0), Some(m(1025)));
    q.push(Operation::Delete { id: 12 }, &t).unwrap();
    q.push(Operation::Delete { id: 13 }, &t).unwrap();
    assert_eq!(q.resize_limits(11, &t).map(|l| l.0), Some(m(1)));
    q.push(rm(11, 1, 6144), &t).unwrap();
}

#[test]
fn whole_disk_file_system() {
    let t = all_tools();
    let mut w = part(1, 1, 0, 1024, FsKind::Ext4);
    w.role = Role::WholeDisk;
    w.number = None;
    let mut q = Queue::new(vec![device("/dev/sdc", TableKind::None, GIB, vec![w])]);
    assert_eq!(q.push(Operation::ResizeMove { id: 1, start: 0, size: m(512) }, &t), Err(Refusal::Unsupported));
    assert_eq!(q.push(Operation::Flags { id: 1, flags: vec![Flag::Boot] }, &t), Err(Refusal::Unsupported));
    assert_eq!(q.push(Operation::Name { id: 1, name: "x".into() }, &t), Err(Refusal::Unsupported));
    // Format, label and check work without parted.
    let t2 = Tools::with(&["mkfs.xfs", "xfs_admin", "xfs_repair"]);
    q.push(Operation::Format { id: 1, fs: FsKind::Xfs }, &t2).unwrap();
    q.push(Operation::Label { id: 1, label: "x".into() }, &t2).unwrap();
    q.push(Operation::Check { id: 1 }, &t2).unwrap();
    assert!(q.resize_limits(1, &t).is_none());
}

// ---- Paste ----

#[test]
fn paste_copies_the_file_system() {
    let t = all_tools();
    let mut q = queue();
    let id = q.push(Operation::Paste { source: 2, device: "/dev/sda".into(), start: m(4609), size: m(5000), new_uuid: false }, &t).unwrap().unwrap();
    let p = sim(&q, id);
    assert_eq!((p.role, p.number, p.path.clone()), (Role::Primary, Some(3), None));
    assert_eq!((p.fs.clone(), p.label.as_str(), p.uuid.as_str(), p.used), (FsKind::Ext4, "L2", "uuid-2", Some(GIB)));
    let id = q.push(Operation::Paste { source: 1, device: "/dev/sdb".into(), start: m(7000), size: m(512), new_uuid: true }, &t).unwrap().unwrap();
    let p = sim(&q, id);
    assert_eq!((p.fs.clone(), p.uuid.as_str(), p.number), (FsKind::Fat32, "", Some(3)));
    // Into the extended partition: a logical.
    let id = q.push(Operation::Paste { source: 1, device: "/dev/sdb".into(), start: m(2100), size: m(512), new_uuid: false }, &t).unwrap().unwrap();
    let p = sim(&q, id);
    assert_eq!((p.role, p.number), (Role::Logical, Some(6)));
    assert_eq!(sim(&q, 13).number, Some(7));
    // Paste of a pasted partition (not created yet) works too.
    q.push(Operation::Paste { source: id, device: "/dev/sdb".into(), start: m(8000), size: m(512), new_uuid: false }, &t).unwrap();
}

#[test]
fn paste_refusals() {
    let t = all_tools();
    let mut q = queue();
    let paste = |source, device: &str, start, size, new_uuid| Operation::Paste { source, device: device.into(), start: m(start), size: m(size), new_uuid };
    assert_eq!(q.push(paste(2, "/dev/sda", 4609, 4095, false), &t), Err(Refusal::TooSmall { minimum: m(4096) }));
    assert_eq!(q.push(paste(2, "/dev/sda", 4000, 4096, false), &t), Err(Refusal::Overlaps));
    assert_eq!(q.push(paste(11, "/dev/sda", 4609, 5120, false), &t), Err(Refusal::Unsupported), "extended");
    assert_eq!(q.push(paste(2, "/dev/sdb", 2100, 4096, false), &t), Err(Refusal::TableFull), "a logical leaving the extended one");
    assert_eq!(q.push(paste(2, "/dev/sda", 4609, 4096, false), &Tools::default()), Err(Refusal::Unsupported));
    let mut d = sda();
    d.partitions[1].fs = FsKind::F2fs;
    let mut q2 = Queue::new(vec![d]);
    assert_eq!(q2.push(paste(2, "/dev/sda", 4609, 4096, true), &t), Err(Refusal::Unsupported), "f2fs has no new uuid");
    assert!(q2.push(paste(2, "/dev/sda", 4609, 4096, false), &t).is_ok());
    let mut q = Queue::new(mount(vec![sda()], 2));
    assert_eq!(q.push(paste(2, "/dev/sda", 4609, 4096, false), &t), Err(Refusal::Busy));
    // Fat16 can be pasted into a bigger partition than it can grow to (the fs keeps its size).
    let mut q = Queue::new(vec![device("/dev/sdc", TableKind::Gpt, 100 * GIB, vec![part(1, 1, 1, 1024, FsKind::Fat16)])]);
    assert!(q.push(paste(1, "/dev/sdc", 2000, 8000, false), &t).is_ok());
    let mut q = Queue::new(vec![device("/dev/sdc", TableKind::Gpt, 100 * GIB, vec![part(1, 1, 1, 1024, FsKind::Ext2)])]);
    assert!(q.push(paste(1, "/dev/sdc", 2000, 8000, false), &t).is_ok());
}

// ---- Format, label, name, uuid, flags, check ----

#[test]
fn format() {
    let t = all_tools();
    let mut q = queue();
    q.push(Operation::Format { id: 2, fs: FsKind::Xfs }, &t).unwrap();
    let p = sim(&q, 2);
    assert_eq!((p.fs.clone(), p.label.as_str(), p.uuid.as_str(), p.used, p.minimum), (FsKind::Xfs, "", "", Some(0), None));
    q.push(Operation::Format { id: 2, fs: FsKind::Cleared }, &t).unwrap();
    assert_eq!(sim(&q, 2).used, None);
    assert_eq!(q.push(Operation::Format { id: 11, fs: FsKind::Ext4 }, &t), Err(Refusal::Unsupported));
    let mut small = Queue::new(vec![device("/dev/sdc", TableKind::Gpt, 100 * GIB, vec![part(1, 1, 1, 100, FsKind::Ext4), part(2, 2, 200, 8192, FsKind::Ext4)])]);
    assert_eq!(small.push(Operation::Format { id: 1, fs: FsKind::Btrfs }, &t), Err(Refusal::TooSmall { minimum: m(256) }));
    assert_eq!(small.push(Operation::Format { id: 2, fs: FsKind::Fat16 }, &t), Err(Refusal::TooLarge { maximum: 4 * GIB }));
    small.push(Operation::Format { id: 2, fs: FsKind::Fat32 }, &t).unwrap();
    assert_eq!(q.push(Operation::Format { id: 2, fs: FsKind::Luks }, &t), Err(Refusal::Unsupported));
    assert_eq!(q.push(Operation::Format { id: 2, fs: FsKind::Ext4 }, &Tools::with(&["parted"])), Err(Refusal::Unsupported));
    // Formatting an encrypted partition drops the encryption.
    let mut d = sda();
    d.partitions[1].fs = FsKind::Luks;
    d.partitions[1].encryption = Some(Encryption::default());
    let mut q = Queue::new(vec![d]);
    q.push(Operation::Format { id: 2, fs: FsKind::Ext4 }, &t).unwrap();
    assert_eq!(sim(&q, 2).encryption, None);
    let mut q = Queue::new(mount(vec![sda()], 2));
    assert_eq!(q.push(Operation::Format { id: 2, fs: FsKind::Ext4 }, &t), Err(Refusal::Busy));
    let mut d = sda();
    d.partitions[1].encryption = Some(Encryption { open: true, ..Encryption::default() });
    let mut q = Queue::new(vec![d]);
    assert_eq!(q.push(Operation::Format { id: 2, fs: FsKind::Ext4 }, &t), Err(Refusal::Busy));
}

#[test]
fn label() {
    let t = all_tools();
    let mut q = Queue::new(mount(vec![sda()], 2));
    q.push(Operation::Label { id: 2, label: "Root".into() }, &t).unwrap(); // ext4 relabels online
    assert_eq!(sim(&q, 2).label, "Root");
    assert_eq!(q.push(Operation::Label { id: 2, label: "x".repeat(17) }, &t), Err(Refusal::LabelTooLong { maximum: 16 }));
    q.push(Operation::Label { id: 1, label: "EFI".into() }, &t).unwrap();
    let mut q = Queue::new(mount(vec![sda()], 1));
    assert_eq!(q.push(Operation::Label { id: 1, label: "EFI".into() }, &t), Err(Refusal::Busy), "fat relabels offline only");
    let mut d = sda();
    d.partitions[1].fs = FsKind::Luks;
    let mut q = Queue::new(vec![d]);
    assert_eq!(q.push(Operation::Label { id: 2, label: "x".into() }, &t), Err(Refusal::Unsupported));
    let mut q = queue();
    assert_eq!(q.push(Operation::Label { id: 11, label: "x".into() }, &t), Err(Refusal::Unsupported));
    assert_eq!(q.push(Operation::Label { id: 2, label: "x".into() }, &Tools::with(&["parted"])), Err(Refusal::Unsupported));
}

#[test]
fn name_uuid_flags_check() {
    let t = all_tools();
    let mut q = Queue::new(mount(vec![sda(), sdb()], 2));
    q.push(Operation::Name { id: 2, name: "root".into() }, &t).unwrap(); // allowed while busy
    assert_eq!(sim(&q, 2).name, "root");
    assert!(matches!(q.push(Operation::Name { id: 2, name: "root".into() }, &t), Err(Refusal::Other(_))));
    assert_eq!(q.push(Operation::Name { id: 10, name: "x".into() }, &t), Err(Refusal::Unsupported));
    assert_eq!(q.push(Operation::Name { id: 2, name: "é".repeat(37) }, &t), Err(Refusal::LabelTooLong { maximum: 36 }));

    q.push(Operation::Flags { id: 2, flags: vec![Flag::NoAutomount, Flag::Hidden, Flag::Hidden] }, &t).unwrap(); // while busy
    assert_eq!(sim(&q, 2).flags, [Flag::Hidden, Flag::NoAutomount]);
    assert!(matches!(q.push(Operation::Flags { id: 2, flags: vec![Flag::Hidden, Flag::NoAutomount] }, &t), Err(Refusal::Other(_))));
    assert_eq!(q.push(Operation::Flags { id: 2, flags: vec![Flag::Lba] }, &t), Err(Refusal::Unsupported));
    assert_eq!(q.push(Operation::Flags { id: 10, flags: vec![Flag::BiosGrub] }, &t), Err(Refusal::Unsupported));
    q.push(Operation::Flags { id: 10, flags: vec![Flag::Boot, Flag::Lba] }, &t).unwrap();
    q.push(Operation::Flags { id: 2, flags: vec![] }, &t).unwrap();
    assert!(sim(&q, 2).flags.is_empty());

    assert_eq!(q.push(Operation::NewUuid { id: 2 }, &t), Err(Refusal::Busy));
    q.push(Operation::NewUuid { id: 1 }, &t).unwrap();
    assert_eq!(sim(&q, 1).uuid, "");
    assert_eq!(q.push(Operation::NewUuid { id: 11 }, &t), Err(Refusal::Unsupported));

    assert_eq!(q.push(Operation::Check { id: 2 }, &t), Err(Refusal::Busy));
    q.push(Operation::Check { id: 10 }, &t).unwrap();
    assert_eq!(q.push(Operation::Check { id: 11 }, &t), Err(Refusal::Unsupported));
    let mut d = sda();
    d.partitions[1].fs = FsKind::Swap;
    let mut q = Queue::new(vec![d]);
    assert_eq!(q.push(Operation::Check { id: 2 }, &t), Err(Refusal::Unsupported));
    assert_eq!(q.push(Operation::NewUuid { id: 2 }, &Tools::default()), Err(Refusal::Unsupported));
}

// ---- Undo, clear, rescan ----

#[test]
fn undo_and_clear() {
    let t = all_tools();
    let mut q = queue();
    let id = q.push(create("/dev/sda", 5000, 1024, PartKind::Primary, FsKind::Ext4), &t).unwrap().unwrap();
    q.push(Operation::Label { id, label: "New".into() }, &t).unwrap();
    q.push(Operation::Delete { id: 12 }, &t).unwrap();
    let after_two = {
        let mut q2 = queue();
        q2.push(create("/dev/sda", 5000, 1024, PartKind::Primary, FsKind::Ext4), &t).unwrap();
        q2.push(Operation::Label { id, label: "New".into() }, &t).unwrap();
        q2.simulated().to_vec()
    };
    assert_eq!(q.undo(), Some(Operation::Delete { id: 12 }));
    assert_eq!(q.simulated(), &after_two[..]);
    assert_eq!(sim(&q, 13).number, Some(6), "renumbering undone");
    assert_eq!(sim(&q, id).label, "New");
    assert_eq!(q.operations().len(), 2);
    q.undo();
    q.undo();
    assert_eq!(q.undo(), None);
    assert_eq!(q.simulated(), q.original());

    q.push(Operation::Delete { id: 2 }, &t).unwrap();
    q.push(Operation::Delete { id: 1 }, &t).unwrap();
    q.clear();
    assert!(q.operations().is_empty());
    assert_eq!(q.simulated(), &[sda(), sdb()][..]);
}

#[test]
fn undo_keeps_ids_of_earlier_new_partitions() {
    let t = all_tools();
    let mut q = queue();
    let a = q.push(create("/dev/sda", 5000, 100, PartKind::Primary, FsKind::Ext4), &t).unwrap().unwrap();
    let b = q.push(create("/dev/sda", 5200, 100, PartKind::Primary, FsKind::Ext4), &t).unwrap().unwrap();
    q.push(Operation::Format { id: b, fs: FsKind::Xfs.clone() }, &t).unwrap_err();
    q.push(Operation::Label { id: a, label: "A".into() }, &t).unwrap();
    q.undo();
    q.undo();
    assert!(sim(&q, a).label.is_empty());
    assert!(dev(&q, "/dev/sda").find(b).is_none());
    // Ids are not reused after undo.
    let c = q.push(create("/dev/sda", 5200, 100, PartKind::Primary, FsKind::Ext4), &t).unwrap().unwrap();
    assert!(c > b);
    assert_eq!(sim(&q, a).number, Some(3));
    assert_eq!(sim(&q, c).number, Some(4));
}

#[test]
fn rescan_keeps_valid_operations() {
    let t = all_tools();
    let mut q = queue();
    let id = q.push(create("/dev/sda", 5000, 1024, PartKind::Primary, FsKind::Ext4), &t).unwrap().unwrap();
    q.push(Operation::Label { id: 2, label: "Root".into() }, &t).unwrap();
    // The same disks, one with a new model string and a mount on #1: still valid.
    let mut a = sda();
    a.model = "Renamed".into();
    let devices = mount(vec![a.clone(), sdb()], 1);
    assert!(q.rescan(devices.clone(), &t));
    assert_eq!(q.original(), &devices[..]);
    assert_eq!(q.operations().len(), 2);
    assert_eq!(sim(&q, id).start, m(5000));
    assert_eq!(dev(&q, "/dev/sda").model, "Renamed");
    // Now something sits where the new partition goes: everything is dropped.
    let mut a = sda();
    a.partitions.push(part(50, 3, 4700, 1000, FsKind::Ext4));
    assert!(!q.rescan(vec![a.clone(), sdb()], &t));
    assert!(q.operations().is_empty());
    assert_eq!(q.simulated(), &[a, sdb()][..]);
    // New ids stay above every scanned one.
    let id2 = q.push(create("/dev/sda", 6000, 100, PartKind::Primary, FsKind::Ext4), &t).unwrap().unwrap();
    assert!(id2 > 50 && id2 > id);
}

#[test]
fn rescan_drops_when_busy_or_tools_missing() {
    let t = all_tools();
    let mut q = queue();
    q.push(Operation::Delete { id: 2 }, &t).unwrap();
    assert!(!q.rescan(mount(vec![sda(), sdb()], 2), &t));
    assert!(q.operations().is_empty());
    let mut q = queue();
    q.push(Operation::Check { id: 2 }, &t).unwrap();
    assert!(!q.rescan(vec![sda(), sdb()], &Tools::with(&["parted"])));
    let mut q = queue();
    assert!(q.rescan(vec![sda()], &t), "no operations: trivially kept");
    assert_eq!(q.simulated().len(), 1);
}

#[test]
fn rescan_drops_when_a_new_id_is_taken() {
    let t = all_tools();
    let mut q = queue();
    let id = q.push(create("/dev/sda", 5000, 100, PartKind::Primary, FsKind::Ext4), &t).unwrap().unwrap();
    let mut b = sdb();
    b.partitions[0].id = id;
    assert!(!q.rescan(vec![sda(), b], &t));
}

// ---- resize_limits ----

#[test]
fn limits_of_a_primary() {
    let t = all_tools();
    let q = queue();
    let end = align_down(10 * GIB - 33 * 512);
    assert_eq!(q.resize_limits(2, &t), Some((m(513), end, m(1076), end - m(513))));
    // Fat: moves, keeps its size.
    assert_eq!(q.resize_limits(1, &t), Some((m(1), m(513), m(512), m(512))));
    // Busy ext4: grows in place only.
    let q = Queue::new(mount(vec![sda()], 2));
    assert_eq!(q.resize_limits(2, &t), Some((m(513), end, m(4096), end - m(513))));
    // Busy fat: nothing.
    let q = Queue::new(mount(vec![sda()], 1));
    assert_eq!(q.resize_limits(1, &t), Some((m(1), m(513), m(512), m(512))));
    // Usage unknown: no shrinking.
    let mut d = sda();
    d.partitions[1].used = None;
    let q = Queue::new(vec![d]);
    assert_eq!(q.resize_limits(2, &t).unwrap().2, m(4096));
    // No parted, read-only, missing.
    let q = queue();
    assert_eq!(q.resize_limits(2, &Tools::default()), Some((m(513), m(4609), m(4096), m(4096))));
    assert_eq!(q.resize_limits(99, &t), None);
    let mut d = sda();
    d.read_only = true;
    assert_eq!(Queue::new(vec![d]).resize_limits(2, &t), None);
    // Btrfs: its own minimum dominates small usage.
    let mut d = device("/dev/sdc", TableKind::Msdos, 10 * GIB, vec![part(1, 1, 1, 1024, FsKind::Btrfs)]);
    d.partitions[0].used = Some(m(1));
    assert_eq!(Queue::new(vec![d]).resize_limits(1, &t), Some((m(1), 10 * GIB, m(256), 10 * GIB - m(1))));
    // Fat16 grows no further than its maximum... it cannot grow at all here.
    let d = device("/dev/sdc", TableKind::Gpt, 100 * GIB, vec![part(1, 1, 1, 1024, FsKind::Ntfs)]);
    let (_, _, _, max) = Queue::new(vec![d]).resize_limits(1, &t).unwrap();
    assert_eq!(max, align_down(100 * GIB - 33 * 512) - m(1));
}

#[test]
fn limits_follow_the_simulation() {
    let t = all_tools();
    let mut q = queue();
    q.push(Operation::Delete { id: 1 }, &t).unwrap();
    let end = align_down(10 * GIB - 33 * 512);
    assert_eq!(q.resize_limits(2, &t), Some((m(1), end, m(1076), end - m(1))));
}

#[test]
fn limits_of_logicals_and_extended() {
    let t = all_tools();
    let q = queue();
    // #5: from 1 MiB after the extended start to 1 MiB before #6.
    assert_eq!(q.resize_limits(12, &t), Some((m(1026), m(2999), m(269), m(2999 - 1026))));
    // #6 (ntfs, used 250 MiB → 262.5): from 1 MiB after #5 to the extended end.
    assert_eq!(q.resize_limits(13, &t), Some((m(2051), m(6145), m(263), m(6145 - 2051))));
    // Extended: between #1 and the device end; must keep 1025..4000.
    assert_eq!(q.resize_limits(11, &t), Some((m(1025), 10 * GIB, m(4000 - 1025), 10 * GIB - m(1025))));
    let q = Queue::new(mount(vec![sdb()], 13));
    assert_eq!(q.resize_limits(11, &t), Some((m(1025), m(6145), m(5120), m(5120))));
}
