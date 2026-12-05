//! Unit tests of the pure parts: sizes, UDisks2 conversion, bar geometry,
//! placement arithmetic, operation descriptions, helper protocol.

use crate::bar::{self, Row};
use crate::fixtures;
use crate::format::{self, size};
use crate::helper::{self, HelperEvent, StepState};
use crate::placement::Placement;
use crate::udisks::{self, IdAllocator};
use crate::ui;
use std::collections::HashMap;
use tessel_disks_engine::caps::{FsKind, Tools, KNOWN_TOOLS};
use tessel_disks_engine::model::{Device, Flag, Role, TableKind, GIB, MIB};
use tessel_disks_engine::ops::{NewPartition, Operation, Queue, Refusal};
use tessel_disks_engine::steps::PartKind;

fn tools() -> Tools { Tools::with(KNOWN_TOOLS) }

fn device<'a>(devices: &'a [Device], path: &str) -> &'a Device { devices.iter().find(|d| d.path == path).unwrap() }

fn part<'a>(device: &'a Device, path: &str) -> &'a tessel_disks_engine::model::Partition {
    device.partitions.iter().flat_map(|p| std::iter::once(p).chain(p.children.iter())).find(|p| p.path.as_deref() == Some(path)).unwrap()
}

#[test]
fn sizes_use_iec_units_with_three_significant_digits() {
    assert_eq!(size(0), "0 B");
    assert_eq!(size(512), "512 B");
    assert_eq!(size(1024), "1.00 KiB");
    assert_eq!(size(1536 * 1024), "1.50 MiB");
    assert_eq!(size(20 * GIB), "20.0 GiB");
    assert_eq!(size(100 * GIB), "100.0 GiB");
    assert_eq!(size(1000204886016), "931.5 GiB");
    assert_eq!(size(2_000_398_934_016), "1.82 TiB");
    // Rounding up to 1024 moves to the next unit.
    assert_eq!(size(1024 * 1024 - 1), "1.00 MiB");
    assert_eq!(format::size_opt(None), format::DASH);
}

#[test]
fn managed_objects_become_sorted_visible_devices() {
    let devices = fixtures::sample_devices();
    let paths: Vec<&str> = devices.iter().map(|d| d.path.as_str()).collect();
    assert_eq!(paths, ["/dev/nvme0n1", "/dev/sdb", "/dev/sdc"], "zram, snap loop, empty sr0 and dm-0 are hidden");
}

#[test]
fn gpt_nvme_with_esp_luks_and_ext4() {
    let devices = fixtures::sample_devices();
    let nvme = device(&devices, "/dev/nvme0n1");
    assert_eq!(nvme.table, TableKind::Gpt);
    assert_eq!(nvme.model, "Samsung SSD 980 1TB");
    assert_eq!(nvme.serial, "S64ANS0T123456");
    assert_eq!((nvme.logical_sector, nvme.physical_sector), (512, 4096));
    assert!(!nvme.removable);
    assert_eq!(nvme.object_path, "/org/freedesktop/UDisks2/block_devices/nvme0n1");
    assert_eq!(nvme.partitions.len(), 3);
    let esp = part(nvme, "/dev/nvme0n1p1");
    assert_eq!((esp.number, esp.start, esp.size), (Some(1), MIB, 600 * MIB));
    assert_eq!(esp.fs, FsKind::Fat32);
    assert_eq!(esp.flags, vec![Flag::Boot, Flag::Esp]);
    assert_eq!(esp.name, "EFI System Partition");
    assert_eq!(esp.mount_points, vec!["/boot/efi".to_string()]);
    assert_eq!(esp.used, Some(84 * MIB));
    assert_eq!(esp.role, Role::Primary);
    let luks = part(nvme, "/dev/nvme0n1p2");
    assert_eq!(luks.fs, FsKind::Luks);
    let e = luks.encryption.as_ref().unwrap();
    assert!(e.open);
    assert_eq!(e.cleartext_path.as_deref(), Some("/dev/dm-0"));
    assert_eq!(e.inner_fs, Some(FsKind::Ext4));
    assert_eq!(e.inner_label, "root");
    assert_eq!(e.inner_mount_points, vec!["/".to_string()]);
    assert_eq!(e.inner_used, Some(212 * GIB));
    assert!(luks.busy());
    assert_eq!(format::used_of(luks), Some(212 * GIB));
    let data = part(nvme, "/dev/nvme0n1p3");
    assert_eq!((data.fs.clone(), data.label.as_str(), data.name.as_str()), (FsKind::Ext4, "Data", "data"));
    assert_eq!(data.used, None, "unmounted: unknown until probed");
    assert!(data.mount_points.is_empty());
    assert!(data.flags.is_empty());
}

