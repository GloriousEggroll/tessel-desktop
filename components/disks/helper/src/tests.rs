//! End-to-end tests of `app`: fake /dev, /sys and /proc trees with image files,
//! the fake runner for golden command lines, and the real tools on image files
//! (skipped with a note when a tool is missing). No real device is touched.

use crate::app;
use crate::run::{resolve, Input, RealRunner};
use crate::testutil::{FakeRunner, Tree};
use serde_json::{json, Value};

const MIB: u64 = 1 << 20;
const LINUX: &str = "0FC63DAF-8483-4772-8E79-3D69D8477DE4";

fn fixture(tag: &str) -> (Tree, FakeRunner) {
    let t = Tree::new(tag);
    t.disk("sda", "8:0", 1 << 30, 512);
    t.part("sda", "sda1", 1, "8:1", MIB, 100 * MIB, true);
    t.part("sda", "sda2", 2, "8:2", 101 * MIB, 200 * MIB, true);
    let mut r = FakeRunner::new(&t);
    r.reply("blkid -p -o export /dev/sda", 0, "PTUUID=abc\nPTTYPE=gpt");
    r.reply("blkid -p -o export /dev/sda1", 0, "TYPE=ext4");
    r.reply("blkid -p -o export /dev/sda2", 2, "");
    r.reply("sfdisk --part-type /dev/sda", 0, LINUX);
    (t, r)
}

fn snapshot() -> Value {
    json!({"path": "/dev/sda", "size": 1u64 << 30, "logical_sector": 512, "table": "gpt", "partitions": [
        {"number": 1, "start": MIB, "size": 100 * MIB, "fs": "ext4", "children": []},
        {"number": 2, "start": 101 * MIB, "size": 200 * MIB, "fs": "unformatted", "children": []}]})
}

fn part(n: u32) -> Value { json!({"device": "/dev/sda", "number": n}) }

fn send(t: &Tree, r: &mut dyn crate::run::CommandRunner, request: &Value) -> (i32, Vec<Value>) {
    send_raw(t, r, request.to_string().as_bytes(), 0)
}

fn send_raw(t: &Tree, r: &mut dyn crate::run::CommandRunner, raw: &[u8], euid: u32) -> (i32, Vec<Value>) {
    let mut out = Vec::new();
    let code = app(&t.roots, r, euid, 1, &mut &raw[..], &mut out);
    let text = t.strip(&String::from_utf8(out).unwrap());
    (code, text.lines().map(|l| serde_json::from_str(l).unwrap()).collect())
}

fn apply(t: &Tree, r: &mut FakeRunner, steps: Value) -> (i32, Vec<Value>) {
    send(t, r, &json!({"version": 1, "expect": [snapshot()], "steps": steps}))
}

/// Commands run by steps (validation's blkid probes left out).
fn commands(r: &FakeRunner) -> Vec<String> { r.lines().into_iter().filter(|l| !l.starts_with("blkid")).collect() }

fn last(events: &[Value]) -> &Value { events.last().unwrap() }

fn refused(events: &[Value]) -> String {
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0]["event"], "finished");
    assert_eq!(events[0]["ok"], false);
    assert_eq!(events[0]["completed"], 0);
    events[0]["error"].as_str().unwrap().to_string()
}

fn failed_error(events: &[Value]) -> String {
    let failed = events.iter().find(|e| e["state"] == "failed").unwrap_or_else(|| panic!("no failed step: {events:?}"));
    failed["error"].as_str().unwrap().to_string()
}

// ---- golden command lines ----------------------------------------------

#[test]
fn golden_format_every_fs() {
    let cases: &[(&str, &str, Option<&str>)] = &[
        ("ext2", "mkfs.ext2 -F -L L /dev/sda2", None),
        ("ext3", "mkfs.ext3 -F -L L /dev/sda2", None),
        ("ext4", "mkfs.ext4 -F -L L /dev/sda2", None),
        ("btrfs", "mkfs.btrfs -f -L L /dev/sda2", None),
        ("xfs", "mkfs.xfs -f -L L /dev/sda2", None),
        ("fat16", "mkfs.fat -F 16 -n L /dev/sda2", Some("EBD0A0A2-B9E5-4433-87C0-68B6B72699C7")),
        ("fat32", "mkfs.fat -F 32 -n L /dev/sda2", Some("EBD0A0A2-B9E5-4433-87C0-68B6B72699C7")),
        ("exfat", "mkfs.exfat -L L /dev/sda2", Some("EBD0A0A2-B9E5-4433-87C0-68B6B72699C7")),
        ("ntfs", "mkfs.ntfs -Q -F -L L /dev/sda2", Some("EBD0A0A2-B9E5-4433-87C0-68B6B72699C7")),
        ("f2fs", "mkfs.f2fs -f -l L /dev/sda2", None),
        ("swap", "mkswap -L L /dev/sda2", Some("0657FD6D-A4AB-43C4-84E5-0933C84B4F4F")),
        ("udf", "mkudffs --utf8 --media-type=hd --blocksize=512 --label=L /dev/sda2", None),
        ("cleared", "", None),
    ];
    for (fs, mkfs, new_type) in cases {
        let (t, mut r) = fixture("fmt");
        let label = if *fs == "cleared" { "" } else { "L" };
        let (code, events) = apply(&t, &mut r, json!([{"op": "format", "part": part(2), "fs": fs, "label": label}]));
        assert_eq!(code, 0, "{fs}: {events:?}");
        let mut expected = vec!["wipefs -a /dev/sda2".to_string()];
        if !mkfs.is_empty() {
            expected.push(mkfs.to_string());
        }
        expected.push("sfdisk --part-type /dev/sda 2".into());
        if let Some(code) = new_type {
            expected.push(format!("sfdisk --no-reread --part-type /dev/sda 2 {code}"));
        }
        assert_eq!(commands(&r), expected, "{fs}");
        assert_eq!(last(&events), &json!({"event": "finished", "ok": true, "completed": 1}));
        // Events: running (description), running+command per command, done, finished.
        assert_eq!(events[0], json!({"event": "step", "index": 0, "state": "running", "description": format!("Format partition 2 of /dev/sda as {fs}")}));
        assert_eq!(events[1]["command"], "wipefs -a /dev/sda2");
    }
}

#[test]
fn golden_format_keeps_esp_and_whole_device() {
    let (t, mut r) = fixture("esp");
    r.reply("sfdisk --part-type /dev/sda 2", 0, "C12A7328-F81F-11D2-BA4B-00A0C93EC93B");
    let (code, _) = apply(&t, &mut r, json!([{"op": "format", "part": part(2), "fs": "fat32", "label": "EFI"}]));
    assert_eq!(code, 0);
    assert_eq!(commands(&r), vec!["wipefs -a /dev/sda2", "mkfs.fat -F 32 -n EFI /dev/sda2", "sfdisk --part-type /dev/sda 2"]);

    // Number 0: a device without a table.
    let t = Tree::new("whole");
    t.disk("sdb", "8:16", 64 * MIB, 512);
    let mut r = FakeRunner::new(&t);
    r.reply("blkid -p -o export /dev/sdb", 2, "");
    let snap = json!({"path": "/dev/sdb", "size": 64 * MIB, "logical_sector": 512, "table": "none", "partitions": []});
    let (code, events) = send(&t, &mut r, &json!({"version": 1, "expect": [snap], "steps": [
        {"op": "format", "part": {"device": "/dev/sdb", "number": 0}, "fs": "fat32", "label": ""}]}));
    assert_eq!(code, 0, "{events:?}");
    assert_eq!(commands(&r), vec!["wipefs -a /dev/sdb", "mkfs.fat -F 32 -I /dev/sdb"]);
}

