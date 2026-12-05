//! Runs the steps in order, re-checking every target right before its step,
//! and stops at the first failure.

use crate::events::Events;
use crate::run::{random_hex, random_uuid, Cmd, CommandRunner};
use crate::sysfs::{self, DiskInfo, Entry, Roots, SysPart, Use};
use crate::validate::{self, Plan};
use crate::{argv, copy, fsinfo};
use std::collections::BTreeMap;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::PathBuf;
use tessel_disks_engine::caps::FsKind;
use tessel_disks_engine::model::TableKind;
use tessel_disks_engine::steps::{PartKind, PartRef, Step};

type R<T> = Result<T, String>;

/// Lines of output shown per command; the rest is counted, not sent.
const MAX_OUTPUT_LINES: usize = 2000;

pub fn describe(step: &Step) -> String {
    let part = |r: &PartRef| if r.number == 0 { r.device.clone() } else { format!("partition {} of {}", r.number, r.device) };
    match step {
        Step::CreateTable { device, table: TableKind::None } => format!("Remove the partition table of {device}"),
        Step::CreateTable { device, table } => format!("Create a {} partition table on {device}", if *table == TableKind::Gpt { "GPT" } else { "MS-DOS" }),
        Step::CreatePartition { device, number, .. } => format!("Create partition {number} on {device}"),
        Step::DeletePartition { part: r } => format!("Delete {}", part(r)),
        Step::SetBounds { part: r, .. } => format!("Resize/move the table entry of {}", part(r)),
        Step::MoveData { device, length, .. } => format!("Move {length} bytes of data on {device}"),
        Step::CopyData { source, target, .. } => format!("Copy {} to {}", part(source), part(target)),
        Step::Format { part: r, fs, .. } => format!("Format {} as {}", part(r), fsinfo::id(fs)),
        Step::FormatEncrypted { part: r, fs, .. } => format!("Encrypt {} and format it as {}", part(r), fsinfo::id(fs)),
        Step::ResizeFs { part: r, fs, .. } => format!("Resize the {} file system on {}", fsinfo::id(fs), part(r)),
        Step::Check { part: r, fs } => format!("Check the {} file system on {}", fsinfo::id(fs), part(r)),
        Step::SetLabel { part: r, .. } => format!("Set the label of {}", part(r)),
        Step::NewUuid { part: r, .. } => format!("Set a new UUID on {}", part(r)),
        Step::SetName { part: r, .. } => format!("Set the name of {}", part(r)),
        Step::SetFlag { part: r, flag, on } => format!("Turn the {} flag {} on {}", flag.parted_name(), if *on { "on" } else { "off" }, part(r)),
    }
}

pub fn run(roots: &Roots, runner: &mut dyn CommandRunner, plan: &Plan, steps: &[Step], events: &mut Events) -> i32 {
    let mut completed = 0;
    for (index, step) in steps.iter().enumerate() {
        if events.broken() {
            return 1;
        }
        let description = describe(step);
        events.step_running(index, &description, None);
        let mut exec = Exec { roots, runner: &mut *runner, events: &mut *events, index, description, tables: &plan.tables[index] };
        match exec.step(step) {
            Ok(()) => {
                events.step_done(index);
                completed += 1;
            }
            Err(error) => {
                events.step_failed(index, &error);
                events.finished(false, completed);
                return 1;
            }
        }
    }
    events.finished(true, completed);
    0
}

struct Target {
    disk: Entry,
    info: DiskInfo,
    /// `None`: the whole device (number 0).
    part: Option<SysPart>,
    node: String,
    size: u64,
    number: u32,
}

struct Exec<'a, 'b> {
    roots: &'a Roots,
    runner: &'a mut dyn CommandRunner,
    events: &'a mut Events<'b>,
    index: usize,
    description: String,
    tables: &'a BTreeMap<String, TableKind>,
}

impl Exec<'_, '_> {
    fn table(&self, device: &str) -> TableKind { self.tables.get(device).copied().unwrap_or(TableKind::None) }