#[test]
fn msdos_stick_with_extended_and_logicals() {
    let devices = fixtures::sample_devices();
    let sdb = device(&devices, "/dev/sdb");
    assert_eq!(sdb.table, TableKind::Msdos);
    assert!(sdb.removable);
    assert_eq!(sdb.model, "SanDisk Cruzer Blade");
    assert_eq!(sdb.partitions.len(), 2);
    let first = &sdb.partitions[0];
    assert_eq!(first.fs, FsKind::Fat32);
    assert_eq!(first.flags, vec![Flag::Boot, Flag::Lba]);
    assert_eq!(first.label, "STICK");
    let extended = &sdb.partitions[1];
    assert_eq!(extended.role, Role::Extended);
    assert_eq!(extended.size, 10 * GIB, "the extended size is the Partition.Size, not the 1 KiB block");
    let logical: Vec<&str> = extended.children.iter().map(|c| c.path.as_deref().unwrap()).collect();
    assert_eq!(logical, ["/dev/sdb5", "/dev/sdb6"]);
    assert!(extended.children.iter().all(|c| c.role == Role::Logical));
    let swap = &extended.children[1];
    assert_eq!(swap.fs, FsKind::Swap);
    assert_eq!(swap.flags, vec![Flag::Swap]);
    assert!(!swap.swap_active);
}

#[test]
fn whole_disk_file_system_without_table() {
    let devices = fixtures::sample_devices();
    let sdc = device(&devices, "/dev/sdc");
    assert_eq!(sdc.table, TableKind::None);
    assert_eq!(sdc.partitions.len(), 1);
    let whole = &sdc.partitions[0];
    assert_eq!(whole.role, Role::WholeDisk);
    assert_eq!((whole.start, whole.size, whole.number), (0, 64 * GIB, None));
    assert_eq!(whole.fs, FsKind::Exfat);
    assert_eq!(whole.path.as_deref(), Some("/dev/sdc"));
}

#[test]
fn partition_ids_are_unique_and_stable_across_refreshes() {
    let mut ids = IdAllocator::default();
    let first = fixtures::devices(&mut ids);
    let second = fixtures::devices(&mut ids);
    let collect = |devices: &[Device]| -> Vec<(String, u64)> {
        devices.iter().flat_map(|d| d.partitions.iter().flat_map(|p| std::iter::once(p).chain(p.children.iter())))
            .map(|p| (p.path.clone().unwrap(), p.id)).collect()
    };
    assert_eq!(collect(&first), collect(&second));
    let mut seen: Vec<u64> = collect(&first).iter().map(|(_, id)| *id).collect();
    seen.sort();
    seen.dedup();
    assert_eq!(seen.len(), collect(&first).len());
    // A floor above the queue's ids is respected for partitions seen for the first time.
    let mut fresh = IdAllocator::default();
    assert_eq!(fresh.id("/dev/x", 0, 100), 100);
    assert_eq!(fresh.id("/dev/x", MIB, 0), 101);
    assert_eq!(fresh.id("/dev/x", 0, 500), 100);
}

