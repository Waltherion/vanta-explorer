//! Putting files in the trash: the `.trashinfo` written and the file renamed into the trash, as
//! the freedesktop specification has it. Doing both here says at once what the entry is called,
//! which undo needs, where the `trash` crate tells nothing and it had to be looked for among
//! everything in the trash.
//!
//! What a rename cannot do (a file on another subvolume, a drive with no trash yet) is left to
//! the crate, and the entry looked for afterwards.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};
use trash::TrashItem;

/// Where the files of one folder go.
#[derive(Clone)]
struct Way {
    /// The folder with its links resolved.
    folder: PathBuf,
    /// The trash (holding `files` and `info`).
    root: PathBuf,
    /// The top of the drive, which a path is written from in a trash of the drive's own; the
    /// home trash has them whole.
    top: Option<PathBuf>,
}

/// One operation's trashing: where each folder's files go is found once.
pub struct Trasher {
    home: PathBuf,
    ways: HashMap<PathBuf, Option<Way>>,
}

impl Trasher {
    pub fn new() -> Self {
        Self::to(crate::fileops::trash_files_dir().parent().map(Path::to_path_buf).unwrap_or_default())
    }

    /// With `home` for the home trash.
    fn to(home: PathBuf) -> Self {
        Trasher { home, ways: HashMap::new() }
    }

    /// Sends `path` to the trash. The entry it became, to put it back by; none when it is there
    /// but could not be found.
    pub fn put(&mut self, path: &Path) -> Result<Option<TrashItem>, String> {
        if let Some(item) = self.rename(path) {
            return Ok(Some(item));
        }
        trash::delete_all([path]).map_err(|e| match e {
            trash::Error::FileSystem { source, .. } => source.to_string(),
            e => format!("{e:?}"),
        })?;
        Ok(crate::fileops::newest_trash_entry(path))
    }

    fn way(&mut self, folder: &Path) -> Option<Way> {
        if let Some(w) = self.ways.get(folder) {
            return w.clone();
        }
        let way = find_way(&self.home, folder);
        self.ways.insert(folder.to_path_buf(), way.clone());
        way
    }

    /// None when it is not done, for whatever reason, and nothing is left behind.
    fn rename(&mut self, path: &Path) -> Option<TrashItem> {
        // The name as it is given: a path ending in ".." has none.
        let name = path.file_name()?;
        path.symlink_metadata().ok()?;
        let way = self.way(path.parent()?)?;
        let from = way.folder.join(name);
        // The trash itself, or what holds it, cannot go into it.
        if way.root.starts_with(&from) {
            return None;
        }
        let recorded = way.top.as_ref().and_then(|t| from.strip_prefix(t).ok()).unwrap_or(&from);
        let now = chrono::Local::now();
        let text = format!("[Trash Info]\nPath={}\nDeletionDate={}\n", encode(recorded), now.format("%Y-%m-%dT%H:%M:%S"));
        for n in 1u32.. {
            // The names the crate gives, which the lookup knows: "a.txt", "a.txt.2".
            let mut in_trash = name.to_os_string();
            if n > 1 {
                in_trash.push(format!(".{n}"));
            }
            let mut info = in_trash.clone();
            info.push(".trashinfo");
            let info = way.root.join("info").join(info);
            // Made only when it is not there: that claims the name, among all programs.
            let made = std::fs::File::create_new(&info).and_then(|mut f| std::io::Write::write_all(&mut f, text.as_bytes()));
            match made {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => {
                    log::debug!("trash: {}: {e}", info.display());
                    // Written halfway on a full drive.
                    if e.kind() == std::io::ErrorKind::StorageFull || e.kind() == std::io::ErrorKind::QuotaExceeded {
                        let _ = std::fs::remove_file(&info);
                    }
                    return None;
                }
            }
            match crate::fileops::rename_in_place(&from, &way.root.join("files").join(&in_trash)) {
                Ok(()) => {
                    return Some(TrashItem {
                        id: info.into_os_string(),
                        name: name.to_os_string(),
                        original_parent: way.folder,
                        time_deleted: now.timestamp(),
                    })
                }
                Err(e) => {
                    let _ = std::fs::remove_file(&info);
                    // A file there with no `.trashinfo`, left by something: the next name.
                    if e.kind() != std::io::ErrorKind::AlreadyExists {
                        log::debug!("trash: {} is not renamed into it: {e}", from.display());
                        return None;
                    }
                }
            }
        }
        None
    }
}