    /// Runs a command, showing it and its output.
    fn run(&mut self, cmd: &Cmd) -> R<()> {
        self.events.step_running(self.index, &self.description, Some(&cmd.display()));
        let (events, index) = (&mut *self.events, self.index);
        let mut count = 0usize;
        let status = self.runner.run(cmd, &mut |line| {
            count += 1;
            if count <= MAX_OUTPUT_LINES {
                events.output(index, line);
            } else if count == MAX_OUTPUT_LINES + 1 {
                events.output(index, "… (further output not shown)");
            }
        })?;
        if cmd.succeeded(status) {
            Ok(())
        } else {
            Err(format!("{} failed (exit status {status})", cmd.argv[0]))
        }
    }

    /// Runs a read-only query without showing it; its output is returned.
    fn query(&mut self, cmd: &Cmd) -> R<Vec<String>> {
        let mut lines = Vec::new();
        let status = self.runner.run(cmd, &mut |l| lines.push(l.to_string()))?;
        if !cmd.succeeded(status) {
            return Err(format!("{} failed (exit status {status})", cmd.display()));
        }
        Ok(lines)
    }

    fn disk(&self, device: &str) -> R<(Entry, DiskInfo)> {
        let disk = sysfs::disk(self.roots, device)?;
        let info = sysfs::disk_info(&disk)?;
        if info.read_only {
            return Err(format!("{device} is read-only"));
        }
        Ok((disk, info))
    }

    fn target(&self, r: &PartRef) -> R<Target> {
        let (disk, info) = self.disk(&r.device)?;
        if r.number == 0 {
            if self.table(&r.device) != TableKind::None {
                return Err(format!("{} has a partition table", r.device));
            }
            let node = disk.node_str();
            return Ok(Target { disk, info, part: None, node, size: info.size, number: 0 });
        }
        let part = sysfs::partition(self.roots, &disk, r.number)?;
        sysfs::check_node(self.roots, &part.entry)?;
        let (node, size) = (part.entry.node_str(), part.size);
        Ok(Target { disk, info, part: Some(part), node, size, number: r.number })
    }

    /// The devices that must not be in use for an operation on the target:
    /// the whole disk always; for number 0 every partition; for a partition
    /// itself and every partition inside it (logicals of an extended one).
    fn involved(&self, disk: &Entry, info: &DiskInfo, part: Option<&SysPart>) -> R<Vec<Entry>> {
        let mut entries = vec![disk.clone()];
        let table = self.table(&disk.dev_path());
        let parts = validate::real_partitions(self.roots, disk, info, table)?;
        match part {
            None => entries.extend(parts.into_iter().map(|(p, _)| p.entry)),
            Some(target) => {
                let size = parts.iter().find(|(p, _)| p.number == target.number).map(|(p, _)| p.size).unwrap_or(target.size);
                entries.extend(parts.into_iter().filter(|(p, _)| p.number == target.number
                    || (p.start >= target.start && p.start + p.size <= target.start + size)).map(|(p, _)| p.entry));
            }
        }
        Ok(entries)
    }

    fn ensure_free(&self, entries: &[Entry]) -> R<()> {
        for entry in entries {
            sysfs::ensure_free(self.roots, entry)?;
        }
        Ok(())
    }

    fn ensure_target_free(&self, t: &Target) -> R<()> { self.ensure_free(&self.involved(&t.disk, &t.info, t.part.as_ref())?) }

    fn reread(&mut self, disk: &Entry) -> R<()> {
        if !self.roots.rereads() {
            return Ok(());
        }
        self.run(&argv::partprobe(&disk.node_str()))?;
        self.run(&argv::udevadm_settle())
    }

    /// The on-disk table's entries `(number, start, size)` in sectors (sfdisk --json).
    fn table_entries(&mut self, disk: &Entry) -> R<Vec<(u32, u64, u64)>> {
        let text = self.query(&argv::sfdisk_json(&disk.node_str()))?.join("\n");
        parse_sfdisk_json(&text, &disk.node_str())
    }

