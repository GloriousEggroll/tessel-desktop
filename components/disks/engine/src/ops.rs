//! Pending operations (GParted's queue): each is validated against the
//! simulated state left by the ones before it, can be undone from the end,
//! and is turned into helper `Step`s on Apply.

use crate::caps::{support, FsKind, Support, Tools};
use crate::model::{Device, Encryption, Flag, Partition, Role, TableKind, MIB};
use crate::steps::{PartKind, PartRef, Step};

/// New-partition settings (also used by Paste for the target).
#[derive(Clone, Debug, PartialEq)]
pub struct NewPartition {
    pub kind: PartKind,
    pub fs: FsKind,
    pub label: String,
    /// GPT name.
    pub name: String,
    /// LUKS2 passphrase; `None`: not encrypted.
    pub passphrase: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Operation {
    CreateTable { device: String, table: TableKind },
    /// `start`/`size` are bytes, already aligned by the dialog (see `align`).
    Create { device: String, start: u64, size: u64, settings: NewPartition },
    Delete { id: u64 },
    /// New bounds of a partition; either may equal the old one.
    ResizeMove { id: u64, start: u64, size: u64 },
    /// Paste partition `source` (any device) into free space of `device`.
    Paste { source: u64, device: String, start: u64, size: u64, new_uuid: bool },
    Format { id: u64, fs: FsKind },
    Label { id: u64, label: String },
    Name { id: u64, name: String },
    NewUuid { id: u64 },
    Flags { id: u64, flags: Vec<Flag> },
    Check { id: u64 },
}

/// Why an operation was refused. `message` is English; the UI shows
/// `reason`-specific translated text and may append `message`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    NoSuchPartition,
    Busy,
    Unsupported,
    TooSmall { minimum: u64 },
    TooLarge { maximum: u64 },
    Overlaps,
    OutsideDevice,
    /// MS-DOS: four primaries/extended already, a second extended, a logical outside the extended one.
    TableFull,
    LabelTooLong { maximum: usize },
    /// Used space of the file system is unknown, so it cannot be shrunk yet (probe first).
    UsageUnknown,
    ReadOnly,
    Other(String),
}

pub struct Queue {
    original: Vec<Device>,
    operations: Vec<Operation>,
    simulated: Vec<Device>,
    next_id: u64,
    /// The id each `Create`/`Paste` in `operations` gave its new partition
    /// (kept, so re-simulating gives the same ids to the same partitions).
    new_ids: Vec<Option<u64>>,
}

/// Round `value` to a multiple of 1 MiB (down or up).
pub fn align_down(value: u64) -> u64 { value / crate::model::MIB * crate::model::MIB }
pub fn align_up(value: u64) -> u64 { value.div_ceil(crate::model::MIB) * crate::model::MIB }

/// LUKS2 header and key slots in front of the encrypted data.
pub const LUKS2_OVERHEAD: u64 = 16 * MIB;

/// Longest GPT partition name (UTF-16 code units).
pub const GPT_NAME_MAX: usize = 36;

/// Most entries a GPT (as parted writes it) holds.
pub const GPT_MAX_PARTITIONS: u32 = 128;

impl Queue {
    /// `devices` as scanned; partition ids must be unique across all devices
    /// (new ones are numbered above the largest).
    pub fn new(devices: Vec<Device>) -> Queue {
        let next_id = max_id(&devices) + 1;
        Queue { simulated: devices.clone(), original: devices, operations: Vec::new(), next_id, new_ids: Vec::new() }
    }

    pub fn original(&self) -> &[Device] { &self.original }

    /// The devices as they will be after every pending operation.
    pub fn simulated(&self) -> &[Device] { &self.simulated }

    pub fn operations(&self) -> &[Operation] { &self.operations }

    /// Validate against the simulated state and append. New partitions get ids
    /// from the queue; `Create`/`Paste` return the new id in `Ok(Some(id))`.
    pub fn push(&mut self, operation: Operation, tools: &Tools) -> Result<Option<u64>, Refusal> {
        let mut id = self.next_id;
        if matches!(operation, Operation::Create { .. } | Operation::Paste { .. }) {
            while locate(&self.simulated, id).is_some() || locate(&self.original, id).is_some() {
                id += 1;
            }
        }
        let mut simulated = self.simulated.clone();
        let new_id = apply(&mut simulated, &operation, tools, id)?;
        self.simulated = simulated;
        self.operations.push(operation);
        self.new_ids.push(new_id);
        if let Some(id) = new_id {
            self.next_id = id + 1;
        }
        Ok(new_id)
    }

    /// Remove the last operation and re-simulate.
    pub fn undo(&mut self) -> Option<Operation> {
        let operation = self.operations.pop()?;
        self.new_ids.pop();
        // Every remaining operation was valid when pushed; replaying with every tool
        // available only re-checks what does not depend on tools.
        match self.replay(&self.original, &all_tools()) {
            Ok(simulated) => self.simulated = simulated,
            Err(_) => self.clear(),
        }
        Some(operation)
    }

