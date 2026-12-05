//! The request on stdin, parsed strictly: unknown fields, ops and values are
//! refused. Shapes (DESIGN.md "Helper protocol", engine `Step::to_json`,
//! `Device::to_json`):
//!
//! ```text
//! {"version": 1, "expect": [Snapshot…], "steps": [Step…]}
//! {"version": 1, "probe": [{"path": "/dev/sda2", "fs": "ext4"}…]}
//! Snapshot: {"path","size","logical_sector","table":"gpt|msdos|none",
//!            "partitions":[{"number","start","size","fs","children":[…]}]}
//! Step: {"op": "create-table", "device", "table"}
//!       {"op": "create-partition", "device", "number", "kind", "start", "size", "type_fs"}
//!       {"op": "delete-partition", "part"}
//!       {"op": "set-bounds", "part", "start", "size"}
//!       {"op": "move-data", "device", "from", "to", "length"}
//!       {"op": "copy-data", "source", "target", "length"}
//!       {"op": "format", "part", "fs", "label"}
//!       {"op": "format-encrypted", "part", "fs", "label", "passphrase"}
//!       {"op": "resize-fs", "part", "fs", "size": null|bytes}
//!       {"op": "check", "part", "fs"}
//!       {"op": "set-label", "part", "fs", "label"}
//!       {"op": "new-uuid", "part", "fs"}
//!       {"op": "set-name", "part", "name"}
//!       {"op": "set-flag", "part", "flag", "on"}
//! part: {"device": "/dev/sda", "number": 2} (0: the whole device)
//! ```
//!
//! The parsing is the helper's own (it does not call `Step::from_json`) so the
//! root process decides for itself what it accepts.

use crate::fsinfo;
use serde_json::{Map, Value};
use tessel_disks_engine::caps::FsKind;
use tessel_disks_engine::model::{Flag, TableKind};
use tessel_disks_engine::steps::{PartKind, PartRef, Step};

pub const MAX_STEPS: usize = 1024;
pub const MAX_PROBES: usize = 256;
pub const MAX_PASSPHRASE: usize = 1024;

#[derive(Clone, Debug, PartialEq)]
pub struct SnapPart {
    /// `None` (or 0) only for a file system on a device without a table.
    pub number: Option<u32>,
    pub start: u64,
    pub size: u64,
    pub fs: String,
    pub children: Vec<SnapPart>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Snapshot {
    pub path: String,
    pub size: u64,
    pub logical_sector: u64,
    pub table: TableKind,
    pub partitions: Vec<SnapPart>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ProbeItem {
    pub path: String,
    pub fs: FsKind,
}

#[derive(Debug, PartialEq)]
pub enum Request {
    Apply { expect: Vec<Snapshot>, steps: Vec<Step> },
    Probe(Vec<ProbeItem>),
}

type R<T> = Result<T, String>;

/// The object `value` with exactly `required` keys plus any of `optional`.
fn object<'a>(value: &'a Value, what: &str, required: &[&str], optional: &[&str]) -> R<&'a Map<String, Value>> {
    let map = value.as_object().ok_or_else(|| format!("{what} is not an object"))?;
    for key in map.keys() {
        if !required.contains(&key.as_str()) && !optional.contains(&key.as_str()) {
            return Err(format!("unknown field {key:?} in {what}"));
        }
    }
    for key in required {
        if !map.contains_key(*key) {
            return Err(format!("{what} has no {key:?}"));
        }
    }
    Ok(map)
}

fn string<'a>(map: &'a Map<String, Value>, key: &str, what: &str) -> R<&'a str> {
    map[key].as_str().ok_or_else(|| format!("{what}: {key:?} is not a string"))
}

fn uint(map: &Map<String, Value>, key: &str, what: &str) -> R<u64> {
    map[key].as_u64().ok_or_else(|| format!("{what}: {key:?} is not a non-negative integer"))
}

fn number(map: &Map<String, Value>, key: &str, what: &str) -> R<u32> {
    u32::try_from(uint(map, key, what)?).map_err(|_| format!("{what}: {key:?} is too large"))
}

fn boolean(map: &Map<String, Value>, key: &str, what: &str) -> R<bool> {
    map[key].as_bool().ok_or_else(|| format!("{what}: {key:?} is not true or false"))
}

fn fs(map: &Map<String, Value>, key: &str, what: &str) -> R<FsKind> {
    let id = string(map, key, what)?;
    fsinfo::from_id(id).ok_or_else(|| format!("{what}: unknown file system {id:?}"))
}

