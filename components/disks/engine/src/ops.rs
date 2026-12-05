//! Pending operations (GParted's queue): each is validated against the
//! simulated state left by the ones before it, can be undone from the end,
//! and is turned into helper `Step`s on Apply.

use crate::caps::{FsKind, Tools};
use crate::model::{Device, Flag, TableKind};
use crate::steps::{PartKind, Step};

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
}

/// Round `value` to a multiple of 1 MiB (down or up).
pub fn align_down(value: u64) -> u64 { value / crate::model::MIB * crate::model::MIB }
pub fn align_up(value: u64) -> u64 { value.div_ceil(crate::model::MIB) * crate::model::MIB }

impl Queue {
    /// `devices` as scanned; partition ids must be unique across all devices
    /// (new ones are numbered above the largest).
    pub fn new(devices: Vec<Device>) -> Queue {
        let next_id = devices.iter().flat_map(|d| d.partitions.iter().flat_map(|p| std::iter::once(p.id).chain(p.children.iter().map(|c| c.id))))
            .max().unwrap_or(0) + 1;
        Queue { simulated: devices.clone(), original: devices, operations: Vec::new(), next_id }
    }

    pub fn original(&self) -> &[Device] { &self.original }

    /// The devices as they will be after every pending operation.
    pub fn simulated(&self) -> &[Device] { &self.simulated }

    pub fn operations(&self) -> &[Operation] { &self.operations }

    /// Validate against the simulated state and append. New partitions get ids
    /// from the queue; `Create`/`Paste` return the new id in `Ok(Some(id))`.
    pub fn push(&mut self, operation: Operation, tools: &Tools) -> Result<Option<u64>, Refusal> { todo!("engine worker") }

    /// Remove the last operation and re-simulate.
    pub fn undo(&mut self) -> Option<Operation> { todo!("engine worker") }

    pub fn clear(&mut self) { todo!("engine worker") }

    /// Replace the scan (after Refresh or Apply). Pending operations are kept
    /// only if every one still validates; otherwise they are dropped and false returned.
    pub fn rescan(&mut self, devices: Vec<Device>, tools: &Tools) -> bool { todo!("engine worker") }

    /// Bounds a partition may be resized/moved to: `(min_start, max_end, min_size, max_size)`
    /// given its neighbours, the file system's limits and `Support`.
    pub fn resize_limits(&self, id: u64, tools: &Tools) -> Option<(u64, u64, u64, u64)> { todo!("engine worker") }

    /// The steps for every pending operation, in order, and the `expect`
    /// snapshots of every device they touch (from `original`).
    pub fn plan(&self, tools: &Tools) -> Result<(Vec<Device>, Vec<Step>), Refusal> { todo!("engine worker") }
}
