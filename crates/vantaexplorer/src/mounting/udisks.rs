//! udisks2 over the system bus: what it knows of the machine's drives, kept up to date as they
//! come and go, and the actions on them (mount, unlock, unmount, lock, power off).
//!
//! Watching: one thread blocks on the signals udisks sends under its object path
//! (InterfacesAdded and InterfacesRemoved from its ObjectManager as devices appear and go, and
//! PropertiesChanged as they are mounted, unlocked or relabeled) and pokes a second thread, which
//! waits for the burst to settle (plugging in a stick sends dozens) and then reads the whole tree
//! again with one GetManagedObjects. Reading everything rather than patching the last state with
//! each signal is what keeps it right however the signals arrive, and the tree is small. It is
//! also read every half minute in case a signal was missed, and only a change is passed on.
//!
//! Actions block, and run on a thread of their own (`super::Jobs`). Each has its own connection
//! with a long timeout: polkit may be waiting for a person to type a password.

use super::volumes::{Block, Drive, Partition, Volume};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{channel, Sender};
use std::sync::Mutex;
use std::time::Duration;
use zbus::blocking::{Connection, Proxy};
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

pub(super) const UDISKS: &str = "org.freedesktop.UDisks2";
pub(super) const ROOT: &str = "/org/freedesktop/UDisks2";
pub(super) const BLOCK: &str = "org.freedesktop.UDisks2.Block";
pub(super) const FILESYSTEM: &str = "org.freedesktop.UDisks2.Filesystem";
const ENCRYPTED: &str = "org.freedesktop.UDisks2.Encrypted";
pub(super) const PARTITION: &str = "org.freedesktop.UDisks2.Partition";
const DRIVE: &str = "org.freedesktop.UDisks2.Drive";

/// Reading the tree: udisks answers at once or not at all.
pub(super) const TIMEOUT: Duration = Duration::from_secs(5);
/// An action: long enough for the password prompt polkit shows for an internal drive, and for
/// udisks to flush a slow stick before it lets go of it.
pub(super) const ACTION_TIMEOUT: Duration = Duration::from_secs(10 * 60);
/// How long a burst of signals is let settle before the tree is read again.
const SETTLE: Duration = Duration::from_millis(250);
/// Read again this often even without a signal, in case one was missed.
const AGAIN: Duration = Duration::from_secs(30);

pub(super) type Props = HashMap<String, OwnedValue>;
pub(super) type Objects = HashMap<OwnedObjectPath, HashMap<String, Props>>;

/// A mounted device as udisks knows it, for unmounting and ejecting what the mount scan lists.
#[derive(Clone, Debug, PartialEq)]
pub struct Known {
    /// The block to unmount.
    pub object: String,
    /// Its drive, to power off (`/` for none); for an unlocked container's contents, the
    /// container's drive.
    pub drive: String,
    /// The container to lock after unmounting its contents, `/` for none.
    pub backing: String,
    pub can_power_off: bool,
    pub ejectable: bool,
}

/// One reading of the tree, as the sidebar wants it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    /// udisks answered. Without it there is nothing to mount and nothing to say.
    pub service: bool,
    /// What is not mounted and worth offering (`volumes::unmounted`).
    pub volumes: Vec<Volume>,
    /// Every block by each name it goes by (`/dev/sdb1`, `/dev/mapper/luks-...`).
    pub known: HashMap<String, Known>,
}

/// Starts watching; every reading that differs from the last is sent on `tx`. The threads end
/// when the receiver is dropped.
pub fn watch(tx: Sender<Snapshot>) {
    let (poke, poked) = channel::<()>();
    let reader = std::thread::Builder::new().name("vx-udisks".into()).spawn(move || {
        let mut last: Option<Snapshot> = None;
        loop {
            let now = read();
            if last.as_ref() != Some(&now) {
                if tx.send(now.clone()).is_err() {
                    return;
                }
                last = Some(now);
            }
            // Wait for a signal (or the half minute), then for the burst it started to end.
            match poked.recv_timeout(AGAIN) {
                Ok(()) => while poked.recv_timeout(SETTLE).is_ok() {},
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
            }
        }
    });
    if reader.is_err() {
        log::warn!("udisks: could not start the reader thread");
        return;
    }
    let _ = std::thread::Builder::new().name("vx-udisks-signals".into()).spawn(move || loop {
        if let Some(conn) = system(TIMEOUT) {
            let rule = zbus::MatchRule::builder()
                .msg_type(zbus::message::Type::Signal)
                .path_namespace(ROOT)
                .map(|b| b.build());
            if let Ok(messages) = rule.and_then(|r| zbus::blocking::MessageIterator::for_match_rule(r, &conn, Some(256))) {
                // Poked once now too: udisks may have started (or restarted) since the last read.
                if poke.send(()).is_err() {
                    return;
                }
                for m in messages {
                    if m.is_err() {
                        break;
                    }
                    if poke.send(()).is_err() {
                        return;
                    }
                }
            }
        }
        // No bus, or the connection broke: try again in a while.
        std::thread::sleep(Duration::from_secs(5));
    });
}

