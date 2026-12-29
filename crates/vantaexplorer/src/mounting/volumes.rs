//! Which drives that are not mounted the sidebar offers, and what it calls them.
//!
//! udisks knows every block device on the machine, and most of them are nothing a person wants to
//! open: the EFI system partition, swap, the small partitions Windows and boot loaders keep for
//! themselves, loop devices under snaps and AppImages, zram. Dolphin, Nautilus and Thunar all
//! leave those out, and so does this, by the same rules: what udisks itself says to ignore, what
//! is not a filesystem or an encrypted container, the partition types that are plumbing, and on
//! a drive built into the machine anything under 1 GB (a USB stick shows all its partitions,
//! small ones too, since whoever plugged it in may want any of them).
//!
//! The choice is made on plain copies of udisks' properties (`Block`, `Drive`) rather than on the
//! D-Bus reply itself, so it can be tested with property sets shaped like a real machine's
//! without a bus. Reading the bus into these is `udisks.rs`.

use crate::drives::DriveKind;
use std::path::PathBuf;

/// Partitions on a drive built into the machine smaller than this are left out: boot loader
/// and recovery partitions that slipped past the type check (a Ventoy "VTOYEFI" of 32 MB is
/// typed as plain Windows data, for one).
const SMALL: u64 = 1_000_000_000;

/// Partition types that are plumbing, never a place: GPT type GUIDs, and MBR type bytes as
/// udisks writes them ("0xef").
const PLUMBING: &[&str] = &[
    // EFI system partition.
    "c12a7328-f81f-11d2-ba4b-00a0c93ec93b",
    // BIOS boot partition (GRUB's core on a GPT disk).
    "21686148-6449-6e6f-744e-656564454649",
    // Microsoft reserved.
    "e3c9e316-0b5c-4db8-817d-f92df00215ae",
    // Windows recovery environment.
    "de94bba4-06d1-4d40-a16a-bfd50179d6ac",
    // Linux swap.
    "0657fd6d-a4ab-43c4-84e5-0933c84b4f4f",
    // MBR: EFI system, Windows recovery (hidden NTFS), Linux swap.
    "0xef",
    "0x27",
    "0x82",
];

/// A block device as udisks describes it, with only the properties the choice needs. Object
/// paths are kept as strings; udisks writes `/` for "none".
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Block {
    /// udisks' object for it, which every action is addressed to.
    pub object: String,
    /// The kernel's name for it (`/dev/nvme0n1p5`, `/dev/dm-0`).
    pub device: String,
    /// The name udisks prefers to show (`/dev/mapper/luks-...` for an unlocked container).
    pub preferred: String,
    pub size: u64,
    /// What the contents are: "filesystem", "crypto", "raid", "other" (swap), or empty.
    pub usage: String,
    /// The filesystem or container type: "ntfs", "ext4", "vfat", "crypto_LUKS", "swap".
    pub fstype: String,
    pub label: String,
    /// The filesystem's (or LUKS container's) UUID, empty when it has none.
    pub uuid: String,
    /// udisks' own "do not show this to the user" (set by udev rules, and for many system
    /// partitions).
    pub hint_ignore: bool,
    /// A name udev rules give the device, used when it has no label.
    pub hint_name: String,
    /// The drive it is on, `/` for none (an unlocked container's cleartext device has none of
    /// its own; its backing device does).
    pub drive: String,
    /// The encrypted block this is the cleartext of, `/` for none.
    pub crypto_backing: String,
    /// Where it is mounted, when udisks can mount it at all (it has the Filesystem interface).
    /// `None`: not a filesystem udisks can mount.
    pub mount_points: Option<Vec<PathBuf>>,
    /// The cleartext device, when this is an encrypted container: `/` while it is locked.
    pub cleartext: Option<String>,
    /// The partition's type and UUID, when it is a partition.
    pub partition: Option<Partition>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Partition {
    /// GPT type GUID or MBR type byte, as udisks writes it.
    pub kind: String,
    /// The partition's own UUID (GPT) or "disk id-number" (MBR); stays when it is reformatted.
    pub uuid: String,
}

/// A drive as udisks describes it: the hardware a block device is on.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Drive {
    pub object: String,
    pub removable: bool,
    pub media_removable: bool,
    pub ejectable: bool,
    pub can_power_off: bool,
    /// "usb", "sdio", "ieee1394", or empty for a drive on an internal bus.
    pub bus: String,
    pub optical: bool,
    /// Revolutions per minute; 0 for a solid state drive, -1 for spinning at an unknown speed.
    pub rotation: i32,
}

