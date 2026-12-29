//! Mounted filesystems: /proc/self/mountinfo + statvfs. Used by the status bar (used/total/%)
//! and by the sidebar's Mounted disks section, which also lists the drives that are not mounted
//! (from udisks, `mounting::udisks`) and runs the actions on them (`mounting::Jobs`).

use crate::mounting::{self, udisks, Volume};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::Duration;

const REFRESH: Duration = Duration::from_secs(5);

/// What the underlying hardware is, for icon selection.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DriveKind {
    Nvme,
    Ssd,
    Hdd,
    Usb,
    Optical,
    /// A disk image mounted as a drive (`mounting::images`).
    Image,
    /// On an encrypted container (LUKS and its kind), locked or open, whatever it lies on.
    Encrypted,
    /// A memory card in a card slot. One in a USB reader is a USB drive to the system.
    Card,
    Unknown,
}

impl DriveKind {
    /// Icon candidates, most specific first. Breeze ships none of the specific ones today, so
    /// these fall through to drive-harddisk, but dropping a custom `drive-harddisk-nvme.svg`
    /// into your icon theme later lights it up with no code change.
    pub fn icon_names(self) -> &'static [&'static str] {
        match self {
            DriveKind::Nvme => &[
                "drive-harddisk-nvme",
                "drive-harddisk-solidstate",
                "drive-harddisk",
            ],
            DriveKind::Ssd => &["drive-harddisk-solidstate", "drive-harddisk"],
            DriveKind::Hdd => &["drive-harddisk"],
            DriveKind::Usb => &[
                "drive-removable-media-usb",
                "drive-removable-media",
                "drive-harddisk",
            ],
            DriveKind::Optical => &["drive-optical", "drive-harddisk"],
            // `drive-image` is Vanta's own name; there is no freedesktop one.
            DriveKind::Image => &["drive-image", "media-optical", "drive-optical", "drive-harddisk"],
            DriveKind::Encrypted => &["drive-harddisk-encrypted", "drive-harddisk"],
            DriveKind::Card => &["media-flash-sd-mmc", "media-flash", "drive-removable-media", "drive-harddisk"],
            DriveKind::Unknown => &["drive-harddisk"],
        }
    }
}

#[derive(Clone, PartialEq)]
pub struct Mount {
    pub mountpoint: PathBuf,
    pub device: String,
    #[allow(dead_code)]
    pub fstype: String,
    pub label: Option<String>,
    pub used: u64,
    pub total: u64,
    pub kind: DriveKind,
    /// Filesystem UUID, the stable key for the per-drive icon override and for hiding it.
    /// Mountpoints and device names both move; UUIDs do not.
    pub uuid: Option<String>,
    /// The partition's UUID, which "Hide" uses for a filesystem without a UUID of its own.
    pub partuuid: Option<String>,
    /// Safe to offer an eject button. Deliberately STRICTER than `DriveKind::Usb`: that one
    /// is an OR of "under a USB controller" and the sysfs removable flag, so an internal
    /// card reader could trip it. This requires all three of: the device sits under a USB
    /// controller, sysfs reports it hot-pluggable, AND its mountpoint is not in /etc/fstab.
    /// A drive somebody wrote into fstab is part of the machine, whatever bus it is on.
    /// A bootable USB stick left in a port is exactly that case, and must never get the button.
    pub ejectable: bool,
    /// Offered "Unmount": not in /etc/fstab (a drive somebody wrote there is part of the
    /// machine, mounted at boot, and stays as it is) and not a system path. Whether udisks can
    /// actually unmount it is asked as the menu is drawn (`Drives::known`).
    pub unmountable: bool,
    /// The root filesystem, /home, /usr, /var and their kind: never unmounted, never hidden.
    pub system: bool,
}

impl Mount {
    pub fn percent_used(&self) -> f32 {
        if self.total == 0 {
            0.0
        } else {
            self.used as f32 / self.total as f32 * 100.0
        }
    }

    /// Display name, Dolphin-style: filesystem label when set, otherwise "X GiB Drive (dev)".
    /// What "Hide" remembers it by: the filesystem's UUID, else the partition's.
    pub fn keys(&self) -> Vec<String> {
        self.uuid.iter().chain(self.partuuid.iter()).cloned().collect()
    }