/// A connection of its own to the system bus. Each action gets a fresh one, so a slow polkit
/// prompt holds up nothing else.
pub(super) fn system(timeout: Duration) -> Option<Connection> {
    zbus::blocking::connection::Builder::system().ok()?.method_timeout(timeout).build().ok()
}

pub(super) fn proxy<'a>(conn: &Connection, object: &str, iface: &'a str) -> Result<Proxy<'a>, Failure> {
    Proxy::new(conn, UDISKS, object.to_string(), iface).map_err(|e| Failure::from_zbus(&e))
}

/// The connection the tree is read through, opened once and kept; dropped when a read fails,
/// so the next one opens it again (udisks or the bus may have restarted).
fn reading() -> &'static Mutex<Option<Connection>> {
    static CONN: Mutex<Option<Connection>> = Mutex::new(None);
    &CONN
}

/// The whole tree, read once.
pub fn read() -> Snapshot {
    let mut slot = reading().lock().unwrap_or_else(|e| e.into_inner());
    if slot.is_none() {
        *slot = system(TIMEOUT);
    }
    let Some(conn) = slot.clone() else { return Snapshot::default() };
    let objs = Proxy::new(&conn, UDISKS, ROOT, "org.freedesktop.DBus.ObjectManager").and_then(|om| om.call::<_, _, Objects>("GetManagedObjects", &()));
    let Ok(objs) = objs else {
        *slot = None;
        return Snapshot::default();
    };
    drop(slot);
    let (blocks, drives) = parse(&objs);
    Snapshot { service: true, volumes: super::volumes::unmounted(&blocks, &drives), known: known(&blocks, &drives) }
}

/// The reply as plain blocks and drives.
fn parse(objs: &Objects) -> (Vec<Block>, Vec<Drive>) {
    let mut blocks = Vec::new();
    let mut drives = Vec::new();
    for (path, ifaces) in objs {
        let object = path.as_str().to_string();
        if let Some(d) = ifaces.get(DRIVE) {
            drives.push(Drive {
                object: object.clone(),
                removable: flag(d, "Removable"),
                media_removable: flag(d, "MediaRemovable"),
                ejectable: flag(d, "Ejectable"),
                can_power_off: flag(d, "CanPowerOff"),
                bus: text(d, "ConnectionBus"),
                optical: flag(d, "Optical"),
                rotation: number(d, "RotationRate") as i32,
            });
        }
        let Some(b) = ifaces.get(BLOCK) else { continue };
        blocks.push(Block {
            object,
            device: bytes_text(b.get("Device").map(|v| &**v)),
            preferred: bytes_text(b.get("PreferredDevice").map(|v| &**v)),
            size: number(b, "Size") as u64,
            usage: text(b, "IdUsage"),
            fstype: text(b, "IdType"),
            label: text(b, "IdLabel"),
            uuid: text(b, "IdUUID"),
            hint_ignore: flag(b, "HintIgnore"),
            hint_name: text(b, "HintName"),
            drive: object_path(b, "Drive"),
            crypto_backing: object_path(b, "CryptoBackingDevice"),
            mount_points: ifaces.get(FILESYSTEM).map(|f| paths(f.get("MountPoints").map(|v| &**v))),
            cleartext: ifaces.get(ENCRYPTED).map(|e| object_path(e, "CleartextDevice")),
            partition: ifaces.get(PARTITION).map(|p| Partition { kind: text(p, "Type"), uuid: text(p, "UUID") }),
        });
    }
    (blocks, drives)
}

/// Every block by each name it goes by, with what unmounting and ejecting it needs.
fn known(blocks: &[Block], drives: &[Drive]) -> HashMap<String, Known> {
    let mut out = HashMap::new();
    for b in blocks {
        let backing = blocks.iter().find(|o| b.crypto_backing != "/" && o.object == b.crypto_backing);
        let drive_obj = backing.map_or(&b.drive, |o| &o.drive);
        let drive = drives.iter().find(|d| &d.object == drive_obj);
        let k = Known {
            object: b.object.clone(),
            drive: drive_obj.clone(),
            backing: b.crypto_backing.clone(),
            can_power_off: drive.is_some_and(|d| d.can_power_off),
            ejectable: drive.is_some_and(|d| d.ejectable),
        };
        for name in [&b.device, &b.preferred] {
            if !name.is_empty() {
                out.insert(name.clone(), k.clone());
            }
        }
    }
    out
}