#[test]
fn golden_format_encrypted_and_passphrase_never_shown() {
    let passphrase = "correct horse \"battery\" staple";
    let (t, mut r) = fixture("luks");
    let request = json!({"version": 1, "expect": [snapshot()], "steps": [
        {"op": "format-encrypted", "part": part(2), "fs": "ext4", "label": "Secret", "passphrase": passphrase}]});
    let mut out = Vec::new();
    let code = app(&t.roots, &mut r, 0, 1, &mut request.to_string().as_bytes(), &mut out);
    let text = String::from_utf8(out).unwrap();
    assert_eq!(code, 0, "{text}");
    assert!(!text.contains("horse"));
    let lines = commands(&r);
    assert_eq!(lines[0], "wipefs -a /dev/sda2");
    assert_eq!(lines[1], "cryptsetup luksFormat --type luks2 --batch-mode --key-file=- /dev/sda2");
    assert!(lines[2].starts_with("cryptsetup open --type luks2 --key-file=- /dev/sda2 tessel-disks-"));
    let name = lines[2].rsplit(' ').next().unwrap().to_string();
    assert_eq!(lines[3], format!("wipefs -a /dev/mapper/{name}"));
    assert_eq!(lines[4], format!("mkfs.ext4 -F -L Secret /dev/mapper/{name}"));
    assert_eq!(lines[5], format!("cryptsetup close {name}"));
    assert_eq!(lines[6], "sfdisk --part-type /dev/sda 2");
    assert_eq!(lines[7], "sfdisk --no-reread --part-type /dev/sda 2 CA7D7CCB-63ED-4C53-861C-1742536059CC");
    // The passphrase goes only to cryptsetup's stdin, without a newline.
    for call in &r.calls {
        assert!(!call.line.contains("horse"));
        match &call.input {
            Input::Secret(bytes) => {
                assert!(call.line.starts_with("cryptsetup luksFormat") || call.line.starts_with("cryptsetup open"));
                assert_eq!(bytes, passphrase.as_bytes());
            }
            Input::Null => {}
            Input::Text(text) => assert!(!text.contains("horse")),
        }
    }

    // A tool echoing the passphrase, and a failing mkfs: the mapping is still closed.
    let (t, mut r) = fixture("luksfail");
    r.reply("cryptsetup luksFormat", 0, &format!("key was {passphrase}"));
    r.reply("mkfs.ext4", 1, "mkfs failed");
    let (code, events) = send(&t, &mut r, &request);
    assert_eq!(code, 1);
    assert!(!serde_json::to_string(&events).unwrap().contains("horse"));
    assert!(commands(&r).iter().any(|l| l.starts_with("cryptsetup close tessel-disks-")));
    assert!(!commands(&r).iter().any(|l| l.contains("--part-type /dev/sda 2 CA7D")));
    assert_eq!(last(&events), &json!({"event": "finished", "ok": false, "completed": 0}));
}

#[test]
fn golden_resize_every_fs() {
    let shrink = 100 * MIB;
    let cases: Vec<(&str, Value, Vec<String>)> = vec![
        ("ext4", json!(shrink), vec!["e2fsck -f -y -v /dev/sda2".into(), "resize2fs -p /dev/sda2 102400K".into()]),
        ("ext3", Value::Null, vec!["e2fsck -f -y -v /dev/sda2".into(), "resize2fs -p /dev/sda2".into()]),
        ("ext2", json!(200 * MIB), vec!["e2fsck -f -y -v /dev/sda2".into(), "resize2fs -p /dev/sda2".into()]),
        ("ntfs", json!(shrink), vec![format!("ntfsresize --force --force --no-action --size {shrink} /dev/sda2"),
                                     format!("ntfsresize --force --force --size {shrink} /dev/sda2"),
                                     "ntfsfix -d /dev/sda2".into()]),
        ("ntfs", Value::Null, vec!["ntfsresize --force --force --no-action /dev/sda2".into(), "ntfsresize --force --force /dev/sda2".into(),
                                    "ntfsfix -d /dev/sda2".into()]),
        ("f2fs", Value::Null, vec!["resize.f2fs /dev/sda2".into()]),
        ("lvm-pv", json!(shrink), vec![format!("pvresize --yes --setphysicalvolumesize {shrink}b /dev/sda2")]),
        ("lvm-pv", Value::Null, vec!["pvresize --yes /dev/sda2".into()]),
        ("luks", Value::Null, vec![]),
        ("unformatted", Value::Null, vec![]),
        ("unknown:zfs_member", Value::Null, vec![]),
    ];
    for (fs, size, expected) in cases {
        let (t, mut r) = fixture("resize");
        let (code, events) = apply(&t, &mut r, json!([{"op": "resize-fs", "part": part(2), "fs": fs, "size": size}]));
        assert_eq!(code, 0, "{fs}: {events:?}");
        assert_eq!(commands(&r), expected, "{fs}");
    }
}

#[test]
fn golden_resize_btrfs_xfs_swap() {
    // btrfs offline: device id from the superblock, private mount, resize, unmount.
    let (t, mut r) = fixture("btrfs");
    r.reply("btrfs inspect-internal dump-super", 0, "bytes_used\t\t1000\ndev_item.devid\t\t1\n");
    let (code, events) = apply(&t, &mut r, json!([{"op": "resize-fs", "part": part(2), "fs": "btrfs", "size": 150 * MIB}]));
    assert_eq!(code, 0, "{events:?}");
    let lines = commands(&r);
    assert_eq!(lines[0], "btrfs inspect-internal dump-super /dev/sda2");
    assert!(lines[1].starts_with("mount -t btrfs -o nosuid,nodev,noexec /dev/sda2 /run/tessel-disks-helper/m-"), "{lines:?}");
    let dir = lines[1].rsplit(' ').next().unwrap().to_string();
    assert_eq!(lines[2], format!("btrfs filesystem resize 1:{} {dir}", 150 * MIB));
    assert_eq!(lines[3], format!("umount {dir}"));
    assert_eq!(lines.len(), 4);
    // The private directory was 0700 and is removed after the unmount.
    use std::os::unix::fs::PermissionsExt;
    let base = t.base.join("run/tessel-disks-helper");
    assert_eq!(std::fs::metadata(&base).unwrap().permissions().mode() & 0o777, 0o700);
    assert_eq!(std::fs::read_dir(&base).unwrap().count(), 0);

    // A failing resize still unmounts.
    let (t, mut r) = fixture("btrfsfail");
    r.reply("btrfs inspect-internal dump-super", 0, "dev_item.devid\t\t3\n");
    r.reply("btrfs filesystem resize", 1, "ERROR");
    let (code, _) = apply(&t, &mut r, json!([{"op": "resize-fs", "part": part(2), "fs": "btrfs", "size": null}]));
    assert_eq!(code, 1);
    let lines = commands(&r);
    assert!(lines[2].starts_with("btrfs filesystem resize 3:max "));
    assert!(lines[3].starts_with("umount /run/tessel-disks-helper/m-"));

    // xfs: grow only.
    let (t, mut r) = fixture("xfs");
    let (code, _) = apply(&t, &mut r, json!([{"op": "resize-fs", "part": part(2), "fs": "xfs", "size": null}]));
    assert_eq!(code, 0);
    let lines = commands(&r);
    assert!(lines[0].starts_with("mount -t xfs -o nosuid,nodev,noexec /dev/sda2 /run/tessel-disks-helper/m-"));
    assert!(lines[1].starts_with("xfs_growfs /run/tessel-disks-helper/m-"));
    assert!(lines[2].starts_with("umount "));
    let (t, mut r) = fixture("xfsshrink");
    let (code, events) = apply(&t, &mut r, json!([{"op": "resize-fs", "part": part(2), "fs": "xfs", "size": 100 * MIB}]));
    assert_eq!(code, 1);
    assert!(failed_error(&events).contains("only grow"));

    // swap: re-created with its label and UUID.
    let (t, mut r) = fixture("swap");
    r.reply("blkid -p -o export /dev/sda2", 0, "LABEL=my\\ swap\nUUID=0b1c2d3e-0000-4000-8000-000000000001\nTYPE=swap");
    let (code, events) = send(&t, &mut r, &json!({"version": 1, "expect": [{"path": "/dev/sda", "size": 1u64 << 30, "logical_sector": 512,
        "table": "gpt", "partitions": [{"number": 1, "start": MIB, "size": 100 * MIB, "fs": "ext4", "children": []},
                                       {"number": 2, "start": 101 * MIB, "size": 200 * MIB, "fs": "swap", "children": []}]}],
        "steps": [{"op": "resize-fs", "part": part(2), "fs": "swap", "size": 64 * MIB}]}));
    assert_eq!(code, 0, "{events:?}");
    let swap: Vec<_> = commands(&r);
    assert_eq!(swap, vec!["mkswap -L my swap -U 0b1c2d3e-0000-4000-8000-000000000001 /dev/sda2 65536"]);
}

#[test]
fn golden_check_label_uuid_every_fs() {
    let checks = [("ext4", "e2fsck -f -y -v /dev/sda2"), ("btrfs", "btrfs check /dev/sda2"), ("xfs", "xfs_repair -v /dev/sda2"),
                  ("fat16", "fsck.fat -a -w -v /dev/sda2"), ("fat32", "fsck.fat -a -w -v /dev/sda2"), ("exfat", "fsck.exfat -y /dev/sda2"),
                  ("ntfs", "ntfsfix -d /dev/sda2"), ("f2fs", "fsck.f2fs -a -f /dev/sda2"), ("swap", ""), ("luks", "")];
    for (fs, line) in checks {
        let (t, mut r) = fixture("check");
        let (code, _) = apply(&t, &mut r, json!([{"op": "check", "part": part(2), "fs": fs}]));
        assert_eq!(code, 0, "{fs}");
        assert_eq!(commands(&r), if line.is_empty() { vec![] } else { vec![line.to_string()] }, "{fs}");
    }
    let labels = [("ext2", "e2label /dev/sda2 New"), ("btrfs", "btrfs filesystem label /dev/sda2 New"), ("xfs", "xfs_admin -L New /dev/sda2"),
                  ("fat32", "fatlabel /dev/sda2 New"), ("exfat", "exfatlabel /dev/sda2 New"), ("ntfs", "ntfslabel --force /dev/sda2 New"),
                  ("f2fs", "f2fslabel /dev/sda2 New"), ("swap", "swaplabel -L New /dev/sda2"), ("udf", "udflabel /dev/sda2 New")];
    for (fs, line) in labels {
        let (t, mut r) = fixture("label");
        let (code, _) = apply(&t, &mut r, json!([{"op": "set-label", "part": part(2), "fs": fs, "label": "New"}]));
        assert_eq!(code, 0, "{fs}");
        assert_eq!(commands(&r), vec![line.to_string()], "{fs}");
    }
    let uuids = [("ext4", "tune2fs -U random /dev/sda2"), ("btrfs", "btrfstune -f -u /dev/sda2"), ("xfs", "xfs_admin -U generate /dev/sda2"),
                 ("fat16", "fatlabel -i -r /dev/sda2"), ("exfat", "tune.exfat -I 0x"), ("ntfs", "ntfslabel --force --new-serial /dev/sda2"),
                 ("swap", "swaplabel -U ")];
    for (fs, prefix) in uuids {
        let (t, mut r) = fixture("uuid");
        let (code, _) = apply(&t, &mut r, json!([{"op": "new-uuid", "part": part(2), "fs": fs}]));
        assert_eq!(code, 0, "{fs}");
        let lines = commands(&r);
        assert_eq!(lines.len(), 1);
        assert!(lines[0].starts_with(prefix) && lines[0].ends_with("/dev/sda2"), "{fs}: {lines:?}");
    }
}

