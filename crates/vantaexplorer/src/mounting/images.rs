//! Disk images (`.iso`, `.img`) mounted as drives: udisks gives the file a loop device, read-only,
//! and what it holds is mounted like a drive of its own, in Mounted Disks. An image with
//! partitions has each of those that is a filesystem mounted, and the largest opened.
//!
//! udisks may ask for the administrator's password to set the loop device up. Unmounting takes
//! the loop device away again; so does an unmount by any other program, since it is told to go
//! once nothing uses it.

use super::udisks::{self, bytes_text, number, object_path, proxy, system, text, Failure, Kind, Objects};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;
use zbus::blocking::{Connection, Proxy};
use zbus::zvariant::{Fd, OwnedObjectPath, Value};

const MANAGER: &str = "/org/freedesktop/UDisks2/Manager";
const LOOP: &str = "org.freedesktop.UDisks2.Loop";
const TABLE: &str = "org.freedesktop.UDisks2.PartitionTable";

/// The image is looked at this often, and this many times, until the kernel and udev have found
/// what it holds.
const LOOK: Duration = Duration::from_millis(150);
const LOOKS: usize = 24;

/// Whether the file is a disk image, by its name.
pub fn is_image(path: &Path) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case("iso") || e.eq_ignore_ascii_case("img"))
}

/// A filesystem an image holds.
#[derive(Clone, Debug, PartialEq)]
struct Part {
    object: String,
    size: u64,
    /// Where it is mounted already.
    at: Option<PathBuf>,
}

/// Mounts what `path` holds, read-only, and returns where the largest of it is. One that is
/// mounted already is only found.
pub fn mount(path: &Path) -> Result<PathBuf, Failure> {
    let path = std::fs::canonicalize(path).map_err(|e| other(e.to_string()))?;
    let conn = system(udisks::ACTION_TIMEOUT).ok_or_else(udisks::no_bus)?;
    let (device, ours) = match loop_of(&objects(&conn)?, &path) {
        Some(o) => (o, false),
        None => (set_up(&conn, &path, udisks::options(false))?, true),
    };
    let mounted = held(&conn, &device).and_then(|parts| mount_all(&parts));
    match &mounted {
        // Gone by itself once the last of it is unmounted, whoever does that.
        Ok(_) if ours => drop(call(&conn, &device, "SetAutoclear", &(true, quiet()))),
        Err(_) if ours => drop(call(&conn, &device, "Delete", &(quiet(),))),
        _ => {}
    }
    mounted
}

fn set_up(conn: &Connection, path: &Path, mut options: HashMap<&'static str, Value<'static>>) -> Result<String, Failure> {
    let file = std::fs::File::open(path).map_err(|e| other(e.to_string()))?;
    let manager = proxy(conn, MANAGER, "org.freedesktop.UDisks2.Manager")?;
    options.insert("read-only", Value::Bool(true));
    let object: OwnedObjectPath = manager.call("LoopSetup", &(Fd::from(&file), options)).map_err(|e| Failure::from_zbus(&e))?;
    Ok(object.as_str().to_string())
}

/// What the loop device `device` holds, once it has been found.
fn held(conn: &Connection, device: &str) -> Result<Vec<Part>, Failure> {
    let mut last = Vec::new();
    for _ in 0..LOOKS {
        let (parts, whole) = parts(&objects(conn)?, device);
        // The same twice: partitions come one after another.
        if whole && !parts.is_empty() && parts == last {
            return Ok(parts);
        }
        last = parts;
        std::thread::sleep(LOOK);
    }
    if last.is_empty() {
        return Err(other("it holds no file system this system can read".into()));
    }
    Ok(last)
}

fn mount_all(parts: &[Part]) -> Result<PathBuf, Failure> {
    let mut largest: Option<(u64, PathBuf)> = None;
    let mut failed = None;
    for p in parts {
        let at = match &p.at {
            Some(at) => at.clone(),
            None => match udisks::mount(&p.object, true) {
                Ok(at) => at,
                // Closing the password prompt is a no to all of it.
                Err(f) if f.kind == Kind::Dismissed => return Err(f),
                Err(f) => {
                    failed = Some(f);
                    continue;
                }
            },
        };
        if largest.as_ref().is_none_or(|(size, _)| p.size > *size) {
            largest = Some((p.size, at));
        }
    }
    match (largest, failed) {
        (Some((_, at)), _) => Ok(at),
        (None, Some(f)) => Err(f),
        (None, None) => Err(other("it holds nothing to open".into())),
    }
}