fn table(id: &str) -> R<TableKind> {
    match id {
        "gpt" => Ok(TableKind::Gpt),
        "msdos" => Ok(TableKind::Msdos),
        "none" => Ok(TableKind::None),
        other => Err(format!("unknown partition table type {other:?}")),
    }
}

fn part_ref(value: &Value, what: &str) -> R<PartRef> {
    let map = object(value, what, &["device", "number"], &[])?;
    Ok(PartRef { device: string(map, "device", what)?.to_string(), number: number(map, "number", what)? })
}

fn part(map: &Map<String, Value>, what: &str) -> R<PartRef> { part_ref(&map["part"], &format!("{what} part")) }

pub fn parse_step(value: &Value, index: usize) -> R<Step> {
    let what = format!("step {index}");
    let op = value.as_object().and_then(|m| m.get("op")).and_then(Value::as_str)
                  .ok_or_else(|| format!("{what} has no \"op\""))?;
    fn keys<'k>(fields: &[&'k str]) -> Vec<&'k str> { std::iter::once("op").chain(fields.iter().copied()).collect() }
    let fields = |required: &[&str], optional: &[&str]| object(value, &what, &keys(required), optional);
    Ok(match op {
        "create-table" => {
            let m = fields(&["device", "table"], &[])?;
            Step::CreateTable { device: string(m, "device", &what)?.into(), table: table(string(m, "table", &what)?)? }
        }
        "create-partition" => {
            let m = fields(&["device", "number", "kind", "start", "size", "type_fs"], &[])?;
            let kind = match string(m, "kind", &what)? {
                "primary" => PartKind::Primary,
                "extended" => PartKind::Extended,
                "logical" => PartKind::Logical,
                other => return Err(format!("{what}: unknown partition kind {other:?}")),
            };
            Step::CreatePartition { device: string(m, "device", &what)?.into(), number: number(m, "number", &what)?, kind,
                                    start: uint(m, "start", &what)?, size: uint(m, "size", &what)?, type_fs: fs(m, "type_fs", &what)? }
        }
        "delete-partition" => Step::DeletePartition { part: part(fields(&["part"], &[])?, &what)? },
        "set-bounds" => {
            let m = fields(&["part", "start", "size"], &[])?;
            Step::SetBounds { part: part(m, &what)?, start: uint(m, "start", &what)?, size: uint(m, "size", &what)? }
        }
        "move-data" => {
            let m = fields(&["device", "from", "to", "length"], &[])?;
            Step::MoveData { device: string(m, "device", &what)?.into(), from: uint(m, "from", &what)?, to: uint(m, "to", &what)?,
                             length: uint(m, "length", &what)? }
        }
        "copy-data" => {
            let m = fields(&["source", "target", "length"], &[])?;
            Step::CopyData { source: part_ref(&m["source"], &format!("{what} source"))?, target: part_ref(&m["target"], &format!("{what} target"))?,
                             length: uint(m, "length", &what)? }
        }
        "format" => {
            let m = fields(&["part", "fs", "label"], &[])?;
            Step::Format { part: part(m, &what)?, fs: fs(m, "fs", &what)?, label: string(m, "label", &what)?.into() }
        }
        "format-encrypted" => {
            let m = fields(&["part", "fs", "label", "passphrase"], &[])?;
            Step::FormatEncrypted { part: part(m, &what)?, fs: fs(m, "fs", &what)?, label: string(m, "label", &what)?.into(),
                                    passphrase: string(m, "passphrase", &what)?.into() }
        }
        "resize-fs" => {
            let m = fields(&["part", "fs"], &["size"])?;
            let size = match m.get("size") {
                None | Some(Value::Null) => None,
                Some(_) => Some(uint(m, "size", &what)?),
            };
            Step::ResizeFs { part: part(m, &what)?, fs: fs(m, "fs", &what)?, size }
        }
        "check" => {
            let m = fields(&["part", "fs"], &[])?;
            Step::Check { part: part(m, &what)?, fs: fs(m, "fs", &what)? }
        }
        "set-label" => {
            let m = fields(&["part", "fs", "label"], &[])?;
            Step::SetLabel { part: part(m, &what)?, fs: fs(m, "fs", &what)?, label: string(m, "label", &what)?.into() }
        }
        "new-uuid" => {
            let m = fields(&["part", "fs"], &[])?;
            Step::NewUuid { part: part(m, &what)?, fs: fs(m, "fs", &what)? }
        }
        "set-name" => {
            let m = fields(&["part", "name"], &[])?;
            Step::SetName { part: part(m, &what)?, name: string(m, "name", &what)?.into() }
        }
        "set-flag" => {
            let m = fields(&["part", "flag", "on"], &[])?;
            let name = string(m, "flag", &what)?;
            let flag = Flag::from_parted_name(name).ok_or_else(|| format!("{what}: unknown flag {name:?}"))?;
            Step::SetFlag { part: part(m, &what)?, flag, on: boolean(m, "on", &what)? }
        }
        other => return Err(format!("{what}: unknown operation {other:?}")),
    })
}

