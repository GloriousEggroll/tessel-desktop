use crate::caps::FsKind;
use crate::model::{Flag, TableKind};
use crate::steps::*;
use serde_json::json;

fn r(device: &str, number: u32) -> PartRef { PartRef { device: device.into(), number } }

fn every_step() -> Vec<Step> {
    vec![
        Step::CreateTable { device: "/dev/sda".into(), table: TableKind::Gpt },
        Step::CreateTable { device: "/dev/sda".into(), table: TableKind::Msdos },
        Step::CreatePartition { device: "/dev/sda".into(), number: 5, kind: PartKind::Logical, start: 1 << 20, size: 2 << 20, type_fs: FsKind::Ext4 },
        Step::CreatePartition { device: "/dev/sda".into(), number: 2, kind: PartKind::Extended, start: 1 << 20, size: 2 << 20, type_fs: FsKind::Unformatted },
        Step::CreatePartition { device: "/dev/sda".into(), number: 1, kind: PartKind::Primary, start: 1 << 20, size: 2 << 20, type_fs: FsKind::Luks },
        Step::DeletePartition { part: r("/dev/sda", 3) },
        Step::SetBounds { part: r("/dev/sda", 3), start: 3 << 20, size: 4 << 20 },
        Step::MoveData { device: "/dev/sda".into(), from: 3 << 20, to: 1 << 20, length: 7 << 20 },
        Step::CopyData { source: r("/dev/sda", 1), target: r("/dev/sdb", 2), length: 9 << 20 },
        Step::Format { part: r("/dev/sda", 0), fs: FsKind::Cleared, label: String::new() },
        Step::FormatEncrypted { part: r("/dev/sda", 1), fs: FsKind::Btrfs, label: "Home".into(), passphrase: "pass phrase".into() },
        Step::ResizeFs { part: r("/dev/sda", 1), fs: FsKind::Ntfs, size: Some(5 << 20) },
        Step::ResizeFs { part: r("/dev/sda", 1), fs: FsKind::Swap, size: None },
        Step::Check { part: r("/dev/sda", 1), fs: FsKind::Fat32 },
        Step::SetLabel { part: r("/dev/sda", 1), fs: FsKind::Unknown("x".into()), label: "Ünïcode".into() },
        Step::NewUuid { part: r("/dev/sda", 1), fs: FsKind::Xfs },
        Step::SetName { part: r("/dev/sda", 1), name: "EFI system partition".into() },
        Step::SetFlag { part: r("/dev/sda", 1), flag: Flag::BiosGrub, on: true },
        Step::SetFlag { part: r("/dev/sda", 1), flag: Flag::NoAutomount, on: false },
    ]
}

#[test]
fn every_step_round_trips() {
    for step in every_step() {
        let v = step.to_json();
        assert_eq!(Step::from_json(&v), Some(step.clone()), "{v}");
        // Through text too, as the helper reads it.
        let text = serde_json::to_string(&v).unwrap();
        assert_eq!(Step::from_json(&serde_json::from_str(&text).unwrap()), Some(step));
    }
    for flag in Flag::ALL {
        let step = Step::SetFlag { part: r("/dev/sda", 1), flag, on: true };
        assert_eq!(Step::from_json(&step.to_json()), Some(step));
    }
}

