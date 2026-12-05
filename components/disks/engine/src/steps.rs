//! What Apply sends to the helper. A step names an operation and its targets;
//! the helper builds the command lines itself and checks every target.
//! Offsets and sizes are bytes; the helper converts to the device's sectors
//! and refuses values that are not whole sectors.

use crate::caps::FsKind;
use crate::model::{Flag, TableKind};
use serde_json::Value;

/// A partition by whole-disk device and table number; the helper resolves the
/// kernel path through /sys/class/block after re-reading the table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PartRef {
    pub device: String,
    pub number: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PartKind {
    Primary,
    Extended,
    Logical,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    /// Wipe all signatures of the device and write an empty table.
    CreateTable { device: String, table: TableKind },
    /// Add an entry `start..start+size`; `number` is the one the queue expects
    /// the table to give it (the helper checks it). `type_fs` picks the type
    /// GUID/byte (Linux data, swap, EFI, Microsoft basic data, LUKS, LVM, extended).
    CreatePartition { device: String, number: u32, kind: PartKind, start: u64, size: u64, type_fs: FsKind },
    DeletePartition { part: PartRef },
    /// Change the table entry's bounds only (data is not moved).
    SetBounds { part: PartRef, start: u64, size: u64 },
    /// Copy `length` bytes inside one device from `from` to `to` (overlap-safe).
    MoveData { device: String, from: u64, to: u64, length: u64 },
    /// Copy a whole partition's first `length` bytes onto another partition.
    CopyData { source: PartRef, target: PartRef, length: u64 },
    /// Wipe signatures, then create the file system (`Cleared`: wipe only).
    Format { part: PartRef, fs: FsKind, label: String },
    /// LUKS2-format the partition, open it as `name`, create `fs` inside, close it.
    FormatEncrypted { part: PartRef, fs: FsKind, label: String, passphrase: String },
    /// Grow or shrink the file system to `size` bytes (`None`: fill the partition).
    ResizeFs { part: PartRef, fs: FsKind, size: Option<u64> },
    /// Check and repair (non-interactive).
    Check { part: PartRef, fs: FsKind },
    SetLabel { part: PartRef, fs: FsKind, label: String },
    NewUuid { part: PartRef, fs: FsKind },
    /// GPT partition name.
    SetName { part: PartRef, name: String },
    SetFlag { part: PartRef, flag: Flag, on: bool },
}

impl Step {
    /// `{"op": "create-table"|"create-partition"|…, …fields}`; `passphrase` is included
    /// (the request goes to the helper's stdin only).
    pub fn to_json(&self) -> Value { todo!("engine worker") }

    pub fn from_json(value: &Value) -> Option<Step> { todo!("engine worker") }

    /// Every whole-disk device the step touches (for the `expect` check).
    pub fn devices(&self) -> Vec<String> { todo!("engine worker") }
}
