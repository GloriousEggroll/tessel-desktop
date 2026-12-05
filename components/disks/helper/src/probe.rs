//! `{"probe": [{"path", "fs"}]}`: used bytes and the smallest size of
//! unmounted file systems, read with read-only tools.

use crate::events::Events;
use crate::request::ProbeItem;
use crate::run::{Cmd, CommandRunner};
use crate::sysfs::{self, Entry, Roots, Use};
use crate::argv;
use tessel_disks_engine::caps::FsKind;

/// The number after `key` on the line starting with it (`key: N`, `key = N`, `key\tN`).
pub fn field(lines: &[String], key: &str) -> Option<u64> {
    lines.iter().find_map(|line| {
        let rest = line.trim_start().strip_prefix(key)?;
        if !rest.starts_with([' ', '\t', ':', '=']) {
            // A longer key with the same prefix.
            return None;
        }
        rest.trim_start_matches([' ', '\t', ':', '=']).split_whitespace().next()?.parse().ok()
    })
}

fn query(runner: &mut dyn CommandRunner, cmd: &Cmd) -> Option<Vec<String>> {
    let mut lines = Vec::new();
    let status = runner.run(cmd, &mut |l| lines.push(l.to_string())).ok()?;
    cmd.succeeded(status).then_some(lines)
}

pub fn parse_ext(dump: &[String], minimum: Option<&[String]>) -> (Option<u64>, Option<u64>) {
    let block = field(dump, "Block size");
    let used = match (field(dump, "Block count"), field(dump, "Free blocks"), block) {
        (Some(count), Some(free), Some(block)) if free <= count => Some((count - free) * block),
        _ => None,
    };
    let minimum = minimum.and_then(|m| field(m, "Estimated minimum size of the filesystem")).zip(block).map(|(n, b)| n * b);
    (used, minimum)
}

/// ntfsresize --info: "You might resize at N bytes or …" (the smallest size).
pub fn parse_ntfs(lines: &[String]) -> (Option<u64>, Option<u64>) {
    let at = lines.iter().find_map(|l| l.split("resize at ").nth(1)?.split_whitespace().next()?.parse::<u64>().ok());
    (at, at)
}

pub fn parse_xfs(lines: &[String]) -> (Option<u64>, Option<u64>) {
    let used = match (field(lines, "blocksize"), field(lines, "dblocks"), field(lines, "fdblocks")) {
        (Some(block), Some(count), Some(free)) if free <= count => Some((count - free) * block),
        _ => None,
    };
    (used, None)
}

pub fn parse_btrfs(lines: &[String]) -> (Option<u64>, Option<u64>) { (field(lines, "bytes_used"), None) }

/// fsck.fat -n -v: "N bytes per cluster" and the summary "…, used/total clusters".
pub fn parse_fat(lines: &[String]) -> (Option<u64>, Option<u64>) {
    let cluster = lines.iter().find_map(|l| l.trim().strip_suffix(" bytes per cluster")?.trim().parse::<u64>().ok());
    let used = lines.iter().rev().find_map(|l| {
        let clusters = l.trim().strip_suffix(" clusters")?;
        let pair = clusters.rsplit(' ').next()?;
        let (used, _) = pair.split_once('/')?;
        used.parse::<u64>().ok()
    });
    (used.zip(cluster).map(|(u, c)| u * c), None)
}

/// dump.exfat: cluster count, free clusters and the sector/cluster size bits.
pub fn parse_exfat(lines: &[String]) -> (Option<u64>, Option<u64>) {
    let find = |key: &str| lines.iter().find_map(|l| {
        let (k, v) = l.split_once(':')?;
        (k.trim() == key).then(|| v.split_whitespace().next()?.parse::<u64>().ok()).flatten()
    });
    let cluster = find("Cluster size").or_else(|| match (find("Sector Size Bits"), find("Sector per Cluster bits")) {
        (Some(sector_bits), Some(cluster_bits)) if sector_bits + cluster_bits < 40 => Some(1 << (sector_bits + cluster_bits)),
        _ => None,
    });
    let used = match (find("Total Clusters").or_else(|| find("Cluster Count")), find("Free Clusters"), cluster) {
        (Some(count), Some(free), Some(cluster)) if free <= count => Some((count - free) * cluster),
        _ => None,
    };
    (used, None)
}