#[test]
fn exact_json() {
    let s = every_step();
    assert_eq!(s[0].to_json(), json!({"op": "create-table", "device": "/dev/sda", "table": "gpt"}));
    assert_eq!(
        s[2].to_json(),
        json!({"op": "create-partition", "device": "/dev/sda", "number": 5, "kind": "logical", "start": 1048576, "size": 2097152, "type_fs": "ext4"})
    );
    assert_eq!(s[5].to_json(), json!({"op": "delete-partition", "part": {"device": "/dev/sda", "number": 3}}));
    assert_eq!(s[6].to_json(), json!({"op": "set-bounds", "part": {"device": "/dev/sda", "number": 3}, "start": 3145728, "size": 4194304}));
    assert_eq!(s[7].to_json(), json!({"op": "move-data", "device": "/dev/sda", "from": 3145728, "to": 1048576, "length": 7340032}));
    assert_eq!(
        s[8].to_json(),
        json!({"op": "copy-data", "source": {"device": "/dev/sda", "number": 1}, "target": {"device": "/dev/sdb", "number": 2}, "length": 9437184})
    );
    assert_eq!(s[9].to_json(), json!({"op": "format", "part": {"device": "/dev/sda", "number": 0}, "fs": "cleared", "label": ""}));
    assert_eq!(
        s[10].to_json(),
        json!({"op": "format-encrypted", "part": {"device": "/dev/sda", "number": 1}, "fs": "btrfs", "label": "Home", "passphrase": "pass phrase"})
    );
    assert_eq!(s[11].to_json(), json!({"op": "resize-fs", "part": {"device": "/dev/sda", "number": 1}, "fs": "ntfs", "size": 5242880}));
    assert_eq!(s[12].to_json(), json!({"op": "resize-fs", "part": {"device": "/dev/sda", "number": 1}, "fs": "swap", "size": null}));
    assert_eq!(s[13].to_json(), json!({"op": "check", "part": {"device": "/dev/sda", "number": 1}, "fs": "fat32"}));
    assert_eq!(s[14].to_json(), json!({"op": "set-label", "part": {"device": "/dev/sda", "number": 1}, "fs": "unknown:x", "label": "Ünïcode"}));
    assert_eq!(s[15].to_json(), json!({"op": "new-uuid", "part": {"device": "/dev/sda", "number": 1}, "fs": "xfs"}));
    assert_eq!(s[16].to_json(), json!({"op": "set-name", "part": {"device": "/dev/sda", "number": 1}, "name": "EFI system partition"}));
    assert_eq!(s[17].to_json(), json!({"op": "set-flag", "part": {"device": "/dev/sda", "number": 1}, "flag": "bios_grub", "on": true}));
}

#[test]
fn from_json_rejects_bad_steps() {
    let bad = [
        json!({"op": "rm-rf", "device": "/dev/sda"}),
        json!({"device": "/dev/sda", "table": "gpt"}),
        json!({"op": "create-table", "device": "/dev/sda", "table": "sun"}),
        json!({"op": "create-table", "device": 7, "table": "gpt"}),
        json!({"op": "create-partition", "device": "/dev/sda", "number": 1, "kind": "weird", "start": 0, "size": 1, "type_fs": "ext4"}),
        json!({"op": "create-partition", "device": "/dev/sda", "number": 4294967296u64, "kind": "primary", "start": 0, "size": 1, "type_fs": "ext4"}),
        json!({"op": "set-bounds", "part": {"device": "/dev/sda", "number": 1}, "start": -5, "size": 1}),
        json!({"op": "set-bounds", "part": {"device": "/dev/sda"}, "start": 0, "size": 1}),
        json!({"op": "resize-fs", "part": {"device": "/dev/sda", "number": 1}, "fs": "ext4"}),
        json!({"op": "resize-fs", "part": {"device": "/dev/sda", "number": 1}, "fs": "ext4", "size": "big"}),
        json!({"op": "set-flag", "part": {"device": "/dev/sda", "number": 1}, "flag": "sticky", "on": true}),
        json!({"op": "set-flag", "part": {"device": "/dev/sda", "number": 1}, "flag": "boot", "on": 1}),
        json!({"op": "format-encrypted", "part": {"device": "/dev/sda", "number": 1}, "fs": "ext4", "label": ""}),
        json!("create-table"),
    ];
    for v in bad {
        assert_eq!(Step::from_json(&v), None, "{v}");
    }
}

#[test]
fn devices_touched() {
    let s = every_step();
    for step in &s {
        let d = step.devices();
        match step {
            Step::CopyData { .. } => assert_eq!(d, ["/dev/sda", "/dev/sdb"]),
            _ => assert_eq!(d, ["/dev/sda"]),
        }
    }
    let same = Step::CopyData { source: r("/dev/sda", 1), target: r("/dev/sda", 2), length: 1 };
    assert_eq!(same.devices(), ["/dev/sda"]);
}

#[test]
fn part_kind_ids() {
    for k in [PartKind::Primary, PartKind::Extended, PartKind::Logical] {
        assert_eq!(PartKind::from_id(k.id()), Some(k));
    }
    assert_eq!(PartRef::from_json(&json!({"device": "/dev/sda", "number": 3})), Some(r("/dev/sda", 3)));
}