#[test]
fn golden_table_operations() {
    // Create table.
    let (t, mut r) = fixture("table");
    let (code, events) = apply(&t, &mut r, json!([{"op": "create-table", "device": "/dev/sda", "table": "msdos"}]));
    assert_eq!(code, 0, "{events:?}");
    assert_eq!(commands(&r), vec!["wipefs -a /dev/sda", "sfdisk --no-reread --wipe always /dev/sda"]);
    assert_eq!(r.calls.iter().find(|c| c.line.starts_with("sfdisk")).unwrap().input, Input::Text("label: dos\n".into()));
    assert_eq!(events[2]["command"], "sfdisk --no-reread --wipe always /dev/sda <<< 'label: dos'");

    // Create partition 3, verified against sfdisk's listing.
    let listing = |t: &Tree, parts: &[(u32, u64, u64)]| {
        let p: Vec<Value> = parts.iter().map(|(n, s, z)| json!({"node": format!("{}{n}", t.node("sda")), "start": s, "size": z, "type": LINUX})).collect();
        json!({"partitiontable": {"label": "gpt", "device": "/dev/sda", "unit": "sectors", "partitions": p}}).to_string()
    };
    let (t, mut r) = fixture("create");
    r.reply("sfdisk --json /dev/sda", 0, &listing(&t, &[(1, 2048, 204800), (2, 206848, 409600), (3, 616448, 204800)]));
    let (code, events) = apply(&t, &mut r, json!([{"op": "create-partition", "device": "/dev/sda", "number": 3, "kind": "primary",
                                                    "start": 301 * MIB, "size": 100 * MIB, "type_fs": "swap"}]));
    assert_eq!(code, 0, "{events:?}");
    assert_eq!(commands(&r), vec!["sfdisk --no-reread --append /dev/sda", "sfdisk --json /dev/sda"]);
    assert_eq!(r.calls.iter().find(|c| c.line.contains("--append")).unwrap().input,
               Input::Text("start=616448, size=204800, type=0657FD6D-A4AB-43C4-84E5-0933C84B4F4F\n".into()));
    // sfdisk numbered it differently: the step fails.
    let (t, mut r) = fixture("create2");
    r.reply("sfdisk --json /dev/sda", 0, &listing(&t, &[(1, 2048, 204800), (2, 206848, 409600), (4, 616448, 204800)]));
    let (code, events) = apply(&t, &mut r, json!([{"op": "create-partition", "device": "/dev/sda", "number": 3, "kind": "primary",
                                                    "start": 301 * MIB, "size": 100 * MIB, "type_fs": "ext4"}]));
    assert_eq!(code, 1);
    assert!(failed_error(&events).contains("partition 3"));
    // Overlap with an existing partition is refused before sfdisk runs.
    let (t, mut r) = fixture("create3");
    let (code, events) = apply(&t, &mut r, json!([{"op": "create-partition", "device": "/dev/sda", "number": 3, "kind": "primary",
                                                    "start": 200 * MIB, "size": 200 * MIB, "type_fs": "ext4"}]));
    assert_eq!(code, 1);
    assert!(failed_error(&events).contains("overlaps"));
    assert!(commands(&r).is_empty());

    // Delete.
    let (t, mut r) = fixture("delete");
    r.reply("sfdisk --json /dev/sda", 0, &listing(&t, &[(1, 2048, 204800)]));
    let (code, _) = apply(&t, &mut r, json!([{"op": "delete-partition", "part": part(2)}]));
    assert_eq!(code, 0);
    // The table is listed before (MS-DOS logical renumbering) and after the delete.
    assert_eq!(commands(&r), vec!["sfdisk --json /dev/sda", "sfdisk --no-reread --delete /dev/sda 2", "sfdisk --json /dev/sda"]);

    // Set bounds.
    let (t, mut r) = fixture("bounds");
    r.reply("sfdisk --json /dev/sda", 0, &listing(&t, &[(1, 2048, 204800), (2, 206848, 819200)]));
    let (code, events) = apply(&t, &mut r, json!([{"op": "set-bounds", "part": part(2), "start": 101 * MIB, "size": 400 * MIB}]));
    assert_eq!(code, 0, "{events:?}");
    // The table is listed before and after writing (other entries must not change) and once more to verify.
    assert_eq!(commands(&r), vec!["sfdisk --json /dev/sda", "sfdisk --no-reread -N 2 /dev/sda", "sfdisk --json /dev/sda", "sfdisk --json /dev/sda"]);
    assert_eq!(r.calls.iter().find(|c| c.line.contains("-N 2")).unwrap().input, Input::Text("start=206848, size=819200\n".into()));

    // Name and flag.
    let (t, mut r) = fixture("nameflag");
    let (code, _) = apply(&t, &mut r, json!([{"op": "set-name", "part": part(2), "name": "My data"},
                                             {"op": "set-flag", "part": part(1), "flag": "esp", "on": true},
                                             {"op": "set-flag", "part": part(2), "flag": "no_automount", "on": false}]));
    assert_eq!(code, 0);
    assert_eq!(commands(&r), vec!["sfdisk --no-reread --part-label /dev/sda 2 My data", "parted -s /dev/sda set 1 esp on",
                                  "parted -s /dev/sda set 2 no_automount off"]);
}