    pub fn clear(&mut self) {
        self.operations.clear();
        self.new_ids.clear();
        self.simulated = self.original.clone();
    }

    /// Replace the scan (after Refresh or Apply). Pending operations are kept
    /// only if every one still validates; otherwise they are dropped and false returned.
    pub fn rescan(&mut self, devices: Vec<Device>, tools: &Tools) -> bool {
        self.next_id = self.next_id.max(max_id(&devices) + 1);
        let replayed = self.replay(&devices, tools);
        self.original = devices;
        match replayed {
            Ok(simulated) => {
                self.simulated = simulated;
                true
            }
            Err(_) => {
                self.clear();
                false
            }
        }
    }

    /// Bounds a partition may be resized/moved to: `(min_start, max_end, min_size, max_size)`
    /// given its neighbours, the file system's limits and `Support`.
    ///
    /// `None` when the partition does not exist, is a whole-disk file system or
    /// is on a read-only device. When it cannot move, `min_start` is its start;
    /// when it cannot grow, `max_size` is its size (and `max_end` its end if it
    /// cannot move either); when it cannot shrink, `min_size` is its size.
    pub fn resize_limits(&self, id: u64, tools: &Tools) -> Option<(u64, u64, u64, u64)> {
        let (d, loc) = locate(&self.simulated, id)?;
        let dev = &self.simulated[d];
        let p = get(dev, loc);
        if dev.read_only || p.role == Role::WholeDisk {
            return None;
        }
        let fixed = Some((p.start, p.end(), p.size, p.size));
        if !tools.has("parted") || p.busy() && p.role == Role::Extended {
            return fixed;
        }
        let (lo, hi) = room(dev, loc);
        // Aligned room, never smaller than where the partition already is.
        let lo = align_up(lo).min(p.start);
        let hi = align_down(hi).max(p.end());
        if p.role == Role::Extended {
            // It must keep holding its logicals; while it holds any, its start
            // stays (the EBR chain begins there: the table tools drop every
            // logical when it moves), so only its end can change.
            return Some(match children_span(p) {
                Some((_, last)) => (p.start, hi, (align_up(last).min(p.end()) - p.start).min(p.size), hi - p.start),
                None => (lo, hi, MIB.min(p.size), hi - lo),
            });
        }
        let sup = support(&p.fs, tools);
        let busy = p.busy();
        let can_move = sup.moves && !busy;
        let can_grow = sup.grow && (!busy || sup.grow_online);
        let can_shrink = sup.shrink && !busy;
        let min_start = if can_move { lo } else { p.start };
        let max_end = if can_move || can_grow { hi } else { p.end() };
        let max_size = if can_grow { (max_end - min_start).min(sup.max_size).max(p.size) } else { p.size };
        let min_size = if can_shrink {
            match shrink_floor(p) {
                Ok(floor) => align_up(floor.max(sup.min_size)).max(MIB).min(p.size),
                Err(_) => p.size,
            }
        } else {
            p.size
        };
        Some((min_start, max_end, min_size, max_size.max(min_size)))
    }

    /// The steps for every pending operation, in order, and the `expect`
    /// snapshots of every device they touch (from `original`).
    pub fn plan(&self, tools: &Tools) -> Result<(Vec<Device>, Vec<Step>), Refusal> {
        let mut state = self.original.clone();
        let mut steps = Vec::new();
        for (operation, new_id) in self.operations.iter().zip(&self.new_ids) {
            let before = state.clone();
            let id = apply(&mut state, operation, tools, new_id.unwrap_or(0))?;
            steps.extend(steps_for(&before, &state, operation, id, tools)?);
        }
        let mut paths: Vec<String> = Vec::new();
        for step in &steps {
            for device in step.devices() {
                if !paths.contains(&device) {
                    paths.push(device);
                }
            }
        }
        let expect = paths
            .iter()
            .map(|path| self.original.iter().find(|d| &d.path == path).cloned().ok_or_else(|| Refusal::Other(format!("{path} is not a scanned device"))))
            .collect::<Result<Vec<_>, _>>()?;
        Ok((expect, steps))
    }

    fn replay(&self, devices: &[Device], tools: &Tools) -> Result<Vec<Device>, Refusal> {
        let mut state = devices.to_vec();
        for (operation, new_id) in self.operations.iter().zip(&self.new_ids) {
            let id = apply(&mut state, operation, tools, new_id.unwrap_or(0))?;
            if id != *new_id {
                return Err(Refusal::Other("partition id changed".into()));
            }
        }
        Ok(state)
    }
}

fn all_tools() -> Tools { Tools::with(crate::caps::KNOWN_TOOLS) }

fn max_id(devices: &[Device]) -> u64 {
    devices.iter().flat_map(|d| d.partitions.iter().flat_map(|p| std::iter::once(p.id).chain(p.children.iter().map(|c| c.id)))).max().unwrap_or(0)
}