    /// After a table change: the entry `number` is at `bounds` (sectors), or gone.
    fn verify(&mut self, disk: &Entry, info: &DiskInfo, number: u32, bounds: Option<(u64, u64)>, extended: bool) -> R<()> {
        let entries = self.table_entries(disk)?;
        let found = entries.iter().find(|e| e.0 == number).map(|e| (e.1, e.2));
        if found != bounds {
            return Err(format!("partition {number} of {} is {} in the new table, expected {}", disk.dev_path(),
                               show_bounds(found), show_bounds(bounds)));
        }
        if !self.roots.rereads() {
            return Ok(());
        }
        let kernel = sysfs::partition(self.roots, disk, number).ok().map(|p| (p.start / info.logical_sector, p.size / info.logical_sector));
        let matches = match (kernel, bounds) {
            (Some(k), Some(b)) => k.0 == b.0 && (extended || k.1 == b.1),
            (None, None) => true,
            _ => false,
        };
        if !matches {
            return Err(format!("the table was written, but the kernel still shows partition {number} of {} as {}; \
                                reboot before making more changes", disk.dev_path(), show_bounds(kernel)));
        }
        Ok(())
    }

    fn step(&mut self, step: &Step) -> R<()> {
        match step {
            Step::CreateTable { device, table } => self.create_table(device, *table),
            Step::CreatePartition { device, number, kind, start, size, type_fs } => self.create_partition(device, *number, *kind, *start, *size, type_fs),
            Step::DeletePartition { part } => self.delete_partition(part),
            Step::SetBounds { part, start, size } => self.set_bounds(part, *start, *size),
            Step::MoveData { device, from, to, length } => self.move_data(device, *from, *to, *length),
            Step::CopyData { source, target, length } => self.copy_data(source, target, *length),
            Step::Format { part, fs, label } => self.format(part, fs, label),
            Step::FormatEncrypted { part, fs, label, passphrase } => self.format_encrypted(part, fs, label, passphrase),
            Step::ResizeFs { part, fs, size } => self.resize_fs(part, fs, *size),
            Step::Check { part, fs } => self.check(part, fs),
            Step::SetLabel { part, fs, label } => {
                let t = self.target(part)?;
                self.ensure_target_free(&t)?;
                self.run(&argv::set_label(fs, &t.node, label).ok_or("labels are not supported")?)
            }
            Step::NewUuid { part, fs } => {
                let t = self.target(part)?;
                self.ensure_target_free(&t)?;
                self.run(&argv::new_uuid(fs, &t.node, &random_uuid(), &random_hex::<4>()).ok_or("new UUIDs are not supported")?)
            }
            Step::SetName { part, name } => {
                let (disk, info, p) = self.table_target(part)?;
                self.ensure_free(&[disk.clone(), p.entry.clone()])?;
                let _ = info;
                self.run(&argv::sfdisk_name(&disk.node_str(), part.number, name))?;
                self.reread(&disk)
            }
            Step::SetFlag { part, flag, on } => {
                let (disk, _, p) = self.table_target(part)?;
                self.ensure_free(&[disk.clone(), p.entry.clone()])?;
                self.run(&argv::parted_flag(&disk.node_str(), part.number, *flag, *on))?;
                self.reread(&disk)
            }
        }
    }

    /// A partition for a table operation (its /dev node is not needed).
    fn table_target(&self, r: &PartRef) -> R<(Entry, DiskInfo, SysPart)> {
        if self.table(&r.device) == TableKind::None {
            return Err(format!("{} has no partition table", r.device));
        }
        let (disk, info) = self.disk(&r.device)?;
        let part = sysfs::partition(self.roots, &disk, r.number)?;
        Ok((disk, info, part))
    }

    fn create_table(&mut self, device: &str, table: TableKind) -> R<()> {
        let (disk, info) = self.disk(device)?;
        let mut involved = vec![disk.clone()];
        involved.extend(sysfs::partitions(self.roots, &disk)?.into_iter().map(|p| p.entry));
        self.ensure_free(&involved)?;
        let _ = info;
        let node = disk.node_str();
        self.run(&argv::wipefs(&node))?;
        if let Some(cmd) = argv::sfdisk_label(&node, table) {
            self.run(&cmd)?;
        }
        self.reread(&disk)?;
        if self.roots.rereads() && !sysfs::partitions(self.roots, &disk)?.is_empty() {
            return Err(format!("the kernel still lists partitions on {device}; reboot before making more changes"));
        }
        Ok(())
    }