fn snap_part(value: &Value, what: &str, depth: usize) -> R<SnapPart> {
    let m = object(value, what, &["number", "start", "size", "fs"], &["children"])?;
    let number = match &m["number"] {
        Value::Null => None,
        _ => Some(number(m, "number", what)?),
    };
    let children = match m.get("children") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(items)) if depth == 0 => {
            items.iter().enumerate().map(|(i, c)| snap_part(c, &format!("{what} child {i}"), 1)).collect::<R<_>>()?
        }
        Some(Value::Array(items)) if items.is_empty() => Vec::new(),
        Some(_) => return Err(format!("{what}: invalid \"children\"")),
    };
    Ok(SnapPart { number, start: uint(m, "start", what)?, size: uint(m, "size", what)?, fs: string(m, "fs", what)?.into(), children })
}

pub fn parse_snapshot(value: &Value, index: usize) -> R<Snapshot> {
    let what = format!("expect {index}");
    let m = object(value, &what, &["path", "size", "logical_sector", "table", "partitions"], &[])?;
    let partitions = m["partitions"].as_array().ok_or_else(|| format!("{what}: \"partitions\" is not a list"))?;
    if partitions.len() > 256 {
        return Err(format!("{what}: too many partitions"));
    }
    Ok(Snapshot {
        path: string(m, "path", &what)?.into(),
        size: uint(m, "size", &what)?,
        logical_sector: uint(m, "logical_sector", &what)?,
        table: table(string(m, "table", &what)?)?,
        partitions: partitions.iter().enumerate().map(|(i, p)| snap_part(p, &format!("{what} partition {i}"), 0)).collect::<R<_>>()?,
    })
}

pub fn parse(raw: &[u8]) -> R<Request> {
    let value: Value = serde_json::from_slice(raw).map_err(|e| format!("the request is not valid JSON ({})", e.classify_name()))?;
    let map = value.as_object().ok_or("the request is not a JSON object")?;
    if map.contains_key("probe") {
        object(&value, "the request", &["version", "probe"], &[])?;
    } else {
        object(&value, "the request", &["version", "expect", "steps"], &[])?;
    }
    if map["version"].as_u64() != Some(1) {
        return Err("unsupported request version".into());
    }
    if let Some(probe) = map.get("probe") {
        let items = probe.as_array().ok_or("\"probe\" is not a list")?;
        if items.is_empty() || items.len() > MAX_PROBES {
            return Err("\"probe\" must list 1 to 256 file systems".into());
        }
        let items = items.iter().enumerate().map(|(i, item)| {
            let what = format!("probe {i}");
            let m = object(item, &what, &["path", "fs"], &[])?;
            Ok(ProbeItem { path: string(m, "path", &what)?.into(), fs: fs(m, "fs", &what)? })
        }).collect::<R<_>>()?;
        return Ok(Request::Probe(items));
    }
    let expect = map["expect"].as_array().ok_or("\"expect\" is not a list")?;
    let steps = map["steps"].as_array().ok_or("\"steps\" is not a list")?;
    if steps.is_empty() || steps.len() > MAX_STEPS {
        return Err(format!("\"steps\" must list 1 to {MAX_STEPS} steps"));
    }
    if expect.len() > 64 {
        return Err("too many devices in \"expect\"".into());
    }
    Ok(Request::Apply {
        expect: expect.iter().enumerate().map(|(i, s)| parse_snapshot(s, i)).collect::<R<_>>()?,
        steps: steps.iter().enumerate().map(|(i, s)| parse_step(s, i)).collect::<R<_>>()?,
    })
}

trait ClassifyName {
    fn classify_name(&self) -> &'static str;
}

impl ClassifyName for serde_json::Error {
    fn classify_name(&self) -> &'static str {
        match self.classify() {
            serde_json::error::Category::Io => "read error",
            serde_json::error::Category::Syntax => "syntax error",
            serde_json::error::Category::Data => "data error",
            serde_json::error::Category::Eof => "truncated",
        }
    }
}