#[test]
fn hidden_device_rules() {
    let objects = udisks::parse_objects(&fixtures::reply());
    assert!(udisks::hidden_device("/dev/zram0", &objects, "", GIB));
    assert!(udisks::hidden_device("/dev/ram0", &objects, "", GIB));
    assert!(udisks::hidden_device("/dev/sr0", &objects, "", 0));
    assert!(udisks::hidden_device("/dev/mmcblk0boot0", &objects, "", GIB));
    assert!(udisks::hidden_device("/dev/loop0", &objects, "/org/freedesktop/UDisks2/block_devices/loop0", GIB));
    assert!(!udisks::hidden_device("/dev/sda", &objects, "", GIB));
    assert!(!udisks::hidden_device("/dev/mmcblk0", &objects, "", GIB));
}

#[test]
fn flags_from_gpt_types_and_bits() {
    assert_eq!(udisks::decode_flags(TableKind::Gpt, "21686148-6449-6E6F-744E-656564454649", 0), vec![Flag::BiosGrub]);
    assert_eq!(udisks::decode_flags(TableKind::Gpt, "e3c9e316-0b5c-4db8-817d-f92df00215ae", 0), vec![Flag::MsftReserved]);
    assert_eq!(udisks::decode_flags(TableKind::Gpt, "ebd0a0a2-b9e5-4433-87c0-68b6b72699c7", 1 << 63), vec![Flag::MsftData, Flag::NoAutomount]);
    assert_eq!(udisks::decode_flags(TableKind::Gpt, "e6d6d379-f507-44c2-a23c-238f2a3df928", 0), vec![Flag::Lvm]);
    assert_eq!(udisks::decode_flags(TableKind::Gpt, "a19d880f-05fc-4d3b-a006-743f0f84911e", 0), vec![Flag::Raid]);
    assert_eq!(udisks::decode_flags(TableKind::Gpt, "0657fd6d-a4ab-43c4-84e5-0933c84b4f4f", 0), vec![Flag::Swap]);
    assert_eq!(udisks::decode_flags(TableKind::Gpt, "0fc63daf-8483-4772-8e79-3d69d8477de4", (1 << 2) | (1 << 62)),
               vec![Flag::LegacyBoot, Flag::Hidden]);
    assert_eq!(udisks::decode_flags(TableKind::Msdos, "0xef", 0), vec![Flag::Esp]);
    assert_eq!(udisks::decode_flags(TableKind::Msdos, "0x8e", 0x80), vec![Flag::Boot, Flag::Lvm]);
    assert_eq!(udisks::decode_flags(TableKind::Msdos, "0xfd", 0), vec![Flag::Raid]);
    assert_eq!(udisks::decode_flags(TableKind::Msdos, "0x17", 0), vec![Flag::Hidden]);
    assert!(udisks::decode_flags(TableKind::Msdos, "0x83", 0).is_empty());
}

#[test]
fn rows_flatten_extended_contents_and_bar_segments_fill_width() {
    let devices = fixtures::sample_devices();
    let sdb = device(&devices, "/dev/sdb");
    let rows = bar::rows(&sdb.layout());
    let kinds: Vec<(Role, u8)> = rows.iter().map(|r| (r.part.role, r.depth)).collect();
    assert_eq!(kinds[0], (Role::Primary, 0));
    assert_eq!(kinds[1], (Role::Extended, 0));
    assert_eq!(kinds[2], (Role::Logical, 1));
    assert!(rows.iter().any(|r| r.depth == 1 && r.part.is_free()), "free space inside the extended partition");
    assert_eq!(rows.last().unwrap().depth, 0, "free space after the extended partition");
    let segments = bar::segments(&rows, 800.0);
    let top: f64 = segments.iter().filter(|s| s.depth == 0).map(|s| s.width).sum();
    assert!((top - 800.0).abs() < 0.5, "{top}");
    assert!(segments.iter().all(|s| s.width >= bar::MIN_SEGMENT - 0.01));
    let logical = segments.iter().find(|s| s.row == 2).unwrap();
    assert_eq!(bar::hit(&segments, logical.x + 1.0), Some(2), "a logical wins over its extended partition");
    let extended = segments.iter().find(|s| s.row == 1).unwrap();
    assert_eq!(bar::hit(&segments, extended.x + 1.0), Some(1), "the extended border");
    assert_eq!(bar::hit(&segments, 900.0), None);
}

