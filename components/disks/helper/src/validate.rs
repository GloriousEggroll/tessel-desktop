//! Checks made before the first step: every `expect` snapshot matches its
//! device, every device a step touches has one, and every step is well formed
//! for the table the device will have when it runs.

use crate::request::{step_devices, SnapPart, Snapshot, MAX_PASSPHRASE};
use crate::run::CommandRunner;
use crate::sysfs::{self, DiskInfo, Entry, Roots, SysPart};
use crate::{argv, fsinfo};
use std::collections::{BTreeMap, HashMap};
use std::os::unix::fs::FileExt;
use tessel_disks_engine::caps::FsKind;
use tessel_disks_engine::model::TableKind;
use tessel_disks_engine::steps::{PartKind, PartRef, Step};

type R<T> = Result<T, String>;

/// Per step: the table type of every expected device at the time the step runs.
pub struct Plan {
    pub tables: Vec<BTreeMap<String, TableKind>>,
}

/// `blkid -p -o export` of a node: `TYPE`, `PTTYPE`, `UUID`, `LABEL`, …
/// (empty when blkid finds nothing).
pub fn blkid(runner: &mut dyn CommandRunner, node: &str) -> R<HashMap<String, String>> {
    let cmd = argv::blkid(node);
    let mut lines = Vec::new();
    let status = runner.run(&cmd, &mut |l| lines.push(l.to_string()))?;
    if status == 2 {
        return Ok(HashMap::new());
    }
    if status != 0 {
        return Err(format!("cannot identify the contents of {node} (blkid exit status {status})"));
    }
    Ok(lines.iter().filter_map(|l| l.split_once('=')).map(|(k, v)| (k.to_string(), unescape_export(v))).collect())
}

fn unescape_export(value: &str) -> String {
    let mut out = String::new();
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            if let Some(next) = chars.next() {
                out.push(next);
            }
        } else {
            out.push(c);
        }
    }
    out
}

const EXTENDED_TYPES: [u8; 3] = [0x05, 0x0f, 0x85];

/// MS-DOS primary entries `(type, start, sectors)` from the MBR.
fn mbr_entries(node: &Entry) -> R<[(u8, u64, u64); 4]> {
    let file = std::fs::File::open(&node.node).map_err(|e| format!("cannot read {}: {e}", node.dev_path()))?;
    let mut sector = [0u8; 512];
    file.read_exact_at(&mut sector, 0).map_err(|e| format!("cannot read {}: {e}", node.dev_path()))?;
    if sector[510..512] != [0x55, 0xaa] {
        return Err(format!("{}: no MBR signature", node.dev_path()));
    }
    let mut entries = [(0u8, 0u64, 0u64); 4];
    for (i, entry) in entries.iter_mut().enumerate() {
        let e = &sector[446 + 16 * i..462 + 16 * i];
        *entry = (e[4], u32::from_le_bytes([e[8], e[9], e[10], e[11]]) as u64, u32::from_le_bytes([e[12], e[13], e[14], e[15]]) as u64);
    }
    Ok(entries)
}

/// The kernel's partitions of `disk` with extended partitions' real sizes
/// (sysfs shows an extended partition as 1 KiB) and whether each is extended.
pub fn real_partitions(roots: &Roots, disk: &Entry, info: &DiskInfo, table: TableKind) -> R<Vec<(SysPart, bool)>> {
    let mut parts: Vec<(SysPart, bool)> = sysfs::partitions(roots, disk)?.into_iter().map(|p| (p, false)).collect();
    if table == TableKind::Msdos && parts.iter().any(|(p, _)| p.number <= 4) {
        let entries = mbr_entries(disk)?;
        for (part, extended) in parts.iter_mut().filter(|(p, _)| p.number <= 4) {
            let (kind, start, sectors) = entries[part.number as usize - 1];
            if EXTENDED_TYPES.contains(&kind) {
                if start * info.logical_sector != part.start {
                    return Err(format!("{}: the extended partition's start differs between the table and the kernel", disk.dev_path()));
                }
                part.size = sectors * info.logical_sector;
                *extended = true;
            }
        }
    }
    Ok(parts)
}