/// Where a partition is in a device: a top-level entry or a logical inside the extended one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Loc {
    Top(usize),
    Child(usize, usize),
}

fn locate(devices: &[Device], id: u64) -> Option<(usize, Loc)> {
    for (d, dev) in devices.iter().enumerate() {
        for (i, p) in dev.partitions.iter().enumerate() {
            if p.id == id && !p.is_free() {
                return Some((d, Loc::Top(i)));
            }
            if let Some(j) = p.children.iter().position(|c| c.id == id && !c.is_free()) {
                return Some((d, Loc::Child(i, j)));
            }
        }
    }
    None
}

fn get(dev: &Device, loc: Loc) -> &Partition {
    match loc {
        Loc::Top(i) => &dev.partitions[i],
        Loc::Child(i, j) => &dev.partitions[i].children[j],
    }
}

fn get_mut(dev: &mut Device, loc: Loc) -> &mut Partition {
    match loc {
        Loc::Top(i) => &mut dev.partitions[i],
        Loc::Child(i, j) => &mut dev.partitions[i].children[j],
    }
}

fn find_part(devices: &[Device], id: u64) -> Result<(&Device, &Partition), Refusal> {
    let (d, loc) = locate(devices, id).ok_or(Refusal::NoSuchPartition)?;
    Ok((&devices[d], get(&devices[d], loc)))
}

fn device_index(devices: &[Device], path: &str) -> Result<usize, Refusal> {
    devices.iter().position(|d| d.path == path).ok_or(Refusal::NoSuchPartition)
}

fn need_parted(tools: &Tools) -> Result<(), Refusal> {
    if tools.has("parted") { Ok(()) } else { Err(Refusal::Unsupported) }
}

fn extended_index(dev: &Device) -> Option<usize> { dev.partitions.iter().position(|p| p.role == Role::Extended) }

/// (first start, last end) of the logicals inside an extended partition.
fn children_span(ext: &Partition) -> Option<(u64, u64)> {
    let first = ext.children.iter().filter(|c| !c.is_free()).map(|c| c.start).min()?;
    let last = ext.children.iter().filter(|c| !c.is_free()).map(|c| c.end()).max()?;
    Some((first, last))
}

/// File systems whose size is not tied to the partition (nothing to resize).
fn fs_size_free(fs: &FsKind) -> bool {
    matches!(fs, FsKind::Unformatted | FsKind::Cleared | FsKind::Unknown(_) | FsKind::Luks | FsKind::Unallocated)
}

/// Smallest size the file system on `p` can be shrunk to: the probed minimum,
/// or the used space + 5 %. Swap and kinds without a file system have no floor.
fn shrink_floor(p: &Partition) -> Result<u64, Refusal> {
    if fs_size_free(&p.fs) || p.fs == FsKind::Swap {
        return Ok(0);
    }
    match (p.minimum, p.used) {
        (Some(minimum), _) => Ok(minimum),
        (None, Some(used)) => Ok(used + used / 20),
        (None, None) => Err(Refusal::UsageUnknown),
    }
}

/// The region an existing partition may occupy: its own bounds plus the free
/// space up to its neighbours (for a logical, keeping 1 MiB for its own EBR
/// and for the next logical's).
fn room(dev: &Device, loc: Loc) -> (u64, u64) {
    match loc {
        Loc::Top(i) => {
            let p = &dev.partitions[i];
            let others = || dev.partitions.iter().enumerate().filter(move |(j, q)| *j != i && !q.is_free()).map(|(_, q)| q);
            let prev = others().filter(|q| q.end() <= p.start).map(Partition::end).max().unwrap_or(0).max(dev.first_usable());
            let next = others().filter(|q| q.start >= p.end()).map(|q| q.start).min().unwrap_or(u64::MAX).min(dev.last_usable());
            (prev.min(p.start), next.max(p.end()))
        }
        Loc::Child(e, j) => {
            let ext = &dev.partitions[e];
            let p = &ext.children[j];
            let others = || ext.children.iter().enumerate().filter(move |(k, q)| *k != j && !q.is_free()).map(|(_, q)| q);
            let prev = others().filter(|q| q.end() <= p.start).map(Partition::end).max().unwrap_or(0).max(ext.start) + MIB;
            let next = others().filter(|q| q.start >= p.end()).map(|q| q.start.saturating_sub(MIB)).min().unwrap_or(u64::MAX).min(ext.end());
            (prev.min(p.start), next.max(p.end()))
        }
    }
}

fn overlaps(a_start: u64, a_end: u64, b_start: u64, b_end: u64) -> bool { a_start < b_end && b_start < a_end }