/// The trash for what is in `folder`, when it is there and a rename reaches it.
fn find_way(home: &Path, folder: &Path) -> Option<Way> {
    let folder = std::fs::canonicalize(folder).ok()?;
    let top = crate::fileops::mount_top(&folder)?;
    // As the crate does, the home trash is made if it is not there; its own folder may be.
    for part in ["files", "info"] {
        std::fs::create_dir_all(home.join(part)).ok()?;
    }
    let home = std::fs::canonicalize(home).ok()?;
    if crate::fileops::mount_top(&home).as_ref() == Some(&top) {
        return Some(Way { folder, root: home, top: None });
    }
    // The drive's own. One shared by its users (`.Trash`) has rules the crate knows.
    if top.join(".Trash").symlink_metadata().is_ok() {
        return None;
    }
    let root = top.join(format!(".Trash-{}", unsafe { libc::getuid() }));
    let there = root.symlink_metadata().is_ok_and(|m| m.is_dir()) && ["files", "info"].iter().all(|p| root.join(p).is_dir());
    there.then_some(Way { folder, root, top: Some(top) })
}

/// The path as `.trashinfo` has it: every byte but the plain ones and the slashes as `%20`.
fn encode(path: &Path) -> String {
    let part = |p: &OsStr| {
        p.as_bytes().iter().fold(String::new(), |mut s, &b| {
            match b {
                b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => s.push(b as char),
                b => s.push_str(&format!("%{b:02X}")),
            }
            s
        })
    };
    let names: Vec<String> = path.components().filter(|c| matches!(c, Component::Normal(_))).map(|c| part(c.as_os_str())).collect();
    format!("{}{}", if path.is_absolute() { "/" } else { "" }, names.join("/"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fileops::{trash_item_at, trash_item_file};

    /// A folder with a home trash of its own beside it, on the same drive.
    fn fresh(name: &str) -> (PathBuf, Trasher) {
        let d = std::env::temp_dir().join(format!("vx-trashing-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("work")).unwrap();
        (d.join("work"), Trasher::to(d.join("Trash")))
    }

    #[test]
    fn what_is_trashed_is_known_and_comes_back() {
        let (d, mut trash) = fresh("back");
        std::fs::create_dir(d.join("folder")).unwrap();
        std::fs::write(d.join("folder/in"), "in").unwrap();
        std::os::unix::fs::symlink("/nowhere", d.join("dead link")).unwrap();
        let name = "50% æble #1?.txt";
        std::fs::write(d.join(name), "one").unwrap();
        let mut items = Vec::new();
        for n in [name, "folder", "dead link"] {
            items.push(trash.rename(&d.join(n)).unwrap_or_else(|| panic!("{n} was not trashed")));
            assert!(d.join(n).symlink_metadata().is_err());
        }
        // A second and a third of the same name, and a payload with no record in the way.
        std::fs::write(trash.home.join("files").join(format!("{name}.2")), "somebody's").unwrap();
        for text in ["two", "three"] {
            std::fs::write(d.join(name), text).unwrap();
            items.push(trash.rename(&d.join(name)).unwrap());
        }
        for (item, text) in [(&items[0], "one"), (&items[3], "two"), (&items[4], "three")] {
            let file = trash_item_file(item).unwrap();
            assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
            // Read again from what was written: the same entry.
            let read = trash_item_at(&file).unwrap();
            assert_eq!((&read.id, &read.name, &read.original_parent), (&item.id, &item.name, &item.original_parent));
            assert!((read.time_deleted - item.time_deleted).abs() <= 1);
        }
        assert_eq!(std::fs::read_to_string(trash.home.join("files").join(format!("{name}.2"))).unwrap(), "somebody's");
        let info = std::fs::read_to_string(&items[0].id).unwrap();
        let lines: Vec<&str> = info.lines().collect();
        assert_eq!(lines[0], "[Trash Info]");
        assert!(lines[1].starts_with("Path=/") && lines[1].ends_with("/work/50%25%20%C3%A6ble%20%231%3F.txt"), "{}", lines[1]);
        assert!(chrono::NaiveDateTime::parse_from_str(lines[2], "DeletionDate=%Y-%m-%dT%H:%M:%S").is_ok());
        // Undo puts them back by way of the crate.
        for i in [4, 1, 2] {
            trash::os_limited::restore_all([items[i].clone()]).unwrap();
            assert!(!Path::new(&items[i].id).exists());
        }
        assert_eq!(std::fs::read_to_string(d.join(name)).unwrap(), "three");
        assert_eq!(std::fs::read_to_string(d.join("folder/in")).unwrap(), "in");
        assert!(d.join("dead link").is_symlink());
        std::fs::remove_dir_all(d.parent().unwrap()).unwrap();
    }

    #[test]
    fn what_cannot_be_trashed_leaves_nothing() {
        let (d, mut trash) = fresh("not");
        assert!(trash.rename(&d.join("gone")).is_none());
        // What holds the trash cannot go into it.
        assert!(trash.rename(d.parent().unwrap()).is_none());
        // Another drive than the home trash's: not a rename into that one.
        assert!(find_way(&trash.home, Path::new("/proc")).is_none());
        let infos = std::fs::read_dir(trash.home.join("info")).map_or(0, |r| r.count());
        assert_eq!(infos, 0);
        std::fs::remove_dir_all(d.parent().unwrap()).unwrap();
    }

    #[test]
    fn a_path_is_written_with_its_slashes() {
        assert_eq!(encode(Path::new("/a b/c%d/æ")), "/a%20b/c%25d/%C3%A6");
        assert_eq!(encode(Path::new("a/b")), "a/b");
        assert_eq!(encode(Path::new(OsStr::from_bytes(b"/x\xff"))), "/x%FF");
    }

    /// Two hundred files into a trash with 5000 things in it, in a trash of its own.
    #[test]
    #[ignore = "measures; to be run alone, since it moves the home trash for the whole process"]
    fn measure_trashing() {
        let base = crate::panes::home_dir().join(format!(".cache/vx-trash-measure-{}", std::process::id()));
        std::fs::create_dir_all(base.join("work")).unwrap();
        std::env::set_var("XDG_DATA_HOME", base.join("data"));
        let mut t = Trasher::new();
        let files: Vec<PathBuf> = (0..5000).map(|i| base.join(format!("work/{i}.txt"))).collect();
        let write = |files: &[PathBuf]| files.iter().for_each(|f| std::fs::write(f, "x").unwrap());
        write(&files);
        for f in &files {
            t.put(f).unwrap().unwrap();
        }
        let some = &files[..200];
        write(some);
        let at = std::time::Instant::now();
        for f in some {
            trash::delete_all([f]).unwrap();
            crate::fileops::newest_trash_entry(f).unwrap();
        }
        let was = at.elapsed();
        write(some);
        let at = std::time::Instant::now();
        let mut t = Trasher::new();
        for f in some {
            t.put(f).unwrap().unwrap();
        }
        println!("200 files into a trash of 5000: {was:?} before, {:?} now", at.elapsed());
        std::fs::remove_dir_all(&base).unwrap();
    }
}
