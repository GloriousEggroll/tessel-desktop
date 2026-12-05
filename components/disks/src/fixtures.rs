//! Canned UDisks2 `GetManagedObjects` output for tests (unit and headless GUI):
//! a GPT NVMe disk with an ESP, an open LUKS partition holding ext4 and an
//! unmounted ext4 partition; an MS-DOS USB stick with an extended partition and
//! two logicals; a whole-disk exFAT card; plus devices that must stay hidden
//! (zram, a snap loop, an empty optical drive, the LUKS cleartext dm device).
#![doc(hidden)]

use crate::udisks::{devices_from_objects, parse_objects, IdAllocator, ScanEnv};
use gtk::glib;
use tessel_disks_engine::model::{Device, GIB, MIB};

pub const OBJECTS: &str = r#"{
 '/org/freedesktop/UDisks2/drives/Samsung_SSD_980_S64': {
   'org.freedesktop.UDisks2.Drive': {'Vendor': <''>, 'Model': <'Samsung SSD 980 1TB'>, 'Serial': <'S64ANS0T123456'>, 'Removable': <false>,
     'MediaRemovable': <false>, 'Size': <uint64 1000204886016>, 'Optical': <false>}},
 '/org/freedesktop/UDisks2/drives/SanDisk_Cruzer_4C53': {
   'org.freedesktop.UDisks2.Drive': {'Vendor': <'SanDisk'>, 'Model': <'Cruzer Blade'>, 'Serial': <'4C530001'>, 'Removable': <true>,
     'MediaRemovable': <true>, 'Size': <uint64 16008609792>, 'Optical': <false>}},
 '/org/freedesktop/UDisks2/drives/Card_Reader_0001': {
   'org.freedesktop.UDisks2.Drive': {'Vendor': <'Generic'>, 'Model': <'Card Reader'>, 'Serial': <'0001'>, 'Removable': <true>,
     'MediaRemovable': <true>, 'Size': <uint64 68719476736>, 'Optical': <false>}},
 '/org/freedesktop/UDisks2/drives/HL_DT_ST_DVD': {
   'org.freedesktop.UDisks2.Drive': {'Vendor': <'HL-DT-ST'>, 'Model': <'DVDRAM'>, 'Serial': <'K1'>, 'Removable': <true>,
     'MediaRemovable': <true>, 'Size': <uint64 0>, 'Optical': <true>}},
 '/org/freedesktop/UDisks2/block_devices/nvme0n1': {
   'org.freedesktop.UDisks2.Block': {'Device': <b'/dev/nvme0n1'>, 'PreferredDevice': <b'/dev/nvme0n1'>, 'Size': <uint64 1000204886016>,
     'ReadOnly': <false>, 'Drive': <objectpath '/org/freedesktop/UDisks2/drives/Samsung_SSD_980_S64'>, 'IdUsage': <''>, 'IdType': <''>,
     'IdVersion': <''>, 'IdLabel': <''>, 'IdUUID': <''>, 'HintSystem': <true>, 'CryptoBackingDevice': <objectpath '/'>},
   'org.freedesktop.UDisks2.PartitionTable': {'Type': <'gpt'>,
     'Partitions': <[objectpath '/org/freedesktop/UDisks2/block_devices/nvme0n1p1', '/org/freedesktop/UDisks2/block_devices/nvme0n1p2',
                     '/org/freedesktop/UDisks2/block_devices/nvme0n1p3']>}},
 '/org/freedesktop/UDisks2/block_devices/nvme0n1p1': {
   'org.freedesktop.UDisks2.Block': {'Device': <b'/dev/nvme0n1p1'>, 'Size': <uint64 629145600>, 'ReadOnly': <false>,
     'Drive': <objectpath '/org/freedesktop/UDisks2/drives/Samsung_SSD_980_S64'>, 'IdUsage': <'filesystem'>, 'IdType': <'vfat'>,
     'IdVersion': <'FAT32'>, 'IdLabel': <''>, 'IdUUID': <'7A1B-2C3D'>, 'HintSystem': <true>, 'CryptoBackingDevice': <objectpath '/'>},
   'org.freedesktop.UDisks2.Partition': {'Number': <uint32 1>, 'Type': <'c12a7328-f81f-11d2-ba4b-00a0c93ec93b'>, 'Flags': <uint64 0>,
     'Offset': <uint64 1048576>, 'Size': <uint64 629145600>, 'Name': <'EFI System Partition'>, 'UUID': <'0b8c1e2f-0000-4000-8000-000000000001'>,
     'Table': <objectpath '/org/freedesktop/UDisks2/block_devices/nvme0n1'>, 'IsContainer': <false>, 'IsContained': <false>},
   'org.freedesktop.UDisks2.Filesystem': {'MountPoints': <[b'/boot/efi']>, 'Size': <uint64 629145600>}},
 '/org/freedesktop/UDisks2/block_devices/nvme0n1p2': {
   'org.freedesktop.UDisks2.Block': {'Device': <b'/dev/nvme0n1p2'>, 'Size': <uint64 536870912000>, 'ReadOnly': <false>,
     'Drive': <objectpath '/org/freedesktop/UDisks2/drives/Samsung_SSD_980_S64'>, 'IdUsage': <'crypto'>, 'IdType': <'crypto_LUKS'>,
     'IdVersion': <'2'>, 'IdLabel': <''>, 'IdUUID': <'5d1c0b9e-luks'>, 'HintSystem': <true>, 'CryptoBackingDevice': <objectpath '/'>},
   'org.freedesktop.UDisks2.Partition': {'Number': <uint32 2>, 'Type': <'0fc63daf-8483-4772-8e79-3d69d8477de4'>, 'Flags': <uint64 0>,
     'Offset': <uint64 630194176>, 'Size': <uint64 536870912000>, 'Name': <''>, 'UUID': <'0b8c1e2f-0000-4000-8000-000000000002'>,
     'Table': <objectpath '/org/freedesktop/UDisks2/block_devices/nvme0n1'>, 'IsContainer': <false>, 'IsContained': <false>},
   'org.freedesktop.UDisks2.Encrypted': {'CleartextDevice': <objectpath '/org/freedesktop/UDisks2/block_devices/dm_2d0'>,
     'HintEncryptionType': <'luks2'>}},
 '/org/freedesktop/UDisks2/block_devices/dm_2d0': {
   'org.freedesktop.UDisks2.Block': {'Device': <b'/dev/dm-0'>, 'Size': <uint64 536854134784>, 'ReadOnly': <false>,
     'Drive': <objectpath '/'>, 'IdUsage': <'filesystem'>, 'IdType': <'ext4'>, 'IdVersion': <'1.0'>, 'IdLabel': <'root'>,
     'IdUUID': <'a4f1-root'>, 'HintSystem': <true>, 'CryptoBackingDevice': <objectpath '/org/freedesktop/UDisks2/block_devices/nvme0n1p2'>},
   'org.freedesktop.UDisks2.Filesystem': {'MountPoints': <[b'/']>, 'Size': <uint64 536854134784>}},
 '/org/freedesktop/UDisks2/block_devices/nvme0n1p3': {
   'org.freedesktop.UDisks2.Block': {'Device': <b'/dev/nvme0n1p3'>, 'Size': <uint64 107374182400>, 'ReadOnly': <false>,
     'Drive': <objectpath '/org/freedesktop/UDisks2/drives/Samsung_SSD_980_S64'>, 'IdUsage': <'filesystem'>, 'IdType': <'ext4'>,
     'IdVersion': <'1.0'>, 'IdLabel': <'Data'>, 'IdUUID': <'d47a-data'>, 'HintSystem': <true>, 'CryptoBackingDevice': <objectpath '/'>},
   'org.freedesktop.UDisks2.Partition': {'Number': <uint32 3>, 'Type': <'0fc63daf-8483-4772-8e79-3d69d8477de4'>, 'Flags': <uint64 0>,
     'Offset': <uint64 537501106176>, 'Size': <uint64 107374182400>, 'Name': <'data'>, 'UUID': <'0b8c1e2f-0000-4000-8000-000000000003'>,
     'Table': <objectpath '/org/freedesktop/UDisks2/block_devices/nvme0n1'>, 'IsContainer': <false>, 'IsContained': <false>},
   'org.freedesktop.UDisks2.Filesystem': {'MountPoints': <@aay []>, 'Size': <uint64 0>}},
 '/org/freedesktop/UDisks2/block_devices/sdb': {
   'org.freedesktop.UDisks2.Block': {'Device': <b'/dev/sdb'>, 'Size': <uint64 16008609792>, 'ReadOnly': <false>,
     'Drive': <objectpath '/org/freedesktop/UDisks2/drives/SanDisk_Cruzer_4C53'>, 'IdUsage': <''>, 'IdType': <''>, 'IdVersion': <''>,
     'IdLabel': <''>, 'IdUUID': <''>, 'HintSystem': <false>, 'CryptoBackingDevice': <objectpath '/'>},
   'org.freedesktop.UDisks2.PartitionTable': {'Type': <'dos'>, 'Partitions': <@ao []>}},
 '/org/freedesktop/UDisks2/block_devices/sdb1': {
   'org.freedesktop.UDisks2.Block': {'Device': <b'/dev/sdb1'>, 'Size': <uint64 4294967296>, 'ReadOnly': <false>,
     'Drive': <objectpath '/org/freedesktop/UDisks2/drives/SanDisk_Cruzer_4C53'>, 'IdUsage': <'filesystem'>, 'IdType': <'vfat'>,
     'IdVersion': <'FAT32'>, 'IdLabel': <'STICK'>, 'IdUUID': <'1234-ABCD'>, 'HintSystem': <false>, 'CryptoBackingDevice': <objectpath '/'>},
   'org.freedesktop.UDisks2.Partition': {'Number': <uint32 1>, 'Type': <'0x0c'>, 'Flags': <uint64 128>, 'Offset': <uint64 1048576>,
     'Size': <uint64 4294967296>, 'Name': <''>, 'UUID': <'abcd0001-01'>, 'Table': <objectpath '/org/freedesktop/UDisks2/block_devices/sdb'>,
     'IsContainer': <false>, 'IsContained': <false>},
   'org.freedesktop.UDisks2.Filesystem': {'MountPoints': <[b'/run/media/user/STICK']>, 'Size': <uint64 4294967296>}},
 '/org/freedesktop/UDisks2/block_devices/sdb2': {
   'org.freedesktop.UDisks2.Block': {'Device': <b'/dev/sdb2'>, 'Size': <uint64 1024>, 'ReadOnly': <false>,
     'Drive': <objectpath '/org/freedesktop/UDisks2/drives/SanDisk_Cruzer_4C53'>, 'IdUsage': <''>, 'IdType': <''>, 'IdVersion': <''>,
     'IdLabel': <''>, 'IdUUID': <''>, 'HintSystem': <false>, 'CryptoBackingDevice': <objectpath '/'>},
   'org.freedesktop.UDisks2.Partition': {'Number': <uint32 2>, 'Type': <'0x05'>, 'Flags': <uint64 0>, 'Offset': <uint64 4296015872>,
     'Size': <uint64 10737418240>, 'Name': <''>, 'UUID': <'abcd0001-02'>, 'Table': <objectpath '/org/freedesktop/UDisks2/block_devices/sdb'>,
     'IsContainer': <true>, 'IsContained': <false>}},
 '/org/freedesktop/UDisks2/block_devices/sdb5': {
   'org.freedesktop.UDisks2.Block': {'Device': <b'/dev/sdb5'>, 'Size': <uint64 5368709120>, 'ReadOnly': <false>,
     'Drive': <objectpath '/org/freedesktop/UDisks2/drives/SanDisk_Cruzer_4C53'>, 'IdUsage': <'filesystem'>, 'IdType': <'ext4'>,
     'IdVersion': <'1.0'>, 'IdLabel': <'logs'>, 'IdUUID': <'e5-logs'>, 'HintSystem': <false>, 'CryptoBackingDevice': <objectpath '/'>},
   'org.freedesktop.UDisks2.Partition': {'Number': <uint32 5>, 'Type': <'0x83'>, 'Flags': <uint64 0>, 'Offset': <uint64 4297064448>,
     'Size': <uint64 5368709120>, 'Name': <''>, 'UUID': <'abcd0001-05'>, 'Table': <objectpath '/org/freedesktop/UDisks2/block_devices/sdb'>,
     'IsContainer': <false>, 'IsContained': <true>},
   'org.freedesktop.UDisks2.Filesystem': {'MountPoints': <@aay []>, 'Size': <uint64 0>}},
 '/org/freedesktop/UDisks2/block_devices/sdb6': {
   'org.freedesktop.UDisks2.Block': {'Device': <b'/dev/sdb6'>, 'Size': <uint64 2147483648>, 'ReadOnly': <false>,
     'Drive': <objectpath '/org/freedesktop/UDisks2/drives/SanDisk_Cruzer_4C53'>, 'IdUsage': <'other'>, 'IdType': <'swap'>,
     'IdVersion': <'1'>, 'IdLabel': <''>, 'IdUUID': <'swap-6'>, 'HintSystem': <false>, 'CryptoBackingDevice': <objectpath '/'>},
   'org.freedesktop.UDisks2.Partition': {'Number': <uint32 6>, 'Type': <'0x82'>, 'Flags': <uint64 0>, 'Offset': <uint64 9666887680>,
     'Size': <uint64 2147483648>, 'Name': <''>, 'UUID': <'abcd0001-06'>, 'Table': <objectpath '/org/freedesktop/UDisks2/block_devices/sdb'>,
     'IsContainer': <false>, 'IsContained': <true>},
   'org.freedesktop.UDisks2.Swapspace': {'Active': <false>}},
 '/org/freedesktop/UDisks2/block_devices/sdc': {
   'org.freedesktop.UDisks2.Block': {'Device': <b'/dev/sdc'>, 'Size': <uint64 68719476736>, 'ReadOnly': <false>,
     'Drive': <objectpath '/org/freedesktop/UDisks2/drives/Card_Reader_0001'>, 'IdUsage': <'filesystem'>, 'IdType': <'exfat'>,
     'IdVersion': <'1.0'>, 'IdLabel': <'CAMERA'>, 'IdUUID': <'64A1-0001'>, 'HintSystem': <false>, 'CryptoBackingDevice': <objectpath '/'>},
   'org.freedesktop.UDisks2.Filesystem': {'MountPoints': <@aay []>, 'Size': <uint64 0>}},
 '/org/freedesktop/UDisks2/block_devices/sr0': {
   'org.freedesktop.UDisks2.Block': {'Device': <b'/dev/sr0'>, 'Size': <uint64 0>, 'ReadOnly': <true>,
     'Drive': <objectpath '/org/freedesktop/UDisks2/drives/HL_DT_ST_DVD'>, 'IdUsage': <''>, 'IdType': <''>, 'IdVersion': <''>,
     'IdLabel': <''>, 'IdUUID': <''>, 'HintSystem': <false>, 'CryptoBackingDevice': <objectpath '/'>}},
 '/org/freedesktop/UDisks2/block_devices/zram0': {
   'org.freedesktop.UDisks2.Block': {'Device': <b'/dev/zram0'>, 'Size': <uint64 8589934592>, 'ReadOnly': <false>, 'Drive': <objectpath '/'>,
     'IdUsage': <'other'>, 'IdType': <'swap'>, 'IdVersion': <'1'>, 'IdLabel': <'zram0'>, 'IdUUID': <'z'>, 'HintSystem': <true>,
     'CryptoBackingDevice': <objectpath '/'>},
   'org.freedesktop.UDisks2.Swapspace': {'Active': <true>}},
 '/org/freedesktop/UDisks2/block_devices/loop0': {
   'org.freedesktop.UDisks2.Block': {'Device': <b'/dev/loop0'>, 'Size': <uint64 67108864>, 'ReadOnly': <true>, 'Drive': <objectpath '/'>,
     'IdUsage': <'filesystem'>, 'IdType': <'squashfs'>, 'IdVersion': <'4.0'>, 'IdLabel': <''>, 'IdUUID': <''>, 'HintSystem': <true>,
     'CryptoBackingDevice': <objectpath '/'>},
   'org.freedesktop.UDisks2.Loop': {'BackingFile': <b'/var/lib/snapd/snaps/core22_1380.snap'>, 'SetupByUID': <uint32 0>}}
}"#;

/// `OBJECTS` as the variant `GetManagedObjects` returns (inside its reply tuple).
pub fn reply() -> glib::Variant {
    let dict = glib::Variant::parse(Some(glib::VariantTy::new("a{oa{sa{sv}}}").unwrap()), OBJECTS).expect("fixture parses");
    glib::Variant::tuple_from_iter([dict])
}

/// Used space reported for mount points (instead of statvfs).
pub fn usage(mount_point: &str) -> Option<u64> {
    match mount_point {
        "/boot/efi" => Some(84 * MIB),
        "/" => Some(212 * GIB),
        "/run/media/user/STICK" => Some(GIB + 512 * MIB),
        _ => None,
    }
}

pub fn sectors(_: &str) -> (u64, u64) { (512, 4096) }

/// The fixture as the model.
pub fn devices(ids: &mut IdAllocator) -> Vec<Device> {
    let env = ScanEnv { usage: &usage, sectors: &sectors };
    devices_from_objects(&parse_objects(&reply()), ids, 1, &env)
}

/// The fixture as the model, with fresh ids.
pub fn sample_devices() -> Vec<Device> { devices(&mut IdAllocator::default()) }
