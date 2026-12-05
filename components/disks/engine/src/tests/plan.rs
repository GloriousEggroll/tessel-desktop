use super::*;
use crate::model::Flag;
use crate::ops::*;
use crate::steps::{PartKind, PartRef, Step};

fn r(device: &str, number: u32) -> PartRef { PartRef { device: device.into(), number } }

fn plan_of(devices: Vec<Device>, ops: Vec<Operation>) -> (Vec<Device>, Vec<Step>) {
    let t = all_tools();
    let mut q = Queue::new(devices);
    for op in ops {
        q.push(op.clone(), &t).unwrap_or_else(|e| panic!("{op:?}: {e:?}"));
    }
    let plan = q.plan(&t).unwrap();
    // Every step survives the trip to the helper.
    for step in &plan.1 {
        assert_eq!(Step::from_json(&step.to_json()).as_ref(), Some(step));
    }
    plan
}

fn rm(id: u64, start: u64, size: u64) -> Operation { Operation::ResizeMove { id, start: m(start), size: m(size) } }

fn new_part(device: &str, start: u64, size: u64, kind: PartKind, fs: FsKind, label: &str, passphrase: Option<&str>) -> Operation {
    Operation::Create {
        device: device.into(),
        start: m(start),
        size: m(size),
        settings: NewPartition { kind, fs, label: label.into(), name: String::new(), passphrase: passphrase.map(String::from) },
    }
}

#[test]
fn empty_queue() {
    let q = Queue::new(vec![sda()]);
    assert_eq!(q.plan(&all_tools()), Ok((vec![], vec![])));
}

#[test]
fn shrink() {
    let (expect, steps) = plan_of(vec![sda(), sdb()], vec![rm(2, 513, 2048)]);
    assert_eq!(expect, [sda()]);
    assert_eq!(
        steps,
        [
            Step::ResizeFs { part: r("/dev/sda", 2), fs: FsKind::Ext4, size: Some(m(2048)) },
            Step::SetBounds { part: r("/dev/sda", 2), start: m(513), size: m(2048) },
        ]
    );
}

#[test]
fn shrink_and_move_right() {
    let (_, steps) = plan_of(vec![sda()], vec![rm(2, 1000, 2048)]);
    assert_eq!(
        steps,
        [
            Step::ResizeFs { part: r("/dev/sda", 2), fs: FsKind::Ext4, size: Some(m(2048)) },
            Step::SetBounds { part: r("/dev/sda", 2), start: m(513), size: m(2048) },
            Step::MoveData { device: "/dev/sda".into(), from: m(513), to: m(1000), length: m(2048) },
            Step::SetBounds { part: r("/dev/sda", 2), start: m(1000), size: m(2048) },
        ]
    );
}

#[test]
fn grow() {
    let (_, steps) = plan_of(vec![sda()], vec![rm(2, 513, 5000)]);
    assert_eq!(
        steps,
        [
            Step::SetBounds { part: r("/dev/sda", 2), start: m(513), size: m(5000) },
            Step::ResizeFs { part: r("/dev/sda", 2), fs: FsKind::Ext4, size: None },
        ]
    );
}

#[test]
fn move_left_and_grow() {
    let (expect, steps) = plan_of(vec![sda()], vec![Operation::Delete { id: 1 }, rm(2, 1, 5000)]);
    assert_eq!(expect, [sda()]);
    assert_eq!(
        steps,
        [
            Step::DeletePartition { part: r("/dev/sda", 1) },
            Step::MoveData { device: "/dev/sda".into(), from: m(513), to: m(1), length: m(4096) },
            Step::SetBounds { part: r("/dev/sda", 2), start: m(1), size: m(5000) },
            Step::ResizeFs { part: r("/dev/sda", 2), fs: FsKind::Ext4, size: None },
        ]
    );
}