/// Whether a new partition of `kind` fits at `start..start+size` on `dev`.
fn check_new_place(dev: &Device, kind: PartKind, start: u64, size: u64) -> Result<(), Refusal> {
    if size == 0 || start % MIB != 0 || size % MIB != 0 {
        return Err(Refusal::Other("start and size must be whole MiB".into()));
    }
    let end = start.checked_add(size).ok_or(Refusal::OutsideDevice)?;
    if start < dev.first_usable() || end > dev.last_usable() {
        return Err(Refusal::OutsideDevice);
    }
    let top = || dev.partitions.iter().filter(|p| !p.is_free());
    match (dev.table, kind) {
        (TableKind::None, _) => Err(Refusal::Other("the device has no partition table".into())),
        (TableKind::Gpt, PartKind::Primary) => {
            if top().any(|p| overlaps(start, end, p.start, p.end())) {
                return Err(Refusal::Overlaps);
            }
            if top().count() >= GPT_MAX_PARTITIONS as usize {
                return Err(Refusal::TableFull);
            }
            Ok(())
        }
        (TableKind::Gpt, _) => Err(Refusal::Unsupported),
        (TableKind::Msdos, PartKind::Primary | PartKind::Extended) => {
            if top().any(|p| overlaps(start, end, p.start, p.end())) {
                return Err(Refusal::Overlaps);
            }
            if top().count() >= 4 || kind == PartKind::Extended && extended_index(dev).is_some() {
                return Err(Refusal::TableFull);
            }
            Ok(())
        }
        (TableKind::Msdos, PartKind::Logical) => {
            let ext = &dev.partitions[extended_index(dev).ok_or(Refusal::TableFull)?];
            if start < ext.start || end > ext.end() {
                return Err(Refusal::TableFull);
            }
            if start < ext.start + MIB
                || ext.children.iter().filter(|c| !c.is_free()).any(|c| overlaps(start - MIB, end, c.start.saturating_sub(MIB), c.end()))
            {
                return Err(Refusal::Overlaps);
            }
            Ok(())
        }
    }
}

fn check_label(label: &str, sup: &Support) -> Result<(), Refusal> {
    if label.len() > sup.label_max { Err(Refusal::LabelTooLong { maximum: sup.label_max }) } else { Ok(()) }
}

fn check_name(dev: &Device, name: &str) -> Result<(), Refusal> {
    if name.is_empty() {
        return Ok(());
    }
    if dev.table != TableKind::Gpt {
        return Err(Refusal::Unsupported);
    }
    if name.encode_utf16().count() > GPT_NAME_MAX {
        return Err(Refusal::LabelTooLong { maximum: GPT_NAME_MAX });
    }
    Ok(())
}

fn formattable(fs: &FsKind) -> bool { FsKind::FORMATTABLE.contains(fs) || *fs == FsKind::Unformatted }

/// MS-DOS: logicals are numbered 5.. in on-disk order (as the table reads back
/// after parted rewrites the EBR chain). Existing partitions whose number
/// changes get the matching kernel path.
fn renumber_logicals(dev: &mut Device) {
    if dev.table != TableKind::Msdos {
        return;
    }
    let path = dev.path.clone();
    for ext in dev.partitions.iter_mut().filter(|p| p.role == Role::Extended) {
        ext.children.sort_by_key(|c| c.start);
        for (k, c) in ext.children.iter_mut().filter(|c| !c.is_free()).enumerate() {
            let number = 5 + k as u32;
            if c.number != Some(number) {
                if c.path.is_some() {
                    c.path = Some(crate::model::partition_path(&path, number));
                }
                c.number = Some(number);
            }
        }
    }
}

fn next_number(dev: &Device, kind: PartKind) -> Result<u32, Refusal> {
    let used: Vec<u32> = dev.partitions.iter().filter_map(|p| p.number).collect();
    let range = match (dev.table, kind) {
        (TableKind::Gpt, _) => 1..=GPT_MAX_PARTITIONS,
        (_, PartKind::Logical) => return Ok(0), // set by renumber_logicals
        _ => 1..=4,
    };
    range.into_iter().find(|n| !used.contains(n)).ok_or(Refusal::TableFull)
}

/// Inserts a new partition on `dev` (in start order, logicals into the extended one) and numbers it.
fn insert(dev: &mut Device, kind: PartKind, mut p: Partition) -> Result<(), Refusal> {
    p.number = Some(next_number(dev, kind)?);
    if kind == PartKind::Logical {
        let e = extended_index(dev).ok_or(Refusal::TableFull)?;
        dev.partitions[e].children.push(p);
        renumber_logicals(dev);
    } else {
        dev.partitions.push(p);
        dev.partitions.sort_by_key(|p| p.start);
    }
    Ok(())
}

fn new_partition(id: u64, kind: PartKind, start: u64, size: u64, fs: FsKind) -> Partition {
    let mut p = Partition::unallocated(start, size, false);
    p.id = id;
    p.role = match kind {
        PartKind::Primary => Role::Primary,
        PartKind::Extended => Role::Extended,
        PartKind::Logical => Role::Logical,
    };
    p.fs = fs;
    p
}

fn kind_of(role: Role) -> PartKind {
    match role {
        Role::Extended => PartKind::Extended,
        Role::Logical => PartKind::Logical,
        _ => PartKind::Primary,
    }
}

