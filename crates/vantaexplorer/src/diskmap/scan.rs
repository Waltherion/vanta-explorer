//! The walk behind the disk map: a folder and everything under it on its own filesystem,
//! counted by the space it takes on the disk, read in the background and drawn as it comes in.
//! A folder that changes afterwards is read again on its own (`Scan::refresh`), and a folder
//! walked before is taken over rather than walked again (`Scan::start`'s `known`).

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

/// How many of a folder's own files are kept by name: its biggest. The rest are only counted
/// and shown together as one piece. Keeping every file of a home folder by name would take
/// hundreds of megabytes, and the small ones could not be told apart on the map anyway.
pub const KEEP: usize = 12;

/// A folder in the tree.
#[derive(Clone)]
pub struct Dir {
    pub name: Box<OsStr>,
    pub parent: Option<u32>,
    /// Bytes on the disk of everything in it and under it, its own blocks included.
    pub size: u64,
    /// Files in it and under it.
    pub files: u64,
    /// Its biggest files, biggest first: name and bytes on the disk.
    pub big: Vec<(Box<OsStr>, u64)>,
    /// The bytes of its other files, and how many there are.
    pub rest: u64,
    pub rest_files: u64,
    /// Its subfolders, as indexes into `Tree::dirs`.
    pub dirs: Vec<u32>,
    /// Taken out of the tree (gone from the disk, or read again); what the walk still finds
    /// under it is not counted above it.
    pub gone: bool,
}

impl Dir {
    pub(crate) fn new(name: Box<OsStr>, parent: Option<u32>, own: u64) -> Self {
        Self { name, parent, size: own, files: 0, big: Vec::new(), rest: 0, rest_files: 0, dirs: Vec::new(), gone: false }
    }

    /// Its own files, as a folder's read gives them (biggest first): the biggest by name, the
    /// rest counted.
    fn set_files(&mut self, mut files: Vec<(OsString, u64)>) {
        let rest = files.split_off(files.len().min(KEEP));
        self.big = files.into_iter().map(|(n, b)| (n.into_boxed_os_str(), b)).collect();
        self.rest = rest.iter().map(|f| f.1).sum();
        self.rest_files = rest.len() as u64;
    }

    fn own_files(&self) -> (u64, u64) {
        (self.big.iter().map(|b| b.1).sum::<u64>() + self.rest, self.big.len() as u64 + self.rest_files)
    }
}

/// What the walk has found so far. `dirs[0]` is the folder it started in.
#[derive(Clone)]
pub struct Tree {
    pub root: PathBuf,
    pub dirs: Vec<Dir>,
    /// The walk has finished.
    pub done: bool,
    /// The filesystem it is on: folders on another (a drive mounted inside, the cloud) are left
    /// out.
    pub(crate) dev: u64,
    /// Every file with more than one name that has been counted, and where: the folder it was
    /// counted in, under which name and for how many bytes. Kept with the tree rather than with
    /// one walk, so a walk taken over from another, or a folder read again, still counts each
    /// such file once.
    pub(crate) links: HashMap<Inode, (u32, Box<OsStr>, u64)>,
}

/// A file as the filesystem knows it: device and inode.
pub(crate) type Inode = (u64, u64);

/// A file read from a folder: its name, the bytes it takes, and its inode when it has more than
/// one name.
type File = (OsString, u64, Option<Inode>);

impl Tree {
    fn new(root: PathBuf) -> Self {
        let name = root.file_name().unwrap_or(root.as_os_str()).into();
        Self { root, dirs: vec![Dir::new(name, None, 0)], done: false, dev: 0, links: HashMap::new() }
    }

    /// Of the files just read in folder `d`, the ones to count there: a file with several names
    /// counts in the first folder it is found in and nowhere else.
    fn claim(&mut self, d: u32, files: Vec<File>) -> Vec<(OsString, u64)> {
        let mut out = Vec::with_capacity(files.len());
        for (name, bytes, inode) in files {
            if let Some(key) = inode {
                if self.links.contains_key(&key) {
                    continue;
                }
                self.links.insert(key, (d, name.clone().into_boxed_os_str(), bytes));
            }
            out.push((name, bytes));
        }
        out
    }