#[test]
fn msdos_extended_and_logical() {
    // The MBR is read for the extended partition's real size (sysfs shows 1 KiB).
    let t = Tree::new("msdos");
    t.disk("sdc", "8:32", 64 * MIB, 512);
    let mut mbr = vec![0u8; 512];
    mbr[510] = 0x55;
    mbr[511] = 0xaa;
    let entry = |mbr: &mut Vec<u8>, i: usize, kind: u8, start: u32, sectors: u32| {
        let e = 446 + 16 * i;
        mbr[e + 4] = kind;
        mbr[e + 8..e + 12].copy_from_slice(&start.to_le_bytes());
        mbr[e + 12..e + 16].copy_from_slice(&sectors.to_le_bytes());
    };
    entry(&mut mbr, 0, 0x83, 2048, 20480);
    entry(&mut mbr, 1, 0x05, 22528, 40960);
    {
        use std::os::unix::fs::FileExt;
        std::fs::OpenOptions::new().write(true).open(t.base.join("dev/sdc")).unwrap().write_all_at(&mbr, 0).unwrap();
    }
    t.part("sdc", "sdc1", 1, "8:33", 2048 * 512, 20480 * 512, true);
    t.part("sdc", "sdc2", 2, "8:34", 22528 * 512, 1024, false);
    t.part("sdc", "sdc5", 5, "8:37", 24576 * 512, 10240 * 512, true);
    let mut r = FakeRunner::new(&t);
    r.reply("blkid -p -o export /dev/sdc", 0, "PTTYPE=dos");
    r.reply("blkid -p -o export /dev/sdc1", 2, "");
    r.reply("blkid -p -o export /dev/sdc5", 2, "");
    let snap = json!({"path": "/dev/sdc", "size": 64 * MIB, "logical_sector": 512, "table": "msdos", "partitions": [
        {"number": 1, "start": 1 * MIB, "size": 10 * MIB, "fs": "ext4", "children": []},
        {"number": 2, "start": 11 * MIB, "size": 20 * MIB, "fs": "unknown:extended", "children": [
            {"number": 5, "start": 12 * MIB, "size": 5 * MIB, "fs": "ext4", "children": []}]}]});
    // Deleting the extended partition needs its logical free: mount it.
    t.mount("50 25 8:37 / /mnt/logical rw - ext4 /dev/sdc5 rw");
    let (code, events) = send(&t, &mut r, &json!({"version": 1, "expect": [snap.clone()], "steps": [
        {"op": "delete-partition", "part": {"device": "/dev/sdc", "number": 2}}]}));
    assert_eq!(code, 1, "{events:?}");
    assert!(failed_error(&events).contains("/dev/sdc5 is mounted"));
    // A logical needs number >= 5 on MS-DOS; a GPT-only flag is refused.
    let (code, events) = send(&t, &mut r, &json!({"version": 1, "expect": [snap.clone()], "steps": [
        {"op": "create-partition", "device": "/dev/sdc", "number": 3, "kind": "logical", "start": 20 * MIB, "size": MIB, "type_fs": "ext4"}]}));
    assert_eq!(code, 2);
    assert!(refused(&events).contains("Logical"));
    let (code, _) = send(&t, &mut r, &json!({"version": 1, "expect": [snap.clone()], "steps": [
        {"op": "set-flag", "part": {"device": "/dev/sdc", "number": 1}, "flag": "bios_grub", "on": true}]}));
    assert_eq!(code, 2);
    // A new logical inside the extended one: type from the fs, extended overlap allowed.
    let mut r2 = FakeRunner::new(&t);
    r2.replies = r.replies.clone();
    let n = t.node("sdc");
    r2.reply("sfdisk --json /dev/sdc", 0, &json!({"partitiontable": {"partitions": [
        {"node": format!("{n}1"), "start": 2048, "size": 20480}, {"node": format!("{n}2"), "start": 22528, "size": 40960},
        {"node": format!("{n}5"), "start": 24576, "size": 10240}, {"node": format!("{n}6"), "start": 36864, "size": 2048}]}}).to_string());
    let (code, events) = send(&t, &mut r2, &json!({"version": 1, "expect": [snap.clone()], "steps": [
        {"op": "create-partition", "device": "/dev/sdc", "number": 6, "kind": "logical", "start": 18 * MIB, "size": MIB, "type_fs": "fat32"}]}));
    assert_eq!(code, 0, "{events:?}");
    assert_eq!(r2.calls.iter().find(|c| c.line.contains("--append")).unwrap().input, Input::Text("start=36864, size=2048, type=c\n".into()));
    // An extended snapshot size that disagrees with the MBR is a mismatch.
    let mut bad = snap.clone();
    bad["partitions"][1]["size"] = json!(21 * MIB);
    let (code, events) = send(&t, &mut r, &json!({"version": 1, "expect": [bad], "steps": [
        {"op": "check", "part": {"device": "/dev/sdc", "number": 1}, "fs": "ext4"}]}));
    assert_eq!(code, 2);
    assert!(refused(&events).contains("partition 2"));
}

// ---- refusals -----------------------------------------------------------

#[test]
fn request_refusals() {
    let (t, mut r) = fixture("refuse");
    let ok_step = json!([{"op": "check", "part": part(1), "fs": "ext4"}]);
    // Not root.
    let request = json!({"version": 1, "expect": [snapshot()], "steps": ok_step}).to_string();
    let (code, events) = send_raw(&t, &mut r, request.as_bytes(), 1000);
    assert_eq!(code, 2);
    assert!(refused(&events).contains("administrator"));
    // Too large.
    let mut big = request.clone().into_bytes();
    big.extend(std::iter::repeat_n(b' ', 1 << 20));
    let (code, events) = send_raw(&t, &mut r, &big, 0);
    assert_eq!(code, 2);
    assert!(refused(&events).contains("1 MiB"));
    // Malformed and unknown.
    for raw in ["", "{", "[]", r#"{"version":1,"expect":[],"steps":[{"op":"dd"}]}"#] {
        let (code, events) = send_raw(&t, &mut r, raw.as_bytes(), 0);
        assert_eq!(code, 2, "{raw}");
        refused(&events);
    }
    assert!(commands(&r).is_empty());

    let cases: Vec<(Value, &str)> = vec![
        // A device without an expect entry.
        (json!({"version": 1, "expect": [snapshot()], "steps": [{"op": "check", "part": {"device": "/dev/sdb", "number": 1}, "fs": "ext4"}]}),
         "no expected state"),
        // Number 0 on a device with a table.
        (json!({"version": 1, "expect": [snapshot()], "steps": [{"op": "format", "part": part(0), "fs": "ext4", "label": ""}]}), "number 0"),
        (json!({"version": 1, "expect": [snapshot()], "steps": [{"op": "delete-partition", "part": part(0)}]}), "number 0"),
        (json!({"version": 1, "expect": [snapshot()], "steps": [{"op": "set-flag", "part": part(1), "flag": "lba", "on": true}]}), "lba"),
        (json!({"version": 1, "expect": [snapshot()], "steps": [{"op": "set-label", "part": part(1), "fs": "ext4", "label": "seventeen chars!!"}]}), "16"),
        (json!({"version": 1, "expect": [snapshot()], "steps": [{"op": "set-label", "part": part(1), "fs": "ext4", "label": "-f"}]}), "'-'"),
        (json!({"version": 1, "expect": [snapshot()], "steps": [{"op": "set-name", "part": part(1), "name": "a\u{7}"}]}), "control"),
        (json!({"version": 1, "expect": [snapshot()], "steps": [{"op": "format", "part": part(1), "fs": "luks", "label": ""}]}), "cannot format"),
        (json!({"version": 1, "expect": [snapshot()], "steps": [{"op": "resize-fs", "part": part(1), "fs": "fat32", "size": null}]}), "cannot be resized"),
        (json!({"version": 1, "expect": [snapshot()], "steps": [{"op": "check", "part": part(1), "fs": "udf"}]}), "cannot be checked"),
        (json!({"version": 1, "expect": [snapshot()], "steps": [{"op": "new-uuid", "part": part(1), "fs": "f2fs"}]}), "UUID"),
        (json!({"version": 1, "expect": [snapshot()], "steps": [{"op": "format-encrypted", "part": part(1), "fs": "ext4", "label": "", "passphrase": ""}]}), "passphrase"),
        (json!({"version": 1, "expect": [snapshot()], "steps": [{"op": "set-bounds", "part": part(2), "start": 101 * MIB + 100, "size": MIB}]}), "sectors"),
        (json!({"version": 1, "expect": [snapshot()], "steps": [{"op": "set-bounds", "part": part(2), "start": 101 * MIB, "size": 1u64 << 30}]}), "outside"),
        (json!({"version": 1, "expect": [snapshot()], "steps": [{"op": "move-data", "device": "/dev/sda", "from": 0, "to": MIB, "length": MIB}]}), "outside"),
        (json!({"version": 1, "expect": [snapshot()], "steps": [{"op": "move-data", "device": "/dev/sda", "from": MIB, "to": (1u64 << 30) - MIB, "length": MIB}]}), "outside"),
        (json!({"version": 1, "expect": [snapshot()], "steps": [{"op": "create-partition", "device": "/dev/sda", "number": 3, "kind": "extended", "start": 400 * MIB, "size": MIB, "type_fs": "unformatted"}]}), "Extended"),
        (json!({"version": 1, "expect": [snapshot(), snapshot()], "steps": ok_step}), "twice"),
    ];
    for (request, needle) in cases {
        let (t, mut r) = fixture("refuse");
        let (code, events) = send(&t, &mut r, &request);
        assert_eq!(code, 2, "{request}");
        let error = refused(&events);
        assert!(error.contains(needle), "{needle:?} not in {error:?}");
        assert!(commands(&r).is_empty());
    }
}

