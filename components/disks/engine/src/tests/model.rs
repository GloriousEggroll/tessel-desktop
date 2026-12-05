use super::*;
use crate::model::*;
use serde_json::json;

#[test]
fn usable_range_per_table() {
    let mut d = device("/dev/sdx", TableKind::Gpt, 10 * GIB, vec![]);
    assert_eq!(d.first_usable(), MIB);
    assert_eq!(d.last_usable(), 10 * GIB - 33 * 512);
    d.logical_sector = 4096;
    assert_eq!(d.last_usable(), 10 * GIB - 33 * 4096);
    d.table = TableKind::Msdos;
    assert_eq!(d.first_usable(), MIB);
    assert_eq!(d.last_usable(), 10 * GIB);
    d.table = TableKind::None;
    assert_eq!(d.first_usable(), 0);
    assert_eq!(d.last_usable(), 10 * GIB);
}

#[test]
fn layout_of_empty_devices() {
    let d = device("/dev/sdx", TableKind::Gpt, GIB, vec![]);
    let l = d.layout();
    assert_eq!(l.len(), 1);
    assert!(l[0].is_free());
    assert_eq!((l[0].start, l[0].end()), (MIB, GIB - 33 * 512));
    assert_eq!(l[0].fs, FsKind::Unallocated);

    let d = device("/dev/sdx", TableKind::None, GIB, vec![]);
    let l = d.layout();
    assert_eq!((l.len(), l[0].start, l[0].size), (1, 0, GIB));

    // Smaller than 1 MiB of usable room: nothing.
    let d = device("/dev/sdx", TableKind::Msdos, MIB + 512 * 1024, vec![]);
    assert!(d.layout().is_empty());
}

#[test]
fn layout_whole_disk_file_system() {
    let mut p = part(1, 1, 0, 1024, FsKind::Ext4);
    p.role = Role::WholeDisk;
    p.number = None;
    let d = device("/dev/sdx", TableKind::None, GIB, vec![p]);
    let l = d.layout();
    assert_eq!(l.len(), 1);
    assert_eq!(l[0].role, Role::WholeDisk);
}

#[test]
fn layout_gaps_between_partitions() {
    let d = device(
        "/dev/sdx",
        TableKind::Gpt,
        GIB,
        // Second partition starts half a MiB after the first ends: that gap is hidden.
        vec![part(1, 1, 1, 100, FsKind::Ext4), part(3, 3, 300, 100, FsKind::Xfs), {
            let mut p = part(2, 2, 0, 0, FsKind::Btrfs);
            p.start = m(101) + 512 * 1024;
            p.size = m(50);
            p
        }],
    );
    let l = d.layout();
    let shape: Vec<(Role, u64, u64)> = l.iter().map(|p| (p.role, p.start, p.end())).collect();
    assert_eq!(
        shape,
        vec![
            (Role::Primary, m(1), m(101)),
            (Role::Primary, m(101) + 512 * 1024, m(151) + 512 * 1024),
            (Role::Unallocated, m(151) + 512 * 1024, m(300)),
            (Role::Primary, m(300), m(400)),
            (Role::Unallocated, m(400), GIB - 33 * 512),
        ]
    );
    assert_eq!(l[2].type_id, "");
    assert_eq!(l[2].id, 0);
}

#[test]
fn layout_inside_extended() {
    let l = sdb().layout();
    let top: Vec<(Role, u64, u64)> = l.iter().map(|p| (p.role, p.start, p.end())).collect();
    assert_eq!(top, vec![(Role::Primary, m(1), m(1025)), (Role::Extended, m(1025), m(6145)), (Role::Unallocated, m(6145), 10 * GIB)]);
    let kids: Vec<(Role, u64, u64)> = l[1].children.iter().map(|p| (p.role, p.start, p.end())).collect();
    assert_eq!(
        kids,
        vec![
            // 1 MiB of EBR in front of each logical is not free space.
            (Role::Logical, m(1026), m(2050)),
            (Role::Unallocated, m(2051), m(2999)),
            (Role::Logical, m(3000), m(4000)),
            (Role::Unallocated, m(4001), m(6145)),
        ]
    );
    assert!(l[1].children.iter().filter(|p| p.is_free()).all(|p| p.type_id == "logical-free"));

    // An empty extended partition: free from 1 MiB in.
    let d = device("/dev/sdx", TableKind::Msdos, GIB, vec![extended(1, 1, 1, 100, vec![])]);
    let kids = &d.layout()[0].children;
    assert_eq!(kids.len(), 1);
    assert_eq!((kids[0].start, kids[0].end()), (m(2), m(101)));

    // A logical leaving exactly 1 MiB (its EBR) before it: no gap shown.
    let d = device("/dev/sdx", TableKind::Msdos, GIB, vec![extended(1, 1, 1, 100, vec![logical(2, 5, 2, 99, FsKind::Ext4)])]);
    assert_eq!(d.layout()[0].children.len(), 1);
}