/// The table type from `blkid -p` of the whole disk.
pub fn table_of(probe: &HashMap<String, String>, path: &str) -> R<TableKind> {
    match probe.get("PTTYPE").map(String::as_str) {
        Some("gpt") => Ok(TableKind::Gpt),
        Some("dos") => Ok(TableKind::Msdos),
        None => Ok(TableKind::None),
        Some(other) => Err(format!("{path} has a {other} partition table, which Tessel Disks does not edit")),
    }
}

fn flatten(parts: &[SnapPart]) -> Vec<&SnapPart> {
    parts.iter().flat_map(|p| std::iter::once(p).chain(p.children.iter())).collect()
}

/// Refuses unless the device matches its snapshot.
pub fn compare(roots: &Roots, runner: &mut dyn CommandRunner, snap: &Snapshot) -> R<()> {
    let path = &snap.path;
    let disk = sysfs::disk(roots, path)?;
    let info = sysfs::disk_info(&disk)?;
    let changed = |what: String| format!("{path} has changed since it was read ({what}); refresh and try again");
    if info.size != snap.size {
        return Err(changed(format!("size {} bytes, expected {}", info.size, snap.size)));
    }
    if info.logical_sector != snap.logical_sector {
        return Err(changed(format!("logical sector {} bytes, expected {}", info.logical_sector, snap.logical_sector)));
    }
    let probe = blkid(runner, &disk.node_str())?;
    let table = table_of(&probe, path)?;
    if table != snap.table {
        return Err(changed(format!("partition table {table:?}, expected {:?}", snap.table)));
    }
    let real = real_partitions(roots, &disk, &info, table)?;
    let mut whole = None;
    let mut wanted: Vec<&SnapPart> = Vec::new();
    for part in flatten(&snap.partitions) {
        match part.number {
            None | Some(0) => {
                if table != TableKind::None || whole.is_some() {
                    return Err(changed("an entry without a partition number".into()));
                }
                whole = Some(part);
            }
            Some(_) => wanted.push(part),
        }
    }
    wanted.sort_by_key(|p| p.number);
    let wanted_numbers: Vec<u32> = wanted.iter().filter_map(|p| p.number).collect();
    let real_numbers: Vec<u32> = real.iter().map(|(p, _)| p.number).collect();
    if wanted_numbers != real_numbers {
        return Err(changed(format!("partitions {real_numbers:?}, expected {wanted_numbers:?}")));
    }
    for (want, (have, extended)) in wanted.iter().zip(real.iter()) {
        if want.start != have.start || want.size != have.size {
            return Err(changed(format!("partition {} is at {}+{}, expected {}+{}", have.number, have.start, have.size, want.start, want.size)));
        }
        if *extended || sysfs::check_node(roots, &have.entry).is_err() {
            continue;
        }
        let found = blkid(runner, &have.entry.node_str()).ok().and_then(|p| p.get("TYPE").cloned());
        if !fsinfo::blkid_matches(&want.fs, found.as_deref()) {
            return Err(changed(format!("partition {} holds {}, expected {}", have.number, found.unwrap_or_default(), want.fs)));
        }
    }
    let found = probe.get("TYPE").map(String::as_str);
    match whole {
        Some(w) => {
            if w.start != 0 || w.size > info.size {
                return Err(changed("the whole-device file system's bounds".into()));
            }
            if !fsinfo::blkid_matches(&w.fs, found) {
                return Err(changed(format!("it holds {}, expected {}", found.unwrap_or_default(), w.fs)));
            }
        }
        None if table == TableKind::None => {
            if let Some(found) = found {
                return Err(changed(format!("it now holds a {found} file system")));
            }
        }
        None => {}
    }
    Ok(())
}