    pub fn display_name(&self) -> String {
        if let Some(l) = &self.label {
            l.clone()
        } else {
            let dev = self.device.rsplit('/').next().unwrap_or(&self.device);
            format!("{} Drive ({})", crate::model::human_size(self.total), dev)
        }
    }
}

/// Refreshes mount info on a background thread: statvfs can block (network/spun-down disks)
/// and must not sit in the input path. The drives that are not mounted come from udisks on
/// threads of their own (`udisks::watch`), and mounting and unmounting run on another.
pub struct Drives {
    mounts: Vec<Mount>,
    rx: Receiver<Vec<Mount>>,
    /// Asks the scan thread to look again now rather than at its next turn: after a mount or an
    /// unmount, so the sidebar shows it at once.
    rescan: Sender<()>,
    /// What udisks said last.
    udisks: udisks::Snapshot,
    udisks_rx: Receiver<udisks::Snapshot>,
    jobs: mounting::Jobs,
}

impl Drives {
    pub fn new() -> Self {
        let (tx, rx) = channel();
        let (rescan, wake) = channel::<()>();
        std::thread::Builder::new()
            .name("vx-drives".into())
            .spawn(move || loop {
                if tx.send(scan()).is_err() {
                    return;
                }
                match wake.recv_timeout(REFRESH) {
                    // Several pokes in a row are one look.
                    Ok(()) => while wake.try_recv().is_ok() {},
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
                }
            })
            .expect("spawn drives thread");
        let (utx, udisks_rx) = channel();
        udisks::watch(utx);
        Self {
            mounts: Vec::new(),
            rx,
            rescan,
            udisks: udisks::Snapshot::default(),
            udisks_rx,
            jobs: mounting::Jobs::default(),
        }
    }

    /// Non-blocking drain.
    /// Returns true when the mount list or the unmounted drives changed, so the caller knows to
    /// redraw.
    ///
    /// It used to return nothing, and the caller therefore never marked the frame dirty: a
    /// USB stick appearing or being unmounted did not show up until some unrelated input
    /// event happened to force a paint. That is the Wayland on-demand-render trap, work
    /// finishing off the UI thread has to ASK for the frame that shows it.
    ///
    /// Compares before storing rather than assuming a message means a change: the scan runs
    /// every couple of seconds and almost always reports exactly what is already on screen.
    /// Treating each poll as a change would repaint the window twice a second forever. (The
    /// udisks thread compares too, before it sends.)
    pub fn poll(&mut self) -> bool {
        let mut changed = false;
        while let Ok(v) = self.rx.try_recv() {
            if v != self.mounts {
                self.mounts = v;
                changed = true;
            }
        }
        while let Ok(u) = self.udisks_rx.try_recv() {
            if u != self.udisks {
                self.udisks = u;
                changed = true;
            }
        }
        changed
    }

    /// Looks at the mounts again now.
    pub fn rescan(&self) {
        let _ = self.rescan.send(());
    }

    /// The drives that are not mounted, as udisks lists them, less any the mount scan already
    /// shows (the two learn of a mount at different moments, and a drive is never listed twice).
    pub fn volumes(&self) -> impl Iterator<Item = &Volume> {
        self.udisks.volumes.iter().filter(|v| !self.mounts.iter().any(|m| v.devices.contains(&m.device)))
    }

    /// Whether udisks is there to mount anything.
    pub fn service(&self) -> bool {
        self.udisks.service
    }

    /// What udisks knows of a mounted device, to unmount or eject it; `None` when udisks does
    /// not manage it.
    pub fn known(&self, device: &str) -> Option<&udisks::Known> {
        self.udisks.known.get(device)
    }

    /// Starts a mount, unlock or unmount, unless one is running. Returns whether it started.
    pub fn start(&mut self, job: mounting::Job) -> bool {
        self.jobs.start(job)
    }

    /// What the running action is on: a volume's udisks object, or a mounted device.
    pub fn busy(&self) -> Option<&str> {
        self.jobs.busy()
    }

    /// The action that just ended, if one did. A mount or an unmount is looked at again at once.
    pub fn take_done(&mut self) -> Option<mounting::Done> {
        let done = self.jobs.poll()?;
        self.rescan();
        Some(done)
    }