impl Drive {
    /// Something a person plugs in and pulls out: Dolphin's and GNOME's test, more or less.
    pub fn is_removable(&self) -> bool {
        self.removable || self.media_removable || self.ejectable || self.optical || self.bus == "usb" || self.bus == "sdio"
    }
}

/// An unmounted drive the sidebar offers: one click mounts it (or asks for the passphrase
/// first, when `locked`).
#[derive(Clone, Debug, PartialEq)]
pub struct Volume {
    /// The block a click acts on: the filesystem to mount, or the container to unlock.
    pub object: String,
    /// Every name the device goes by, the preferred first; what the mount scan calls a device
    /// is one of these, which is how a mounted one is never listed twice.
    pub devices: Vec<String>,
    pub name: String,
    pub size: u64,
    pub fstype: String,
    /// An encrypted container that is locked: a click asks for its passphrase.
    pub locked: bool,
    pub removable: bool,
    pub kind: DriveKind,
    /// What "Hide" remembers it by, the first one being the one written: the filesystem UUID,
    /// else the partition UUID; for an unlocked container's contents, the container's too, so a
    /// drive hidden while locked stays hidden once unlocked.
    pub keys: Vec<String>,
}

/// The drives the sidebar lists as not mounted, in device order.
pub fn unmounted(blocks: &[Block], drives: &[Drive]) -> Vec<Volume> {
    let mut out: Vec<Volume> = blocks.iter().filter_map(|b| offered(b, blocks, drives)).collect();
    out.sort_by(|a, b| crate::model::natural_cmp(&a.devices[0], &b.devices[0]));
    out
}

/// `b` as the sidebar shows it, or `None` when it is not something to offer.
fn offered(b: &Block, blocks: &[Block], drives: &[Drive]) -> Option<Volume> {
    let base = b.device.rsplit('/').next().unwrap_or(&b.device);
    if ["loop", "zram", "ram"].iter().any(|p| base.starts_with(p)) || b.hint_ignore {
        return None;
    }
    let locked = match b.usage.as_str() {
        // A filesystem udisks can mount, and that is not mounted (those come from the mount scan).
        "filesystem" if b.fstype != "swap" => {
            if b.mount_points.as_ref()?.iter().any(|p| !p.as_os_str().is_empty()) {
                return None;
            }
            false
        }
        // A container: offered while locked. Unlocked, its cleartext device is offered instead.
        "crypto" => {
            if b.cleartext.as_deref()? != "/" {
                return None;
            }
            true
        }
        _ => return None,
    };
    // An unlocked container's contents are judged by the container: its partition, its drive,
    // its size.
    let backing = (b.crypto_backing != "/").then(|| blocks.iter().find(|o| o.object == b.crypto_backing)).flatten();
    let origin = backing.unwrap_or(b);
    if origin.partition.as_ref().is_some_and(|p| PLUMBING.contains(&p.kind.to_ascii_lowercase().as_str())) {
        return None;
    }
    let drive = drives.iter().find(|d| d.object == origin.drive);
    let removable = drive.is_some_and(Drive::is_removable);
    if !removable && origin.size < SMALL {
        return None;
    }
    let mut keys: Vec<String> = Vec::new();
    for k in [Some(&b.uuid), b.partition.as_ref().map(|p| &p.uuid), backing.map(|o| &o.uuid), backing.and_then(|o| o.partition.as_ref()).map(|p| &p.uuid)]
        .into_iter()
        .flatten()
    {
        if !k.is_empty() && !keys.contains(k) {
            keys.push(k.clone());
        }
    }
    let mut devices = vec![if b.preferred.is_empty() { b.device.clone() } else { b.preferred.clone() }];
    if !b.device.is_empty() && !devices.contains(&b.device) {
        devices.push(b.device.clone());
    }
    let label = if b.label.trim().is_empty() { b.hint_name.trim() } else { b.label.trim() };
    Some(Volume {
        object: b.object.clone(),
        devices,
        name: volume_name(label, origin.size),
        size: origin.size,
        fstype: b.fstype.clone(),
        locked,
        removable,
        kind: if locked || backing.is_some() { DriveKind::Encrypted } else { kind(drive, &origin.device) },
        keys,
    })
}