#[test]
fn move_left_and_shrink() {
    let (_, steps) = plan_of(vec![sda()], vec![Operation::Delete { id: 1 }, rm(2, 1, 2048)]);
    assert_eq!(
        steps[1..],
        [
            Step::ResizeFs { part: r("/dev/sda", 2), fs: FsKind::Ext4, size: Some(m(2048)) },
            Step::SetBounds { part: r("/dev/sda", 2), start: m(513), size: m(2048) },
            Step::MoveData { device: "/dev/sda".into(), from: m(513), to: m(1), length: m(2048) },
            Step::SetBounds { part: r("/dev/sda", 2), start: m(1), size: m(2048) },
        ]
    );
}

#[test]
fn move_only() {
    let (expect, steps) = plan_of(vec![sda(), sdb()], vec![rm(13, 5000, 1000), rm(2, 600, 4096)]);
    assert_eq!(expect, [sdb(), sda()]);
    assert_eq!(
        steps,
        [
            Step::MoveData { device: "/dev/sdb".into(), from: m(3000), to: m(5000), length: m(1000) },
            Step::SetBounds { part: r("/dev/sdb", 6), start: m(5000), size: m(1000) },
            Step::MoveData { device: "/dev/sda".into(), from: m(513), to: m(600), length: m(4096) },
            Step::SetBounds { part: r("/dev/sda", 2), start: m(600), size: m(4096) },
        ]
    );
}

#[test]
fn swap_is_recreated_after_the_bounds_change() {
    let d = device("/dev/sdc", TableKind::Gpt, 10 * GIB, vec![part(1, 1, 1, 1024, FsKind::Swap)]);
    let (_, steps) = plan_of(vec![d.clone()], vec![rm(1, 1, 512)]);
    assert_eq!(
        steps,
        [
            Step::SetBounds { part: r("/dev/sdc", 1), start: m(1), size: m(512) },
            Step::ResizeFs { part: r("/dev/sdc", 1), fs: FsKind::Swap, size: None },
        ]
    );
    let (_, steps) = plan_of(vec![d], vec![rm(1, 1, 2048)]);
    assert_eq!(steps[1], Step::ResizeFs { part: r("/dev/sdc", 1), fs: FsKind::Swap, size: None });
}

#[test]
fn unformatted_and_extended_bounds_only() {
    let d = device("/dev/sdc", TableKind::Gpt, 10 * GIB, vec![part(1, 1, 1, 1024, FsKind::Unformatted)]);
    let (_, steps) = plan_of(vec![d], vec![rm(1, 1, 512)]);
    assert_eq!(steps, [Step::SetBounds { part: r("/dev/sdc", 1), start: m(1), size: m(512) }]);
    let (_, steps) = plan_of(vec![sdb()], vec![rm(11, 1025, 8000)]);
    assert_eq!(steps, [Step::SetBounds { part: r("/dev/sdb", 2), start: m(1025), size: m(8000) }]);
}

#[test]
fn paste_grows_and_new_uuid() {
    let paste = Operation::Paste { source: 2, device: "/dev/sda".into(), start: m(4609), size: m(5000), new_uuid: true };
    let (expect, steps) = plan_of(vec![sda(), sdb()], vec![paste]);
    assert_eq!(expect, [sda()]);
    assert_eq!(
        steps,
        [
            Step::CreatePartition { device: "/dev/sda".into(), number: 3, kind: PartKind::Primary, start: m(4609), size: m(5000), type_fs: FsKind::Ext4 },
            Step::CopyData { source: r("/dev/sda", 2), target: r("/dev/sda", 3), length: m(4096) },
            Step::NewUuid { part: r("/dev/sda", 3), fs: FsKind::Ext4 },
            Step::ResizeFs { part: r("/dev/sda", 3), fs: FsKind::Ext4, size: None },
        ]
    );
    // Same size, same UUID: create and copy only.
    let paste = Operation::Paste { source: 2, device: "/dev/sda".into(), start: m(4609), size: m(4096), new_uuid: false };
    let (_, steps) = plan_of(vec![sda()], vec![paste]);
    assert_eq!(steps.len(), 2);
    // A file system that cannot grow stays at its size in a larger partition.
    let paste = Operation::Paste { source: 1, device: "/dev/sda".into(), start: m(4609), size: m(1024), new_uuid: false };
    let (_, steps) = plan_of(vec![sda()], vec![paste]);
    assert_eq!(steps.len(), 2);
    assert_eq!(steps[1], Step::CopyData { source: r("/dev/sda", 1), target: r("/dev/sda", 3), length: m(512) });
}