/// `object`, a filesystem of an image, was unmounted: its loop device goes too, unless another
/// partition of it is still mounted. Not a loop device, or gone already: nothing to do.
pub fn let_go(object: &str) {
    let Some(conn) = system(udisks::TIMEOUT) else { return };
    let Ok(objs) = objects(&conn) else { return };
    let Some(device) = device_of(&objs, object) else { return };
    if parts(&objs, &device).0.iter().all(|p| p.at.is_none()) {
        let _ = call(&conn, &device, "Delete", &(quiet(),));
    }
}

/// The loop device `object` is, or is a partition of.
fn device_of(objs: &Objects, object: &str) -> Option<String> {
    let of = |name: &str| objs.iter().find(|(p, _)| p.as_str() == name).map(|(_, i)| i);
    let ifaces = of(object)?;
    if ifaces.contains_key(LOOP) {
        return Some(object.to_string());
    }
    let table = object_path(ifaces.get(udisks::PARTITION)?, "Table");
    of(&table)?.contains_key(LOOP).then_some(table)
}

/// The loop device `file` is on, if it is on one.
fn loop_of(objs: &Objects, file: &Path) -> Option<String> {
    objs.iter()
        .find(|(_, i)| i.get(LOOP).is_some_and(|l| Path::new(&bytes_text(l.get("BackingFile").map(|v| &**v))) == file))
        .map(|(p, _)| p.as_str().to_string())
}

/// The filesystems on `device`: its own, or those of its partitions. The flag: every partition
/// its table names has been found.
fn parts(objs: &Objects, device: &str) -> (Vec<Part>, bool) {
    let part = |object: &OwnedObjectPath, ifaces: &HashMap<String, udisks::Props>| {
        let block = ifaces.get(udisks::BLOCK)?;
        let fs = ifaces.get(udisks::FILESYSTEM)?;
        if text(block, "IdUsage") != "filesystem" {
            return None;
        }
        let at = udisks::paths(fs.get("MountPoints").map(|v| &**v)).into_iter().find(|p| !p.as_os_str().is_empty());
        Some(Part { object: object.as_str().to_string(), size: number(block, "Size") as u64, at })
    };
    let Some((object, ifaces)) = objs.iter().find(|(p, _)| p.as_str() == device) else { return (Vec::new(), false) };
    // An image to boot from a stick has both: a table, and the whole of it as one filesystem.
    if let Some(p) = part(object, ifaces) {
        return (vec![p], true);
    }
    let named = ifaces.get(TABLE).and_then(|t| match t.get("Partitions").map(|v| &**v) {
        Some(Value::Array(a)) => Some(a.len()),
        _ => None,
    });
    let inside: Vec<_> = objs.iter().filter(|(_, i)| i.get(udisks::PARTITION).is_some_and(|p| object_path(p, "Table") == device)).collect();
    let mut found: Vec<Part> = inside.iter().filter_map(|(p, i)| part(p, i)).collect();
    found.sort_by(|a, b| a.object.cmp(&b.object));
    (found, named.is_some_and(|n| inside.len() >= n))
}

fn objects(conn: &Connection) -> Result<Objects, Failure> {
    Proxy::new(conn, udisks::UDISKS, udisks::ROOT, "org.freedesktop.DBus.ObjectManager")
        .and_then(|om| om.call("GetManagedObjects", &()))
        .map_err(|e| Failure::from_zbus(&e))
}

fn call<A: serde::Serialize + zbus::zvariant::DynamicType>(conn: &Connection, device: &str, method: &str, args: &A) -> Result<(), Failure> {
    proxy(conn, device, LOOP)?.call::<_, _, ()>(method, args).map_err(|e| Failure::from_zbus(&e))
}

/// For what only tidies up: never worth a password.
fn quiet() -> HashMap<&'static str, Value<'static>> {
    HashMap::from([("auth.no_user_interaction", Value::Bool(true))])
}

