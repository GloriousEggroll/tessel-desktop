//! What Apply sends to the helper. A step names an operation and its targets;
//! the helper builds the command lines itself and checks every target.
//! Offsets and sizes are bytes; the helper converts to the device's sectors
//! and refuses values that are not whole sectors.

use crate::caps::FsKind;
use crate::model::{Flag, TableKind};
use serde_json::{json, Value};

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

impl PartRef {
    /// `{"device": "/dev/sda", "number": 2}` (`number` 0: the whole device).
    pub fn to_json(&self) -> Value { json!({"device": self.device, "number": self.number}) }

    pub fn from_json(value: &Value) -> Option<PartRef> {
        let o = value.as_object()?;
        Some(PartRef { device: o.get("device")?.as_str()?.to_string(), number: u32::try_from(o.get("number")?.as_u64()?).ok()? })
    }
}

impl PartKind {
    /// "primary", "extended", "logical".
    pub fn id(self) -> &'static str {
        match self {
            PartKind::Primary => "primary",
            PartKind::Extended => "extended",
            PartKind::Logical => "logical",
        }
    }

    pub fn from_id(id: &str) -> Option<PartKind> {
        match id {
            "primary" => Some(PartKind::Primary),
            "extended" => Some(PartKind::Extended),
            "logical" => Some(PartKind::Logical),
            _ => None,
        }
    }
}

impl Step {
    /// `{"op": "create-table"|"create-partition"|…, …fields}`; `passphrase` is included
    /// (the request goes to the helper's stdin only).
    ///
    /// Exact shapes (numbers are JSON integers, bytes; `<part>` is
    /// `{"device": "/dev/sda", "number": 2}` where number 0 means the whole
    /// device; `<fs>` is `FsKind::id()`; `<table>` is "gpt" | "msdos" | "none";
    /// `<kind>` is "primary" | "extended" | "logical"; `<flag>` is `Flag::parted_name()`):
    ///
    /// ```text
    /// {"op": "create-table",     "device": "/dev/sda", "table": <table>}
    /// {"op": "create-partition", "device": "/dev/sda", "number": 2, "kind": <kind>, "start": 1048576, "size": 1048576, "type_fs": <fs>}
    /// {"op": "delete-partition", "part": <part>}
    /// {"op": "set-bounds",       "part": <part>, "start": 1048576, "size": 1048576}
    /// {"op": "move-data",        "device": "/dev/sda", "from": 1048576, "to": 2097152, "length": 1048576}
    /// {"op": "copy-data",        "source": <part>, "target": <part>, "length": 1048576}
    /// {"op": "format",           "part": <part>, "fs": <fs>, "label": "Data"}
    /// {"op": "format-encrypted", "part": <part>, "fs": <fs>, "label": "Data", "passphrase": "secret"}
    /// {"op": "resize-fs",        "part": <part>, "fs": <fs>, "size": 1048576}   (size null: fill the partition)
    /// {"op": "check",            "part": <part>, "fs": <fs>}
    /// {"op": "set-label",        "part": <part>, "fs": <fs>, "label": "Data"}
    /// {"op": "new-uuid",         "part": <part>, "fs": <fs>}
    /// {"op": "set-name",         "part": <part>, "name": "EFI system"}
    /// {"op": "set-flag",         "part": <part>, "flag": <flag>, "on": true}
    /// ```
    ///
    /// `from_json` accepts exactly these (extra keys are ignored, a missing or
    /// mistyped key gives `None`).
    pub fn to_json(&self) -> Value {
        match self {
            Step::CreateTable { device, table } => json!({"op": "create-table", "device": device, "table": table.id()}),
            Step::CreatePartition { device, number, kind, start, size, type_fs } => json!({
                "op": "create-partition", "device": device, "number": number, "kind": kind.id(),
                "start": start, "size": size, "type_fs": type_fs.id(),
            }),
            Step::DeletePartition { part } => json!({"op": "delete-partition", "part": part.to_json()}),
            Step::SetBounds { part, start, size } => json!({"op": "set-bounds", "part": part.to_json(), "start": start, "size": size}),
            Step::MoveData { device, from, to, length } => json!({"op": "move-data", "device": device, "from": from, "to": to, "length": length}),
            Step::CopyData { source, target, length } => json!({"op": "copy-data", "source": source.to_json(), "target": target.to_json(), "length": length}),
            Step::Format { part, fs, label } => json!({"op": "format", "part": part.to_json(), "fs": fs.id(), "label": label}),
            Step::FormatEncrypted { part, fs, label, passphrase } => json!({
                "op": "format-encrypted", "part": part.to_json(), "fs": fs.id(), "label": label, "passphrase": passphrase,
            }),
            Step::ResizeFs { part, fs, size } => json!({"op": "resize-fs", "part": part.to_json(), "fs": fs.id(), "size": size}),
            Step::Check { part, fs } => json!({"op": "check", "part": part.to_json(), "fs": fs.id()}),
            Step::SetLabel { part, fs, label } => json!({"op": "set-label", "part": part.to_json(), "fs": fs.id(), "label": label}),
            Step::NewUuid { part, fs } => json!({"op": "new-uuid", "part": part.to_json(), "fs": fs.id()}),
            Step::SetName { part, name } => json!({"op": "set-name", "part": part.to_json(), "name": name}),
            Step::SetFlag { part, flag, on } => json!({"op": "set-flag", "part": part.to_json(), "flag": flag.parted_name(), "on": on}),
        }
    }