#[test]
fn paste_across_devices_expects_both() {
    let paste = Operation::Paste { source: 1, device: "/dev/sdb".into(), start: m(7000), size: m(512), new_uuid: false };
    let (expect, steps) = plan_of(vec![sda(), sdb()], vec![paste]);
    assert_eq!(expect, [sdb(), sda()]);
    assert_eq!(steps[1], Step::CopyData { source: r("/dev/sda", 1), target: r("/dev/sdb", 3), length: m(512) });
}

#[test]
fn paste_before_its_source_logical_uses_the_new_numbers() {
    let paste = Operation::Paste { source: 13, device: "/dev/sdb".into(), start: m(2100), size: m(500), new_uuid: false };
    let (_, steps) = plan_of(vec![sdb()], vec![rm(13, 3000, 500), paste, Operation::Label { id: 13, label: "Win".into() }]);
    assert_eq!(
        steps,
        [
            Step::ResizeFs { part: r("/dev/sdb", 6), fs: FsKind::Ntfs, size: Some(m(500)) },
            Step::SetBounds { part: r("/dev/sdb", 6), start: m(3000), size: m(500) },
            Step::CreatePartition { device: "/dev/sdb".into(), number: 6, kind: PartKind::Logical, start: m(2100), size: m(500), type_fs: FsKind::Ntfs },
            Step::CopyData { source: r("/dev/sdb", 7), target: r("/dev/sdb", 6), length: m(500) },
            Step::SetLabel { part: r("/dev/sdb", 7), fs: FsKind::Ntfs, label: "Win".into() },
        ]
    );
}

#[test]
fn check_then_grow() {
    let (_, steps) = plan_of(vec![sda()], vec![Operation::Check { id: 2 }, Operation::Check { id: 1 }]);
    assert_eq!(
        steps,
        [
            Step::Check { part: r("/dev/sda", 2), fs: FsKind::Ext4 },
            Step::ResizeFs { part: r("/dev/sda", 2), fs: FsKind::Ext4, size: None },
            Step::Check { part: r("/dev/sda", 1), fs: FsKind::Fat32 },
        ]
    );
    // Without the resize tool the check stands alone.
    let mut q = Queue::new(vec![sda()]);
    let t = Tools::with(&["e2fsck"]);
    q.push(Operation::Check { id: 2 }, &t).unwrap();
    assert_eq!(q.plan(&t).unwrap().1, [Step::Check { part: r("/dev/sda", 2), fs: FsKind::Ext4 }]);
}

#[test]
fn create_variants() {
    let ops = vec![
        new_part("/dev/sda", 4609, 1024, PartKind::Primary, FsKind::Ext4, "Secret", Some("pw")),
        new_part("/dev/sda", 5633, 100, PartKind::Primary, FsKind::Unformatted, "", None),
        new_part("/dev/sda", 5733, 100, PartKind::Primary, FsKind::Cleared, "", None),
        new_part("/dev/sda", 5833, 100, PartKind::Primary, FsKind::Fat32, "USB", None),
    ];
    let (expect, steps) = plan_of(vec![sda()], ops);
    assert_eq!(expect, [sda()]);
    assert_eq!(
        steps,
        [
            Step::CreatePartition { device: "/dev/sda".into(), number: 3, kind: PartKind::Primary, start: m(4609), size: m(1024), type_fs: FsKind::Luks },
            Step::FormatEncrypted { part: r("/dev/sda", 3), fs: FsKind::Ext4, label: "Secret".into(), passphrase: "pw".into() },
            Step::CreatePartition { device: "/dev/sda".into(), number: 4, kind: PartKind::Primary, start: m(5633), size: m(100), type_fs: FsKind::Unformatted },
            Step::CreatePartition { device: "/dev/sda".into(), number: 5, kind: PartKind::Primary, start: m(5733), size: m(100), type_fs: FsKind::Cleared },
            Step::Format { part: r("/dev/sda", 5), fs: FsKind::Cleared, label: String::new() },
            Step::CreatePartition { device: "/dev/sda".into(), number: 6, kind: PartKind::Primary, start: m(5833), size: m(100), type_fs: FsKind::Fat32 },
            Step::Format { part: r("/dev/sda", 6), fs: FsKind::Fat32, label: "USB".into() },
        ]
    );
}