#[test]
fn bar_gives_tiny_partitions_a_minimum_width() {
    let mut big = tessel_disks_engine::model::Partition::unallocated(0, 1000 * GIB, false);
    big.role = Role::Primary;
    let tiny = tessel_disks_engine::model::Partition::unallocated(1000 * GIB, MIB, false);
    let rows = vec![Row { part: big, depth: 0 }, Row { part: tiny, depth: 0 }];
    let segments = bar::segments(&rows, 400.0);
    assert!((segments[1].width - bar::MIN_SEGMENT).abs() < 0.01);
    assert!((segments[0].width + segments[1].width - 400.0).abs() < 0.01);
}

#[test]
fn colours_parse() {
    assert_eq!(bar::parse_colour("#ff0080"), (1.0, 0.0, 128.0 / 255.0));
    let (r, g, b) = bar::parse_colour(FsKind::Ext4.colour());
    assert!(r < 1.0 && g < 1.0 && b < 1.0);
}

#[test]
fn placement_spins_and_drags() {
    let mut p = Placement::fill(MIB, 101 * MIB, MIB, 100 * MIB);
    assert_eq!((p.start, p.size, p.before(), p.after()), (MIB, 100 * MIB, 0, 0));
    p.set_size(40 * MIB);
    assert_eq!((p.before(), p.size, p.after()), (0, 40 * MIB, 60 * MIB));
    p.set_before(10 * MIB);
    assert_eq!((p.before(), p.size, p.after()), (10 * MIB, 40 * MIB, 50 * MIB));
    p.set_before(80 * MIB);
    assert_eq!((p.before(), p.size, p.after()), (80 * MIB, 20 * MIB, 0), "size shrinks to fit");
    p.set_after(30 * MIB);
    assert_eq!(p.after(), 30 * MIB);
    assert!(p.size >= MIB);
    p.drag_start(5 * MIB);
    assert_eq!(p.start, 5 * MIB);
    assert_eq!(p.end(), 71 * MIB);
    p.drag_end(200 * MIB);
    assert_eq!(p.end(), 101 * MIB);
    p.move_to(0);
    assert_eq!(p.start, MIB);
    assert_eq!(p.result(), (MIB, 96 * MIB));
}

#[test]
fn placement_keeps_unchanged_unaligned_bounds_and_aligns_changes() {
    // An old partition at sector 63 (not MiB-aligned).
    let start = 63 * 512;
    let size = 10 * MIB - 63 * 512;
    let mut p = Placement::new(start, 50 * MIB, start, size, MIB, 49 * MIB, false);
    assert_eq!(p.result(), (start, size));
    p.set_size(20 * MIB + 100);
    let (s, z) = p.result();
    assert_eq!(s, start, "not movable: start fixed");
    assert_eq!((s + z) % MIB, 0, "a changed end is MiB-aligned");
    p.set_before(5 * MIB);
    assert_eq!(p.start, start, "set_before is ignored when not movable");
    let mut movable = Placement::new(start, 50 * MIB, start, size, MIB, 49 * MIB, true);
    movable.move_to(3 * MIB + 7);
    let (s, _) = movable.result();
    assert_eq!(s % MIB, 0);
    // Minimum size is respected.
    let mut min = Placement::fill(0, 100 * MIB, 30 * MIB, 100 * MIB);
    min.set_size(MIB);
    assert_eq!(min.size, 30 * MIB);
}

fn queue_with_used_data() -> Queue {
    let mut devices = fixtures::sample_devices();
    for d in devices.iter_mut() {
        for p in d.partitions.iter_mut() {
            if p.path.as_deref() == Some("/dev/nvme0n1p3") {
                p.used = Some(10 * GIB);
            }
        }
    }
    Queue::new(devices)
}