fn flag(p: &Props, key: &str) -> bool {
    matches!(p.get(key).map(|v| &**v), Some(Value::Bool(true)))
}

pub(super) fn text(p: &Props, key: &str) -> String {
    match p.get(key).map(|v| &**v) {
        Some(Value::Str(s)) => s.as_str().to_string(),
        _ => String::new(),
    }
}

pub(super) fn number(p: &Props, key: &str) -> i64 {
    match p.get(key).map(|v| &**v) {
        Some(Value::U64(n)) => *n as i64,
        Some(Value::I64(n)) => *n,
        Some(Value::U32(n)) => *n as i64,
        Some(Value::I32(n)) => *n as i64,
        _ => 0,
    }
}

pub(super) fn object_path(p: &Props, key: &str) -> String {
    match p.get(key).map(|v| &**v) {
        Some(Value::ObjectPath(o)) => o.as_str().to_string(),
        _ => "/".to_string(),
    }
}

/// A byte string property ("ay", NUL-terminated) as text: device names and mount points.
pub(super) fn bytes_text(v: Option<&Value>) -> String {
    let Some(Value::Array(a)) = v else { return String::new() };
    let raw: Vec<u8> = a.inner().iter().filter_map(|x| if let Value::U8(b) = x { Some(*b) } else { None }).take_while(|b| *b != 0).collect();
    String::from_utf8_lossy(&raw).into_owned()
}

/// A list of byte strings ("aay"): where a filesystem is mounted.
pub(super) fn paths(v: Option<&Value>) -> Vec<PathBuf> {
    match v {
        Some(Value::Array(a)) => a.inner().iter().map(|p| PathBuf::from(bytes_text(Some(p)))).collect(),
        _ => Vec::new(),
    }
}

/// What went wrong with an action, sorted into what the caller does differently for.
#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    /// Something has a file or folder open on it.
    Busy,
    /// The password prompt was closed.
    Dismissed,
    /// The passphrase did not open the container.
    WrongPassphrase,
    /// The interface is not there (yet): a container just unlocked whose contents udisks is
    /// still probing.
    NotYet,
    Other,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Failure {
    pub kind: Kind,
    /// udisks' message, cleaned up for a person (`clean`).
    pub message: String,
}

impl Failure {
    pub(super) fn from_zbus(e: &zbus::Error) -> Self {
        match e {
            zbus::Error::MethodError(name, detail, _) => classify(name.as_str(), detail.as_deref().unwrap_or("")),
            other => Failure { kind: Kind::Other, message: other.to_string() },
        }
    }
}

/// Sorts a D-Bus error from udisks, and says it the way a person would.
pub fn classify(name: &str, message: &str) -> Failure {
    let lower = message.to_lowercase();
    let kind = if name.ends_with("Error.DeviceBusy") || lower.contains("target is busy") || lower.contains("device or resource busy") {
        Kind::Busy
    } else if name.ends_with("NotAuthorizedDismissed") {
        Kind::Dismissed
    } else if lower.contains("passphrase") || lower.contains("no key available") || (lower.contains("unlocking") && lower.contains("operation not permitted")) {
        Kind::WrongPassphrase
    } else if name == "org.freedesktop.DBus.Error.UnknownMethod" || name == "org.freedesktop.DBus.Error.UnknownInterface" || name == "org.freedesktop.DBus.Error.UnknownObject" {
        Kind::NotYet
    } else {
        Kind::Other
    };
    let message = match kind {
        Kind::Busy => "Something is still using it".to_string(),
        Kind::Dismissed => "Cancelled".to_string(),
        Kind::WrongPassphrase => "Wrong passphrase".to_string(),
        _ if name.ends_with("Error.NotAuthorized") || name.ends_with("NotAuthorizedCanObtain") => "Not allowed".to_string(),
        _ => clean(message),
    };
    Failure { kind, message }
}