    fn create_partition(&mut self, device: &str, number: u32, kind: PartKind, start: u64, size: u64, type_fs: &FsKind) -> R<()> {
        let (disk, info) = self.disk(device)?;
        self.ensure_free(std::slice::from_ref(&disk))?;
        let table = self.table(device);
        let sector = info.logical_sector;
        if start % sector != 0 || size % sector != 0 || start + size > info.size {
            return Err("the new partition is not inside the device in whole sectors".into());
        }
        for (p, extended) in validate::real_partitions(self.roots, &disk, &info, table)? {
            if p.number == number {
                return Err(format!("partition {number} already exists"));
            }
            let overlaps = start < p.start + p.size && p.start < start + size;
            if overlaps && !(extended && kind == PartKind::Logical) {
                return Err(format!("the new partition overlaps partition {}", p.number));
            }
        }
        let code = if kind == PartKind::Extended {
            argv::type_code(argv::PType::Extended, table, type_fs)
        } else {
            argv::type_code(argv::ptype_for(type_fs), table, type_fs)
        }.ok_or("no partition type for this table")?;
        let node = disk.node_str();
        self.run(&argv::sfdisk_append(&node, start / sector, size / sector, code))?;
        self.reread(&disk)?;
        // MS-DOS extended entries are shown by sfdisk with their full size.
        self.verify(&disk, &info, number, Some((start / sector, size / sector)), kind == PartKind::Extended)
    }

    fn delete_partition(&mut self, part: &PartRef) -> R<()> {
        let (disk, info, p) = self.table_target(part)?;
        self.ensure_free(&self.involved(&disk, &info, Some(&p))?)?;
        let before = self.table_entries(&disk)?;
        self.run(&argv::sfdisk_delete(&disk.node_str(), part.number))?;
        self.reread(&disk)?;
        // MS-DOS renumbers the logical partitions after a deleted logical one
        // (6 becomes 5, 7 becomes 6, …): those keep their bounds under the
        // number below, and the last number is the one that disappears.
        let mut shifted: Vec<(u32, u64, u64)> = Vec::new();
        if self.table(&part.device) == TableKind::Msdos && part.number >= 5 {
            shifted = before.iter().filter(|e| e.0 > part.number).map(|e| (e.0 - 1, e.1, e.2)).collect();
            shifted.sort_unstable();
        }
        let gone = shifted.last().map_or(part.number, |e| e.0 + 1);
        for (number, start, size) in shifted {
            self.verify(&disk, &info, number, Some((start, size)), false)?;
        }
        self.verify(&disk, &info, gone, None, false)
    }

    fn set_bounds(&mut self, part: &PartRef, start: u64, size: u64) -> R<()> {
        let (disk, info, p) = self.table_target(part)?;
        let sector = info.logical_sector;
        if start % sector != 0 || size % sector != 0 || start + size > info.size {
            return Err("the new bounds are not inside the device in whole sectors".into());
        }
        let real = validate::real_partitions(self.roots, &disk, &info, self.table(&part.device))?;
        let extended = real.iter().any(|(q, extended)| q.number == part.number && *extended);
        let current = real.iter().find(|(q, _)| q.number == part.number).map_or(p.size, |(q, _)| q.size);
        // Growing the entry in place (same start, not smaller) is what an online
        // grow does first, so a mounted file system on the partition itself is
        // allowed then; anything else needs every involved device unused.
        let grow_in_place = !extended && start == p.start && size >= current;
        for entry in self.involved(&disk, &info, Some(&p))? {
            match sysfs::usage(self.roots, &entry)? {
                Use::Free => {}
                Use::Mounted(_) if grow_in_place && entry == p.entry => {}
                Use::Mounted(points) => return Err(format!("{} is mounted at {}", entry.dev_path(), points.join(", "))),
                Use::Busy(reason) => return Err(reason),
            }
        }
        // sfdisk drops every logical partition when an extended partition's
        // start changes (the EBR chain begins at that start), so moving the
        // start of an extended partition that holds logicals is refused.
        if extended && start != p.start && real.iter().any(|(q, _)| q.number >= 5) {
            return Err(format!("the start of extended partition {} cannot change while it holds logical partitions", part.number));
        }
        let others = |entries: &[(u32, u64, u64)]| entries.iter().filter(|e| e.0 != part.number).copied().collect::<Vec<_>>();
        let before = others(&self.table_entries(&disk)?);
        self.run(&argv::sfdisk_bounds(&disk.node_str(), part.number, start / sector, size / sector))?;
        let after = others(&self.table_entries(&disk)?);
        if after != before {
            return Err(format!("changing partition {} of {} also changed other entries of the table ({} before, {} now); \
                                check the partition table before making more changes",
                               part.number, disk.dev_path(), show_entries(&before), show_entries(&after)));
        }
        self.reread(&disk)?;
        self.verify(&disk, &info, part.number, Some((start / sector, size / sector)), extended)
    }