/// Usage of a freshly created file system (`None` where there is none).
fn fresh_used(fs: &FsKind) -> Option<u64> { if fs_size_free(fs) { None } else { Some(0) } }

/// Validates `operation` against `devices` and applies it. `new_id` is the id
/// a `Create`/`Paste` gives its partition (returned in `Some`).
fn apply(devices: &mut [Device], operation: &Operation, tools: &Tools, new_id: u64) -> Result<Option<u64>, Refusal> {
    match operation {
        Operation::CreateTable { device, table } => {
            let d = device_index(devices, device)?;
            let dev = &devices[d];
            if dev.read_only {
                return Err(Refusal::ReadOnly);
            }
            if *table == TableKind::None {
                return Err(Refusal::Unsupported);
            }
            if dev.partitions.iter().any(Partition::busy) {
                return Err(Refusal::Busy);
            }
            need_parted(tools)?;
            let dev = &mut devices[d];
            dev.table = *table;
            dev.partitions.clear();
            Ok(None)
        }
        Operation::Create { device, start, size, settings } => {
            let d = device_index(devices, device)?;
            let dev = &devices[d];
            if dev.read_only {
                return Err(Refusal::ReadOnly);
            }
            check_id_free(devices, new_id)?;
            check_new_place(dev, settings.kind, *start, *size)?;
            need_parted(tools)?;
            check_name(dev, &settings.name)?;
            let mut p = if settings.kind == PartKind::Extended {
                if settings.passphrase.is_some() {
                    return Err(Refusal::Unsupported);
                }
                new_partition(new_id, PartKind::Extended, *start, *size, FsKind::Unformatted)
            } else {
                if !formattable(&settings.fs) {
                    return Err(Refusal::Unsupported);
                }
                let sup = support(&settings.fs, tools);
                if !sup.create {
                    return Err(Refusal::Unsupported);
                }
                let mut minimum = sup.min_size;
                if let Some(passphrase) = &settings.passphrase {
                    if !tools.has("cryptsetup") || settings.fs == FsKind::Cleared {
                        return Err(Refusal::Unsupported);
                    }
                    if passphrase.is_empty() {
                        return Err(Refusal::Other("empty passphrase".into()));
                    }
                    minimum += LUKS2_OVERHEAD;
                }
                if *size < minimum {
                    return Err(Refusal::TooSmall { minimum: align_up(minimum) });
                }
                if *size > sup.max_size {
                    return Err(Refusal::TooLarge { maximum: sup.max_size });
                }
                check_label(&settings.label, &sup)?;
                if settings.passphrase.is_some() {
                    let mut p = new_partition(new_id, settings.kind, *start, *size, FsKind::Luks);
                    p.encryption = Some(Encryption {
                        inner_fs: Some(settings.fs.clone()),
                        inner_label: settings.label.clone(),
                        inner_used: fresh_used(&settings.fs),
                        ..Encryption::default()
                    });
                    p
                } else {
                    let mut p = new_partition(new_id, settings.kind, *start, *size, settings.fs.clone());
                    p.label = settings.label.clone();
                    p.used = fresh_used(&settings.fs);
                    p
                }
            };
            p.name = settings.name.clone();
            insert(&mut devices[d], settings.kind, p)?;
            Ok(Some(new_id))
        }
        Operation::Delete { id } => {
            let (d, loc) = locate(devices, *id).ok_or(Refusal::NoSuchPartition)?;
            let dev = &devices[d];
            let p = get(dev, loc);
            if dev.read_only {
                return Err(Refusal::ReadOnly);
            }
            if p.role == Role::WholeDisk {
                return Err(Refusal::Unsupported);
            }
            if p.busy() {
                return Err(Refusal::Busy);
            }
            if p.role == Role::Extended && p.children.iter().any(|c| !c.is_free()) {
                return Err(Refusal::Other("the extended partition still holds logical partitions".into()));
            }
            need_parted(tools)?;
            let dev = &mut devices[d];
            match loc {
                Loc::Top(i) => {
                    dev.partitions.remove(i);
                }
                Loc::Child(i, j) => {
                    dev.partitions[i].children.remove(j);
                    renumber_logicals(dev);
                }
            }
            Ok(None)
        }
        Operation::ResizeMove { id, start, size } => {
            let (d, loc) = locate(devices, *id).ok_or(Refusal::NoSuchPartition)?;
            let dev = &devices[d];
            let p = get(dev, loc);
            let (start, size) = (*start, *size);
            if dev.read_only {
                return Err(Refusal::ReadOnly);
            }
            if p.role == Role::WholeDisk {
                return Err(Refusal::Unsupported);
            }
            if start == p.start && size == p.size {
                return Err(Refusal::Other("nothing to change".into()));
            }
            let end = start.checked_add(size).ok_or(Refusal::OutsideDevice)?;
            let moving = start != p.start;
            let busy = p.busy();
            if busy && (moving || size < p.size || p.role == Role::Extended) {
                return Err(Refusal::Busy);
            }
            need_parted(tools)?;
            if size == 0 || (moving && start % MIB != 0) || (end != p.end() && end % MIB != 0) {
                return Err(Refusal::Other("start and size must be whole MiB".into()));
            }
            let (lo, hi) = room(dev, loc);
            if start < lo || end > hi {
                if start < dev.first_usable().min(p.start) || end > dev.last_usable().max(p.end()) {
                    return Err(Refusal::OutsideDevice);
                }
                if let Loc::Child(e, _) = loc {
                    let ext = &dev.partitions[e];
                    if start < ext.start || end > ext.end() {
                        return Err(Refusal::TableFull);
                    }
                }
                return Err(Refusal::Overlaps);
            }
            if p.role == Role::Extended {
                if let Some((_, last)) = children_span(p) {
                    if moving {
                        return Err(Refusal::Other("the start of an extended partition cannot move while it holds logical partitions".into()));
                    }
                    if end < last {
                        return Err(Refusal::Overlaps);
                    }
                }
            } else {
                let sup = support(&p.fs, tools);
                if moving && !sup.moves {
                    return Err(Refusal::Unsupported);
                }
                if size < p.size {
                    if !sup.shrink {
                        return Err(Refusal::Unsupported);
                    }
                    let minimum = shrink_floor(p)?.max(sup.min_size);
                    if size < minimum {
                        return Err(Refusal::TooSmall { minimum: align_up(minimum) });
                    }
                }
                if size > p.size {
                    if !sup.grow {
                        return Err(Refusal::Unsupported);
                    }
                    if busy && !sup.grow_online {
                        return Err(Refusal::Busy);
                    }
                    if size > sup.max_size {
                        return Err(Refusal::TooLarge { maximum: sup.max_size });
                    }
                }
            }
            let dev = &mut devices[d];
            let p = get_mut(dev, loc);
            p.start = start;
            p.size = size;
            dev.partitions.sort_by_key(|p| p.start);
            Ok(None)
        }
        Operation::Paste { source, device, start, size, new_uuid } => {
            let (_, src) = find_part(devices, *source)?;
            let src = src.clone();
            if src.role == Role::Extended {
                return Err(Refusal::Unsupported);
            }
            if src.busy() {
                return Err(Refusal::Busy);
            }
            let sup = support(&src.fs, tools);
            if !sup.copy {
                return Err(Refusal::Unsupported);
            }
            let d = device_index(devices, device)?;
            let dev = &devices[d];
            if dev.read_only {
                return Err(Refusal::ReadOnly);
            }
            check_id_free(devices, new_id)?;
            let end = start.saturating_add(*size);
            let kind = match extended_index(dev) {
                Some(e) if dev.table == TableKind::Msdos && overlaps(*start, end, dev.partitions[e].start, dev.partitions[e].end()) => PartKind::Logical,
                _ => PartKind::Primary,
            };
            check_new_place(dev, kind, *start, *size)?;
            need_parted(tools)?;
            if *size < src.size {
                return Err(Refusal::TooSmall { minimum: align_up(src.size) });
            }
            if *size > src.size && sup.grow && *size > sup.max_size {
                return Err(Refusal::TooLarge { maximum: sup.max_size.max(src.size) });
            }
            if *new_uuid && !sup.uuid {
                return Err(Refusal::Unsupported);
            }
            let mut p = new_partition(new_id, kind, *start, *size, src.fs.clone());
            p.label = src.label.clone();
            p.uuid = if *new_uuid { String::new() } else { src.uuid.clone() };
            p.used = src.used;
            p.minimum = src.minimum;
            p.encryption = src.encryption.as_ref().map(|e| Encryption {
                open: false,
                cleartext_path: None,
                inner_mount_points: Vec::new(),
                ..e.clone()
            });
            insert(&mut devices[d], kind, p)?;
            Ok(Some(new_id))
        }
        Operation::Format { id, fs } => {
            let (d, loc) = locate(devices, *id).ok_or(Refusal::NoSuchPartition)?;
            let dev = &devices[d];
            let p = get(dev, loc);
            if dev.read_only {
                return Err(Refusal::ReadOnly);
            }
            if p.role == Role::Extended || !formattable(fs) {
                return Err(Refusal::Unsupported);
            }
            if p.busy() {
                return Err(Refusal::Busy);
            }
            let sup = support(fs, tools);
            if !sup.create {
                return Err(Refusal::Unsupported);
            }
            if dev.table != TableKind::None {
                need_parted(tools)?;
            }
            if p.size < sup.min_size {
                return Err(Refusal::TooSmall { minimum: align_up(sup.min_size) });
            }
            if p.size > sup.max_size {
                return Err(Refusal::TooLarge { maximum: sup.max_size });
            }
            let p = get_mut(&mut devices[d], loc);
            p.fs = fs.clone();
            p.label.clear();
            p.uuid.clear();
            p.used = fresh_used(fs);
            p.minimum = None;
            p.encryption = None;
            p.type_id.clear();
            Ok(None)
        }
        Operation::Label { id, label } => {
            let (d, loc) = locate(devices, *id).ok_or(Refusal::NoSuchPartition)?;
            let dev = &devices[d];
            let p = get(dev, loc);
            if dev.read_only {
                return Err(Refusal::ReadOnly);
            }
            let sup = support(&p.fs, tools);
            if p.role == Role::Extended || !sup.label {
                return Err(Refusal::Unsupported);
            }
            check_label(label, &sup)?;
            if p.busy() && !sup.label_online {
                return Err(Refusal::Busy);
            }
            get_mut(&mut devices[d], loc).label = label.clone();
            Ok(None)
        }
        Operation::Name { id, name } => {
            let (d, loc) = locate(devices, *id).ok_or(Refusal::NoSuchPartition)?;
            let dev = &devices[d];
            if dev.read_only {
                return Err(Refusal::ReadOnly);
            }
            if dev.table != TableKind::Gpt {
                return Err(Refusal::Unsupported);
            }
            check_name(dev, name)?;
            need_parted(tools)?;
            if get(dev, loc).name == *name {
                return Err(Refusal::Other("nothing to change".into()));
            }
            get_mut(&mut devices[d], loc).name = name.clone();
            Ok(None)
        }
        Operation::NewUuid { id } => {
            let (d, loc) = locate(devices, *id).ok_or(Refusal::NoSuchPartition)?;
            let dev = &devices[d];
            let p = get(dev, loc);
            if dev.read_only {
                return Err(Refusal::ReadOnly);
            }
            if p.role == Role::Extended || !support(&p.fs, tools).uuid {
                return Err(Refusal::Unsupported);
            }
            if p.busy() {
                return Err(Refusal::Busy);
            }
            get_mut(&mut devices[d], loc).uuid.clear();
            Ok(None)
        }
        Operation::Flags { id, flags } => {
            let (d, loc) = locate(devices, *id).ok_or(Refusal::NoSuchPartition)?;
            let dev = &devices[d];
            let p = get(dev, loc);
            if dev.read_only {
                return Err(Refusal::ReadOnly);
            }
            if p.role == Role::WholeDisk || flags.iter().any(|f| !f.available_on(dev.table)) {
                return Err(Refusal::Unsupported);
            }
            need_parted(tools)?;
            let mut wanted = flags.clone();
            wanted.sort();
            wanted.dedup();
            let mut current = p.flags.clone();
            current.sort();
            current.dedup();
            if wanted == current {
                return Err(Refusal::Other("nothing to change".into()));
            }
            get_mut(&mut devices[d], loc).flags = wanted;
            Ok(None)
        }
        Operation::Check { id } => {
            let (d, loc) = locate(devices, *id).ok_or(Refusal::NoSuchPartition)?;
            let dev = &devices[d];
            let p = get(dev, loc);
            if dev.read_only {
                return Err(Refusal::ReadOnly);
            }
            if p.role == Role::Extended || !support(&p.fs, tools).check {
                return Err(Refusal::Unsupported);
            }
            if p.busy() {
                return Err(Refusal::Busy);
            }
            Ok(None)
        }
    }
}