    /// The mount containing `path` (longest mountpoint prefix wins).
    pub fn mount_for(&self, path: &Path) -> Option<&Mount> {
        self.mounts
            .iter()
            .filter(|m| path.starts_with(&m.mountpoint))
            .max_by_key(|m| m.mountpoint.as_os_str().len())
    }

    #[allow(dead_code)]
    pub fn mounts(&self) -> &[Mount] {
        &self.mounts
    }
}

fn scan() -> Vec<Mount> {
    let labels = read_by_id("/dev/disk/by-label");
    let uuids = read_by_id("/dev/disk/by-uuid");
    let partuuids = read_by_id("/dev/disk/by-partuuid");
    let Ok(info) = std::fs::read_to_string("/proc/self/mountinfo") else {
        return Vec::new();
    };
    let fstab_mountpoints = fstab_mountpoints();
    let mut mounts: Vec<Mount> = Vec::new();
    for line in info.lines() {
        // mountinfo: ... mountpoint ... - fstype source superopts
        let mut halves = line.splitn(2, " - ");
        let left = halves.next().unwrap_or("");
        let right = halves.next().unwrap_or("");
        let mountpoint = match left.split(' ').nth(4) {
            Some(m) => PathBuf::from(unescape(m)),
            None => continue,
        };
        let mut rparts = right.split(' ');
        let fstype = rparts.next().unwrap_or("").to_string();
        let device = rparts.next().unwrap_or("").to_string();

        // Real block devices only; FUSE and network mounts are the sidebar's Remote section.
        if !device.starts_with("/dev/") {
            continue;
        }
        if mountpoint.starts_with("/boot") || fstype == "squashfs" {
            continue;
        }
        // btrfs subvolume mounts of the same device: keep the shortest mountpoint only.
        if mounts
            .iter()
            .any(|m| m.device == device && mountpoint.starts_with(&m.mountpoint))
        {
            continue;
        }

        let Some((used, total)) = statvfs(&mountpoint) else {
            continue;
        };
        let label = labels
            .iter()
            .find(|(dev, _)| *dev == device)
            .map(|(_, l)| l.clone());
        let uuid = uuids
            .iter()
            .find(|(dev, _)| *dev == device)
            .map(|(_, u)| u.clone());
        let partuuid = partuuids
            .iter()
            .find(|(dev, _)| *dev == device)
            .map(|(_, u)| u.clone());
        let kind = drive_kind(&device);
        // One without a name of its own goes by its file's.
        let label = label.or_else(|| image_name(&device));
        let in_fstab = fstab_mountpoints.contains(&mountpoint);
        let ejectable = is_ejectable(&device) && !in_fstab;
        let system = is_system_path(&mountpoint);
        mounts.push(Mount {
            unmountable: !in_fstab && !system,
            system,
            mountpoint,
            device,
            fstype,
            label,
            used,
            total,
            kind,
            uuid,
            partuuid,
            ejectable,
        });
    }
    mounts.sort_by(|a, b| a.mountpoint.cmp(&b.mountpoint));
    mounts
}

/// Where the system itself lives: never offered Unmount or Hide, whatever fstab says.
fn is_system_path(mountpoint: &Path) -> bool {
    const SYSTEM: &[&str] = &["/home", "/usr", "/var", "/boot", "/efi", "/opt", "/srv", "/nix", "/root", "/tmp", "/.snapshots", "/gnu"];
    mountpoint == Path::new("/") || SYSTEM.iter().any(|s| mountpoint.starts_with(s))
}

/// Mountpoints declared in /etc/fstab. Matching on the mountpoint rather than parsing
/// UUID=/LABEL=/device spellings keeps this robust to however the entry was written.
fn fstab_mountpoints() -> Vec<PathBuf> {
    std::fs::read_to_string("/etc/fstab")
        .map(|t| {
            t.lines()
                .map(str::trim)
                .filter(|l| !l.is_empty() && !l.starts_with('#'))
                .filter_map(|l| l.split_whitespace().nth(1).map(PathBuf::from))
                .collect()
        })
        .unwrap_or_default()
}

/// Partition -> parent disk name: nvme0n1p3 -> nvme0n1, sdb1 -> sdb.
fn parent_disk(device: &str) -> String {
    let dev = device.rsplit('/').next().unwrap_or(device);
    if dev.starts_with("nvme") {
        dev.rsplit_once('p')
            .map(|(d, _)| d.to_string())
            .unwrap_or_else(|| dev.to_string())
    } else {
        dev.trim_end_matches(|c: char| c.is_ascii_digit()).to_string()
    }
}