    /// Takes one of folder `d`'s own files out of the count, by name and size.
    fn drop_file(&mut self, d: u32, name: &OsStr, bytes: u64) {
        let dir = &mut self.dirs[d as usize];
        if let Some(i) = dir.big.iter().position(|b| &*b.0 == name) {
            dir.big.remove(i);
        } else if dir.rest_files > 0 {
            dir.rest = dir.rest.saturating_sub(bytes);
            dir.rest_files -= 1;
        } else {
            return;
        }
        self.shrink(d, bytes, 1);
    }

    /// Whether folder `d` is `top` or under it.
    fn under(&self, mut d: u32, top: u32) -> bool {
        loop {
            if d == top {
                return true;
            }
            match self.dirs[d as usize].parent {
                Some(p) => d = p,
                None => return false,
            }
        }
    }

    /// The folder at `path`, when it is in the tree (found so far, and not taken out).
    pub fn find(&self, path: &Path) -> Option<u32> {
        let rel = path.strip_prefix(&self.root).ok()?;
        let mut at = 0u32;
        for c in rel.components() {
            at = self.child(at, c.as_os_str())?;
        }
        Some(at)
    }

    fn child(&self, d: u32, name: &OsStr) -> Option<u32> {
        self.dirs[d as usize].dirs.iter().copied().find(|&c| &*self.dirs[c as usize].name == name)
    }

    /// The path of folder `d`.
    pub fn path(&self, d: u32) -> PathBuf {
        let mut names = Vec::new();
        let mut at = d;
        while let Some(p) = self.dirs[at as usize].parent {
            names.push(&*self.dirs[at as usize].name);
            at = p;
        }
        let mut path = self.root.clone();
        for n in names.into_iter().rev() {
            path.push(n);
        }
        path
    }

    /// Adds to folder `d` and every folder above it, stopping at one taken out.
    fn grow(&mut self, d: u32, bytes: u64, files: u64) {
        let mut at = Some(d);
        while let Some(i) = at {
            let dir = &mut self.dirs[i as usize];
            if dir.gone {
                return;
            }
            dir.size += bytes;
            dir.files += files;
            at = dir.parent;
        }
    }

    fn shrink(&mut self, d: u32, bytes: u64, files: u64) {
        let mut at = Some(d);
        while let Some(i) = at {
            let dir = &mut self.dirs[i as usize];
            dir.size = dir.size.saturating_sub(bytes);
            dir.files = dir.files.saturating_sub(files);
            at = dir.parent;
        }
    }

    /// Takes subfolder `c` out from under `d`, and its bytes off every folder above it.
    fn cut(&mut self, d: u32, c: u32) {
        let under: Vec<Inode> = self.links.iter().filter(|(_, v)| self.under(v.0, c)).map(|(k, _)| *k).collect();
        for k in under {
            self.links.remove(&k);
        }
        let (size, files) = (self.dirs[c as usize].size, self.dirs[c as usize].files);
        self.dirs[c as usize].gone = true;
        self.dirs[d as usize].dirs.retain(|&x| x != c);
        self.shrink(d, size, files);
    }

    /// Puts `sub`, a walk of one of `d`'s subfolders, under `d`.
    fn graft(&mut self, d: u32, mut sub: Tree) {
        // A file the tree has counted already is taken out of the walk being put in, where it
        // was counted a second time; the others are the tree's to remember from now on.
        let twice: Vec<(u32, Box<OsStr>, u64)> = sub.links.iter().filter(|(k, _)| self.links.contains_key(k)).map(|(_, v)| v.clone()).collect();
        for (at, name, bytes) in twice {
            sub.drop_file(at, &name, bytes);
        }
        let offset = self.dirs.len() as u32;
        for (k, (at, name, bytes)) in std::mem::take(&mut sub.links) {
            self.links.entry(k).or_insert((at + offset, name, bytes));
        }
        let (size, files) = (sub.dirs[0].size, sub.dirs[0].files);
        for (i, mut dir) in sub.dirs.into_iter().enumerate() {
            dir.parent = if i == 0 { Some(d) } else { dir.parent.map(|p| p + offset) };
            for c in &mut dir.dirs {
                *c += offset;
            }
            self.dirs.push(dir);
        }
        self.dirs[d as usize].dirs.push(offset);
        self.grow(d, size, files);
    }