/// udisks' messages name the operation and the device first ("Error mounting /dev/sdb1 at
/// /run/media/w/STICK: wrong fs type, bad option, ..."), sometimes with a GDBus prefix and a
/// trailing newline; the sidebar already says which drive, so what is left is the reason.
pub fn clean(message: &str) -> String {
    let mut m = message.trim();
    if let Some(rest) = m.strip_prefix("GDBus.Error:") {
        m = rest.split_once(": ").map_or(rest, |(_, r)| r);
    }
    for verb in ["Error mounting ", "Error unmounting ", "Error unlocking ", "Error locking ", "Error powering off ", "Error ejecting ", "Error setting up loop device for "] {
        if let Some(rest) = m.strip_prefix(verb) {
            // The device, and for a mount " at <mountpoint>", up to the colon that ends them.
            if let Some((_, reason)) = rest.split_once(": ") {
                m = reason;
            }
        }
    }
    // mount(8)'s own prefix, and the line after the first, its advice to read dmesg, which
    // nobody in a file manager will.
    let m = m.trim_start_matches("mount: ").trim();
    let m = m.split('\n').next().unwrap_or(m).trim().trim_end_matches('.');
    let mut out = m.to_string();
    if let Some(first) = out.get(0..1) {
        let upper = first.to_uppercase();
        out.replace_range(0..1, &upper);
    }
    if out.is_empty() {
        "udisks gave no reason".to_string()
    } else {
        out
    }
}

/// Whether a failed mount of an NTFS volume is Windows having left it in use: hibernated, or
/// shut down with Fast Startup, which marks it dirty. The ntfs3 driver refuses such a volume, and
/// mount(8) reports that only as "wrong fs type, bad option, bad superblock", so for NTFS that
/// generic message counts too; ntfs-3g says it outright.
pub fn windows_left_it_in_use(fstype: &str, message: &str) -> bool {
    if !fstype.eq_ignore_ascii_case("ntfs") {
        return false;
    }
    let m = message.to_lowercase();
    ["dirty", "hibernat", "unclean", "windows cache", "fast startup", "wrong fs type", "bad superblock"].iter().any(|s| m.contains(s))
}

/// The options every action passes: polkit may ask the user (it is asked to, for an internal
/// drive, since udisks needs an administrator for those). `ro` adds the mount option that
/// mounts read-only.
pub(super) fn options(ro: bool) -> HashMap<&'static str, Value<'static>> {
    let mut o: HashMap<&'static str, Value<'static>> = HashMap::from([("auth.no_user_interaction", Value::Bool(false))]);
    if ro {
        o.insert("options", Value::from("ro"));
    }
    o
}

/// Mounts the filesystem `object` where udisks chooses (`/run/media/<user>/<label>`), read-only
/// when asked. Returns where.
pub fn mount(object: &str, read_only: bool) -> Result<PathBuf, Failure> {
    let conn = system(ACTION_TIMEOUT).ok_or_else(no_bus)?;
    let fs = proxy(&conn, object, FILESYSTEM)?;
    let at: String = fs.call("Mount", &(options(read_only),)).map_err(|e| Failure::from_zbus(&e))?;
    Ok(PathBuf::from(at))
}

/// Opens the container `object` with `passphrase`. Returns its cleartext device.
pub fn unlock(object: &str, passphrase: &str) -> Result<String, Failure> {
    let conn = system(ACTION_TIMEOUT).ok_or_else(no_bus)?;
    let enc = proxy(&conn, object, ENCRYPTED)?;
    let clear: OwnedObjectPath = enc.call("Unlock", &(passphrase, options(false))).map_err(|e| Failure::from_zbus(&e))?;
    Ok(clear.as_str().to_string())
}

/// Mounts what a container just unlocked holds. udisks hands the cleartext device back before
/// it has finished probing it, so its Filesystem interface may take a moment to appear.
pub fn mount_unlocked(object: &str) -> Result<PathBuf, Failure> {
    let mut tries = 0;
    loop {
        match mount(object, false) {
            Err(f) if f.kind == Kind::NotYet && tries < 20 => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(150));
            }
            Err(f) if f.kind == Kind::NotYet => {
                return Err(Failure { kind: Kind::Other, message: "Unlocked, but it holds no filesystem to open".into() });
            }
            other => return other,
        }
    }
}

pub fn unmount(object: &str) -> Result<(), Failure> {
    let conn = system(ACTION_TIMEOUT).ok_or_else(no_bus)?;
    proxy(&conn, object, FILESYSTEM)?.call::<_, _, ()>("Unmount", &(options(false),)).map_err(|e| Failure::from_zbus(&e))
}

pub fn lock(object: &str) -> Result<(), Failure> {
    let conn = system(ACTION_TIMEOUT).ok_or_else(no_bus)?;
    proxy(&conn, object, ENCRYPTED)?.call::<_, _, ()>("Lock", &(options(false),)).map_err(|e| Failure::from_zbus(&e))
}