/// Bus and hotplug half of the eject test; the fstab half is applied by the caller.
fn is_ejectable(device: &str) -> bool {
    let base = Path::new("/sys/block").join(parent_disk(device));
    let under_usb = std::fs::canonicalize(base.join("device"))
        .map(|p| p.to_string_lossy().contains("/usb"))
        .unwrap_or(false);
    // udev exposes hotplug as a device attribute rather than a sysfs file; the "removable"
    // flag is the closest thing sysfs itself offers, and for USB sticks the two agree.
    let hotplug = std::fs::read_to_string(base.join("removable"))
        .ok()
        .and_then(|t| t.trim().parse::<u32>().ok())
        == Some(1);
    under_usb && hotplug
}

fn statvfs(path: &Path) -> Option<(u64, u64)> {
    let st = rustix::fs::statvfs(path).ok()?;
    let total = st.f_blocks * st.f_frsize;
    let free = st.f_bfree * st.f_frsize;
    Some((total.saturating_sub(free), total))
}

/// The file a loop device shows, without its folder and ending: /dev/loop0p1 -> "raspios".
fn image_name(device: &str) -> Option<String> {
    let number = device.strip_prefix("/dev/loop")?.split('p').next()?;
    let file = std::fs::read_to_string(format!("/sys/block/loop{number}/loop/backing_file")).ok()?;
    Path::new(file.trim_end_matches('\n')).file_stem().map(|n| n.to_string_lossy().into_owned())
}

/// Whether the mapped device `dm` (`dm-0`) under `sys` (`/sys/block`) is an open encrypted
/// container, or lies on one (LVM on LUKS): device-mapper names those `CRYPT-...`.
fn on_encrypted(sys: &Path, dm: &str, depth: u8) -> bool {
    let base = sys.join(dm);
    if std::fs::read_to_string(base.join("dm/uuid")).is_ok_and(|u| u.starts_with("CRYPT-")) {
        return true;
    }
    depth > 0 && std::fs::read_dir(base.join("slaves")).is_ok_and(|d| d.flatten().any(|e| on_encrypted(sys, &e.file_name().to_string_lossy(), depth - 1)))
}

/// Classify a partition device by walking sysfs to its parent disk.
fn drive_kind(device: &str) -> DriveKind {
    let dev = device.rsplit('/').next().unwrap_or(device);
    if dev.starts_with("loop") {
        return DriveKind::Image;
    }
    // /dev/mapper/luks-... is a link to /dev/dm-0.
    let real = std::fs::canonicalize(device).ok();
    let mapped = real.as_deref().and_then(Path::file_name).map(|n| n.to_string_lossy()).filter(|n| n.starts_with("dm-"));
    if mapped.is_some_and(|dm| on_encrypted(Path::new("/sys/block"), &dm, 4)) {
        return DriveKind::Encrypted;
    }
    // Partition -> parent disk: nvme0n1p3 -> nvme0n1, sda2 -> sda.
    let disk = if dev.starts_with("nvme") || dev.starts_with("mmcblk") {
        dev.rsplit_once('p')
            .map(|(d, _)| d.to_string())
            .unwrap_or_else(|| dev.to_string())
    } else {
        dev.trim_end_matches(|c: char| c.is_ascii_digit())
            .to_string()
    };
    let base = Path::new("/sys/block").join(&disk);
    if !base.exists() {
        return DriveKind::Unknown;
    }
    let read_flag = |name: &str| -> Option<u32> {
        std::fs::read_to_string(base.join(name))
            .ok()?
            .trim()
            .parse()
            .ok()
    };
    // A card in a slot; the memory soldered into a small computer says MMC and is a drive.
    if disk.starts_with("mmcblk") && std::fs::read_to_string(base.join("device/type")).is_ok_and(|t| t.trim().starts_with("SD")) {
        return DriveKind::Card;
    }
    // USB wins over the rotational flag: a USB SSD is still a removable stick to the user.
    let is_usb = std::fs::canonicalize(base.join("device"))
        .map(|p| p.to_string_lossy().contains("/usb"))
        .unwrap_or(false);
    if is_usb || read_flag("removable") == Some(1) {
        return DriveKind::Usb;
    }
    if disk.starts_with("sr") {
        return DriveKind::Optical;
    }
    if disk.starts_with("nvme") {
        return DriveKind::Nvme;
    }
    match read_flag("queue/rotational") {
        Some(0) => DriveKind::Ssd,
        Some(1) => DriveKind::Hdd,
        _ => DriveKind::Unknown,
    }
}