    /// Folder `level.path` as it was just read again: its own files as they are now, the
    /// subfolders gone from it taken out, and the new ones (walked already) put in. The
    /// subfolders it still has are left as they were.
    fn apply(&mut self, level: Level) {
        let Some(d) = self.find(&level.path) else { return };
        let (bytes, count) = self.dirs[d as usize].own_files();
        self.shrink(d, bytes, count);
        self.links.retain(|_, v| v.0 != d);
        let files = self.claim(d, level.files);
        let (bytes, count) = (files.iter().map(|f| f.1).sum(), files.len() as u64);
        self.dirs[d as usize].set_files(files);
        self.grow(d, bytes, count);
        let gone: Vec<u32> = self.dirs[d as usize].dirs.iter().copied().filter(|&c| !level.dirs.iter().any(|(n, _)| *n == *self.dirs[c as usize].name)).collect();
        for c in gone {
            self.cut(d, c);
        }
        for (name, sub) in level.dirs {
            if let (None, Some(sub)) = (self.child(d, &name), sub) {
                self.graft(d, sub);
            }
        }
    }
}

/// A folder read again: its own files, biggest first, and its subfolders, the ones that were
/// not in the tree walked.
struct Level {
    path: PathBuf,
    files: Vec<File>,
    dirs: Vec<(OsString, Option<Tree>)>,
}

pub fn lock(m: &Mutex<Tree>) -> MutexGuard<'_, Tree> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// A walk going on in the background, or finished. Dropping it stops the walk and any folder
/// being read again.
pub struct Scan {
    pub root: PathBuf,
    pub tree: Arc<Mutex<Tree>>,
    cancel: Arc<AtomicBool>,
}

impl Scan {
    /// Walks `root`. A folder under it that one of `known` has walked to the end is taken
    /// over from it instead of walked again.
    pub fn start(root: PathBuf, known: Vec<Arc<Mutex<Tree>>>) -> Self {
        let tree = Arc::new(Mutex::new(Tree::new(root.clone())));
        let cancel = Arc::new(AtomicBool::new(false));
        let (t, c, r) = (tree.clone(), cancel.clone(), root.clone());
        let spawned = std::thread::Builder::new().name("vx-diskmap".into()).spawn(move || walk(r, &t, &c, &known));
        if spawned.is_err() {
            lock(&tree).done = true;
        }
        Self { root, tree, cancel }
    }

    /// Reads `folder` again in the background, once the walk is done: what changed in it
    /// directly, its new subfolders walked. What changed deeper down is not seen.
    pub fn refresh(&self, folder: PathBuf) {
        let (tree, cancel) = (self.tree.clone(), self.cancel.clone());
        let _ = std::thread::Builder::new().name("vx-diskmap-again".into()).spawn(move || {
            while !lock(&tree).done {
                if cancel.load(Ordering::Relaxed) {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(200));
            }
            let (dev, had) = {
                let t = lock(&tree);
                let Some(d) = t.find(&folder) else { return };
                (t.dev, t.dirs[d as usize].dirs.iter().map(|&c| t.dirs[c as usize].name.to_os_string()).collect::<Vec<_>>())
            };
            let Some((dirs, files)) = read_level(&folder, dev) else { return };
            let dirs = dirs
                .into_iter()
                .map(|(name, _)| {
                    let sub = (!had.contains(&name)).then(|| {
                        let sub = Mutex::new(Tree::new(folder.join(&name)));
                        walk(folder.join(&name), &sub, &cancel, &[]);
                        sub.into_inner().unwrap_or_else(|e| e.into_inner())
                    });
                    (name, sub)
                })
                .collect();
            if !cancel.load(Ordering::Relaxed) {
                lock(&tree).apply(Level { path: folder, files, dirs });
            }
        });
    }
}