    fn open(&self, path: &str, write: bool, exclusive: bool) -> R<std::fs::File> {
        let mut flags = libc::O_CLOEXEC;
        if exclusive {
            flags |= libc::O_EXCL;
        }
        std::fs::OpenOptions::new().read(true).write(write).custom_flags(flags).open(path).map_err(|e| format!("cannot open {path}: {e}"))
    }

    fn move_data(&mut self, device: &str, from: u64, to: u64, length: u64) -> R<()> {
        let (disk, info) = self.disk(device)?;
        let table = self.table(device);
        let reserved = validate::reserved(table, info.logical_sector);
        let usable_end = info.size.saturating_sub(reserved.1);
        let ends = (from.checked_add(length), to.checked_add(length));
        let (Some(from_end), Some(to_end)) = ends else { return Err("range overflows".into()) };
        if from < reserved.0 || to < reserved.0 || from_end > usable_end || to_end > usable_end || length == 0 {
            return Err("the data range is outside the usable part of the device".into());
        }
        // The disk and every partition the source or target range touches must be unused.
        let (low, high) = (from.min(to), from_end.max(to_end));
        let mut involved = vec![disk.clone()];
        for (p, _) in validate::real_partitions(self.roots, &disk, &info, table)? {
            if p.start < high && low < p.start + p.size {
                involved.push(p.entry);
            }
        }
        self.ensure_free(&involved)?;
        let file = self.open(&disk.node_str(), true, false)?;
        let (events, index) = (&mut *self.events, self.index);
        copy::copy(&file, &file, from, to, length, &mut |f| events.progress(index, f))
    }

    fn copy_data(&mut self, source: &PartRef, target: &PartRef, length: u64) -> R<()> {
        let s = self.target(source)?;
        let t = self.target(target)?;
        if s.disk == t.disk && s.number == t.number {
            return Err("a partition cannot be copied onto itself".into());
        }
        if length > s.size || length > t.size {
            return Err(format!("{length} bytes do not fit (source {} bytes, target {} bytes)", s.size, t.size));
        }
        self.ensure_target_free(&s)?;
        self.ensure_target_free(&t)?;
        let source_file = self.open(&s.node, false, false)?;
        let target_file = self.open(&t.node, true, true)?;
        let (events, index) = (&mut *self.events, self.index);
        copy::copy(&source_file, &target_file, 0, 0, length, &mut |f| events.progress(index, f))
    }

    /// Sets the entry type for `fs` unless the current one already fits.
    fn set_type(&mut self, t: &Target, fs: &FsKind) -> R<()> {
        let table = self.table(&t.disk.dev_path());
        if t.number == 0 || table == TableKind::None {
            return Ok(());
        }
        let disk = t.disk.node_str();
        let current = self.query(&argv::sfdisk_get_type(&disk, t.number))?.into_iter().find(|l| !l.trim().is_empty()).unwrap_or_default();
        if argv::keep_type(table, &current, fs) {
            return Ok(());
        }
        let code = argv::type_code(argv::ptype_for(fs), table, fs).ok_or("no partition type for this table")?;
        self.run(&argv::sfdisk_set_type(&disk, t.number, code))?;
        self.reread(&t.disk)
    }

    fn format(&mut self, part: &PartRef, fs: &FsKind, label: &str) -> R<()> {
        let t = self.target(part)?;
        self.ensure_target_free(&t)?;
        self.run(&argv::wipefs(&t.node))?;
        if let Some(cmd) = argv::mkfs(fs, label, &t.node, t.number == 0, t.info.logical_sector) {
            self.run(&cmd)?;
        }
        self.set_type(&t, fs)
    }