fn check_id_free(devices: &[Device], id: u64) -> Result<(), Refusal> {
    if id == 0 || locate(devices, id).is_some() { Err(Refusal::Other(format!("partition id {id} is in use"))) } else { Ok(()) }
}

fn part_ref(dev: &Device, p: &Partition) -> Result<PartRef, Refusal> {
    let number = match p.role {
        Role::WholeDisk => 0,
        _ => p.number.ok_or_else(|| Refusal::Other("partition without a table number".into()))?,
    };
    Ok(PartRef { device: dev.path.clone(), number })
}

/// Steps for one operation; `before`/`after` are the states around it and
/// `new_id` what `apply` returned.
fn steps_for(before: &[Device], after: &[Device], operation: &Operation, new_id: Option<u64>, tools: &Tools) -> Result<Vec<Step>, Refusal> {
    let mut steps = Vec::new();
    let created = || -> Result<(&Device, &Partition), Refusal> { find_part(after, new_id.ok_or(Refusal::NoSuchPartition)?) };
    match operation {
        Operation::CreateTable { device, table } => steps.push(Step::CreateTable { device: device.clone(), table: *table }),
        Operation::Create { device, start, size, settings } => {
            let (dev, p) = created()?;
            let part = part_ref(dev, p)?;
            steps.push(Step::CreatePartition {
                device: device.clone(),
                number: part.number,
                kind: settings.kind,
                start: *start,
                size: *size,
                type_fs: if settings.kind == PartKind::Extended { p.fs.clone() } else if settings.passphrase.is_some() { FsKind::Luks } else { settings.fs.clone() },
            });
            if settings.kind != PartKind::Extended {
                match &settings.passphrase {
                    Some(passphrase) => steps.push(Step::FormatEncrypted {
                        part: part.clone(),
                        fs: settings.fs.clone(),
                        label: settings.label.clone(),
                        passphrase: passphrase.clone(),
                    }),
                    None if settings.fs == FsKind::Unformatted => {}
                    None => steps.push(Step::Format { part: part.clone(), fs: settings.fs.clone(), label: settings.label.clone() }),
                }
            }
            // The GPT name given in the New Partition dialog.
            if !settings.name.is_empty() {
                steps.push(Step::SetName { part, name: settings.name.clone() });
            }
        }
        Operation::Delete { id } => {
            let (dev, p) = find_part(before, *id)?;
            steps.push(Step::DeletePartition { part: part_ref(dev, p)? });
        }
        Operation::ResizeMove { id, start, size } => {
            let (dev, p) = find_part(before, *id)?;
            let part = part_ref(dev, p)?;
            let (start, size) = (*start, *size);
            let (old_start, old_size) = (p.start, p.size);
            let device = dev.path.clone();
            let fs = p.fs.clone();
            let has_fs = p.role != Role::Extended && !fs_size_free(&fs);
            let swap = fs == FsKind::Swap;
            if p.role == Role::Extended {
                steps.push(Step::SetBounds { part, start, size });
            } else if size < old_size {
                if has_fs && !swap {
                    steps.push(Step::ResizeFs { part: part.clone(), fs: fs.clone(), size: Some(size) });
                }
                steps.push(Step::SetBounds { part: part.clone(), start: old_start, size });
                if start != old_start {
                    steps.push(Step::MoveData { device, from: old_start, to: start, length: size });
                    steps.push(Step::SetBounds { part: part.clone(), start, size });
                }
                if swap {
                    steps.push(Step::ResizeFs { part, fs, size: None });
                }
            } else if size > old_size {
                if start != old_start {
                    steps.push(Step::MoveData { device, from: old_start, to: start, length: old_size });
                }
                steps.push(Step::SetBounds { part: part.clone(), start, size });
                if has_fs {
                    steps.push(Step::ResizeFs { part, fs, size: None });
                }
            } else {
                steps.push(Step::MoveData { device, from: old_start, to: start, length: old_size });
                steps.push(Step::SetBounds { part, start, size });
            }
        }
        Operation::Paste { source, device, start, size, new_uuid } => {
            let (tdev, target) = created()?;
            let target_ref = part_ref(tdev, target)?;
            // The source's number as the table has it once the target exists.
            let (sdev, src) = find_part(after, *source)?;
            let source_ref = part_ref(sdev, src)?;
            let fs = src.fs.clone();
            steps.push(Step::CreatePartition {
                device: device.clone(),
                number: target_ref.number,
                kind: kind_of(target.role),
                start: *start,
                size: *size,
                type_fs: fs.clone(),
            });
            steps.push(Step::CopyData { source: source_ref, target: target_ref.clone(), length: src.size });
            if *new_uuid {
                steps.push(Step::NewUuid { part: target_ref.clone(), fs: fs.clone() });
            }
            if *size > src.size && !fs_size_free(&fs) && support(&fs, tools).grow {
                steps.push(Step::ResizeFs { part: target_ref, fs, size: None });
            }
        }
        Operation::Format { id, fs } => {
            let (dev, p) = find_part(before, *id)?;
            // "Unformatted" is written as a wipe.
            let fs = if *fs == FsKind::Unformatted { FsKind::Cleared } else { fs.clone() };
            steps.push(Step::Format { part: part_ref(dev, p)?, fs, label: String::new() });
        }
        Operation::Label { id, label } => {
            let (dev, p) = find_part(before, *id)?;
            steps.push(Step::SetLabel { part: part_ref(dev, p)?, fs: p.fs.clone(), label: label.clone() });
        }
        Operation::Name { id, name } => {
            let (dev, p) = find_part(before, *id)?;
            steps.push(Step::SetName { part: part_ref(dev, p)?, name: name.clone() });
        }
        Operation::NewUuid { id } => {
            let (dev, p) = find_part(before, *id)?;
            steps.push(Step::NewUuid { part: part_ref(dev, p)?, fs: p.fs.clone() });
        }
        Operation::Flags { id, .. } => {
            let (dev, p) = find_part(before, *id)?;
            let (_, q) = find_part(after, *id)?;
            let part = part_ref(dev, p)?;
            for flag in Flag::ALL {
                let on = q.flags.contains(&flag);
                if p.flags.contains(&flag) != on {
                    steps.push(Step::SetFlag { part: part.clone(), flag, on });
                }
            }
        }
        Operation::Check { id } => {
            let (dev, p) = find_part(before, *id)?;
            let part = part_ref(dev, p)?;
            steps.push(Step::Check { part: part.clone(), fs: p.fs.clone() });
            if !fs_size_free(&p.fs) && support(&p.fs, tools).grow {
                steps.push(Step::ResizeFs { part, fs: p.fs.clone(), size: None });
            }
        }
    }
    Ok(steps)
}