/// The label, or "512 GB Volume" when there is none.
pub fn volume_name(label: &str, size: u64) -> String {
    if label.is_empty() {
        format!("{} Volume", size_text(size))
    } else {
        label.to_string()
    }
}

/// A size as a drive is spoken of: whole numbers from 10 up, one decimal under that, and the
/// short unit names ("512 GB", "1.8 TB", "7.5 GB"). Counted in powers of 1024, which is how the
/// partition tools sized it, so a partition made as 512 GiB reads 512 rather than 550.
pub fn size_text(bytes: u64) -> String {
    const UNITS: [&str; 6] = ["B", "KB", "MB", "GB", "TB", "PB"];
    let mut v = bytes as f64;
    let mut unit = 0;
    while v >= 1024.0 && unit < UNITS.len() - 1 {
        v /= 1024.0;
        unit += 1;
    }
    if unit == 0 || v >= 10.0 || v.fract() < 0.05 {
        format!("{v:.0} {}", UNITS[unit])
    } else {
        format!("{v:.1} {}", UNITS[unit])
    }
}

/// The icon to draw, from what udisks says of the drive.
fn kind(drive: Option<&Drive>, device: &str) -> DriveKind {
    let Some(d) = drive else { return DriveKind::Unknown };
    if d.optical {
        DriveKind::Optical
    } else if d.is_removable() && device.rsplit('/').next().unwrap_or(device).starts_with("mmcblk") {
        DriveKind::Card
    } else if d.is_removable() {
        DriveKind::Usb
    } else if device.rsplit('/').next().unwrap_or(device).starts_with("nvme") {
        DriveKind::Nvme
    } else if d.rotation == 0 {
        DriveKind::Ssd
    } else {
        DriveKind::Hdd
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    const DATA: &str = "ebd0a0a2-b9e5-4433-87c0-68b6b72699c7";
    const EFI: &str = "c12a7328-f81f-11d2-ba4b-00a0c93ec93b";
    const GIB: u64 = 1024 * 1024 * 1024;

    /// A partition: its kernel name, drive, size, usage, type, label, partition type, mountpoint.
    #[allow(clippy::too_many_arguments)]
    fn part(name: &str, drive: &str, size: u64, usage: &str, fstype: &str, label: &str, kind: &str, mounted: Option<&str>) -> Block {
        Block {
            object: format!("/org/freedesktop/UDisks2/block_devices/{name}"),
            device: format!("/dev/{name}"),
            preferred: format!("/dev/{name}"),
            size,
            usage: usage.into(),
            fstype: fstype.into(),
            label: label.into(),
            uuid: format!("uuid-{name}"),
            drive: format!("/org/freedesktop/UDisks2/drives/{drive}"),
            crypto_backing: "/".into(),
            mount_points: (usage == "filesystem").then(|| mounted.map(PathBuf::from).into_iter().collect()),
            partition: Some(Partition { kind: kind.into(), uuid: format!("part-{name}") }),
            ..Default::default()
        }
    }

    fn drive(name: &str, removable: bool, bus: &str) -> Drive {
        Drive { object: format!("/org/freedesktop/UDisks2/drives/{name}"), removable, bus: bus.into(), ..Default::default() }
    }

    /// This machine as udisks describes it (lsblk and `udisksctl info`, 2026-12-06), plus a USB
    /// stick with a small EFI partition and a big data one, and a locked LUKS partition on it.
    pub(crate) fn machine() -> (Vec<Block>, Vec<Drive>) {
        let mut blocks = vec![
            part("sda1", "MX500", 466 * GIB, "filesystem", "exfat", "MX500-SATA", DATA, Some("/mnt/sda")),
            part("nvme2n1p1", "T700", 1800 * GIB, "filesystem", "ntfs", "Crucial-T700-G5-4TB", DATA, Some("/mnt/data1")),
            part("nvme2n1p2", "T700", 1800 * GIB, "filesystem", "ext4", "Cru-T700-G5-Arch", "0fc63daf-8483-4772-8e79-3d69d8477de4", Some("/mnt/data3")),
            part("nvme1n1p1", "EVO970", 465 * GIB, "filesystem", "ntfs", "Samsung-EVO970-G3-Ventoy", DATA, Some("/mnt/ventoy")),
            // Ventoy's own boot partition: plain data type, 32 MB.
            Block { hint_ignore: true, ..part("nvme1n1p2", "EVO970", 32 * 1024 * 1024, "filesystem", "vfat", "VTOYEFI", DATA, None) },
            part("nvme0n1p1", "CT4000", 2 * GIB, "filesystem", "vfat", "", EFI, Some("/boot")),
            part("nvme0n1p2", "CT4000", 60 * GIB, "other", "swap", "", "0657fd6d-a4ab-43c4-84e5-0933c84b4f4f", None),
            part("nvme0n1p3", "CT4000", 971 * GIB, "filesystem", "btrfs", "", "4f68bce3-e8cd-4db1-96e7-fbcaf984b709", Some("/")),
            part("nvme0n1p4", "CT4000", 2100 * GIB, "filesystem", "ntfs", "Samsung-9100Pro-G5-2TB", DATA, Some("/mnt/data2")),
            part("nvme0n1p5", "CT4000", 512 * GIB, "filesystem", "ntfs", "Win11 Performance", DATA, None),
            part("nvme0n1p8", "CT4000", 200 * 1024 * 1024, "filesystem", "vfat", "Perfor_Boot", EFI, None),
            Block { device: "/dev/zram0".into(), usage: "other".into(), fstype: "swap".into(), size: 62 * GIB, drive: "/".into(), crypto_backing: "/".into(), ..Default::default() },
            Block { device: "/dev/loop0".into(), usage: "filesystem".into(), fstype: "squashfs".into(), size: 2 * GIB, drive: "/".into(), crypto_backing: "/".into(), mount_points: Some(vec![]), ..Default::default() },
            // The stick: an EFI partition, a small FAT one, and a locked LUKS container.
            part("sdb1", "Stick", 100 * 1024 * 1024, "filesystem", "vfat", "STICK-EFI", EFI, None),
            part("sdb2", "Stick", 300 * 1024 * 1024, "filesystem", "vfat", "", DATA, None),
            Block { cleartext: Some("/".into()), mount_points: None, ..part("sdb3", "Stick", 28 * GIB, "crypto", "crypto_LUKS", "", "0fc63daf-8483-4772-8e79-3d69d8477de4", None) },
        ];
        // Whole disks: a partition table, no usage.
        blocks.push(Block { partition: None, mount_points: None, ..part("nvme0n1", "CT4000", 3600 * GIB, "", "", "", "", None) });
        let drives = vec![
            drive("MX500", false, ""),
            drive("T700", false, ""),
            drive("EVO970", false, ""),
            drive("CT4000", false, ""),
            Drive { can_power_off: true, ..drive("Stick", true, "usb") },
        ];
        (blocks, drives)
    }

    fn names(v: &[Volume]) -> Vec<&str> {
        v.iter().map(|v| v.name.as_str()).collect()
    }

    #[test]
    fn this_machine_offers_only_the_windows_partition_and_the_stick() {
        let (blocks, drives) = machine();
        let v = unmounted(&blocks, &drives);
        // Win11 Performance; the stick's small FAT partition (removable, so small is fine) and
        // its LUKS container. Not: anything mounted, the EFI partitions (Perfor_Boot is typed as
        // one), VTOYEFI (ignored by udisks, and under 1 GB on an internal drive), swap, zram,
        // loop, the whole disk.
        assert_eq!(names(&v), ["Win11 Performance", "300 MB Volume", "28 GB Volume"]);
        assert_eq!(v[0].devices, ["/dev/nvme0n1p5"]);
        assert_eq!(v[0].kind, DriveKind::Nvme);
        assert!(!v[0].removable && !v[0].locked);
        assert_eq!(v[0].keys, ["uuid-nvme0n1p5", "part-nvme0n1p5"]);
        assert!(v[1].removable && v[1].kind == DriveKind::Usb);
        assert!(v[2].locked && v[2].kind == DriveKind::Encrypted);
    }

    #[test]
    fn a_small_internal_partition_is_left_out_even_without_the_ignore_hint() {
        let (mut blocks, drives) = machine();
        blocks.iter_mut().for_each(|b| b.hint_ignore = false);
        assert!(!unmounted(&blocks, &drives).iter().any(|v| v.name == "VTOYEFI"));
    }

    #[test]
    fn microsoft_reserved_recovery_bios_boot_and_mbr_efi_are_left_out() {
        let (_, drives) = machine();
        let big = 4 * GIB;
        let blocks = vec![
            part("nvme0n1p6", "CT4000", big, "filesystem", "ntfs", "Recovery", "de94bba4-06d1-4d40-a16a-bfd50179d6ac", None),
            part("nvme0n1p7", "CT4000", big, "filesystem", "vfat", "MSR", "E3C9E316-0B5C-4DB8-817D-F92DF00215AE", None),
            part("nvme0n1p9", "CT4000", big, "filesystem", "vfat", "grub", "21686148-6449-6e6f-744e-656564454649", None),
            part("sdc1", "CT4000", big, "filesystem", "vfat", "OLD-EFI", "0xef", None),
            part("sdc2", "CT4000", big, "filesystem", "ntfs", "WinRE", "0x27", None),
            part("sdc3", "CT4000", big, "filesystem", "ntfs", "Games", "0x07", None),
        ];
        assert_eq!(names(&unmounted(&blocks, &drives)), ["Games"]);
    }

    #[test]
    fn an_unlocked_container_gives_way_to_its_contents() {
        let (mut blocks, drives) = machine();
        let luks = blocks.iter_mut().find(|b| b.device == "/dev/sdb3").unwrap();
        luks.cleartext = Some("/org/freedesktop/UDisks2/block_devices/dm_2d0".into());
        let backing = luks.object.clone();
        blocks.push(Block {
            object: "/org/freedesktop/UDisks2/block_devices/dm_2d0".into(),
            device: "/dev/dm-0".into(),
            preferred: "/dev/mapper/luks-1234".into(),
            size: 28 * GIB - 16 * 1024 * 1024,
            usage: "filesystem".into(),
            fstype: "ext4".into(),
            label: "Secret".into(),
            uuid: "fs-inside".into(),
            drive: "/".into(),
            crypto_backing: backing,
            mount_points: Some(vec![]),
            ..Default::default()
        });
        let v = unmounted(&blocks, &drives);
        // In device order: /dev/mapper comes before /dev/nvme and /dev/sdb.
        assert_eq!(names(&v), ["Secret", "Win11 Performance", "300 MB Volume"]);
        let inside = v.iter().find(|v| v.name == "Secret").unwrap();
        assert!(!inside.locked);
        assert_eq!(inside.devices, ["/dev/mapper/luks-1234", "/dev/dm-0"]);
        // Judged by the container: on the stick, so removable, with the encrypted drive's icon.
        assert!(inside.removable && inside.kind == DriveKind::Encrypted);
        assert_eq!(inside.size, 28 * GIB);
        // Hidden while locked stays hidden unlocked: the container's UUID is among its keys.
        assert!(inside.keys.contains(&"uuid-sdb3".to_string()));
        assert!(!v.iter().any(|v| v.locked), "the container itself is no longer offered");
    }

    #[test]
    fn mounting_takes_a_drive_out_and_plugging_in_puts_one_in() {
        let (mut blocks, drives) = machine();
        let before = unmounted(&blocks, &drives).len();
        blocks.iter_mut().find(|b| b.device == "/dev/nvme0n1p5").unwrap().mount_points = Some(vec![PathBuf::from("/run/media/w/Win11 Performance")]);
        assert_eq!(unmounted(&blocks, &drives).len(), before - 1);
        blocks.retain(|b| !b.device.starts_with("/dev/sdb"));
        assert!(unmounted(&blocks, &drives).is_empty());
    }

    #[test]
    fn names_and_sizes() {
        assert_eq!(volume_name("", 512 * GIB), "512 GB Volume");
        assert_eq!(volume_name("Win11 Performance", 512 * GIB), "Win11 Performance");
        assert_eq!(size_text(1800 * GIB), "1.8 TB");
        assert_eq!(size_text(7 * GIB + GIB / 2), "7.5 GB");
        assert_eq!(size_text(2 * GIB), "2 GB");
        assert_eq!(size_text(300 * 1024 * 1024), "300 MB");
        assert_eq!(size_text(512), "512 B");
        // A 32 GB stick as sold holds a little under 30 GiB.
        assert_eq!(size_text(31_000_000_000), "29 GB");
    }
}