/// Bytes at the start and end of a device that a data move must not touch
/// (the MBR, or GPT's primary and backup headers and entry arrays).
pub fn reserved(table: TableKind, logical_sector: u64) -> (u64, u64) {
    match table {
        TableKind::Gpt => (logical_sector * 2 + 16384, logical_sector + 16384),
        TableKind::Msdos => (logical_sector, 0),
        TableKind::None => (0, 0),
    }
}

fn check_number(part: &PartRef, table: TableKind, allow_whole: bool) -> R<()> {
    if part.number == 0 {
        if !allow_whole {
            return Err("partition number 0 (the whole device) is not allowed for this operation".into());
        }
        if table != TableKind::None {
            return Err(format!("{} has a partition table; number 0 (the whole device) needs a device without one", part.device));
        }
        return Ok(());
    }
    let max = match table {
        TableKind::Gpt => 128,
        TableKind::Msdos => 60,
        TableKind::None => return Err(format!("{} has no partition table", part.device)),
    };
    if part.number > max {
        return Err(format!("partition number {} is out of range", part.number));
    }
    Ok(())
}

fn sectors(values: &[u64], sector: u64) -> R<()> {
    if values.iter().any(|v| v % sector != 0) {
        return Err(format!("offsets and sizes must be whole {sector}-byte sectors"));
    }
    Ok(())
}

fn within(start: u64, size: u64, device: u64, reserved: (u64, u64)) -> R<()> {
    let end = start.checked_add(size).ok_or("range overflows")?;
    if size == 0 || start < reserved.0 || end > device.saturating_sub(reserved.1) {
        return Err(format!("the range {start}+{size} is outside the usable part of the device"));
    }
    Ok(())
}