#[test]
fn find_anywhere() {
    let d = sdb();
    assert_eq!(d.find(13).unwrap().fs, FsKind::Ntfs);
    assert_eq!(d.find(11).unwrap().role, Role::Extended);
    assert_eq!(d.find(10).unwrap().number, Some(1));
    assert!(d.find(99).is_none());
    assert!(d.find(0).is_none());
}

#[test]
fn busy_rules() {
    let mut d = sdb();
    assert!(!d.partitions[1].busy());
    d.partitions[1].children[1].mount_points.push("/mnt".into());
    assert!(d.partitions[1].busy());
    let mut p = part(1, 1, 1, 1, FsKind::Luks);
    p.encryption = Some(Encryption { open: true, ..Encryption::default() });
    assert!(p.busy());
    let mut p = part(1, 1, 1, 1, FsKind::Swap);
    p.swap_active = true;
    assert!(p.busy());
}

#[test]
fn snapshot_json_shape() {
    let v = sdb().to_json();
    assert_eq!(
        v,
        json!({
            "path": "/dev/sdb", "size": 10 * GIB, "logical_sector": 512, "table": "msdos",
            "partitions": [
                {"number": 1, "start": m(1), "size": m(1024), "fs": "ext4", "children": []},
                {"number": 2, "start": m(1025), "size": m(5120), "fs": "unformatted", "children": [
                    {"number": 5, "start": m(1026), "size": m(1024), "fs": "ext4", "children": []},
                    {"number": 6, "start": m(3000), "size": m(1000), "fs": "ntfs", "children": []},
                ]},
            ],
        })
    );
    let mut p = part(1, 1, 0, 1024, FsKind::Unknown("zfs_member".into()));
    p.role = Role::WholeDisk;
    p.number = None;
    let v = device("/dev/sdc", TableKind::None, GIB, vec![p]).to_json();
    assert_eq!(v["table"], "none");
    assert_eq!(v["partitions"][0]["number"], serde_json::Value::Null);
    assert_eq!(v["partitions"][0]["fs"], "unknown:zfs_member");
}

#[test]
fn snapshot_round_trip() {
    for d in [sda(), sdb()] {
        let back = Device::from_json(&d.to_json()).unwrap();
        assert_eq!(back.to_json(), d.to_json());
        assert_eq!(back.path, d.path);
        assert_eq!(back.partitions.len(), d.partitions.len());
        for (a, b) in back.partitions.iter().zip(&d.partitions) {
            assert_eq!((a.role, a.number, a.start, a.size, &a.fs), (b.role, b.number, b.start, b.size, &b.fs));
            for (x, y) in a.children.iter().zip(&b.children) {
                assert_eq!((x.role, x.number, x.start, x.size, &x.fs), (y.role, y.number, y.start, y.size, &y.fs));
            }
        }
    }
    let mut p = part(1, 1, 0, 1024, FsKind::Ext4);
    p.role = Role::WholeDisk;
    p.number = None;
    let d = device("/dev/sdc", TableKind::None, GIB, vec![p]);
    let back = Device::from_json(&d.to_json()).unwrap();
    assert_eq!(back.partitions[0].role, Role::WholeDisk);
    assert_eq!(back.partitions[0].number, None);
}

#[test]
fn snapshot_rejects_bad_input() {
    let good = sda().to_json();
    for key in ["path", "size", "logical_sector", "table", "partitions"] {
        let mut v = good.clone();
        v.as_object_mut().unwrap().remove(key);
        assert!(Device::from_json(&v).is_none(), "{key}");
    }
    let mut v = good.clone();
    v["table"] = json!("bsd");
    assert!(Device::from_json(&v).is_none());
    let mut v = good.clone();
    v["partitions"][0]["start"] = json!(-1);
    assert!(Device::from_json(&v).is_none());
    let mut v = good.clone();
    v["partitions"][0]["number"] = json!(1u64 << 40);
    assert!(Device::from_json(&v).is_none());
    assert!(Device::from_json(&json!([])).is_none());
}

#[test]
fn table_ids_and_paths() {
    for t in [TableKind::Gpt, TableKind::Msdos, TableKind::None] {
        assert_eq!(TableKind::from_id(t.id()), Some(t));
    }
    assert_eq!(TableKind::from_id("loop"), None);
    assert_eq!(partition_path("/dev/sda", 2), "/dev/sda2");
    assert_eq!(partition_path("/dev/nvme0n1", 2), "/dev/nvme0n1p2");
    assert_eq!(partition_path("/dev/mmcblk0", 7), "/dev/mmcblk0p7");
}

#[test]
fn flags_by_table() {
    for f in Flag::ALL {
        assert_eq!(Flag::from_parted_name(f.parted_name()), Some(f));
        assert!(!f.available_on(TableKind::None));
    }
    assert!(!Flag::Lba.available_on(TableKind::Gpt));
    assert!(!Flag::BiosGrub.available_on(TableKind::Msdos));
}