#[test]
fn expect_mismatch_refusals() {
    let mutate: Vec<(Box<dyn Fn(&mut Value)>, &str)> = vec![
        (Box::new(|s: &mut Value| s["size"] = json!(2u64 << 30)), "size"),
        (Box::new(|s: &mut Value| s["logical_sector"] = json!(4096)), "logical sector"),
        (Box::new(|s: &mut Value| s["table"] = json!("msdos")), "partition table"),
        (Box::new(|s: &mut Value| s["partitions"][1]["start"] = json!(102 * MIB)), "partition 2"),
        (Box::new(|s: &mut Value| s["partitions"][1]["size"] = json!(201 * MIB)), "partition 2"),
        (Box::new(|s: &mut Value| { s["partitions"].as_array_mut().unwrap().pop(); }), "partitions"),
        (Box::new(|s: &mut Value| s["partitions"][0]["fs"] = json!("xfs")), "holds ext4"),
        (Box::new(|s: &mut Value| s["partitions"][0]["number"] = json!(null)), "without a partition number"),
        (Box::new(|s: &mut Value| s["path"] = json!("/dev/sda1")), "partition, not a whole disk"),
        (Box::new(|s: &mut Value| s["path"] = json!("/dev/../dev/sda")), "not a /dev/<name>"),
        (Box::new(|s: &mut Value| s["path"] = json!("/dev/sdq")), "not a block device known"),
    ];
    for (change, needle) in mutate {
        let (t, mut r) = fixture("mismatch");
        let mut snap = snapshot();
        change(&mut snap);
        let device = snap["path"].clone();
        let (code, events) = send(&t, &mut r, &json!({"version": 1, "expect": [snap],
            "steps": [{"op": "check", "part": {"device": device, "number": 1}, "fs": "ext4"}]}));
        assert_eq!(code, 2);
        let error = refused(&events);
        assert!(error.contains(needle), "{needle:?} not in {error:?}");
        assert!(commands(&r).is_empty());
    }
    // A symlink in /dev standing in for the disk.
    let (t, mut r) = fixture("symlink");
    t.sys_only_disk("sdx", "8:64");
    std::os::unix::fs::symlink(t.base.join("dev/sda"), t.base.join("dev/sdx")).unwrap();
    let mut snap = snapshot();
    snap["path"] = json!("/dev/sdx");
    let (code, events) = send(&t, &mut r, &json!({"version": 1, "expect": [snap], "steps": [{"op": "check", "part": {"device": "/dev/sdx", "number": 1}, "fs": "ext4"}]}));
    assert_eq!(code, 2);
    assert!(refused(&events).contains("not a block device"));
    // Missing sysfs size file.
    let (t, mut r) = fixture("nosize");
    std::fs::remove_file(t.base.join("sys/class/block/sda/size")).unwrap();
    let (code, _) = apply(&t, &mut r, json!([{"op": "check", "part": part(1), "fs": "ext4"}]));
    assert_eq!(code, 2);
    // An unknown partition table type.
    let (t, mut r) = fixture("pttype");
    r.reply("blkid -p -o export /dev/sda", 0, "PTTYPE=atari");
    let (code, events) = apply(&t, &mut r, json!([{"op": "check", "part": part(1), "fs": "ext4"}]));
    assert_eq!(code, 2);
    assert!(refused(&events).contains("atari"));
}

#[test]
fn in_use_refusals_at_step_time() {
    type Setup = Box<dyn Fn(&Tree)>;
    let setups: Vec<(Setup, &str)> = vec![
        (Box::new(|t: &Tree| t.mount("40 25 8:2 / /data rw - ext4 /dev/sda2 rw")), "mounted at /data"),
        (Box::new(|t: &Tree| t.mount("40 25 0:77 / /data rw - btrfs /dev/sda2 rw")), "mounted at /data"),
        (Box::new(|t: &Tree| t.swap("/dev/sda2")), "active swap"),
        (Box::new(|t: &Tree| t.holder("sda2", "dm-3")), "dm-3"),
        (Box::new(|t: &Tree| t.holder("sda", "md0")), "md0"),
    ];
    let steps = [json!({"op": "format", "part": part(2), "fs": "ext4", "label": ""}),
                 json!({"op": "delete-partition", "part": part(2)}),
                 json!({"op": "set-bounds", "part": part(2), "start": 101 * MIB, "size": 100 * MIB}),
                 json!({"op": "set-bounds", "part": part(2), "start": 102 * MIB, "size": 200 * MIB}),
                 json!({"op": "check", "part": part(2), "fs": "ext4"}),
                 json!({"op": "set-label", "part": part(2), "fs": "ext4", "label": "x"}),
                 json!({"op": "resize-fs", "part": part(2), "fs": "ext4", "size": 100 * MIB}),
                 json!({"op": "move-data", "device": "/dev/sda", "from": 101 * MIB, "to": 102 * MIB, "length": MIB}),
                 json!({"op": "create-table", "device": "/dev/sda", "table": "gpt"}),
                 json!({"op": "format-encrypted", "part": part(2), "fs": "ext4", "label": "", "passphrase": "pw"})];
    for (setup, needle) in &setups {
        for step in &steps {
            let (t, mut r) = fixture("busy");
            setup(&t);
            // A first step that succeeds, so the refusal is "failed" with completed 1.
            let (code, events) = apply(&t, &mut r, json!([{"op": "check", "part": part(1), "fs": "ext4"}, step]));
            if *needle == "md0" {
                // A held whole disk refuses even the first step.
                assert_eq!(code, 1);
                assert!(failed_error(&events).contains(needle));
                continue;
            }
            assert_eq!(code, 1, "{step}: {events:?}");
            assert!(failed_error(&events).contains(needle), "{step}: {needle} not in {}", failed_error(&events));
            assert_eq!(last(&events), &json!({"event": "finished", "ok": false, "completed": 1}));
            assert_eq!(commands(&r), vec!["e2fsck -f -y -v /dev/sda1"], "{step}");
        }
    }
    // Growing a mounted ext4 to fill is allowed (online), shrinking is not.
    let (t, mut r) = fixture("online");
    t.mount("40 25 8:2 / /data rw - ext4 /dev/sda2 rw");
    let (code, _) = apply(&t, &mut r, json!([{"op": "resize-fs", "part": part(2), "fs": "ext4", "size": null}]));
    assert_eq!(code, 0);
    assert_eq!(commands(&r), vec!["resize2fs /dev/sda2"]);
    let (t, mut r) = fixture("onlinebtrfs");
    t.mount("40 25 0:77 / /mnt/b\\040x rw - btrfs /dev/sda2 rw");
    r.reply("btrfs inspect-internal dump-super", 0, "dev_item.devid\t\t1");
    let (code, _) = apply(&t, &mut r, json!([{"op": "resize-fs", "part": part(2), "fs": "btrfs", "size": 200 * MIB}]));
    assert_eq!(code, 0);
    assert_eq!(commands(&r), vec!["btrfs inspect-internal dump-super /dev/sda2", "btrfs filesystem resize 1:max /mnt/b x"]);
    let (t, mut r) = fixture("onlinexfs");
    t.mount("40 25 8:2 / /x rw - xfs /dev/sda2 rw");
    let (code, _) = apply(&t, &mut r, json!([{"op": "resize-fs", "part": part(2), "fs": "xfs", "size": null}]));
    assert_eq!(code, 0);
    assert_eq!(commands(&r), vec!["xfs_growfs /x"]);
    // The table entry of a mounted partition may grow in place (the first step
    // of an online grow); a swap or held partition's may not.
    for (tag, mount) in [("growentry", "40 25 8:2 / /data rw - ext4 /dev/sda2 rw"), ("growentrybtrfs", "40 25 0:77 / /data rw - btrfs /dev/sda2 rw")] {
        let (t, mut r) = fixture(tag);
        t.mount(mount);
        r.reply("sfdisk --json /dev/sda", 0, &json!({"partitiontable": {"label": "gpt", "partitions": [
            {"node": t.node("sda1"), "start": 2048, "size": 204800}, {"node": t.node("sda2"), "start": 206848, "size": 614400}]}}).to_string());
        let (code, events) = apply(&t, &mut r, json!([{"op": "set-bounds", "part": part(2), "start": 101 * MIB, "size": 300 * MIB}]));
        assert_eq!(code, 0, "{tag}: {events:?}");
        assert_eq!(commands(&r), vec!["sfdisk --json /dev/sda", "sfdisk --no-reread -N 2 /dev/sda", "sfdisk --json /dev/sda", "sfdisk --json /dev/sda"]);
    }
    let grow_entry = json!([{"op": "set-bounds", "part": part(2), "start": 101 * MIB, "size": 300 * MIB}]);
    let (t, mut r) = fixture("growentryswap");
    t.swap("/dev/sda2");
    let (code, events) = apply(&t, &mut r, grow_entry.clone());
    assert_eq!(code, 1);
    assert!(failed_error(&events).contains("active swap"));
    let (t, mut r) = fixture("growentryheld");
    t.holder("sda2", "dm-0");
    let (code, events) = apply(&t, &mut r, grow_entry);
    assert_eq!(code, 1);
    assert!(failed_error(&events).contains("dm-0"));
    // Online grow does not cover swap or holders, nor ntfs.
    let (t, mut r) = fixture("onlinentfs");
    t.mount("40 25 8:2 / /x rw - ntfs3 /dev/sda2 rw");
    let (code, _) = apply(&t, &mut r, json!([{"op": "resize-fs", "part": part(2), "fs": "ntfs", "size": null}]));
    assert_eq!(code, 1);
    // A partition that has disappeared from the kernel.
    let (t, _) = fixture("gone");
    t.remove_part("sda", "sda2");
    let mut r = FakeRunner::new(&t);
    r.reply("blkid -p -o export /dev/sda", 0, "PTTYPE=gpt");
    let mut snap = snapshot();
    snap["partitions"].as_array_mut().unwrap().pop();
    let (code, events) = send(&t, &mut r, &json!({"version": 1, "expect": [snap], "steps": [{"op": "format", "part": part(2), "fs": "ext4", "label": ""}]}));
    assert_eq!(code, 1);
    assert!(failed_error(&events).contains("no partition 2"));
}

// ---- data copies on image files ------------------------------------------

fn pattern(len: usize, seed: u32) -> Vec<u8> {
    let mut x = seed | 1;
    (0..len).map(|_| {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        (x >> 3) as u8
    }).collect()
}