#[test]
fn new_table_extended_and_logicals() {
    let ops = vec![
        Operation::CreateTable { device: "/dev/sda".into(), table: TableKind::Msdos },
        new_part("/dev/sda", 1, 1000, PartKind::Extended, FsKind::Unformatted, "", None),
        new_part("/dev/sda", 500, 400, PartKind::Logical, FsKind::Ext4, "B", None),
        new_part("/dev/sda", 2, 400, PartKind::Logical, FsKind::Xfs, "A", None),
    ];
    let (_, steps) = plan_of(vec![sda()], ops);
    assert_eq!(
        steps,
        [
            Step::CreateTable { device: "/dev/sda".into(), table: TableKind::Msdos },
            Step::CreatePartition { device: "/dev/sda".into(), number: 1, kind: PartKind::Extended, start: m(1), size: m(1000), type_fs: FsKind::Unformatted },
            Step::CreatePartition { device: "/dev/sda".into(), number: 5, kind: PartKind::Logical, start: m(500), size: m(400), type_fs: FsKind::Ext4 },
            Step::Format { part: r("/dev/sda", 5), fs: FsKind::Ext4, label: "B".into() },
            // In front of the first logical: it takes #5 and the other becomes #6.
            Step::CreatePartition { device: "/dev/sda".into(), number: 5, kind: PartKind::Logical, start: m(2), size: m(400), type_fs: FsKind::Xfs },
            Step::Format { part: r("/dev/sda", 5), fs: FsKind::Xfs, label: "A".into() },
        ]
    );
}

#[test]
fn delete_logical_renumbers_later_steps() {
    let (_, steps) = plan_of(vec![sdb()], vec![Operation::Delete { id: 12 }, Operation::Label { id: 13, label: "D".into() }, Operation::NewUuid { id: 13 }]);
    assert_eq!(
        steps,
        [
            Step::DeletePartition { part: r("/dev/sdb", 5) },
            Step::SetLabel { part: r("/dev/sdb", 5), fs: FsKind::Ntfs, label: "D".into() },
            Step::NewUuid { part: r("/dev/sdb", 5), fs: FsKind::Ntfs },
        ]
    );
}

#[test]
fn flags_one_step_per_change() {
    let ops = vec![Operation::Flags { id: 10, flags: vec![Flag::Lba, Flag::Boot] }, Operation::Flags { id: 10, flags: vec![Flag::Lba, Flag::Hidden] }];
    let (_, steps) = plan_of(vec![sdb()], ops);
    assert_eq!(
        steps,
        [
            Step::SetFlag { part: r("/dev/sdb", 1), flag: Flag::Boot, on: true },
            Step::SetFlag { part: r("/dev/sdb", 1), flag: Flag::Lba, on: true },
            Step::SetFlag { part: r("/dev/sdb", 1), flag: Flag::Boot, on: false },
            Step::SetFlag { part: r("/dev/sdb", 1), flag: Flag::Hidden, on: true },
        ]
    );
}

#[test]
fn format_label_name_uuid() {
    let ops = vec![
        Operation::Format { id: 2, fs: FsKind::Unformatted },
        Operation::Format { id: 2, fs: FsKind::Xfs },
        Operation::Label { id: 2, label: "Data".into() },
        Operation::Name { id: 2, name: "data".into() },
        Operation::NewUuid { id: 2 },
    ];
    let (_, steps) = plan_of(vec![sda()], ops);
    assert_eq!(
        steps,
        [
            Step::Format { part: r("/dev/sda", 2), fs: FsKind::Cleared, label: String::new() },
            Step::Format { part: r("/dev/sda", 2), fs: FsKind::Xfs, label: String::new() },
            Step::SetLabel { part: r("/dev/sda", 2), fs: FsKind::Xfs, label: "Data".into() },
            Step::SetName { part: r("/dev/sda", 2), name: "data".into() },
            Step::NewUuid { part: r("/dev/sda", 2), fs: FsKind::Xfs },
        ]
    );
}