    fn format_encrypted(&mut self, part: &PartRef, fs: &FsKind, label: &str, passphrase: &str) -> R<()> {
        let t = self.target(part)?;
        self.ensure_target_free(&t)?;
        let secret = passphrase.as_bytes();
        self.run(&argv::wipefs(&t.node))?;
        self.run(&argv::luks_format(&t.node, secret))?;
        let name = format!("tessel-disks-{}-{}", std::process::id(), random_hex::<4>());
        self.run(&argv::luks_open(&t.node, &name, secret))?;
        let inner = (|| {
            let mapper = self.roots.mapper(&name).to_string_lossy().into_owned();
            self.run(&argv::wipefs(&mapper))?;
            match argv::mkfs(fs, label, &mapper, false, t.info.logical_sector) {
                Some(cmd) => self.run(&cmd),
                None => Ok(()),
            }
        })();
        let closed = self.run(&argv::luks_close(&name));
        inner?;
        closed?;
        self.set_type(&t, &FsKind::Luks)
    }

    fn check(&mut self, part: &PartRef, fs: &FsKind) -> R<()> {
        let t = self.target(part)?;
        self.ensure_target_free(&t)?;
        match argv::check(fs, &t.node) {
            Some(cmd) => self.run(&cmd),
            None => {
                self.events.output(self.index, &format!("nothing to check for {}", fsinfo::id(fs)));
                Ok(())
            }
        }
    }