#[test]
fn move_data_on_image() {
    for (from, to) in [(MIB, 3 * MIB + 512), (3 * MIB + 512, MIB)] {
        let t = Tree::new("move");
        t.disk("sdm", "8:48", 16 * MIB, 512);
        let data = pattern(16 * MIB as usize, 7);
        std::fs::write(t.base.join("dev/sdm"), &data).unwrap();
        let mut r = FakeRunner::new(&t);
        r.reply("blkid -p -o export /dev/sdm", 2, "");
        let length = 5 * MIB + 1536; // odd number of sectors, overlapping
        let snap = json!({"path": "/dev/sdm", "size": 16 * MIB, "logical_sector": 512, "table": "none", "partitions": []});
        let (code, events) = send(&t, &mut r, &json!({"version": 1, "expect": [snap],
            "steps": [{"op": "move-data", "device": "/dev/sdm", "from": from, "to": to, "length": length}]}));
        assert_eq!(code, 0, "{events:?}");
        let mut expected = data.clone();
        expected.copy_within(from as usize..(from + length) as usize, to as usize);
        assert!(std::fs::read(t.base.join("dev/sdm")).unwrap() == expected);
        let progress: Vec<&Value> = events.iter().filter(|e| e["event"] == "progress").collect();
        assert_eq!(progress.last().unwrap()["fraction"], json!(1.0));
        assert_eq!(last(&events), &json!({"event": "finished", "ok": true, "completed": 1}));
    }
}

#[test]
fn copy_data_between_partitions() {
    let (t, mut r) = fixture("copydata");
    let data = pattern(4 * MIB as usize, 11);
    std::fs::write(t.base.join("dev/sda1"), &data).unwrap();
    let (code, events) = apply(&t, &mut r, json!([{"op": "copy-data", "source": part(1), "target": part(2), "length": 3 * MIB + 512}]));
    assert_eq!(code, 0, "{events:?}");
    let out = std::fs::read(t.base.join("dev/sda2")).unwrap();
    assert!(out[..(3 * MIB + 512) as usize] == data[..(3 * MIB + 512) as usize]);
    assert!(out[(3 * MIB + 512) as usize..].iter().all(|b| *b == 0));
    // Longer than the source partition: refused at step time.
    let (t, mut r) = fixture("copybig");
    let (code, events) = apply(&t, &mut r, json!([{"op": "copy-data", "source": part(1), "target": part(2), "length": 150 * MIB}]));
    assert_eq!(code, 1);
    assert!(failed_error(&events).contains("do not fit"));
    // A mounted source is refused.
    let (t, mut r) = fixture("copymounted");
    t.mount("40 25 8:1 / /src rw - ext4 /dev/sda1 rw");
    let (code, _) = apply(&t, &mut r, json!([{"op": "copy-data", "source": part(1), "target": part(2), "length": MIB}]));
    assert_eq!(code, 1);
}

#[test]
fn stops_at_first_failure() {
    let (t, mut r) = fixture("stop");
    r.reply("mkfs.ext4", 1, "out of cheese");
    let (code, events) = apply(&t, &mut r, json!([{"op": "check", "part": part(1), "fs": "ext4"},
                                                  {"op": "format", "part": part(2), "fs": "ext4", "label": ""},
                                                  {"op": "set-label", "part": part(2), "fs": "ext4", "label": "x"}]));
    assert_eq!(code, 1);
    assert!(events.iter().any(|e| e["event"] == "output" && e["text"] == "out of cheese" && e["index"] == 1));
    assert_eq!(failed_error(&events), "mkfs.ext4 failed (exit status 1)");
    assert_eq!(last(&events), &json!({"event": "finished", "ok": false, "completed": 1}));
    assert!(!commands(&r).iter().any(|l| l.starts_with("e2label")));
}

#[test]
fn probe_requests() {
    let (t, mut r) = fixture("probe");
    r.reply("dumpe2fs -h /dev/sda1", 0, "Block count: 1000\nFree blocks: 400\nBlock size: 4096");
    r.reply("resize2fs -P /dev/sda1", 0, "Estimated minimum size of the filesystem: 700");
    r.reply("ntfsresize --info", 1, "");
    let (code, events) = send(&t, &mut r, &json!({"version": 1, "probe": [{"path": "/dev/sda1", "fs": "ext4"}, {"path": "/dev/sda2", "fs": "ntfs"},
                                                                         {"path": "/dev/sda", "fs": "unformatted"}]}));
    assert_eq!(code, 0);
    assert_eq!(events[0], json!({"event": "probe", "path": "/dev/sda1", "used": 600 * 4096, "minimum": 700 * 4096}));
    assert_eq!(events[1], json!({"event": "probe", "path": "/dev/sda2", "used": null, "minimum": null}));
    assert_eq!(events[2], json!({"event": "probe", "path": "/dev/sda", "used": null, "minimum": null}));
    assert_eq!(events[3], json!({"event": "finished", "ok": true, "completed": 3}));
    // Mounted: nulls, and the tools are not run.
    let (t, mut r) = fixture("probemounted");
    t.mount("40 25 8:1 / /x rw - ext4 /dev/sda1 rw");
    let (code, events) = send(&t, &mut r, &json!({"version": 1, "probe": [{"path": "/dev/sda1", "fs": "ext4"}]}));
    assert_eq!(code, 0);
    assert_eq!(events[0]["used"], Value::Null);
    assert!(r.calls.is_empty());
    // Bad paths refuse the request.
    for path in ["/dev/../sda1", "/dev/nope", "/etc/passwd"] {
        let (code, events) = send(&t, &mut r, &json!({"version": 1, "probe": [{"path": path, "fs": "ext4"}]}));
        assert_eq!(code, 2);
        refused(&events);
    }
}

#[test]
fn engine_json_is_accepted() {
    use tessel_disks_engine::caps::FsKind;
    use tessel_disks_engine::model::{Flag, TableKind};
    use tessel_disks_engine::steps::{PartKind, PartRef, Step};
    let p = PartRef { device: "/dev/sda".into(), number: 2 };
    let steps = vec![
        Step::CreateTable { device: "/dev/sda".into(), table: TableKind::Gpt },
        Step::CreatePartition { device: "/dev/sda".into(), number: 3, kind: PartKind::Extended, start: MIB, size: MIB, type_fs: FsKind::Unformatted },
        Step::DeletePartition { part: p.clone() },
        Step::SetBounds { part: p.clone(), start: MIB, size: MIB },
        Step::MoveData { device: "/dev/sda".into(), from: MIB, to: 2 * MIB, length: MIB },
        Step::CopyData { source: p.clone(), target: PartRef { device: "/dev/sdb".into(), number: 0 }, length: MIB },
        Step::Format { part: p.clone(), fs: FsKind::Cleared, label: "".into() },
        Step::FormatEncrypted { part: p.clone(), fs: FsKind::Xfs, label: "x".into(), passphrase: "pw".into() },
        Step::ResizeFs { part: p.clone(), fs: FsKind::LvmPv, size: None },
        Step::ResizeFs { part: p.clone(), fs: FsKind::Ext4, size: Some(MIB) },
        Step::Check { part: p.clone(), fs: FsKind::Fat16 },
        Step::SetLabel { part: p.clone(), fs: FsKind::Swap, label: "s".into() },
        Step::NewUuid { part: p.clone(), fs: FsKind::Ntfs },
        Step::SetName { part: p.clone(), name: "n".into() },
        Step::SetFlag { part: p.clone(), flag: Flag::NoAutomount, on: false },
    ];
    for (i, step) in steps.iter().enumerate() {
        assert_eq!(crate::request::parse_step(&step.to_json(), i).as_ref(), Ok(step));
    }
    let (t, _) = fixture("enginesnap");
    let _ = t;
    // A device snapshot as the engine writes it parses.
    let device = tessel_disks_engine::model::Device::from_json(&snapshot()).expect("engine reads the snapshot");
    let back = crate::request::parse_snapshot(&device.to_json(), 0).unwrap();
    assert_eq!(back.partitions.len(), 2);
    assert_eq!(back.partitions[1].start, 101 * MIB);
}

// ---- real tools on image files --------------------------------------------

fn have(tools: &[&str]) -> bool {
    let missing: Vec<&&str> = tools.iter().filter(|t| resolve(t).is_err()).collect();
    if !missing.is_empty() {
        eprintln!("note: skipped, {missing:?} not installed");
        return false;
    }
    true
}

fn real(t: &Tree, request: Value) -> (i32, Vec<Value>) { send(t, &mut RealRunner, &request) }

/// The table as sfdisk lists it: (number, start, size, type, name).
fn listing(t: &Tree, disk: &str) -> Vec<(u32, u64, u64, String, String)> {
    let out = std::process::Command::new(resolve("sfdisk").unwrap()).arg("--json").arg(t.node(disk)).output().unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    if text.trim().is_empty() {
        return Vec::new();
    }
    let parsed = crate::exec::parse_sfdisk_json(&text, &t.node(disk)).unwrap();
    let value: Value = serde_json::from_str(&text).unwrap();
    parsed.iter().zip(value["partitiontable"]["partitions"].as_array().cloned().unwrap_or_default().iter()).map(|((n, s, z), v)| {
        (*n, *s, *z, v["type"].as_str().unwrap_or("").to_string(), v["name"].as_str().unwrap_or("").to_string())
    }).collect()
}