#[test]
fn whole_disk_is_number_zero() {
    let mut w = part(1, 1, 0, 1024, FsKind::Ext4);
    w.role = Role::WholeDisk;
    w.number = None;
    let d = device("/dev/sdc", TableKind::None, GIB, vec![w]);
    let (expect, steps) = plan_of(vec![d.clone()], vec![Operation::Format { id: 1, fs: FsKind::Exfat }]);
    assert_eq!(expect, [d]);
    assert_eq!(steps, [Step::Format { part: r("/dev/sdc", 0), fs: FsKind::Exfat, label: String::new() }]);
}

#[test]
fn plan_refuses_when_tools_went_missing() {
    let mut q = Queue::new(vec![sda()]);
    q.push(rm(2, 513, 2048), &all_tools()).unwrap();
    assert_eq!(q.plan(&Tools::with(&["parted"])), Err(Refusal::Unsupported));
}

#[test]
fn plan_after_undo() {
    let t = all_tools();
    let mut q = Queue::new(vec![sda(), sdb()]);
    q.push(rm(2, 513, 2048), &t).unwrap();
    q.push(Operation::Delete { id: 12 }, &t).unwrap();
    q.undo();
    let (expect, steps) = q.plan(&t).unwrap();
    assert_eq!(expect, [sda()]);
    assert_eq!(steps.len(), 2);
}

#[test]
fn request_json() {
    // What the app writes to the helper: expect snapshots + steps.
    let (expect, steps) = plan_of(vec![sda(), sdb()], vec![rm(2, 513, 2048)]);
    let request = serde_json::json!({
        "version": 1,
        "expect": expect.iter().map(Device::to_json).collect::<Vec<_>>(),
        "steps": steps.iter().map(Step::to_json).collect::<Vec<_>>(),
    });
    let back: Vec<Device> = request["expect"].as_array().unwrap().iter().map(|d| Device::from_json(d).unwrap()).collect();
    assert_eq!(back[0].to_json(), sda().to_json());
    assert_eq!(request["steps"][0]["op"], "resize-fs");
    assert_eq!(request["steps"][1]["op"], "set-bounds");
}

#[test]
fn create_with_gpt_name_sets_the_name() {
    // The New Partition dialog's GPT name used to be dropped from the plan.
    let mut plain = new_part("/dev/sda", 4609, 1024, PartKind::Primary, FsKind::Ext4, "Data", None);
    let mut secret = new_part("/dev/sda", 5633, 1024, PartKind::Primary, FsKind::Xfs, "", Some("pw"));
    let mut bare = new_part("/dev/sda", 6657, 100, PartKind::Primary, FsKind::Unformatted, "", None);
    for (op, name) in [(&mut plain, "root"), (&mut secret, "vault"), (&mut bare, "spare")] {
        if let Operation::Create { settings, .. } = op {
            settings.name = name.into();
        }
    }
    let (_, steps) = plan_of(vec![sda()], vec![plain, secret, bare]);
    assert_eq!(
        steps,
        [
            Step::CreatePartition { device: "/dev/sda".into(), number: 3, kind: PartKind::Primary, start: m(4609), size: m(1024), type_fs: FsKind::Ext4 },
            Step::Format { part: r("/dev/sda", 3), fs: FsKind::Ext4, label: "Data".into() },
            Step::SetName { part: r("/dev/sda", 3), name: "root".into() },
            Step::CreatePartition { device: "/dev/sda".into(), number: 4, kind: PartKind::Primary, start: m(5633), size: m(1024), type_fs: FsKind::Luks },
            Step::FormatEncrypted { part: r("/dev/sda", 4), fs: FsKind::Xfs, label: "".into(), passphrase: "pw".into() },
            Step::SetName { part: r("/dev/sda", 4), name: "vault".into() },
            Step::CreatePartition { device: "/dev/sda".into(), number: 5, kind: PartKind::Primary, start: m(6657), size: m(100), type_fs: FsKind::Unformatted },
            Step::SetName { part: r("/dev/sda", 5), name: "spare".into() },
        ]
    );
}
