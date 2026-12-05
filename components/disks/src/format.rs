//! Pure text helpers: sizes, partition names, operation and step
//! descriptions, refusal messages. Every user-visible string goes through `tr!`.

use std::collections::HashMap;
use tessel_core::tr;
use tessel_disks_engine::caps::{FsKind, Tools};
use tessel_disks_engine::model::{Device, Flag, Partition, Role, TableKind};
use tessel_disks_engine::ops::{Operation, Queue, Refusal};
use tessel_disks_engine::steps::{PartKind, Step};

/// Shown where a value is unknown (used space of an unprobed file system).
pub const DASH: &str = "—";

/// IEC size with one decimal and never fewer than three significant digits:
/// `512 B`, `1.50 MiB`, `20.0 GiB`, `931.5 GiB`, `1.82 TiB`.
pub fn size(bytes: u64) -> String {
    const UNITS: [&str; 6] = ["KiB", "MiB", "GiB", "TiB", "PiB", "EiB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64 / 1024.0;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    let decimals = |v: f64| if v < 10.0 { 2 } else { 1 };
    let mut text = format!("{value:.*}", decimals(value));
    // 1023.96 KiB rounds to "1024.0": show the next unit instead.
    if text.starts_with("1024") && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
        text = format!("{value:.*}", decimals(value));
    }
    format!("{text} {}", UNITS[unit])
}

pub fn size_opt(bytes: Option<u64>) -> String { bytes.map(size).unwrap_or_else(|| DASH.into()) }

/// Display name of a partition: its path, "unallocated", "New Partition #N".
pub fn partition_name(partition: &Partition, new_numbers: &HashMap<u64, usize>) -> String {
    if partition.is_free() {
        return tr!("unallocated");
    }
    if let Some(path) = &partition.path {
        return path.clone();
    }
    match new_numbers.get(&partition.id) {
        Some(n) => tr!("New Partition #{number}", number = *n as i64),
        None => tr!("New Partition"),
    }
}

pub fn table_name(table: TableKind) -> String {
    match table {
        TableKind::Gpt => "GPT".into(),
        TableKind::Msdos => "MS-DOS".into(),
        TableKind::None => tr!("none"),
    }
}

pub fn role_name(role: Role) -> String {
    match role {
        Role::Primary => tr!("Primary"),
        Role::Extended => tr!("Extended"),
        Role::Logical => tr!("Logical"),
        Role::Unallocated => tr!("Unallocated"),
        Role::WholeDisk => tr!("Whole disk"),
    }
}

pub fn kind_name(kind: PartKind) -> String {
    match kind {
        PartKind::Primary => tr!("primary"),
        PartKind::Extended => tr!("extended"),
        PartKind::Logical => tr!("logical"),
    }
}

pub fn flags_text(flags: &[Flag]) -> String {
    flags.iter().map(|f| f.parted_name()).collect::<Vec<_>>().join(", ")
}

/// File-system column text (inner file system of an open LUKS container in brackets).
pub fn fs_text(partition: &Partition) -> String {
    if partition.role == Role::Extended {
        return tr!("extended");
    }
    let name = partition.fs.display_name();
    match partition.encryption.as_ref().and_then(|e| e.inner_fs.as_ref()) {
        Some(inner) => format!("{name} [{}]", inner.display_name()),
        None => name,
    }
}

pub fn mount_text(partition: &Partition) -> String {
    if partition.swap_active {
        return tr!("swap (active)");
    }
    let mut points = partition.mount_points.clone();
    if let Some(e) = &partition.encryption {
        points.extend(e.inner_mount_points.iter().cloned());
    }
    points.join(", ")
}

/// Used bytes (of the inner file system for open LUKS).
pub fn used_of(partition: &Partition) -> Option<u64> {
    partition.used.or_else(|| partition.encryption.as_ref().and_then(|e| e.inner_used))
}

pub fn unused_of(partition: &Partition) -> Option<u64> { used_of(partition).map(|u| partition.size.saturating_sub(u)) }

fn find_in<'a>(devices: &'a [Device], id: u64) -> Option<(&'a Device, &'a Partition)> {
    devices.iter().find_map(|d| {
        d.partitions.iter().find_map(|p| if p.id == id { Some(p) } else { p.children.iter().find(|c| c.id == id) }).map(|p| (d, p))
    })
}

/// The partition with `id` on any device, with its device (no engine call: works on plain data).
pub fn find(devices: &[Device], id: u64) -> Option<(&Device, &Partition)> { find_in(devices, id) }

/// "/dev/sda2" or "New Partition #1" for an id in `devices`.
fn name_of(devices: &[Device], id: u64, numbers: &HashMap<u64, usize>) -> String {
    match find_in(devices, id) {
        Some((_, p)) => partition_name(p, numbers),
        None => tr!("partition {id}", id = id as i64),
    }
}