fn other(message: String) -> Failure {
    Failure { kind: Kind::Other, message }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zbus::zvariant::{ObjectPath, OwnedValue};

    fn props(all: Vec<(&str, Value<'static>)>) -> udisks::Props {
        all.into_iter().map(|(k, v)| (k.to_string(), OwnedValue::try_from(v).unwrap())).collect()
    }

    fn at(p: &str) -> String {
        format!("/org/freedesktop/UDisks2/block_devices/{p}")
    }

    fn object(p: &str, ifaces: Vec<(&str, udisks::Props)>) -> (OwnedObjectPath, HashMap<String, udisks::Props>) {
        (OwnedObjectPath::try_from(at(p)).unwrap(), ifaces.into_iter().map(|(n, p)| (n.to_string(), p)).collect())
    }

    fn block(usage: &str, size: u64) -> (&'static str, udisks::Props) {
        (udisks::BLOCK, props(vec![("IdUsage", Value::from(usage.to_string())), ("Size", Value::U64(size))]))
    }

    fn filesystem(mounted: &str) -> (&'static str, udisks::Props) {
        let points: Vec<Vec<u8>> = if mounted.is_empty() { Vec::new() } else { vec![[mounted.as_bytes(), b"\0"].concat()] };
        (udisks::FILESYSTEM, props(vec![("MountPoints", Value::from(points))]))
    }

    fn device(file: &str) -> (&'static str, udisks::Props) {
        (LOOP, props(vec![("BackingFile", Value::from([file.as_bytes(), b"\0"].concat()))]))
    }

    fn path(p: &str) -> ObjectPath<'static> {
        ObjectPath::try_from(at(p)).unwrap()
    }

    fn partition(of: &str) -> (&'static str, udisks::Props) {
        (udisks::PARTITION, props(vec![("Table", Value::ObjectPath(path(of)))]))
    }

    #[test]
    fn what_an_image_holds() {
        let table = |n: usize| (TABLE, props(vec![("Partitions", Value::from((1..=n).map(|i| path(&format!("loop1p{i}"))).collect::<Vec<_>>()))]));
        let mut objs: Objects = [
            // A CD's: one filesystem on all of it.
            object("loop0", vec![block("filesystem", 700), filesystem("/run/media/u/CD"), device("/home/u/cd.iso")]),
            // A disk's: a table with two partitions, one of them not found yet.
            object("loop1", vec![block("", 900), table(2), device("/home/u/pi.img")]),
            object("loop1p1", vec![block("filesystem", 100), filesystem(""), partition("loop1")]),
            object("sda1", vec![block("filesystem", 5), filesystem("/"), partition("sda")]),
        ]
        .into_iter()
        .collect();
        assert_eq!(loop_of(&objs, Path::new("/home/u/cd.iso")), Some(at("loop0")));
        assert_eq!(loop_of(&objs, Path::new("/home/u/other.iso")), None);
        assert_eq!(parts(&objs, &at("loop0")), (vec![Part { object: at("loop0"), size: 700, at: Some("/run/media/u/CD".into()) }], true));
        assert!(!parts(&objs, &at("loop1")).1, "one more to come");
        objs.extend([object("loop1p2", vec![block("filesystem", 800), filesystem(""), partition("loop1")])]);
        let (found, whole) = parts(&objs, &at("loop1"));
        assert!(whole);
        assert_eq!(found.iter().map(|p| p.size).collect::<Vec<_>>(), [100, 800]);

        assert_eq!(device_of(&objs, &at("loop1p2")), Some(at("loop1")));
        assert_eq!(device_of(&objs, &at("loop0")), Some(at("loop0")));
        assert_eq!(device_of(&objs, &at("sda1")), None, "a drive's partition is left alone");
    }

    /// Asks the real udisks for a loop device without letting it ask for a password: it is set
    /// up, and taken away again, or refused for want of one. Any other answer is a request it did
    /// not understand. `cargo test -p vantaexplorer udisks_understands -- --ignored`
    #[test]
    #[ignore = "needs udisks on the system bus"]
    fn udisks_understands_the_request() {
        let file = std::env::temp_dir().join(format!("vx-image-{}.img", std::process::id()));
        std::fs::write(&file, vec![0; 1 << 20]).unwrap();
        let conn = system(udisks::TIMEOUT).unwrap();
        match set_up(&conn, &file, quiet()) {
            Ok(device) => {
                assert_eq!(loop_of(&objects(&conn).unwrap(), &file), Some(device.clone()));
                call(&conn, &device, "SetAutoclear", &(true, quiet())).unwrap();
                let_go(&device);
            }
            Err(f) => assert_eq!(f.message, "Not allowed"),
        }
        std::fs::remove_file(&file).unwrap();
    }

    #[test]
    fn images_by_name() {
        assert!(is_image(Path::new("/a/Arch.ISO")) && is_image(Path::new("/a/pi.img")));
        assert!(!is_image(Path::new("/a/img")) && !is_image(Path::new("/a/b.img.xz")));
    }
}