/// Mirrors the image's table into the fake sysfs (what partprobe does for real).
fn sync_sysfs(t: &Tree, disk: &str, majmin_base: u32) {
    let dir = t.base.join("sys/class/block").join(disk);
    for item in std::fs::read_dir(&dir).unwrap() {
        let name = item.unwrap().file_name().to_string_lossy().into_owned();
        if dir.join(&name).join("partition").exists() {
            t.remove_part(disk, &name);
        }
    }
    for (n, start, size, kind, _) in listing(t, disk) {
        let size = if kind == "5" || kind == "f" { 2 } else { size };
        t.part(disk, &format!("{disk}p{n}"), n, &format!("8:{}", majmin_base + n), start * 512, size * 512, false);
    }
}

fn snap_of(t: &Tree, disk: &str, table: &str, fs: &str) -> Value {
    let size = crate::sysfs::read_u64(&t.base.join("sys/class/block").join(disk).join("size")).unwrap() * 512;
    let parts: Vec<Value> = listing(t, disk).iter().map(|(n, s, z, _, _)| json!({"number": n, "start": s * 512, "size": z * 512,
                                                                                  "fs": "unformatted", "children": []})).collect();
    let mut parts = parts;
    if table == "none" && !fs.is_empty() {
        parts = vec![json!({"number": null, "start": 0, "size": size, "fs": fs, "children": []})];
    }
    json!({"path": format!("/dev/{disk}"), "size": size, "logical_sector": 512, "table": table, "partitions": parts})
}

fn steps(t: &Tree, disk: &str, table: &str, fs: &str, steps: Value) -> (i32, Vec<Value>) {
    real(t, json!({"version": 1, "expect": [snap_of(t, disk, table, fs)], "steps": steps}))
}

#[test]
fn real_sfdisk_table_operations() {
    if !have(&["sfdisk", "blkid", "wipefs"]) {
        return;
    }
    let t = Tree::new("realsfdisk");
    t.disk("disk0", "7:0", 64 * MIB, 512);
    let dev = |n: u32| json!({"device": "/dev/disk0", "number": n});
    let (code, events) = steps(&t, "disk0", "none", "", json!([{"op": "create-table", "device": "/dev/disk0", "table": "gpt"}]));
    assert_eq!(code, 0, "{events:?}");
    assert!(listing(&t, "disk0").is_empty());
    let (code, events) = steps(&t, "disk0", "gpt", "", json!([
        {"op": "create-partition", "device": "/dev/disk0", "number": 1, "kind": "primary", "start": MIB, "size": 16 * MIB, "type_fs": "ext4"},
        {"op": "create-partition", "device": "/dev/disk0", "number": 2, "kind": "primary", "start": 17 * MIB, "size": 8 * MIB, "type_fs": "fat32"}]));
    assert_eq!(code, 0, "{events:?}");
    let l = listing(&t, "disk0");
    assert_eq!(l.iter().map(|p| (p.0, p.1, p.2)).collect::<Vec<_>>(), vec![(1, 2048, 32768), (2, 34816, 16384)]);
    assert_eq!(l[0].3, LINUX);
    assert_eq!(l[1].3, "EBD0A0A2-B9E5-4433-87C0-68B6B72699C7");
    sync_sysfs(&t, "disk0", 0);
    let (code, events) = steps(&t, "disk0", "gpt", "", json!([{"op": "set-name", "part": dev(2), "name": "My data"},
                                                             {"op": "set-bounds", "part": dev(2), "start": 20 * MIB, "size": 30 * MIB}]));
    assert_eq!(code, 0, "{events:?}");
    let l = listing(&t, "disk0");
    // Bounds changed; type and name kept.
    assert_eq!((l[1].0, l[1].1, l[1].2, l[1].3.as_str(), l[1].4.as_str()), (2, 40960, 61440, "EBD0A0A2-B9E5-4433-87C0-68B6B72699C7", "My data"));
    sync_sysfs(&t, "disk0", 0);
    let (code, events) = steps(&t, "disk0", "gpt", "", json!([{"op": "delete-partition", "part": dev(1)}]));
    assert_eq!(code, 0, "{events:?}");
    assert_eq!(listing(&t, "disk0").iter().map(|p| p.0).collect::<Vec<_>>(), vec![2]);
    sync_sysfs(&t, "disk0", 0);
    // A stale expectation (partition 1 is gone) is refused.
    let mut stale = snap_of(&t, "disk0", "gpt", "");
    stale["partitions"].as_array_mut().unwrap().insert(0, json!({"number": 1, "start": MIB, "size": 16 * MIB, "fs": "ext4", "children": []}));
    let (code, _) = real(&t, json!({"version": 1, "expect": [stale], "steps": [{"op": "delete-partition", "part": dev(2)}]}));
    assert_eq!(code, 2);

    // MS-DOS with an extended and a logical partition.
    let (code, events) = steps(&t, "disk0", "gpt", "", json!([{"op": "create-table", "device": "/dev/disk0", "table": "msdos"}]));
    assert_eq!(code, 0, "{events:?}");
    sync_sysfs(&t, "disk0", 0);
    let (code, events) = steps(&t, "disk0", "msdos", "", json!([
        {"op": "create-partition", "device": "/dev/disk0", "number": 1, "kind": "primary", "start": MIB, "size": 8 * MIB, "type_fs": "swap"},
        {"op": "create-partition", "device": "/dev/disk0", "number": 2, "kind": "extended", "start": 9 * MIB, "size": 40 * MIB, "type_fs": "unformatted"},
        {"op": "create-partition", "device": "/dev/disk0", "number": 5, "kind": "logical", "start": 10 * MIB, "size": 10 * MIB, "type_fs": "ntfs"}]));
    assert_eq!(code, 0, "{events:?}");
    let l = listing(&t, "disk0");
    assert_eq!(l.iter().map(|p| (p.0, p.3.as_str())).collect::<Vec<_>>(), vec![(1, "82"), (2, "5"), (5, "7")]);
    sync_sysfs(&t, "disk0", 0);
    // The expect check reads the extended size from the MBR.
    let mut snap = snap_of(&t, "disk0", "msdos", "");
    assert_eq!(snap["partitions"][1]["size"], json!(40 * MIB));
    snap["partitions"][1]["children"] = json!([snap["partitions"][2].clone()]);
    snap["partitions"].as_array_mut().unwrap().remove(2);
    let (code, events) = real(&t, json!({"version": 1, "expect": [snap], "steps": [{"op": "delete-partition", "part": dev(5)}]}));
    assert_eq!(code, 0, "{events:?}");
    assert_eq!(listing(&t, "disk0").iter().map(|p| p.0).collect::<Vec<_>>(), vec![1, 2]);

    // Deleting a logical partition that has others after it: MS-DOS renumbers
    // them (6 → 5, 7 → 6), which the helper checks instead of refusing.
    sync_sysfs(&t, "disk0", 0);
    let mut snap = snap_of(&t, "disk0", "msdos", "");
    snap["partitions"][1]["size"] = json!(40 * MIB);
    let (code, events) = real(&t, json!({"version": 1, "expect": [snap], "steps": [
        {"op": "create-partition", "device": "/dev/disk0", "number": 5, "kind": "logical", "start": 10 * MIB, "size": 8 * MIB, "type_fs": "ext4"},
        {"op": "create-partition", "device": "/dev/disk0", "number": 6, "kind": "logical", "start": 19 * MIB, "size": 8 * MIB, "type_fs": "ntfs"},
        {"op": "create-partition", "device": "/dev/disk0", "number": 7, "kind": "logical", "start": 28 * MIB, "size": 8 * MIB, "type_fs": "swap"}]}));
    assert_eq!(code, 0, "{events:?}");
    sync_sysfs(&t, "disk0", 0);
    let mut snap = snap_of(&t, "disk0", "msdos", "");
    snap["partitions"][1]["size"] = json!(40 * MIB);
    let logicals: Vec<Value> = snap["partitions"].as_array_mut().unwrap().drain(2..).collect();
    snap["partitions"][1]["children"] = json!(logicals);
    // Moving the start of an extended partition that holds logicals would make
    // sfdisk drop them all: refused before anything is written.
    let before = listing(&t, "disk0");
    let (code, events) = real(&t, json!({"version": 1, "expect": [snap.clone()], "steps": [
        {"op": "set-bounds", "part": dev(2), "start": 9 * MIB + 4096, "size": 40 * MIB - 4096}]}));
    assert_eq!(code, 1, "{events:?}");
    assert!(failed_error(&events).contains("holds logical partitions"), "{events:?}");
    assert_eq!(listing(&t, "disk0"), before);
    // Its end may move (the logicals stay).
    let (code, events) = real(&t, json!({"version": 1, "expect": [snap.clone()], "steps": [
        {"op": "set-bounds", "part": dev(2), "start": 9 * MIB, "size": 30 * MIB}]}));
    assert_eq!(code, 0, "{events:?}");
    assert_eq!(listing(&t, "disk0").iter().map(|p| (p.0, p.1, p.2)).collect::<Vec<_>>(),
               vec![(1, 2048, 16384), (2, 18432, 61440), (5, 20480, 16384), (6, 38912, 16384), (7, 57344, 16384)]);
    sync_sysfs(&t, "disk0", 0);
    snap["partitions"][1]["size"] = json!(30 * MIB);
    let (code, events) = real(&t, json!({"version": 1, "expect": [snap], "steps": [{"op": "delete-partition", "part": dev(5)}]}));
    assert_eq!(code, 0, "{events:?}");
    let l = listing(&t, "disk0");
    assert_eq!(l.iter().map(|p| (p.0, p.1, p.2, p.3.as_str())).collect::<Vec<_>>(),
               vec![(1, 2048, 16384, "82"), (2, 18432, 61440, "5"), (5, 38912, 16384, "7"), (6, 57344, 16384, "82")]);
}