/// One operation in words, against the devices as they are before it runs.
pub fn describe(operation: &Operation, before: &[Device], numbers: &HashMap<u64, usize>) -> String {
    match operation {
        Operation::CreateTable { device, table } =>
            tr!("Create {table} partition table on {device}", table = table_name(*table), device = device.as_str()),
        Operation::Create { device, size: bytes, settings, .. } => {
            let fs = if settings.kind == PartKind::Extended { tr!("extended") } else { settings.fs.display_name() };
            let mut text = if settings.kind == PartKind::Extended {
                tr!("Create extended partition of {size} on {device}", size = size(*bytes), device = device.as_str())
            } else {
                tr!("Create {kind} {fs} partition of {size} on {device}", kind = kind_name(settings.kind), fs = fs, size = size(*bytes),
                    device = device.as_str())
            };
            if settings.passphrase.is_some() {
                text += &tr!(" (encrypted with LUKS)");
            }
            text
        }
        Operation::Delete { id } => match find_in(before, *id) {
            Some((_, p)) => tr!("Delete {partition} ({fs}, {size})", partition = partition_name(p, numbers), fs = fs_text(p), size = size(p.size)),
            None => tr!("Delete {partition}", partition = name_of(before, *id, numbers)),
        },
        Operation::ResizeMove { id, start, size: new_size } => {
            let Some((_, p)) = find_in(before, *id) else {
                return tr!("Resize/move {partition}", partition = name_of(before, *id, numbers));
            };
            let name = partition_name(p, numbers);
            let moved = *start != p.start;
            let resized = *new_size != p.size;
            let direction = if *start < p.start { tr!("to the left") } else { tr!("to the right") };
            match (moved, resized) {
                (false, false) => tr!("Leave {partition} unchanged", partition = name),
                (true, false) => tr!("Move {partition} {direction}", partition = name, direction = direction),
                (false, true) if *new_size < p.size =>
                    tr!("Shrink {partition} from {old} to {new}", partition = name, old = size(p.size), new = size(*new_size)),
                (false, true) => tr!("Grow {partition} from {old} to {new}", partition = name, old = size(p.size), new = size(*new_size)),
                (true, true) => tr!("Move {partition} {direction} and resize it from {old} to {new}", partition = name,
                                    direction = direction, old = size(p.size), new = size(*new_size)),
            }
        }
        Operation::Paste { source, device, size: bytes, new_uuid, .. } => {
            let mut text = tr!("Copy {source} to {device} ({size})", source = name_of(before, *source, numbers), device = device.as_str(),
                               size = size(*bytes));
            if *new_uuid {
                text += &tr!(" with a new UUID");
            }
            text
        }
        Operation::Format { id, fs } =>
            tr!("Format {partition} as {fs}", partition = name_of(before, *id, numbers), fs = fs.display_name()),
        Operation::Label { id, label } if label.is_empty() =>
            tr!("Clear the file system label on {partition}", partition = name_of(before, *id, numbers)),
        Operation::Label { id, label } =>
            tr!("Set file system label “{label}” on {partition}", label = label.as_str(), partition = name_of(before, *id, numbers)),
        Operation::Name { id, name } if name.is_empty() =>
            tr!("Clear the partition name on {partition}", partition = name_of(before, *id, numbers)),
        Operation::Name { id, name } =>
            tr!("Set partition name “{name}” on {partition}", name = name.as_str(), partition = name_of(before, *id, numbers)),
        Operation::NewUuid { id } => tr!("Set a new random UUID on {partition}", partition = name_of(before, *id, numbers)),
        Operation::Flags { id, flags } if flags.is_empty() =>
            tr!("Clear all flags on {partition}", partition = name_of(before, *id, numbers)),
        Operation::Flags { id, flags } =>
            tr!("Set flags on {partition} to {flags}", partition = name_of(before, *id, numbers), flags = flags_text(flags)),
        Operation::Check { id } =>
            tr!("Check and repair file system on {partition}", partition = name_of(before, *id, numbers)),
    }
}

/// Descriptions of every pending operation, replaying the queue from the
/// original scan so each is described against the state just before it.
/// Also returns the "New Partition #N" numbering by id.
pub fn describe_queue(queue: &Queue, tools: &Tools) -> (Vec<String>, HashMap<u64, usize>) {
    let mut replay = Queue::new(queue.original().to_vec());
    let mut numbers = HashMap::new();
    let mut texts = Vec::new();
    for operation in queue.operations() {
        texts.push(describe(operation, replay.simulated(), &numbers));
        if let Ok(Some(id)) = replay.push(operation.clone(), tools) {
            let next = numbers.len() + 1;
            numbers.insert(id, next);
        }
    }
    (texts, numbers)
}