fn check_step(step: &Step, info: &dyn Fn(&str) -> (u64, u64), table: &dyn Fn(&str) -> TableKind) -> R<()> {
    match step {
        Step::CreateTable { .. } => Ok(()),
        Step::CreatePartition { device, number, kind, start, size, type_fs } => {
            let (bytes, sector) = info(device);
            let table = table(device);
            match (table, kind) {
                (TableKind::Gpt, PartKind::Primary) if (1..=128).contains(number) => {}
                (TableKind::Msdos, PartKind::Primary | PartKind::Extended) if (1..=4).contains(number) => {}
                (TableKind::Msdos, PartKind::Logical) if (5..=60).contains(number) => {}
                _ => return Err(format!("a {kind:?} partition number {number} cannot be created on a {table:?} table")),
            }
            if matches!(type_fs, FsKind::Unallocated) {
                return Err("invalid partition type".into());
            }
            sectors(&[*start, *size], sector)?;
            within(*start, *size, bytes, reserved(table, sector))
        }
        Step::DeletePartition { part } => check_number(part, table(&part.device), false),
        Step::SetBounds { part, start, size } => {
            check_number(part, table(&part.device), false)?;
            let (bytes, sector) = info(&part.device);
            sectors(&[*start, *size], sector)?;
            within(*start, *size, bytes, reserved(table(&part.device), sector))
        }
        Step::MoveData { device, from, to, length } => {
            let (bytes, sector) = info(device);
            sectors(&[*from, *to, *length], sector)?;
            if from == to {
                return Err("a move to the same place".into());
            }
            let reserved = reserved(table(device), sector);
            within(*from, *length, bytes, reserved)?;
            within(*to, *length, bytes, reserved)
        }
        Step::CopyData { source, target, length } => {
            check_number(source, table(&source.device), true)?;
            check_number(target, table(&target.device), true)?;
            if source == target {
                return Err("a partition cannot be copied onto itself".into());
            }
            let sector = info(&source.device).1.max(info(&target.device).1);
            if *length == 0 {
                return Err("nothing to copy".into());
            }
            sectors(&[*length], sector)
        }
        Step::Format { part, fs, label } => {
            check_number(part, table(&part.device), true)?;
            if !fsinfo::formattable(fs) {
                return Err(format!("cannot format to {}", fsinfo::id(fs)));
            }
            fsinfo::check_label(fs, label)
        }
        Step::FormatEncrypted { part, fs, label, passphrase } => {
            check_number(part, table(&part.device), true)?;
            if !fsinfo::formattable(fs) {
                return Err(format!("cannot format to {}", fsinfo::id(fs)));
            }
            if passphrase.is_empty() || passphrase.len() > MAX_PASSPHRASE {
                return Err(format!("the passphrase must be 1 to {MAX_PASSPHRASE} bytes"));
            }
            fsinfo::check_label(fs, label)
        }
        Step::ResizeFs { part, fs, size } => {
            check_number(part, table(&part.device), true)?;
            if fsinfo::resize(fs) == fsinfo::Resize::Unsupported {
                return Err(format!("{} file systems cannot be resized", fsinfo::id(fs)));
            }
            match size {
                Some(0) => Err("a file system cannot be resized to 0 bytes".into()),
                Some(size) => sectors(&[*size], 512),
                None => Ok(()),
            }
        }
        Step::Check { part, fs } => {
            check_number(part, table(&part.device), true)?;
            fsinfo::check(fs).map(|_| ()).ok_or_else(|| format!("{} file systems cannot be checked", fsinfo::id(fs)))
        }
        Step::SetLabel { part, fs, label } => {
            check_number(part, table(&part.device), true)?;
            if fsinfo::label_limit(fs).is_none() {
                return Err(format!("{} file systems have no label", fsinfo::id(fs)));
            }
            fsinfo::check_label(fs, label)
        }
        Step::NewUuid { part, fs } => {
            check_number(part, table(&part.device), true)?;
            if !fsinfo::new_uuid(fs) {
                return Err(format!("{} file systems cannot get a new UUID", fsinfo::id(fs)));
            }
            Ok(())
        }
        Step::SetName { part, name } => {
            check_number(part, table(&part.device), false)?;
            if table(&part.device) != TableKind::Gpt {
                return Err("partition names need a GPT partition table".into());
            }
            if name.encode_utf16().count() > 36 {
                return Err("the partition name is longer than 36 characters".into());
            }
            fsinfo::plain_text(name, "partition name")
        }
        Step::SetFlag { part, flag, .. } => {
            check_number(part, table(&part.device), false)?;
            if !flag.available_on(table(&part.device)) {
                return Err(format!("the {} flag does not exist on this partition table", flag.parted_name()));
            }
            Ok(())
        }
    }
}

/// All checks made before the first step.
pub fn plan(roots: &Roots, runner: &mut dyn CommandRunner, expect: &[Snapshot], steps: &[Step]) -> R<Plan> {
    let mut known: BTreeMap<String, (u64, u64)> = BTreeMap::new();
    let mut tables: BTreeMap<String, TableKind> = BTreeMap::new();
    for snap in expect {
        if known.insert(snap.path.clone(), (snap.size, snap.logical_sector)).is_some() {
            return Err(format!("{} is listed twice in \"expect\"", snap.path));
        }
        tables.insert(snap.path.clone(), snap.table);
    }
    // Static checks first (cheap, no device access).
    let mut per_step = Vec::with_capacity(steps.len());
    for (index, step) in steps.iter().enumerate() {
        for device in step_devices(step) {
            if !known.contains_key(device) {
                return Err(format!("step {index} touches {device}, which has no expected state"));
            }
        }
        let info = |d: &str| known[d];
        let table = |d: &str| tables[d];
        check_step(step, &info, &table).map_err(|e| format!("step {index}: {e}"))?;
        per_step.push(tables.clone());
        if let Step::CreateTable { device, table } = step {
            tables.insert(device.clone(), *table);
        }
    }
    for snap in expect {
        compare(roots, runner, snap)?;
    }
    Ok(Plan { tables: per_step })
}