#[test]
fn operations_are_described_in_words() {
    let tools = tools();
    let mut queue = queue_with_used_data();
    let nvme = device(queue.simulated(), "/dev/nvme0n1").clone();
    let data = part(&nvme, "/dev/nvme0n1p3").clone();
    let esp = part(&nvme, "/dev/nvme0n1p1").clone();
    let free = nvme.layout().into_iter().find(|p| p.is_free()).unwrap();
    let settings = NewPartition { kind: PartKind::Primary, fs: FsKind::Ext4, label: "Games".into(), name: String::new(), passphrase: None };
    let new_id = queue.push(Operation::Create { device: nvme.path.clone(), start: free.start, size: 20 * GIB, settings }, &tools).unwrap().unwrap();
    queue.push(Operation::ResizeMove { id: data.id, start: data.start, size: 80 * GIB }, &tools).unwrap();
    queue.push(Operation::Format { id: new_id, fs: FsKind::Btrfs }, &tools).unwrap();
    queue.push(Operation::Label { id: data.id, label: "Archive".into() }, &tools).unwrap();
    queue.push(Operation::Flags { id: esp.id, flags: vec![Flag::Esp, Flag::Hidden] }, &tools).unwrap();
    queue.push(Operation::Check { id: data.id }, &tools).unwrap();
    queue.push(Operation::Delete { id: new_id }, &tools).unwrap();
    let (texts, numbers) = format::describe_queue(&queue, &tools);
    assert_eq!(numbers.get(&new_id), Some(&1));
    assert_eq!(texts, vec![
        "Create primary ext4 partition of 20.0 GiB on /dev/nvme0n1".to_string(),
        "Shrink /dev/nvme0n1p3 from 100.0 GiB to 80.0 GiB".into(),
        "Format New Partition #1 as btrfs".into(),
        "Set file system label “Archive” on /dev/nvme0n1p3".into(),
        "Set flags on /dev/nvme0n1p1 to esp, hidden".into(),
        "Check and repair file system on /dev/nvme0n1p3".into(),
        "Delete New Partition #1 (btrfs, 20.0 GiB)".into(),
    ]);
}

#[test]
fn moves_and_table_operations_are_described() {
    let devices = fixtures::sample_devices();
    let nvme = device(&devices, "/dev/nvme0n1").clone();
    let data = part(&nvme, "/dev/nvme0n1p3").clone();
    let numbers = HashMap::new();
    let right = Operation::ResizeMove { id: data.id, start: data.start + GIB, size: data.size };
    assert_eq!(format::describe(&right, &devices, &numbers), "Move /dev/nvme0n1p3 to the right");
    let left = Operation::ResizeMove { id: data.id, start: data.start - GIB, size: data.size };
    assert_eq!(format::describe(&left, &devices, &numbers), "Move /dev/nvme0n1p3 to the left");
    let grow = Operation::ResizeMove { id: data.id, start: data.start, size: data.size + GIB };
    assert_eq!(format::describe(&grow, &devices, &numbers), "Grow /dev/nvme0n1p3 from 100.0 GiB to 101.0 GiB");
    let both = Operation::ResizeMove { id: data.id, start: data.start + GIB, size: data.size + GIB };
    assert_eq!(format::describe(&both, &devices, &numbers), "Move /dev/nvme0n1p3 to the right and resize it from 100.0 GiB to 101.0 GiB");
    let table = Operation::CreateTable { device: "/dev/sdb".into(), table: TableKind::Gpt };
    assert_eq!(format::describe(&table, &devices, &numbers), "Create GPT partition table on /dev/sdb");
    let paste = Operation::Paste { source: data.id, device: "/dev/sdb".into(), start: 0, size: 100 * GIB, new_uuid: true };
    assert_eq!(format::describe(&paste, &devices, &numbers), "Copy /dev/nvme0n1p3 to /dev/sdb (100.0 GiB) with a new UUID");
    let extended = Operation::Create { device: "/dev/sdb".into(), start: 0, size: GIB, settings: NewPartition {
        kind: PartKind::Extended, fs: FsKind::Unformatted, label: String::new(), name: String::new(), passphrase: None } };
    assert_eq!(format::describe(&extended, &devices, &numbers), "Create extended partition of 1.00 GiB on /dev/sdb");
    let encrypted = Operation::Create { device: "/dev/sdb".into(), start: 0, size: GIB, settings: NewPartition {
        kind: PartKind::Logical, fs: FsKind::Xfs, label: String::new(), name: String::new(), passphrase: Some("secret".into()) } };
    let text = format::describe(&encrypted, &devices, &numbers);
    assert_eq!(text, "Create logical xfs partition of 1.00 GiB on /dev/sdb (encrypted with LUKS)");
    assert!(!text.contains("secret"));
    assert_eq!(format::describe(&Operation::NewUuid { id: data.id }, &devices, &numbers), "Set a new random UUID on /dev/nvme0n1p3");
    assert_eq!(format::describe(&Operation::Name { id: data.id, name: "x".into() }, &devices, &numbers), "Set partition name “x” on /dev/nvme0n1p3");
}