/// A helper step in words, for the progress dialog before the helper reports its own.
pub fn describe_step(step: &Step) -> String {
    let part = |p: &tessel_disks_engine::steps::PartRef| partition_ref(&p.device, p.number);
    match step {
        Step::CreateTable { device, table } =>
            tr!("Create {table} partition table on {device}", table = table_name(*table), device = device.as_str()),
        Step::CreatePartition { device, number, kind, size: bytes, .. } =>
            tr!("Create {kind} partition {partition} of {size}", kind = kind_name(*kind), partition = partition_ref(device, *number),
                size = size(*bytes)),
        Step::DeletePartition { part: p } => tr!("Delete partition {partition}", partition = part(p)),
        Step::SetBounds { part: p, start, size: bytes } =>
            tr!("Set bounds of {partition} to start {start}, size {size}", partition = part(p), start = size(*start), size = size(*bytes)),
        Step::MoveData { device, from, to, length } =>
            tr!("Move {length} of data on {device} from {from} to {to}", length = size(*length), device = device.as_str(),
                from = size(*from), to = size(*to)),
        Step::CopyData { source, target, length } =>
            tr!("Copy {length} from {source} to {target}", length = size(*length), source = part(source), target = part(target)),
        Step::Format { part: p, fs, .. } => tr!("Create {fs} file system on {partition}", fs = fs.display_name(), partition = part(p)),
        Step::FormatEncrypted { part: p, fs, .. } =>
            tr!("Encrypt {partition} with LUKS and create {fs} inside", partition = part(p), fs = fs.display_name()),
        Step::ResizeFs { part: p, size: None, .. } => tr!("Grow file system on {partition} to fill the partition", partition = part(p)),
        Step::ResizeFs { part: p, size: Some(bytes), .. } =>
            tr!("Resize file system on {partition} to {size}", partition = part(p), size = size(*bytes)),
        Step::Check { part: p, .. } => tr!("Check and repair file system on {partition}", partition = part(p)),
        Step::SetLabel { part: p, label, .. } => tr!("Set file system label “{label}” on {partition}", label = label.as_str(), partition = part(p)),
        Step::NewUuid { part: p, .. } => tr!("Set a new random UUID on {partition}", partition = part(p)),
        Step::SetName { part: p, name } => tr!("Set partition name “{name}” on {partition}", name = name.as_str(), partition = part(p)),
        Step::SetFlag { part: p, flag, on: true } => tr!("Set flag {flag} on {partition}", flag = flag.parted_name(), partition = part(p)),
        Step::SetFlag { part: p, flag, on: false } => tr!("Clear flag {flag} on {partition}", flag = flag.parted_name(), partition = part(p)),
    }
}

/// `/dev/sda` + 2 → `/dev/sda2`; `/dev/nvme0n1` + 2 → `/dev/nvme0n1p2` (kernel naming).
pub fn partition_ref(device: &str, number: u32) -> String {
    if device.chars().last().is_some_and(|c| c.is_ascii_digit()) { format!("{device}p{number}") } else { format!("{device}{number}") }
}

/// The translated message for a refused operation.
pub fn refusal(refusal: &Refusal) -> String {
    match refusal {
        Refusal::NoSuchPartition => tr!("The partition no longer exists. Refresh the device list and try again."),
        Refusal::Busy => tr!("The partition is in use. Unmount it, turn swap off or lock the encryption first."),
        Refusal::Unsupported => tr!("This operation is not supported for this file system, or the programs it needs are not installed."),
        Refusal::TooSmall { minimum } => tr!("The size is too small. The smallest possible size is {size}.", size = size(*minimum)),
        Refusal::TooLarge { maximum } => tr!("The size is too large. The largest possible size is {size}.", size = size(*maximum)),
        Refusal::Overlaps => tr!("The partition would overlap another partition."),
        Refusal::OutsideDevice => tr!("The partition would extend beyond the usable area of the device."),
        Refusal::TableFull => tr!("The MS-DOS partition table cannot hold this partition: it allows four primary partitions (or three and one extended), one extended partition, and logical partitions only inside the extended one."),
        Refusal::LabelTooLong { maximum } => tr!("The label is too long. This file system allows at most {count} characters.", count = *maximum as i64),
        Refusal::UsageUnknown => tr!("The used space of this file system is not known yet, so it cannot be shrunk. Read its usage first."),
        Refusal::ReadOnly => tr!("The device is read-only."),
        Refusal::Other(text) => tr!("The operation is not possible: {reason}", reason = text.as_str()),
    }
}

/// Support-table cell text.
pub fn tick(value: bool) -> &'static str { if value { "✓" } else { "✗" } }

/// Kinds listed in the File System Support dialog.
pub fn support_kinds() -> Vec<FsKind> {
    let mut kinds: Vec<FsKind> = FsKind::FORMATTABLE.iter().filter(|k| **k != FsKind::Cleared).cloned().collect();
    kinds.push(FsKind::Luks);
    kinds.push(FsKind::LvmPv);
    kinds
}