/// Whether the drive `path` is on does several things at once as easily as one: a solid-state
/// drive inside the computer, or memory. Not a disk that turns, a stick or card, or the network.
pub fn takes_several(path: &Path) -> bool {
    let Some(at) = path.ancestors().find_map(|a| std::fs::canonicalize(a).ok()) else { return false };
    let table = std::fs::read_to_string("/proc/self/mountinfo").unwrap_or_default();
    // The mount lowest down holds the path; of two on one folder, the later covers the other.
    let mut held: Option<(PathBuf, &str, &str)> = None;
    for line in table.lines() {
        let Some((left, right)) = line.split_once(" - ") else { continue };
        let mut right = right.split(' ');
        let (Some(point), Some(fs), Some(device)) = (left.split(' ').nth(4), right.next(), right.next()) else { continue };
        let point = PathBuf::from(unescape(point));
        if at.starts_with(&point) && held.as_ref().is_none_or(|(p, ..)| point.starts_with(p)) {
            held = Some((point, fs, device));
        }
    }
    let Some((_, fs, device)) = held else { return false };
    if fs == "tmpfs" {
        return true;
    }
    // The device itself, also behind a name in /dev/mapper; a partition asks its disk.
    let Some(sys) = std::fs::canonicalize(unescape(device)).ok().and_then(|d| std::fs::canonicalize(Path::new("/sys/class/block").join(d.file_name()?)).ok()) else { return false };
    let disk = if sys.join("partition").exists() { sys.parent().unwrap_or(&sys) } else { &sys };
    let place = sys.to_string_lossy();
    !place.contains("/usb") && !place.contains("/mmc") && std::fs::read_to_string(disk.join("queue/rotational")).is_ok_and(|r| r.trim() == "0")
}

/// /dev/disk/by-{label,uuid}/<NAME> -> /dev/nvme0n1p3 map.
fn read_by_id(dir: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(dir) else {
        return out;
    };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().replace("\\x20", " ");
        if let Ok(target) = std::fs::canonicalize(e.path()) {
            out.push((target.to_string_lossy().into_owned(), name));
        }
    }
    out
}

/// mountinfo escapes space/tab/newline/backslash as octal.
fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            let oct: String = chars.by_ref().take(3).collect();
            if let Ok(v) = u8::from_str_radix(&oct, 8) {
                out.push(v as char);
                continue;
            }
            out.push(c);
            out.push_str(&oct);
        } else {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mapped_drive_on_an_encrypted_one_is_known() {
        let sys = std::env::temp_dir().join(format!("vx-dm-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&sys);
        for (dm, uuid) in [("dm-0", "CRYPT-LUKS2-abc-root"), ("dm-1", "LVM-xyz"), ("dm-2", "LVM-other")] {
            std::fs::create_dir_all(sys.join(dm).join("dm")).unwrap();
            std::fs::create_dir_all(sys.join(dm).join("slaves")).unwrap();
            std::fs::write(sys.join(dm).join("dm/uuid"), uuid).unwrap();
        }
        std::fs::create_dir_all(sys.join("dm-1/slaves/dm-0")).unwrap();
        assert!(on_encrypted(&sys, "dm-0", 4));
        assert!(on_encrypted(&sys, "dm-1", 4), "a volume on an encrypted one");
        assert!(!on_encrypted(&sys, "dm-2", 4));
        assert!(!on_encrypted(&sys, "sda", 4));
        std::fs::remove_dir_all(&sys).unwrap();
    }

    /// Memory takes several files at a time; what is no drive at all, and a folder not there yet
    /// on it, are asked about without a panic.
    #[test]
    fn memory_takes_several_at_a_time() {
        assert!(takes_several(Path::new("/dev/shm")));
        assert!(takes_several(Path::new("/dev/shm/not-there/yet")));
        assert!(!takes_several(Path::new("/proc")));
    }
}
