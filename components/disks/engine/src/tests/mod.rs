//! Unit tests of the engine. Pure: no devices, no programs, no TMPDIR.

mod caps;
mod model;
mod plan;
mod queue;
mod steps;

use crate::caps::{FsKind, Tools, KNOWN_TOOLS};
use crate::model::{partition_path, Device, Partition, Role, TableKind, GIB, MIB};

pub fn m(mib: u64) -> u64 { mib * MIB }

pub fn all_tools() -> Tools { Tools::with(KNOWN_TOOLS) }

/// A primary partition (start and size in MiB), used = a quarter of its size.
pub fn part(id: u64, number: u32, start_mib: u64, size_mib: u64, fs: FsKind) -> Partition {
    let mut p = Partition::unallocated(m(start_mib), m(size_mib), false);
    p.id = id;
    p.role = Role::Primary;
    p.number = Some(number);
    p.object_path = format!("/org/freedesktop/UDisks2/block_devices/p{id}");
    p.fs = fs;
    p.label = format!("L{id}");
    p.uuid = format!("uuid-{id}");
    p.used = Some(m(size_mib) / 4);
    p
}

pub fn logical(id: u64, number: u32, start_mib: u64, size_mib: u64, fs: FsKind) -> Partition {
    let mut p = part(id, number, start_mib, size_mib, fs);
    p.role = Role::Logical;
    p
}

pub fn extended(id: u64, number: u32, start_mib: u64, size_mib: u64, children: Vec<Partition>) -> Partition {
    let mut p = part(id, number, start_mib, size_mib, FsKind::Unformatted);
    p.role = Role::Extended;
    p.label.clear();
    p.uuid.clear();
    p.used = None;
    p.children = children;
    p
}

/// A device; partition paths are filled in from their numbers.
pub fn device(path: &str, table: TableKind, size: u64, mut partitions: Vec<Partition>) -> Device {
    for p in &mut partitions {
        if let Some(n) = p.number {
            p.path = Some(partition_path(path, n));
        }
        for c in &mut p.children {
            c.path = Some(partition_path(path, c.number.unwrap()));
        }
    }
    Device {
        path: path.to_string(),
        object_path: String::new(),
        model: "Disk".into(),
        serial: "S".into(),
        size,
        logical_sector: 512,
        physical_sector: 4096,
        table,
        removable: false,
        read_only: false,
        partitions,
    }
}

/// /dev/sda, GPT, 10 GiB: #1 (id 1) fat32 1..513 MiB, #2 (id 2) ext4 513..4609 MiB
/// (used 1 GiB), free after.
pub fn sda() -> Device {
    device("/dev/sda", TableKind::Gpt, 10 * GIB, vec![part(1, 1, 1, 512, FsKind::Fat32), part(2, 2, 513, 4096, FsKind::Ext4)])
}

/// /dev/sdb, MS-DOS, 10 GiB: #1 (id 10) ext4 1..1025 MiB; extended #2 (id 11)
/// 1025..6145 MiB holding #5 (id 12) ext4 1026..2050 MiB and #6 (id 13) ntfs
/// 3000..4000 MiB; free after the extended one.
pub fn sdb() -> Device {
    device(
        "/dev/sdb",
        TableKind::Msdos,
        10 * GIB,
        vec![
            part(10, 1, 1, 1024, FsKind::Ext4),
            extended(11, 2, 1025, 5120, vec![logical(12, 5, 1026, 1024, FsKind::Ext4), logical(13, 6, 3000, 1000, FsKind::Ntfs)]),
        ],
    )
}