    /// A new private directory for a temporary mount: /run/tessel-disks-helper/m-…, 0700.
    fn private_dir(&self) -> R<PathBuf> {
        let base = self.roots.run_dir();
        if let Err(e) = std::fs::DirBuilder::new().mode(0o700).create(base) {
            if e.kind() != std::io::ErrorKind::AlreadyExists {
                return Err(format!("cannot create {}: {e}", base.display()));
            }
        }
        let meta = std::fs::symlink_metadata(base).map_err(|e| e.to_string())?;
        // SAFETY: geteuid has no failure modes.
        let euid = unsafe { libc::geteuid() };
        if !meta.is_dir() || meta.uid() != euid || meta.mode() & 0o077 != 0 {
            return Err(format!("{} is not a private directory", base.display()));
        }
        let dir = base.join(format!("m-{}-{}", std::process::id(), random_hex::<6>()));
        std::fs::DirBuilder::new().mode(0o700).create(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
        Ok(dir)
    }

    /// Mounts `node` on a private directory, runs `work` on it, and unmounts.
    fn with_mount(&mut self, fstype: &str, node: &str, work: &mut dyn FnMut(&mut Self, &str) -> R<()>) -> R<()> {
        let dir = self.private_dir()?;
        let path = dir.to_string_lossy().into_owned();
        if let Err(e) = self.run(&argv::mount(fstype, node, &path)) {
            let _ = std::fs::remove_dir(&dir);
            return Err(e);
        }
        let result = work(self, &path);
        let unmounted = self.run(&argv::umount(&path));
        if unmounted.is_ok() {
            let _ = std::fs::remove_dir(&dir);
        }
        result.and(unmounted)
    }

    fn btrfs_devid(&mut self, node: &str) -> R<u64> {
        let lines = self.query(&argv::btrfs_dump_super(node))?;
        crate::probe::field(&lines, "dev_item.devid").ok_or_else(|| format!("cannot read the btrfs device id of {node}"))
    }

    fn resize_fs(&mut self, part: &PartRef, fs: &FsKind, size: Option<u64>) -> R<()> {
        let t = self.target(part)?;
        let mode = fsinfo::resize(fs);
        if let Some(size) = size {
            if size > t.size {
                return Err(format!("{size} bytes is larger than the partition ({} bytes)", t.size));
            }
        }
        let fill = size.is_none() || size == Some(t.size);
        // Mounted is allowed only for growing a file system that grows online.
        let mut online: Option<String> = None;
        for entry in self.involved(&t.disk, &t.info, t.part.as_ref())? {
            match sysfs::usage(self.roots, &entry)? {
                Use::Free => {}
                Use::Mounted(points) if fill && fsinfo::grows_online(fs) && entry.node_str() == t.node => online = points.into_iter().next(),
                Use::Mounted(points) => return Err(format!("{} is mounted at {}", entry.dev_path(), points.join(", "))),
                Use::Busy(reason) => return Err(reason),
            }
        }
        let amount = if fill { None } else { size };
        match mode {
            fsinfo::Resize::Unsupported => return Err(format!("{} file systems cannot be resized", fsinfo::id(fs))),
            fsinfo::Resize::Nothing => {
                self.events.output(self.index, &format!("nothing to resize for {}", fsinfo::id(fs)));
                return Ok(());
            }
            fsinfo::Resize::FillOnly if !fill => return Err(format!("{} file systems can only grow to fill their partition", fsinfo::id(fs))),
            _ => {}
        }
        let node = t.node.clone();
        match fs {
            FsKind::Ext2 | FsKind::Ext3 | FsKind::Ext4 => {
                if online.is_some() {
                    self.run(&argv::resize2fs(&node, None, false))
                } else {
                    self.run(&argv::e2fsck_force(&node))?;
                    self.run(&argv::resize2fs(&node, amount, true))
                }
            }
            FsKind::Ntfs => {
                self.run(&argv::ntfsresize(&node, amount, true))?;
                self.run(&argv::ntfsresize(&node, amount, false))?;
                self.run(&argv::ntfsfix_clear(&node))
            }
            FsKind::Btrfs => {
                let devid = self.btrfs_devid(&node)?;
                match online {
                    Some(point) => self.run(&argv::btrfs_resize(devid, None, &point)),
                    None => self.with_mount("btrfs", &node, &mut |x, dir| x.run(&argv::btrfs_resize(devid, amount, dir))),
                }
            }
            FsKind::Xfs => match online {
                Some(point) => self.run(&argv::xfs_growfs(&point)),
                None => self.with_mount("xfs", &node, &mut |x, dir| x.run(&argv::xfs_growfs(dir))),
            },
            FsKind::F2fs => self.run(&argv::resize_f2fs(&node)),
            FsKind::Swap => {
                let info = validate::blkid(&mut *self.runner, &node)?;
                if info.get("TYPE").map(String::as_str) != Some("swap") {
                    return Err(format!("{node} does not hold swap"));
                }
                let label = info.get("LABEL").cloned().unwrap_or_default();
                let uuid = info.get("UUID").cloned().unwrap_or_default();
                if label.chars().any(char::is_control) || !uuid.chars().all(|c| c.is_ascii_hexdigit() || c == '-') {
                    return Err("unexpected swap label or UUID".into());
                }
                self.run(&argv::mkswap_keep(&node, &label, &uuid, amount))
            }
            FsKind::LvmPv => self.run(&argv::pvresize(&node, amount)),
            _ => Err(format!("{} file systems cannot be resized", fsinfo::id(fs))),
        }
    }
}

fn show_entries(entries: &[(u32, u64, u64)]) -> String {
    let list: Vec<String> = entries.iter().map(|(n, start, size)| format!("{n}: {start}+{size}")).collect();
    if list.is_empty() { "none".into() } else { list.join(", ") }
}

fn show_bounds(bounds: Option<(u64, u64)>) -> String {
    match bounds {
        Some((start, size)) => format!("sectors {start}+{size}"),
        None => "absent".into(),
    }
}

/// `(number, start, size)` in sectors from `sfdisk --json`; the number comes
/// from the node name after the disk's node (`<disk>N` or `<disk>pN`).
pub fn parse_sfdisk_json(text: &str, disk_node: &str) -> R<Vec<(u32, u64, u64)>> {
    let value: serde_json::Value = serde_json::from_str(text).map_err(|_| "cannot read sfdisk's table listing".to_string())?;
    let parts = value["partitiontable"]["partitions"].as_array().cloned().unwrap_or_default();
    let mut out = Vec::new();
    for p in parts {
        let node = p["node"].as_str().ok_or("sfdisk listing without node")?;
        let rest = node.strip_prefix(disk_node).ok_or_else(|| format!("unexpected partition {node}"))?;
        let rest = rest.strip_prefix('p').unwrap_or(rest);
        let number: u32 = rest.parse().map_err(|_| format!("unexpected partition {node}"))?;
        let (Some(start), Some(size)) = (p["start"].as_u64(), p["size"].as_u64()) else { return Err("sfdisk listing without bounds".into()) };
        out.push((number, start, size));
    }
    Ok(out)
}