/// Every whole-disk device a step touches.
pub fn step_devices(step: &Step) -> Vec<&str> {
    match step {
        Step::CreateTable { device, .. } | Step::CreatePartition { device, .. } | Step::MoveData { device, .. } => vec![device],
        Step::CopyData { source, target, .. } => vec![&source.device, &target.device],
        Step::DeletePartition { part } | Step::SetBounds { part, .. } | Step::Format { part, .. } | Step::FormatEncrypted { part, .. }
        | Step::ResizeFs { part, .. } | Step::Check { part, .. } | Step::SetLabel { part, .. } | Step::NewUuid { part, .. }
        | Step::SetName { part, .. } | Step::SetFlag { part, .. } => vec![&part.device],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn p(value: Value) -> R<Request> { parse(value.to_string().as_bytes()) }

    fn snap() -> Value {
        json!({"path": "/dev/sda", "size": 1u64 << 30, "logical_sector": 512, "table": "gpt",
               "partitions": [{"number": 1, "start": 1048576, "size": 1048576, "fs": "ext4", "children": []}]})
    }

    fn step(value: Value) -> R<Step> { parse_step(&value, 0) }

    fn part() -> Value { json!({"device": "/dev/sda", "number": 1}) }

    #[test]
    fn every_op_parses() {
        let pr = PartRef { device: "/dev/sda".into(), number: 1 };
        let cases = vec![
            (json!({"op": "create-table", "device": "/dev/sda", "table": "msdos"}), Step::CreateTable { device: "/dev/sda".into(), table: TableKind::Msdos }),
            (json!({"op": "create-partition", "device": "/dev/sda", "number": 5, "kind": "logical", "start": 2048, "size": 4096, "type_fs": "swap"}),
             Step::CreatePartition { device: "/dev/sda".into(), number: 5, kind: PartKind::Logical, start: 2048, size: 4096, type_fs: FsKind::Swap }),
            (json!({"op": "delete-partition", "part": part()}), Step::DeletePartition { part: pr.clone() }),
            (json!({"op": "set-bounds", "part": part(), "start": 1, "size": 2}), Step::SetBounds { part: pr.clone(), start: 1, size: 2 }),
            (json!({"op": "move-data", "device": "/dev/sda", "from": 1, "to": 2, "length": 3}),
             Step::MoveData { device: "/dev/sda".into(), from: 1, to: 2, length: 3 }),
            (json!({"op": "copy-data", "source": part(), "target": {"device": "/dev/sdb", "number": 2}, "length": 9}),
             Step::CopyData { source: pr.clone(), target: PartRef { device: "/dev/sdb".into(), number: 2 }, length: 9 }),
            (json!({"op": "format", "part": part(), "fs": "fat32", "label": "EFI"}), Step::Format { part: pr.clone(), fs: FsKind::Fat32, label: "EFI".into() }),
            (json!({"op": "format-encrypted", "part": part(), "fs": "ext4", "label": "", "passphrase": "pw"}),
             Step::FormatEncrypted { part: pr.clone(), fs: FsKind::Ext4, label: "".into(), passphrase: "pw".into() }),
            (json!({"op": "resize-fs", "part": part(), "fs": "ext4", "size": null}), Step::ResizeFs { part: pr.clone(), fs: FsKind::Ext4, size: None }),
            (json!({"op": "resize-fs", "part": part(), "fs": "ext4"}), Step::ResizeFs { part: pr.clone(), fs: FsKind::Ext4, size: None }),
            (json!({"op": "resize-fs", "part": part(), "fs": "ntfs", "size": 4096}), Step::ResizeFs { part: pr.clone(), fs: FsKind::Ntfs, size: Some(4096) }),
            (json!({"op": "check", "part": part(), "fs": "xfs"}), Step::Check { part: pr.clone(), fs: FsKind::Xfs }),
            (json!({"op": "set-label", "part": part(), "fs": "btrfs", "label": "x"}), Step::SetLabel { part: pr.clone(), fs: FsKind::Btrfs, label: "x".into() }),
            (json!({"op": "new-uuid", "part": part(), "fs": "swap"}), Step::NewUuid { part: pr.clone(), fs: FsKind::Swap }),
            (json!({"op": "set-name", "part": part(), "name": "root"}), Step::SetName { part: pr.clone(), name: "root".into() }),
            (json!({"op": "set-flag", "part": part(), "flag": "bios_grub", "on": true}), Step::SetFlag { part: pr.clone(), flag: Flag::BiosGrub, on: true }),
        ];
        for (value, expected) in cases {
            assert_eq!(step(value.clone()), Ok(expected), "{value}");
        }
    }

    #[test]
    fn step_refusals() {
        for value in [
            json!({"op": "rm-rf", "device": "/dev/sda"}),
            json!({"device": "/dev/sda", "table": "gpt"}),
            json!({"op": "create-table", "device": "/dev/sda", "table": "gpt", "program": "dd"}),
            json!({"op": "create-table", "device": "/dev/sda", "table": "apm"}),
            json!({"op": "create-table", "device": "/dev/sda"}),
            json!({"op": "create-table", "device": 5, "table": "gpt"}),
            json!({"op": "format", "part": part(), "fs": "zfs", "label": ""}),
            json!({"op": "format", "part": {"device": "/dev/sda", "number": 1, "path": "/x"}, "fs": "ext4", "label": ""}),
            json!({"op": "format", "part": {"device": "/dev/sda", "number": -1}, "fs": "ext4", "label": ""}),
            json!({"op": "set-bounds", "part": part(), "start": 1.5, "size": 2}),
            json!({"op": "set-bounds", "part": part(), "start": "1", "size": 2}),
            json!({"op": "set-flag", "part": part(), "flag": "BOOT", "on": true}),
            json!({"op": "set-flag", "part": part(), "flag": "boot", "on": 1}),
            json!({"op": "create-partition", "device": "/dev/sda", "number": 1, "kind": "weird", "start": 0, "size": 1, "type_fs": "ext4"}),
            json!({"op": "resize-fs", "part": part(), "fs": "ext4", "size": "max"}),
            json!({"op": "check", "part": part(), "fs": "ext4", "extra": null}),
            json!("format"),
        ] {
            assert!(step(value.clone()).is_err(), "{value}");
        }
    }

    #[test]
    fn requests() {
        let apply = json!({"version": 1, "expect": [snap()], "steps": [{"op": "delete-partition", "part": part()}]});
        let Ok(Request::Apply { expect, steps }) = p(apply.clone()) else { panic!() };
        assert_eq!(expect[0].partitions[0].number, Some(1));
        assert_eq!(expect[0].table, TableKind::Gpt);
        assert_eq!(steps.len(), 1);
        let probe = json!({"version": 1, "probe": [{"path": "/dev/sda2", "fs": "ext4"}]});
        assert_eq!(p(probe), Ok(Request::Probe(vec![ProbeItem { path: "/dev/sda2".into(), fs: FsKind::Ext4 }])));

        let mut bad = apply.clone();
        bad["version"] = json!(2);
        assert!(p(bad).is_err());
        let mut bad = apply.clone();
        bad["version"] = json!(1.0);
        assert!(p(bad).is_err());
        let mut bad = apply.clone();
        bad["probe"] = json!([]);
        assert!(p(bad).is_err());
        let mut bad = apply.clone();
        bad["extra"] = json!(true);
        assert!(p(bad).is_err());
        let mut bad = apply.clone();
        bad["steps"] = json!([]);
        assert!(p(bad).is_err());
        let mut bad = apply.clone();
        bad["expect"][0]["model"] = json!("x");
        assert!(p(bad).is_err());
        let mut bad = apply.clone();
        bad["expect"][0]["partitions"][0]["label"] = json!("x");
        assert!(p(bad).is_err());
        let mut bad = apply.clone();
        bad["expect"][0]["partitions"][0]["children"] = json!([{"number": 5, "start": 1, "size": 1, "fs": "ext4",
                                                                "children": [{"number": 6, "start": 1, "size": 1, "fs": "ext4"}]}]);
        assert!(p(bad).is_err());
        assert!(p(json!({"version": 1})).is_err());
        assert!(p(json!({"version": 1, "probe": [{"path": "/dev/sda2"}]})).is_err());
        assert!(p(json!({"version": 1, "probe": [{"path": "/dev/sda2", "fs": "ext4"}], "steps": []})).is_err());
        assert!(parse(b"{\"version\": 1,").is_err());
        assert!(parse(b"[]").is_err());
        assert!(parse(&[0xff, 0xfe]).is_err());
    }

    #[test]
    fn devices_of_steps() {
        let s = Step::CopyData { source: PartRef { device: "/dev/sda".into(), number: 1 },
                                 target: PartRef { device: "/dev/sdb".into(), number: 1 }, length: 1 };
        assert_eq!(step_devices(&s), vec!["/dev/sda", "/dev/sdb"]);
    }
}