pub fn probe_fs(runner: &mut dyn CommandRunner, fs: &FsKind, node: &str) -> (Option<u64>, Option<u64>) {
    match fs {
        FsKind::Ext2 | FsKind::Ext3 | FsKind::Ext4 => match query(runner, &argv::dumpe2fs(node)) {
            Some(dump) => {
                let minimum = query(runner, &argv::resize2fs_min(node));
                parse_ext(&dump, minimum.as_deref())
            }
            None => (None, None),
        },
        FsKind::Ntfs => query(runner, &argv::ntfs_info(node)).map(|l| parse_ntfs(&l)).unwrap_or_default(),
        FsKind::Xfs => query(runner, &argv::xfs_db(node)).map(|l| parse_xfs(&l)).unwrap_or_default(),
        FsKind::Btrfs => query(runner, &argv::btrfs_dump_super(node)).map(|l| parse_btrfs(&l)).unwrap_or_default(),
        FsKind::Fat16 | FsKind::Fat32 => query(runner, &argv::fsck_fat_info(node)).map(|l| parse_fat(&l)).unwrap_or_default(),
        FsKind::Exfat => query(runner, &argv::dump_exfat(node)).map(|l| parse_exfat(&l)).unwrap_or_default(),
        _ => (None, None),
    }
}

/// Validates every path first (refusing the request on any bad one), then
/// probes each unused one; mounted or busy ones get nulls.
pub fn run(roots: &Roots, runner: &mut dyn CommandRunner, items: &[ProbeItem], events: &mut Events) -> i32 {
    let mut entries: Vec<Entry> = Vec::new();
    for item in items {
        let checked = sysfs::name_from_path(&item.path).and_then(|name| sysfs::entry(roots, &name))
                                                        .and_then(|entry| sysfs::check_node(roots, &entry).map(|_| entry));
        match checked {
            Ok(entry) => entries.push(entry),
            Err(e) => {
                events.refused(&e);
                return 2;
            }
        }
    }
    for (item, entry) in items.iter().zip(entries) {
        let (used, minimum) = match sysfs::usage(roots, &entry) {
            Ok(Use::Free) => probe_fs(runner, &item.fs, &entry.node_str()),
            _ => (None, None),
        };
        events.probe(&item.path, used, minimum);
    }
    events.finished(true, items.len());
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(text: &str) -> Vec<String> { text.lines().map(str::to_string).collect() }

    #[test]
    fn ext() {
        let dump = lines("Filesystem volume name:   Data\nBlock count:              16384\nReserved block count:     819\nFree blocks:              12000\nBlock size:               4096\n");
        let min = lines("resize2fs 1.47.0 (5-Feb-2023)\nEstimated minimum size of the filesystem: 3000\n");
        assert_eq!(parse_ext(&dump, Some(&min)), (Some(4384 * 4096), Some(3000 * 4096)));
        assert_eq!(parse_ext(&dump, None), (Some(4384 * 4096), None));
        assert_eq!(parse_ext(&lines("garbage"), None), (None, None));
    }

    #[test]
    fn field_needs_separator() {
        let l = lines("Block count:  5\nBlock counter: 9\n");
        assert_eq!(field(&l, "Block count"), Some(5));
        let l = lines("dev_item.total_bytes\t100\ntotal_bytes\t\t200\nbytes_used\t\t300\ndev_item.devid\t\t2\n");
        assert_eq!(field(&l, "total_bytes"), Some(200));
        assert_eq!(field(&l, "dev_item.devid"), Some(2));
        assert_eq!(parse_btrfs(&l), (Some(300), None));
    }

    #[test]
    fn ntfs_xfs_fat_exfat() {
        let n = lines("ntfsresize v2022.10.3\nCurrent volume size: 104853504 bytes (105 MB)\nSpace in use       : 3 MB (2.5%)\nYou might resize at 2621440 bytes or 3 MB (freeing 102 MB).\n");
        assert_eq!(parse_ntfs(&n), (Some(2621440), Some(2621440)));
        let x = lines("magicnum = 0x58465342\nblocksize = 4096\ndblocks = 76800\nrblocks = 0\nfdblocks = 70000\n");
        assert_eq!(parse_xfs(&x), (Some(6800 * 4096), None));
        let f = lines("fsck.fat 4.2 (2021-01-31)\n       512 bytes per logical sector\n      2048 bytes per cluster\n img: 1 files, 3/32695 clusters\n");
        assert_eq!(parse_fat(&f), (Some(3 * 2048), None));
        let e = lines("Volume Length(sectors): \t\t131072\nCluster Count: \t\t\t16320\nFree Clusters: \t\t\t16310\nSector Size Bits: \t\t9\nSector per Cluster bits: \t3\n");
        assert_eq!(parse_exfat(&e), (Some(10 * 4096), None));
        // exfatprogs 1.4 statistics section.
        let e = lines("Cluster Count:                           15872\nCluster size:                            4096\nTotal Clusters:                          15872\nFree Clusters:                           15868\n");
        assert_eq!(parse_exfat(&e), (Some(4 * 4096), None));
    }
}