#[test]
fn every_refusal_has_its_own_message() {
    let refusals = [Refusal::NoSuchPartition, Refusal::Busy, Refusal::Unsupported, Refusal::TooSmall { minimum: GIB }, Refusal::TooLarge { maximum: GIB },
                    Refusal::Overlaps, Refusal::OutsideDevice, Refusal::TableFull, Refusal::LabelTooLong { maximum: 11 }, Refusal::UsageUnknown,
                    Refusal::ReadOnly, Refusal::Other("why".into())];
    let texts: Vec<String> = refusals.iter().map(format::refusal).collect();
    let mut unique = texts.clone();
    unique.sort();
    unique.dedup();
    assert_eq!(unique.len(), texts.len());
    assert!(texts[3].contains("1.00 GiB"));
    assert!(texts[8].contains("11"));
    assert!(texts[11].contains("why"));
}

#[test]
fn helper_events_parse() {
    assert_eq!(helper::parse_event(r#"{"event":"step","index":0,"state":"running","description":"Create","command":"mkfs.ext4 /dev/sda2"}"#),
               Some(HelperEvent::Step { index: 0, state: StepState::Running, description: Some("Create".into()),
                                        command: Some("mkfs.ext4 /dev/sda2".into()), error: None }));
    assert_eq!(helper::parse_event(r#"{"event":"step","index":1,"state":"failed","error":"boom"}"#),
               Some(HelperEvent::Step { index: 1, state: StepState::Failed, description: None, command: None, error: Some("boom".into()) }));
    assert_eq!(helper::parse_event(r#"{"event":"progress","index":3,"fraction":1.7}"#), Some(HelperEvent::Progress { index: 3, fraction: 1.0 }));
    assert_eq!(helper::parse_event(r#"{"event":"output","index":0,"text":"hi"}"#), Some(HelperEvent::Output { index: 0, text: "hi".into() }));
    assert_eq!(helper::parse_event(r#"{"event":"finished","ok":false,"completed":1}"#), Some(HelperEvent::Finished { ok: false, completed: 1 }));
    assert_eq!(helper::parse_event(r#"{"event":"probe","path":"/dev/sda2","used":123,"minimum":456}"#),
               Some(HelperEvent::Probe { path: "/dev/sda2".into(), used: Some(123), minimum: Some(456) }));
    assert_eq!(helper::parse_event(r#"{"event":"error","error":"refused"}"#), Some(HelperEvent::Error("refused".into())));
    assert_eq!(helper::parse_event("not json"), None);
    assert_eq!(helper::parse_event(r#"{"event":"step","index":0,"state":"weird"}"#), None);
    assert_eq!(helper::parse_event(""), None);
}

#[test]
fn requests_follow_the_protocol() {
    let tools = tools();
    let mut queue = queue_with_used_data();
    let data_id = part(device(queue.simulated(), "/dev/nvme0n1"), "/dev/nvme0n1p3").id;
    queue.push(Operation::Label { id: data_id, label: "X".into() }, &tools).unwrap();
    let (expect, steps) = queue.plan(&tools).unwrap();
    let request: serde_json::Value = serde_json::from_str(&helper::apply_request(&expect, &steps)).unwrap();
    assert_eq!(request["version"], 1);
    assert_eq!(request["expect"][0]["path"], "/dev/nvme0n1");
    assert_eq!(request["steps"].as_array().unwrap().len(), steps.len());
    let probe: serde_json::Value = serde_json::from_str(&helper::probe_request(&[("/dev/sda2".into(), FsKind::Ext4)])).unwrap();
    assert_eq!(probe, serde_json::json!({"version": 1, "probe": [{"path": "/dev/sda2", "fs": "ext4"}]}));
    assert_eq!(helper::helper_command()[0], "pkexec");
    assert!(helper::helper_command()[1].ends_with("/tessel/tessel-disks-helper"));
}

#[test]
fn step_descriptions_and_partition_paths() {
    assert_eq!(format::partition_ref("/dev/sda", 2), "/dev/sda2");
    assert_eq!(format::partition_ref("/dev/nvme0n1", 2), "/dev/nvme0n1p2");
    let step = tessel_disks_engine::steps::Step::FormatEncrypted {
        part: tessel_disks_engine::steps::PartRef { device: "/dev/sda".into(), number: 1 }, fs: FsKind::Ext4, label: String::new(),
        passphrase: "hunter2".into() };
    let text = format::describe_step(&step);
    assert_eq!(text, "Encrypt /dev/sda1 with LUKS and create ext4 inside");
    assert!(!text.contains("hunter2"));
}

#[test]
fn mount_and_ownership_targets() {
    let devices = fixtures::sample_devices();
    let nvme = device(&devices, "/dev/nvme0n1");
    assert_eq!(ui::mountable(part(nvme, "/dev/nvme0n1p1")), Some(("/dev/nvme0n1p1".into(), true)));
    assert_eq!(ui::mountable(part(nvme, "/dev/nvme0n1p2")), Some(("/dev/dm-0".into(), true)), "the cleartext device");
    assert_eq!(ui::mountable(part(nvme, "/dev/nvme0n1p3")), Some(("/dev/nvme0n1p3".into(), false)));
    let sdb = device(&devices, "/dev/sdb");
    assert_eq!(ui::mountable(part(sdb, "/dev/sdb6")), None, "swap");
    assert_eq!(ui::ownable(part(nvme, "/dev/nvme0n1p2")), Some(("/dev/dm-0".into(), "root".into())));
    assert_eq!(ui::ownable(part(nvme, "/dev/nvme0n1p1")), None, "fat has no owners");
    assert_eq!(ui::ownable(part(nvme, "/dev/nvme0n1p3")), None, "not mounted");
}

#[test]
fn list_cells() {
    let devices = fixtures::sample_devices();
    let nvme = device(&devices, "/dev/nvme0n1");
    let rows = bar::rows(&nvme.layout());
    let luks = rows.iter().find(|r| r.part.path.as_deref() == Some("/dev/nvme0n1p2")).unwrap();
    assert_eq!(ui::cell_text(luks, "/dev/nvme0n1p2", "File System"), "luks [ext4]");
    assert_eq!(ui::cell_text(luks, "/dev/nvme0n1p2", "Mount Point"), "/");
    assert_eq!(ui::cell_text(luks, "/dev/nvme0n1p2", "Label"), "root");
    assert_eq!(ui::cell_text(luks, "/dev/nvme0n1p2", "Used"), "212.0 GiB");
    let data = rows.iter().find(|r| r.part.path.as_deref() == Some("/dev/nvme0n1p3")).unwrap();
    assert_eq!(ui::cell_text(data, "/dev/nvme0n1p3", "Used"), format::DASH);
    assert_eq!(ui::cell_text(data, "/dev/nvme0n1p3", "Size"), "100.0 GiB");
    let esp = rows.iter().find(|r| r.part.path.as_deref() == Some("/dev/nvme0n1p1")).unwrap();
    assert_eq!(ui::cell_text(esp, "", "Flags"), "boot, esp");
    assert_eq!(ui::cell_text(esp, "", "Unused"), "516.0 MiB");
    let free = rows.iter().find(|r| r.part.is_free()).unwrap();
    assert_eq!(ui::cell_text(free, "unallocated", "File System"), "unallocated");
}