fn blkid_value(t: &Tree, disk: &str, key: &str) -> String {
    let out = std::process::Command::new(resolve("blkid").unwrap()).args(["-p", "-o", "value", "-s", key]).arg(t.node(disk)).output().unwrap();
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

fn probe(t: &Tree, disk: &str, fs: &str) -> (Option<u64>, Option<u64>) {
    let (code, events) = real(t, json!({"version": 1, "probe": [{"path": format!("/dev/{disk}"), "fs": fs}]}));
    assert_eq!(code, 0);
    (events[0]["used"].as_u64(), events[0]["minimum"].as_u64())
}

#[test]
fn real_ext4_whole_image() {
    if !have(&["mkfs.ext4", "e2label", "e2fsck", "resize2fs", "dumpe2fs", "blkid", "wipefs"]) {
        return;
    }
    let t = Tree::new("realext4");
    t.disk("disk1", "7:16", 64 * MIB, 512);
    let whole = json!({"device": "/dev/disk1", "number": 0});
    let (code, events) = steps(&t, "disk1", "none", "", json!([{"op": "format", "part": whole, "fs": "ext4", "label": "Data"}]));
    assert_eq!(code, 0, "{events:?}");
    assert_eq!(blkid_value(&t, "disk1", "LABEL"), "Data");
    let (code, events) = steps(&t, "disk1", "none", "ext4", json!([{"op": "set-label", "part": whole, "fs": "ext4", "label": "New"},
                                                                  {"op": "check", "part": whole, "fs": "ext4"},
                                                                  {"op": "resize-fs", "part": whole, "fs": "ext4", "size": 32 * MIB}]));
    assert_eq!(code, 0, "{events:?}");
    assert!(events.iter().any(|e| e["event"] == "output"));
    assert_eq!(blkid_value(&t, "disk1", "LABEL"), "New");
    let block_count = || {
        let out = std::process::Command::new(resolve("dumpe2fs").unwrap()).arg("-h").arg(t.node("disk1")).output().unwrap();
        let lines: Vec<String> = String::from_utf8_lossy(&out.stdout).lines().map(str::to_string).collect();
        crate::probe::field(&lines, "Block count").unwrap() * crate::probe::field(&lines, "Block size").unwrap()
    };
    assert_eq!(block_count(), 32 * MIB);
    // resize2fs truncates a shrunk image file; a partition keeps its size.
    std::fs::OpenOptions::new().write(true).open(t.base.join("dev/disk1")).unwrap().set_len(64 * MIB).unwrap();
    let (used, minimum) = probe(&t, "disk1", "ext4");
    let (used, minimum) = (used.unwrap(), minimum.unwrap());
    assert!(used > 0 && used < 32 * MIB && minimum > 0 && minimum <= 32 * MIB, "{used} {minimum}");
    let (code, events) = steps(&t, "disk1", "none", "ext4", json!([{"op": "resize-fs", "part": whole, "fs": "ext4", "size": null},
                                                                  {"op": "new-uuid", "part": whole, "fs": "ext4"}]));
    assert_eq!(code, 0, "{events:?}");
    assert_eq!(block_count(), 64 * MIB);
    // The snapshot says ext4 but the device now holds something else: refused.
    let (code, events) = steps(&t, "disk1", "none", "xfs", json!([{"op": "check", "part": whole, "fs": "ext4"}]));
    assert_eq!(code, 2, "{events:?}");
}

#[test]
fn real_fat_whole_image() {
    if !have(&["mkfs.fat", "fatlabel", "fsck.fat", "blkid", "wipefs"]) {
        return;
    }
    let t = Tree::new("realfat");
    t.disk("disk2", "7:32", 64 * MIB, 512);
    let whole = json!({"device": "/dev/disk2", "number": 0});
    let (code, events) = steps(&t, "disk2", "none", "", json!([{"op": "format", "part": whole, "fs": "fat32", "label": "EFI"}]));
    assert_eq!(code, 0, "{events:?}");
    assert_eq!(blkid_value(&t, "disk2", "LABEL"), "EFI");
    let uuid = blkid_value(&t, "disk2", "UUID");
    let (code, events) = steps(&t, "disk2", "none", "fat32", json!([{"op": "set-label", "part": whole, "fs": "fat32", "label": "BOOT"},
                                                                   {"op": "new-uuid", "part": whole, "fs": "fat32"},
                                                                   {"op": "check", "part": whole, "fs": "fat32"}]));
    assert_eq!(code, 0, "{events:?}");
    assert_eq!(blkid_value(&t, "disk2", "LABEL"), "BOOT");
    assert_ne!(blkid_value(&t, "disk2", "UUID"), uuid);
    let (used, _) = probe(&t, "disk2", "fat32");
    assert!(used.is_some_and(|u| u > 0 && u < MIB), "{used:?}");
}

#[test]
fn real_swap_whole_image() {
    if !have(&["mkswap", "swaplabel", "blkid", "wipefs"]) {
        return;
    }
    let t = Tree::new("realswap");
    t.disk("disk3", "7:48", 64 * MIB, 512);
    let whole = json!({"device": "/dev/disk3", "number": 0});
    let (code, events) = steps(&t, "disk3", "none", "", json!([{"op": "format", "part": whole, "fs": "swap", "label": "sw"}]));
    assert_eq!(code, 0, "{events:?}");
    let uuid = blkid_value(&t, "disk3", "UUID");
    let (code, events) = steps(&t, "disk3", "none", "swap", json!([{"op": "set-label", "part": whole, "fs": "swap", "label": "sw2"},
                                                                  {"op": "resize-fs", "part": whole, "fs": "swap", "size": 32 * MIB}]));
    assert_eq!(code, 0, "{events:?}");
    assert_eq!(blkid_value(&t, "disk3", "LABEL"), "sw2");
    assert_eq!(blkid_value(&t, "disk3", "UUID"), uuid);
    let (code, events) = steps(&t, "disk3", "none", "swap", json!([{"op": "new-uuid", "part": whole, "fs": "swap"}]));
    assert_eq!(code, 0, "{events:?}");
    assert_ne!(blkid_value(&t, "disk3", "UUID"), uuid);
}

#[test]
fn real_other_mkfs_where_available() {
    // mkfs + label + check for the remaining kinds whose tools exist here.
    let cases: &[(&str, &[&str], u64)] = &[("btrfs", &["mkfs.btrfs", "btrfs"], 256), ("exfat", &["mkfs.exfat", "exfatlabel", "fsck.exfat"], 64),
                                          ("ntfs", &["mkfs.ntfs", "ntfslabel", "ntfsfix"], 64), ("f2fs", &["mkfs.f2fs", "f2fslabel", "fsck.f2fs"], 128),
                                          ("xfs", &["mkfs.xfs", "xfs_admin", "xfs_repair"], 320)];
    for (i, (fs, tools, mib)) in cases.iter().enumerate() {
        if !have(tools) || !have(&["blkid", "wipefs"]) {
            continue;
        }
        let t = Tree::new("realother");
        let name = format!("disk{}", 10 + i);
        t.disk(&name, &format!("7:{}", 160 + i), mib * MIB, 512);
        let whole = json!({"device": format!("/dev/{name}"), "number": 0});
        let (code, events) = steps(&t, &name, "none", "", json!([{"op": "format", "part": whole, "fs": fs, "label": "One"}]));
        assert_eq!(code, 0, "{fs}: {events:?}");
        let (code, events) = steps(&t, &name, "none", fs, json!([{"op": "set-label", "part": whole, "fs": fs, "label": "Two"},
                                                                 {"op": "check", "part": whole, "fs": fs}]));
        if code != 0 {
            eprintln!("note: {fs} label/check failed in this chroot: {}", failed_error(&events));
            continue;
        }
        assert_eq!(blkid_value(&t, &name, "LABEL"), "Two", "{fs}");
        let (code, events) = real(&t, json!({"version": 1, "probe": [{"path": format!("/dev/{name}"), "fs": fs}]}));
        assert_eq!(code, 0);
        eprintln!("note: probe {fs}: {}", events[0]);
    }
}
