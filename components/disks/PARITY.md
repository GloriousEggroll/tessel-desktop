# Tessel Disks: GParted parity

Where each GParted feature lives in the GTK application (`components/disks/src`). The engine
(`engine/`) validates and plans; the root helper (`helper/`) runs the steps. "GUI test" refers to
`tests/ui_headless.rs` (run by `tests/run_headless.sh` in a private nested compositor, against a fake
backend and a fake `pkexec`); "unit test" to `src/tests.rs`.

## Devices and view

| GParted | Tessel Disks | Where | Tested |
|---|---|---|---|
| Device list / selector (model, path, size) | Header-bar drop-down | `ui.rs` `update_view` | GUI test |
| Refresh devices (Ctrl+R in GParted) | Header button, menu, F5; automatic refresh (debounced 400 ms) on UDisks2 InterfacesAdded/Removed/PropertiesChanged | `ui.rs` `refresh`, `schedule_refresh`; `udisks.rs` `LiveBackend::watch` | GUI test (fake), watch live only |
| Graphical partition bar (colours, used space, extended around logicals, selection, click/right-click/double-click) | Device bar | `bar.rs` | unit test (geometry, hit test), GUI test |
| Partition list (Partition, Name, File System, Mount Point, Label, Size, Used, Unused, Flags) | `gtk::ColumnView`, colour swatch, LUKS lock icon, logicals indented | `ui.rs` `build_columns`, `cell_text` | unit + GUI test |
| Used/unused of unmounted file systems | "—" until probed; "Read Used Space" action or automatically before a shrink; mounted ones via `statvfs` | `ui.rs` `probe`, `store_probe`; `udisks.rs` `statvfs_used` | GUI test (fake pkexec probe) |
| Partition context menu | Rebuilt per selection (labels Mount/Unmount, Swap On/Off, Open/Close Encryption) | `ui.rs` `context_menu_model`, `popup_context_menu` | GUI test |
| Toolbar (New, Delete, Resize/Move, Copy, Paste, Undo, Apply) | Pill-button row (plus Format to and Information); Undo and Apply also in the header bar | `ui.rs` `DisksWindow::new` | GUI test (actions) |
| Pending operations pane | Revealer card with numbered descriptions, Undo Last, Clear All | `ui.rs` `update_view`; texts `format.rs` `describe`, `describe_queue` | unit + GUI test |
| Status bar | Readout of the selected partition | `ui.rs` `update_status` | GUI test |
| Device Information | Dialog (path, model, serial, size, bytes, sector sizes, sectors, table, partitions, removable, read-only) | `dialogs.rs` `device_information_dialog` | GUI test (opens) |
| Partition Information | Dialog with used/unused bar and every field (path, fs, label, UUID, name, mount point, size, used, unused, minimum, sectors, type, number, type GUID/byte, flags, LUKS state and inner fs) | `dialogs.rs` `information_dialog`, `partition_fields` | GUI test |
| File System Support | Table of every kind × create/grow/shrink/move/copy/check/label/UUID with ✓/✗ and missing programs; "Rescan for Programs" | `dialogs.rs` `support_dialog` | GUI test (opens) |
| Missing tools disable actions | Format-to entries disabled and labelled "(install …)"; other actions disabled through `support()` | `ui.rs` `update_actions`, `format_menu` | GUI test |

## Queued operations (Apply runs them through the helper)

| GParted | Where | Tested |
|---|---|---|
| Create Partition Table (gpt/msdos) with a confirmation naming the device | `dialogs.rs` `create_table_dialog` + `ui.rs` `ask` | GUI test |
| New partition: free space preceding / new size / free space following (MiB), graphical drag, primary/extended/logical, GPT name, file system, label, MiB alignment | `dialogs.rs` `create_dialog`, `PlacementEditor`; `placement.rs` | unit + GUI test |
| New partition encrypted with LUKS (passphrase + confirmation) | `dialogs.rs` `create_dialog` | GUI test |
| Delete | `ui.rs` `activate("delete")` | GUI test |
| Resize/Move (handles limited by `Queue::resize_limits`, unchanged bounds kept to the byte, changed ones MiB-aligned) | `dialogs.rs` `resize_dialog`; `placement.rs` | unit + GUI test |
| Shrink with unknown usage: probe through `pkexec` helper first | `dialogs.rs` `resize_dialog` → `ui.rs` `probe` | GUI test |
| Copy / Paste (new UUID optional) | `ui.rs` `activate("copy")`, `dialogs.rs` `paste_dialog` | GUI test |
| Format to (every `FsKind::FORMATTABLE`, incl. cleared) | `ui.rs` `format-<id>` actions | GUI test |
| Label File System | `dialogs.rs` `label_dialog` (max length from `Support::label_max`) | GUI test |
| Name Partition (GPT) | `dialogs.rs` `name_dialog` | GUI test (opens) |
| Manage Flags (flags available on the table) | `dialogs.rs` `flags_dialog` | GUI test |
| Check (repair + grow) | `ui.rs` `activate("check")` | GUI test (via Apply) |
| New UUID | `ui.rs` `activate("new-uuid")` | unit test (description) |
| Undo last / Clear all | `ui.rs` `undo`, `clear` | GUI test |
| Apply: confirmation, progress window with step states, command, output, overall and per-step progress, summary, Save Details…; rescan and clear the queue afterwards (also after a failure, as GParted) | `ui.rs` `apply`, `run_apply`; `progress.rs`; `helper.rs` | GUI test (success, failure, pkexec dismissed, refused request, cancelled confirmation) |
| Refusal messages per reason | `format.rs` `refusal`, `ui.rs` `show_refusal` | unit + GUI test |

## Immediate actions (UDisks2; polkit asks)

| GParted | Where | Tested |
|---|---|---|
| Mount / Unmount (also the open LUKS container's file system) | `ui.rs` `toggle_mount`, `mountable`; `udisks.rs` `Filesystem.Mount/Unmount` | GUI test (fake backend) |
| Swapon / Swapoff | `udisks.rs` `Swapspace.Start/Stop` | GUI test (fake backend) |
| Open Encryption (passphrase dialog) / Close Encryption | `dialogs.rs` `unlock_dialog`; `udisks.rs` `Encrypted.Unlock/Lock` | GUI test (fake backend) |
| Take Ownership… (Tessel addition: mounted ext2/3/4, btrfs, xfs, f2fs; optional recursive with warning) | `dialogs.rs` `take_ownership_dialog`; `udisks.rs` `Filesystem.TakeOwnership` | GUI test (fake backend) |
| Power off a removable drive | `ui.rs` `power_off`; `udisks.rs` `Drive.PowerOff` | GUI test (fake backend) |

Immediate actions are disabled while operations are pending (the queue was validated against the current state).

## Not included

- "Attempt Data Rescue" (gpart), LVM editing beyond a PV as a plain partition, RAID creation (DESIGN.md).
- GParted's "Align to cylinder / none" choice: Tessel always aligns to MiB.
- Per-partition "Resize/Move" of a mounted file system is limited to online grow (engine rule).
- Tooltips on individual "Format to" menu entries are not possible in a `gtk::PopoverMenu`; the missing programs are shown in the entry's label instead.

## Only verified against fakes

The UDisks2 conversion is tested with constructed `GetManagedObjects` variants (`src/fixtures.rs`), and
the GUI with a fake backend and a fake `pkexec`. The live D-Bus calls (`LiveBackend`), the real helper,
polkit prompts and real devices have not been exercised by these tests.