    pub fn from_json(value: &Value) -> Option<Step> {
        let o = value.as_object()?;
        let str_of = |key: &str| -> Option<String> { Some(o.get(key)?.as_str()?.to_string()) };
        let u64_of = |key: &str| -> Option<u64> { o.get(key)?.as_u64() };
        let part_of = |key: &str| -> Option<PartRef> { PartRef::from_json(o.get(key)?) };
        let fs_of = || -> Option<FsKind> { Some(FsKind::from_id(o.get("fs")?.as_str()?)) };
        let part = || part_of("part");
        Some(match o.get("op")?.as_str()? {
            "create-table" => Step::CreateTable { device: str_of("device")?, table: TableKind::from_id(o.get("table")?.as_str()?)? },
            "create-partition" => Step::CreatePartition {
                device: str_of("device")?,
                number: u32::try_from(u64_of("number")?).ok()?,
                kind: PartKind::from_id(o.get("kind")?.as_str()?)?,
                start: u64_of("start")?,
                size: u64_of("size")?,
                type_fs: FsKind::from_id(o.get("type_fs")?.as_str()?),
            },
            "delete-partition" => Step::DeletePartition { part: part()? },
            "set-bounds" => Step::SetBounds { part: part()?, start: u64_of("start")?, size: u64_of("size")? },
            "move-data" => Step::MoveData { device: str_of("device")?, from: u64_of("from")?, to: u64_of("to")?, length: u64_of("length")? },
            "copy-data" => Step::CopyData { source: part_of("source")?, target: part_of("target")?, length: u64_of("length")? },
            "format" => Step::Format { part: part()?, fs: fs_of()?, label: str_of("label")? },
            "format-encrypted" => Step::FormatEncrypted { part: part()?, fs: fs_of()?, label: str_of("label")?, passphrase: str_of("passphrase")? },
            "resize-fs" => Step::ResizeFs {
                part: part()?,
                fs: fs_of()?,
                size: match o.get("size")? {
                    Value::Null => None,
                    v => Some(v.as_u64()?),
                },
            },
            "check" => Step::Check { part: part()?, fs: fs_of()? },
            "set-label" => Step::SetLabel { part: part()?, fs: fs_of()?, label: str_of("label")? },
            "new-uuid" => Step::NewUuid { part: part()?, fs: fs_of()? },
            "set-name" => Step::SetName { part: part()?, name: str_of("name")? },
            "set-flag" => Step::SetFlag {
                part: part()?,
                flag: Flag::from_parted_name(o.get("flag")?.as_str()?)?,
                on: o.get("on")?.as_bool()?,
            },
            _ => return None,
        })
    }

    /// Every whole-disk device the step touches (for the `expect` check).
    pub fn devices(&self) -> Vec<String> {
        match self {
            Step::CreateTable { device, .. } | Step::CreatePartition { device, .. } | Step::MoveData { device, .. } => vec![device.clone()],
            Step::CopyData { source, target, .. } => {
                if source.device == target.device { vec![source.device.clone()] } else { vec![source.device.clone(), target.device.clone()] }
            }
            Step::DeletePartition { part }
            | Step::SetBounds { part, .. }
            | Step::Format { part, .. }
            | Step::FormatEncrypted { part, .. }
            | Step::ResizeFs { part, .. }
            | Step::Check { part, .. }
            | Step::SetLabel { part, .. }
            | Step::NewUuid { part, .. }
            | Step::SetName { part, .. }
            | Step::SetFlag { part, .. } => vec![part.device.clone()],
        }
    }
}