/// Spins the drive down and cuts its power, so it can be pulled out; a drive that cannot be
/// powered off (a card reader) has its medium ejected instead, when it can be.
pub fn power_off(k: &Known) -> Result<(), Failure> {
    if k.drive == "/" {
        return Ok(());
    }
    let conn = system(ACTION_TIMEOUT).ok_or_else(no_bus)?;
    let drive = proxy(&conn, &k.drive, DRIVE)?;
    let method = if k.can_power_off {
        "PowerOff"
    } else if k.ejectable {
        "Eject"
    } else {
        return Ok(());
    };
    drive.call::<_, _, ()>(method, &(options(false),)).map_err(|e| Failure::from_zbus(&e))
}

pub(super) fn no_bus() -> Failure {
    Failure { kind: Kind::Other, message: "No connection to udisks on the system bus".into() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_are_cleaned_up() {
        let f = classify(
            "org.freedesktop.UDisks2.Error.Failed",
            "Error mounting /dev/nvme0n1p5 at /run/media/walther/Win11 Performance: wrong fs type, bad option, bad superblock on /dev/nvme0n1p5, missing codepage or helper program, or other error.\n",
        );
        assert_eq!(f.kind, Kind::Other);
        assert_eq!(f.message, "Wrong fs type, bad option, bad superblock on /dev/nvme0n1p5, missing codepage or helper program, or other error");
        assert!(windows_left_it_in_use("ntfs", &f.message));
        assert!(!windows_left_it_in_use("ext4", &f.message));
        assert!(windows_left_it_in_use("ntfs", "The disk contains an unclean file system (0, 0). Metadata kept in Windows cache, refused to mount."));

        let f = classify("org.freedesktop.UDisks2.Error.DeviceBusy", "Error unmounting /dev/sdb1: target is busy");
        assert_eq!(f.kind, Kind::Busy);
        let f = classify("org.freedesktop.UDisks2.Error.Failed", "Error unmounting /dev/sdb1: umount: /run/media/w/STICK: target is busy.");
        assert_eq!(f.kind, Kind::Busy);

        let f = classify("org.freedesktop.UDisks2.Error.NotAuthorizedDismissed", "Not authorized to perform operation");
        assert_eq!((f.kind, f.message.as_str()), (Kind::Dismissed, "Cancelled"));

        let f = classify("org.freedesktop.UDisks2.Error.Failed", "Error unlocking /dev/sdb3: Failed to activate device: Incorrect passphrase.");
        assert_eq!((f.kind, f.message.as_str()), (Kind::WrongPassphrase, "Wrong passphrase"));
        let f = classify("org.freedesktop.UDisks2.Error.Failed", "Error unlocking /dev/sdb3: Failed to activate device: Operation not permitted");
        assert_eq!(f.kind, Kind::WrongPassphrase);

        assert_eq!(clean("GDBus.Error:org.freedesktop.UDisks2.Error.Failed: Error mounting /dev/sdc1 at /run/media/w/X: unknown filesystem type 'apfs'"), "Unknown filesystem type 'apfs'");
        assert_eq!(clean(""), "udisks gave no reason");
    }

    /// Reads the real udisks (read-only: GetManagedObjects) and prints what the sidebar would
    /// offer. `cargo test -p vantaexplorer reads_this_machine -- --ignored --nocapture`
    #[test]
    #[ignore = "needs udisks on the system bus"]
    fn reads_this_machine() {
        let snap = read();
        assert!(snap.service, "udisks did not answer");
        for v in &snap.volumes {
            let size = crate::mounting::volumes::size_text(v.size);
            println!("{:<28} {:<10} {:>8} locked={} removable={} {:?} keys={:?} {}", v.name, v.fstype, size, v.locked, v.removable, v.kind, v.keys, v.devices.join(" "));
        }
        let mut known: Vec<_> = snap.known.keys().collect();
        known.sort();
        println!("known: {known:?}");
        // The bus takes the match rule the watcher listens with.
        let conn = system(TIMEOUT).unwrap();
        let rule = zbus::MatchRule::builder().msg_type(zbus::message::Type::Signal).path_namespace(ROOT).map(|b| b.build()).unwrap();
        assert!(zbus::blocking::MessageIterator::for_match_rule(rule, &conn, Some(8)).is_ok());
    }

    #[test]
    fn byte_strings_end_at_their_nul() {
        let v = Value::from(b"/dev/sdb1\0".to_vec());
        assert_eq!(bytes_text(Some(&v)), "/dev/sdb1");
        assert_eq!(bytes_text(None), "");
    }
}