impl Drop for Scan {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

/// Folder `path`'s subfolders on filesystem `dev` and its files, biggest first, each with the
/// bytes it takes on the disk. Links are counted as themselves and never followed; a file with
/// several hard links comes with its inode, so the tree can count it once (`Tree::claim`).
#[allow(clippy::type_complexity)]
fn read_level(path: &Path, dev: u64) -> Option<(Vec<(OsString, u64)>, Vec<File>)> {
    use std::os::unix::fs::MetadataExt;
    let rd = std::fs::read_dir(path).ok()?;
    let mut subdirs = Vec::new();
    let mut files = Vec::new();
    for entry in rd.flatten() {
        // Not followed: a link is itself, and one to a folder above cannot loop.
        let Ok(m) = entry.metadata() else { continue };
        if m.is_dir() {
            // Another filesystem mounted here (a drive, the cloud) is not this one's.
            if m.dev() == dev {
                subdirs.push((entry.file_name(), m.blocks() * 512));
            }
        } else {
            let inode = (m.nlink() > 1).then(|| (m.dev(), m.ino()));
            files.push((entry.file_name(), m.blocks() * 512, inode));
        }
    }
    files.sort_unstable_by_key(|f| std::cmp::Reverse(f.1));
    Some((subdirs, files))
}

/// Reads `root` and every folder under it on the same filesystem, one folder at a time, adding
/// each to `tree` as it is read. A folder one of `known` walked to the end is copied from it.
fn walk(root: PathBuf, tree: &Mutex<Tree>, cancel: &AtomicBool, known: &[Arc<Mutex<Tree>>]) {
    use std::os::unix::fs::MetadataExt;
    let Ok(meta) = std::fs::symlink_metadata(&root) else {
        lock(tree).done = true;
        return;
    };
    let dev = meta.dev();
    {
        let mut t = lock(tree);
        t.dev = dev;
        t.grow(0, meta.blocks() * 512, 0);
    }
    let mut stack = vec![(0u32, root)];
    while let Some((d, path)) = stack.pop() {
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        let Some((subdirs, files)) = read_level(&path, dev) else { continue };
        // Subfolders walked before, finished, and on this filesystem: taken over as they are.
        let copies: Vec<Option<Tree>> = subdirs
            .iter()
            .map(|(name, _)| {
                let p = path.join(name);
                known.iter().find_map(|k| {
                    let k = lock(k);
                    (k.done && k.dev == dev && k.root == p).then(|| k.clone())
                })
            })
            .collect();
        let mut t = lock(tree);
        let files = t.claim(d, files);
        let bytes: u64 = files.iter().map(|f| f.1).sum::<u64>();
        let count = files.len() as u64;
        t.dirs[d as usize].set_files(files);
        for ((name, own), copy) in subdirs.into_iter().zip(copies) {
            match copy {
                Some(mut sub) => {
                    sub.dirs[0].name = name.into_boxed_os_str();
                    t.graft(d, sub);
                }
                None => {
                    let i = t.dirs.len() as u32;
                    stack.push((i, path.join(&name)));
                    t.dirs.push(Dir::new(name.into_boxed_os_str(), Some(d), 0));
                    t.dirs[d as usize].dirs.push(i);
                    t.grow(i, own, 0);
                }
            }
        }
        t.grow(d, bytes, count);
    }
    lock(tree).done = true;
}

/// The bytes everything in the trash takes on the disk, every drive's trash together.
pub fn trash_bytes() -> u64 {
    crate::fileops::trash_folders()
        .into_iter()
        .map(|t| {
            let tree = Mutex::new(Tree::new(t.join("files")));
            walk(t.join("files"), &tree, &AtomicBool::new(false), &[]);
            let t = lock(&tree);
            // An empty or missing trash still has its own folder's blocks: not worth showing.
            if t.dirs[0].files == 0 { 0 } else { t.dirs[0].size }
        })
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::os::unix::fs::MetadataExt;

    fn on_disk(p: &Path) -> u64 {
        std::fs::symlink_metadata(p).unwrap().blocks() * 512
    }

    fn write(p: &Path, bytes: usize) {
        std::fs::File::create(p).unwrap().write_all(&vec![7u8; bytes]).unwrap();
    }

    fn scanned(root: &Path, known: &[Arc<Mutex<Tree>>]) -> Tree {
        let tree = Mutex::new(Tree::new(root.to_path_buf()));
        walk(root.to_path_buf(), &tree, &AtomicBool::new(false), known);
        tree.into_inner().unwrap()
    }

    fn fresh(name: &str) -> PathBuf {
        let tmp = std::env::temp_dir().join(format!("vx-diskmap-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        tmp
    }

    #[test]
    fn adds_up_once_and_takes_out() {
        let tmp = fresh("sums");
        std::fs::create_dir_all(tmp.join("a/b")).unwrap();
        write(&tmp.join("a/b/big"), 300_000);
        write(&tmp.join("a/small"), 10_000);
        write(&tmp.join("top"), 50_000);
        // A second name for the same file, and a link to a folder: neither adds anything.
        std::fs::hard_link(tmp.join("top"), tmp.join("a/same")).unwrap();
        std::os::unix::fs::symlink(tmp.join("a"), tmp.join("a/b/loop")).unwrap();

        let t = scanned(&tmp, &[]);
        assert!(t.done);
        let all = ["", "a", "a/b", "a/b/big", "a/small", "top", "a/b/loop"].iter().map(|p| on_disk(&tmp.join(p))).sum::<u64>();
        assert_eq!(t.dirs[0].size, all);
        assert_eq!(t.dirs[0].files, 4);

        let b = t.find(&tmp.join("a/b")).unwrap();
        assert_eq!(t.path(b), tmp.join("a/b"));
        assert_eq!(&*t.dirs[b as usize].big[0].0, OsStr::new("big"));

        std::fs::remove_dir_all(&tmp).unwrap();
    }

    #[test]
    fn a_folder_read_again_takes_in_what_changed() {
        let tmp = fresh("again");
        std::fs::create_dir_all(tmp.join("old/inner")).unwrap();
        write(&tmp.join("old/inner/f"), 40_000);
        write(&tmp.join("file"), 20_000);
        let scan = Scan { root: tmp.clone(), tree: Arc::new(Mutex::new(scanned(&tmp, &[]))), cancel: Arc::new(AtomicBool::new(false)) };

        std::fs::remove_dir_all(tmp.join("old")).unwrap();
        std::fs::create_dir_all(tmp.join("new/deeper")).unwrap();
        write(&tmp.join("new/deeper/g"), 70_000);
        write(&tmp.join("file2"), 5_000);
        scan.refresh(tmp.clone());
        let wanted = scanned(&tmp, &[]);
        for _ in 0..100 {
            if lock(&scan.tree).find(&tmp.join("new/deeper")).is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let t = lock(&scan.tree);
        // Walked from above with "new" walked before, it is taken over and adds up the same.
        let again = scanned(&tmp, &[Arc::new(Mutex::new(scanned(&tmp.join("new"), &[])))]);
        assert_eq!(again.dirs[0].size, wanted.dirs[0].size);
        assert!(again.find(&tmp.join("new/deeper")).is_some());
        assert!(t.find(&tmp.join("old")).is_none());
        assert!(t.find(&tmp.join("new/deeper")).is_some());
        assert_eq!(t.dirs[0].size, wanted.dirs[0].size);
        assert_eq!(t.dirs[0].files, wanted.dirs[0].files);
        drop(t);
        std::fs::remove_dir_all(&tmp).unwrap();
    }

    #[test]
    fn a_hard_link_across_a_walk_taken_over_counts_once() {
        let tmp = fresh("links");
        std::fs::create_dir_all(tmp.join("inner")).unwrap();
        write(&tmp.join("inner/f"), 200_000);
        std::fs::hard_link(tmp.join("inner/f"), tmp.join("outside")).unwrap();
        let wanted = scanned(&tmp, &[]);
        // "inner" walked before and taken over: its copy of the file must not count again.
        let again = scanned(&tmp, &[Arc::new(Mutex::new(scanned(&tmp.join("inner"), &[])))]);
        assert_eq!(again.dirs[0].size, wanted.dirs[0].size);
        assert_eq!(again.dirs[0].files, wanted.dirs[0].files);
        assert_eq!(again.dirs[0].files, 1);

        // The folder read again keeps counting it once too.
        let scan = Scan { root: tmp.clone(), tree: Arc::new(Mutex::new(again)), cancel: Arc::new(AtomicBool::new(false)) };
        write(&tmp.join("new"), 4_000);
        scan.refresh(tmp.clone());
        for _ in 0..100 {
            if lock(&scan.tree).dirs[0].files == 2 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let t = lock(&scan.tree);
        assert_eq!(t.dirs[0].files, 2);
        assert_eq!(t.dirs[0].size, scanned(&tmp, &[]).dirs[0].size);
        drop(t);
        std::fs::remove_dir_all(&tmp).unwrap();
    }
}
