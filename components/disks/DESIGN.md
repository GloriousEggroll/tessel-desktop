# Tessel Disks

A partition editor with GParted's functionality in Tessel's look. Three crates:

| Crate | Path | Role |
|---|---|---|
| `tessel-disks-engine` | `components/disks/engine` | No GTK, no D-Bus, no processes. The model (devices, partitions, free space), the file-system support table, the queue of pending operations with its simulation and validation, and the plan: the list of `Step`s that Apply sends to the helper. |
| `tessel-disks-helper` | `components/disks/helper` | `/usr/lib/tessel/tessel-disks-helper`, run as root through `pkexec` (polkit action `org.tessel.disks.apply`, `auth_admin_keep`). Reads one JSON request on stdin, checks every step, builds the command lines itself and runs them, writes JSON progress lines on stdout. Links only libc, serde_json and the engine. |
| `tessel-disks` | `components/disks` | The GTK 4 application `tessel-disks`. Reads devices from UDisks2 (no password needed), does the immediate actions through UDisks2 (mount, unmount, unlock, lock, swap on/off), keeps the queue, and runs the helper on Apply. |

## What it does (GParted parity)

Immediate, through UDisks2 (polkit decides): refresh, mount and unmount, swap on and off, unlock and lock LUKS, power off a removable drive.

Queued, applied in order by the helper on Apply (GParted's pending operations):

- Create a partition table (GPT or MS-DOS), wiping the old one.
- New partition: primary, extended or logical (MS-DOS), any supported file system, label, GPT name, optional LUKS2 encryption with a passphrase, MiB alignment.
- Delete.
- Resize and move, together or separately: the file system is shrunk before the partition and grown after; data is moved by the helper's own block copy (overlap-safe, direction-aware, synced, with progress).
- Copy and paste a partition into free space on any device: a new partition of at least the source's size, a block copy, then the file system is grown to fill it. The copy keeps the source's UUID unless the user asks for a new one (GParted's behaviour).
- Format to: ext2, ext3, ext4, btrfs, xfs, fat16, fat32, exfat, ntfs, f2fs, linux-swap, udf, "cleared" (wipe signatures), "unformatted".
- Label the file system, set the GPT partition name, new random UUID, manage flags.
- Check: fsck/repair, then grow the file system to fill the partition.

Shown per partition: path, name, file system, mount points, label, UUID, size, used, unused, flags, and an Information dialog. Per device: model, serial, size, sector sizes, table type. Free space is shown as Unallocated. A graphical bar of the device, a list, a toolbar (New, Delete, Resize/Move, Copy, Paste, Undo, Apply), and a pending operations panel.

Not included: GParted's "Attempt Data Rescue" (gpart), LVM editing beyond moving/resizing a PV as a plain partition, RAID creation.

File systems whose tools are missing are shown with the missing program names; their actions are disabled. `caps::Tools::detect()` looks the programs up in `PATH`.

## Safety rules

- The helper never takes a program name or argument from the request. A step names an operation and its targets; the helper builds the argv from fixed tables.
- Targets are `/dev/<name>` block devices that exist in `/sys/class/block`; a partition is addressed as (whole-disk device, partition number) and resolved through sysfs after the table is re-read.
- A step on a mounted, active-swap or open-LUKS target is refused, except online grow where the support table allows it.
- The request carries the expected state of every device it touches (size, table type, partition starts and sizes); the helper compares it with the device before the first step and refuses if anything differs.
- Passphrases are passed to `cryptsetup` on stdin and never written to progress or logs.
- Tests never touch real devices: the helper's own tests use disk-image files through `cfg(test)` overrides only; the GUI tests use a fake backend and a fake `pkexec`.

## Helper protocol (version 1)

Request on stdin, one JSON object, at most 1 MiB:

```json
{"version": 1,
 "expect": [ <Device snapshot, see engine::model::Device::to_json> ],
 "steps": [ <Step, see engine::steps::Step::to_json> ]}
```

or, to read usage of unmounted file systems (`used` and minimum size for shrinking):

```json
{"version": 1, "probe": [{"path": "/dev/sda2", "fs": "ext4"}]}
```

Output: one JSON object per line.

```json
{"event": "step", "index": 0, "state": "running", "description": "…", "command": "mkfs.ext4 -F -L Data /dev/sda2"}
{"event": "progress", "index": 3, "fraction": 0.42}
{"event": "output", "index": 0, "text": "…"}
{"event": "step", "index": 0, "state": "done"}
{"event": "step", "index": 1, "state": "failed", "error": "…"}
{"event": "finished", "ok": false, "completed": 1}
{"event": "probe", "path": "/dev/sda2", "used": 123, "minimum": 456}
```

The helper stops at the first failed step. Exit status 0 when every step succeeded, 1 when a step failed, 2 for a refused request.
