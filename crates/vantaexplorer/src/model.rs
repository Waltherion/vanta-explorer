//! Directory listing model. Listing runs on a background thread and streams entries to the
//! UI in chunks, so the first rows appear immediately even in huge directories.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::SystemTime;

pub(crate) use crate::order::natural_cmp;

const CHUNK: usize = 2048;
/// With what changed in a folder, up to this many folders and links are read again.
const AGAIN: usize = 500;

#[derive(Clone)]
pub struct Entry {
    pub name: String,
    pub path: PathBuf,
    pub is_dir: bool,
    pub is_symlink: bool,
    pub size: u64,
    pub modified: Option<SystemTime>,
    pub hidden: bool,
    /// What else the listing read, for the columns beyond these.
    pub meta: Meta,
}

/// What the optional columns show that the listing reads anyway (`stat`), and in the trash
/// where each item came from.
#[derive(Clone, Default)]
pub struct Meta {
    pub created: Option<SystemTime>,
    pub accessed: Option<SystemTime>,
    /// When anything about it last changed (ctime), as a stamp for its comment and tags
    /// (`xdg::stamp`).
    pub changed: u64,
    /// Permission bits and file type (`st_mode`).
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    /// Where a symbolic link points.
    pub target: Option<PathBuf>,
    /// In the trash: where it was, and when it was trashed.
    pub trashed: Option<(PathBuf, SystemTime)>,
    /// In Recent Files: when it was last opened, or came into Downloads.
    pub used: Option<SystemTime>,
    /// A symbolic link whose target is not there, found as the folder is read.
    pub broken_link: bool,
    /// Found by searching the contents: the first line that holds what was looked for, with
    /// its number.
    pub hit: Option<(u32, String)>,
}

impl Meta {
    /// From the entry's metadata (following a link), the link itself when it is one, and the
    /// trashinfo when it lies in a trash.
    pub fn read(path: &Path, meta: Option<&std::fs::Metadata>, is_symlink: bool, in_trash: bool) -> Self {
        use std::os::unix::fs::MetadataExt;
        let Some(m) = meta else { return Meta::default() };
        Meta {
            created: m.created().ok(),
            accessed: m.accessed().ok(),
            changed: crate::xdg::stamp(m),
            mode: m.mode(),
            uid: m.uid(),
            gid: m.gid(),
            target: if is_symlink { std::fs::read_link(path).ok() } else { None },
            trashed: if in_trash { crate::fileops::trash_origin(path) } else { None },
            used: None,
            broken_link: is_symlink && std::fs::metadata(path).is_err(),
            hit: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SortKey {
    Name,
    Size,
    Modified,
    /// One of the optional columns (`columns::Column::sortable`).
    Extra(crate::columns::Column),
}

impl SortKey {
    /// Which way a click on its title sorts first: dates newest first and sizes biggest first,
    /// which is what one looks for there; names and the rest A to Z.
    pub fn first_ascending(self) -> bool {
        use crate::columns::Column;
        !matches!(
            self,
            SortKey::Size | SortKey::Modified | SortKey::Extra(Column::Created | Column::Accessed | Column::DeletedOn | Column::Used | Column::Usage)
        )
    }
}

#[derive(Clone, Copy)]
pub struct SortSpec {
    pub key: SortKey,
    pub ascending: bool,
}

impl Default for SortSpec {
    fn default() -> Self {
        Self { key: SortKey::Name, ascending: true }
    }
}

pub enum LoadMsg {
    Chunk(u64, Vec<Entry>),
    Done(u64),
    Error(u64, String),
    /// Some of the folder's entries read again, by the names they have on the disk; none: gone.
    Again(u64, Vec<(OsString, Option<Entry>)>),
}

#[derive(PartialEq, Eq, Clone, Copy)]
pub enum ListingState {
    Loading,
    Ready,
    Error,
}

pub struct Listing {
    pub path: PathBuf,
    pub entries: Vec<Entry>,
    pub state: ListingState,
    /// Entries are the PREVIOUS listing, kept on screen while a reload streams in, so a
    /// refresh does not blink the view empty. Cleared when the first fresh chunk lands.
    pub stale: bool,
    pub error: Option<String>,
    #[allow(dead_code)] // bookkeeping; read via Tab::generation matching
    pub generation: u64,
    pub sort: SortSpec,
    /// Sorting by a column read in the background (`columns::sort_as_read`): how many entries'
    /// values were known at the last sort, and when that was.
    pub probe_known: usize,
    pub probe_sorted_at: Option<std::time::Instant>,
    /// The probe revision last looked at, and whether every value was known then.
    pub probe_rev: Option<u64>,
    pub probe_done: bool,
}

impl Listing {
    pub fn new(path: PathBuf, generation: u64) -> Self {
        Self {
            path,
            entries: Vec::new(),
            state: ListingState::Loading,
            stale: false,
            error: None,
            generation,
            sort: SortSpec::default(),
            probe_known: 0,
            probe_sorted_at: None,
            probe_rev: None,
            probe_done: false,
        }
    }

    /// What to read again when `changed` did: that, and the folders and links, which change
    /// with what is in them without the folder being told. None when all of it is read as well.
    pub fn names_to_read(&self, changed: &HashSet<OsString>) -> Option<Vec<OsString>> {
        if self.state != ListingState::Ready || self.stale {
            return None;
        }
        let others = self.entries.iter().filter(|e| e.is_dir || e.is_symlink).filter_map(|e| e.path.file_name()).filter(|n| !changed.contains(*n));
        let others: Vec<OsString> = others.take(AGAIN + 1).map(OsStr::to_os_string).collect();
        let others = if others.len() > AGAIN { Vec::new() } else { others };
        Some(changed.iter().cloned().chain(others).collect())
    }

    /// Takes in entries read again (`LoadMsg::Again`), their names after `prefix` in the tree.
    /// The listing as it was, when something came or went.
    pub fn take_again(&mut self, prefix: Option<&str>, read: Vec<(OsString, Option<Entry>)>) -> Option<Vec<Entry>> {
        let mut read: HashMap<OsString, Option<Entry>> = read.into_iter().collect();
        let found: Vec<Option<bool>> = self.entries.iter().map(|e| read.get(e.path.file_name()?).map(Option::is_some)).collect();
        let stay = found.iter().filter(|f| **f == Some(true)).count();
        let come = read.values().filter(|e| e.is_some()).count() > stay;
        let before = (come || found.contains(&Some(false))).then(|| self.entries.clone());
        let named = |mut e: Entry| {
            if let Some(p) = prefix {
                e.name = format!("{p}/{}", e.name);
            }
            e
        };
        self.entries.retain_mut(|e| match e.path.file_name().and_then(|n| read.remove(n)) {
            Some(Some(new)) => {
                *e = named(new);
                true
            }
            Some(None) => false,
            None => true,
        });
        self.entries.extend(read.into_values().flatten().map(named));
        self.apply_sort();
        before
    }

    /// Folders before files (the `foldersFirst` setting, on unless turned off), then by the
    /// active key.
    pub fn apply_sort(&mut self) {
        use crate::order::arrange;
        let SortSpec { key, ascending } = self.sort;
        let folders_first = folders_first();
        let way = |ord: Ordering| if ascending { ord } else { ord.reverse() };
        let entries = &mut self.entries;
        match key {
            SortKey::Name => arrange(entries, folders_first, !ascending, |_| (), |_, _| Ordering::Equal),
            SortKey::Size => arrange(entries, folders_first, !ascending, |e| e.size, |a, b| way(a.0.cmp(b.0))),
            SortKey::Modified => arrange(entries, folders_first, !ascending, |e| e.modified, |a, b| way(a.0.cmp(b.0))),
            // Read in the background: by what is known now, what is not (yet) after the rest
            // whichever way it is sorted, by name.
            SortKey::Extra(c) if c.probed() => {
                let (folder, generation) = (&self.path, self.generation);
                arrange(entries, folders_first, false, |e| crate::columns::probe_order(c, e, folder, generation, false), |a, b| match (a.0, b.0) {
                    (Some(x), Some(y)) => way(x.total_cmp(y)),
                    (Some(_), None) => Ordering::Less,
                    (None, Some(_)) => Ordering::Greater,
                    (None, None) => Ordering::Equal,
                });
            }
            SortKey::Extra(c) if c.sorts_by_text() => arrange(entries, folders_first, !ascending, |e| c.text(e, "").unwrap_or_default(), |a, b| way(a.0.cmp(b.0))),
            SortKey::Extra(c) => arrange(entries, folders_first, !ascending, |_| (), |a, b| way(c.compare(a.1, b.1))),
        }
    }
}

static FOLDERS_FIRST: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

/// Whether folders sort before files (the `foldersFirst` setting). Returns whether it changed,
/// so the listings shown can be sorted again.
pub fn set_folders_first(on: bool) -> bool {
    FOLDERS_FIRST.swap(on, std::sync::atomic::Ordering::Relaxed) != on
}

/// Whether folders sort before files now, for a sort kept elsewhere to notice it changed.
pub fn folders_first() -> bool {
    FOLDERS_FIRST.load(std::sync::atomic::Ordering::Relaxed)
}

/// Whether `name` has `needle` (in small letters) in it, whichever letters it is written in.
fn contains_lower(name: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    if !name.is_ascii() || !needle.is_ascii() {
        return name.to_lowercase().contains(needle);
    }
    name.as_bytes().windows(needle.len()).any(|w| w.eq_ignore_ascii_case(needle.as_bytes()))
}

/// Walk `root` depth-first, emitting entries whose file name contains `needle`.
///
/// `Entry::name` carries the path RELATIVE to the root, not the bare file name. That is
/// load-bearing: selection is name-keyed (`Tab::selection: HashSet<String>`), so two
/// `report.txt` in different subfolders would otherwise collide into one selectable item.
/// It doubles as the only indication of where a hit actually lives.
///
/// Symlinked directories are not descended into, a single loop would hang the walk.
fn walk_search(root: &Path, needle: &str, generation: u64, tx: &Sender<LoadMsg>) {
    let query = crate::filter::Query::parse(needle);
    let needle = query.text.clone();
    let mut batch = Vec::with_capacity(CHUNK);
    let mut stack = vec![root.to_path_buf()];

    while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for de in rd.flatten() {
            let file_name = de.file_name();
            let file_name = file_name.to_string_lossy();
            // As the folder itself tells it (`d_type`): only what is found is looked up on the
            // disk, which on a cold one is most of the time.
            let ft = de.file_type().ok();
            let is_symlink = ft.is_some_and(|t| t.is_symlink());
            let is_dir = ft.is_some_and(|t| t.is_dir());

            if is_dir {
                stack.push(de.path());
            }
            if !contains_lower(&file_name, &needle) || !query.passes_name(&file_name, is_dir) {
                continue;
            }
            let entry_path = de.path();
            let meta = de.metadata().ok();
            let rel = entry_path
                .strip_prefix(root)
                .unwrap_or(&entry_path)
                .to_string_lossy()
                .into_owned();
            let entry = Entry {
                meta: Meta::read(&entry_path, meta.as_ref(), is_symlink, false),
                path: entry_path,
                is_dir,
                is_symlink,
                size: meta.as_ref().map(|m| m.len()).unwrap_or(0),
                modified: meta.and_then(|m| m.modified().ok()),
                // Judged on the file's own name: a hit inside a visible folder is not hidden
                // just because its relative path has no leading dot.
                hidden: file_name.starts_with('.'),
                name: rel,
            };
            if !query.passes_facts(&entry) {
                continue;
            }
            batch.push(entry);
            if batch.len() >= CHUNK {
                // A failed send means the tab moved on; stop walking rather than finish a
                // search nobody is waiting for.
                if tx.send(LoadMsg::Chunk(generation, std::mem::take(&mut batch))).is_err() {
                    return;
                }
                batch.reserve(CHUNK);
            }
        }
    }
    if !batch.is_empty() {
        let _ = tx.send(LoadMsg::Chunk(generation, batch));
    }
}

/// The drive a trashed file's trash is on, by its folder's name: `data1` for
/// `/mnt/data1/.Trash-1000/files/x` and `/mnt/data1/.Trash/1000/files/x`.
fn trash_drive(file: &Path) -> String {
    let root = file.parent().and_then(Path::parent);
    let drive = match root {
        Some(r) if r.file_name().is_some_and(|n| n.to_string_lossy().starts_with(".Trash-")) => r.parent(),
        Some(r) => r.parent().and_then(Path::parent),
        None => None,
    };
    drive.and_then(Path::file_name).map_or_else(|| "/".into(), |n| n.to_string_lossy().into_owned())
}

/// Spawn a background read of `path`. Chunks arrive on the receiver; poll it from
/// `about_to_wait` and render DIRECTLY on new data (the Wayland on-demand-render trap).
pub fn spawn_listing(path: PathBuf, generation: u64, search: Option<String>, admin: bool) -> Receiver<LoadMsg> {
    spawn_listing_in(path, generation, search, admin, false)
}

/// As `spawn_listing`; with `contents`, the search looks inside the files (`contents`).
pub fn spawn_listing_in(path: PathBuf, generation: u64, search: Option<String>, admin: bool, contents: bool) -> Receiver<LoadMsg> {
    let (tx, rx): (Sender<LoadMsg>, Receiver<LoadMsg>) = channel();
    std::thread::Builder::new()
        .name("vx-list".into())
        .spawn(move || {
            let mut batch = Vec::with_capacity(CHUNK);
            // An administrator tab reads through the helper, once the password is given; the
            // tab is read again when it is (see `admin::take_ready`).
            if admin && search.as_deref().is_none_or(str::is_empty) {
                if crate::admin::starting() {
                    let _ = tx.send(LoadMsg::Error(generation, "Waiting for the administrator password".into()));
                    return;
                }
                match crate::admin::list(&path) {
                    Ok(entries) => {
                        for chunk in entries.chunks(CHUNK) {
                            let _ = tx.send(LoadMsg::Chunk(generation, chunk.to_vec()));
                        }
                        let _ = tx.send(LoadMsg::Done(generation));
                    }
                    Err(e) => {
                        let _ = tx.send(LoadMsg::Error(generation, e));
                    }
                }
                return;
            }
            if let Some(needle) = search.filter(|n| !n.is_empty()) {
                if contents {
                    crate::contents::search(&path, &needle, generation, &tx);
                } else {
                    walk_search(&path, &needle, generation, &tx);
                }
                let _ = tx.send(LoadMsg::Done(generation));
                return;
            }
            // Inside an archive, or the archive itself: its members, as a folder's entries.
            if let Some((archive, inner)) = crate::archive::split(&path) {
                match crate::archive::list(&archive, &inner) {
                    Ok(found) => {
                        let batch: Vec<Entry> = found
                            .into_iter()
                            .map(|(name, is_dir, size, modified)| Entry {
                                path: path.join(&name),
                                hidden: name.starts_with('.'),
                                name,
                                is_dir,
                                is_symlink: false,
                                size,
                                modified,
                                meta: Meta::default(),
                            })
                            .collect();
                        let _ = tx.send(LoadMsg::Chunk(generation, batch));
                        let _ = tx.send(LoadMsg::Done(generation));
                    }
                    Err(e) => {
                        let _ = tx.send(LoadMsg::Error(generation, e));
                    }
                }
                return;
            }
            if crate::tags::is_gathered(&path) {
                let found: Vec<(PathBuf, Option<SystemTime>)> = match crate::tags::of_place(&path) {
                    Some(tag) => crate::tags::list(&tag).into_iter().map(|p| (p, None)).collect(),
                    None => crate::recent::list().into_iter().map(|(p, t)| (p, Some(t))).collect(),
                };
                // Names are what the list selects by: a second file of the same name is told
                // apart by the folder it is in.
                let mut names = std::collections::HashSet::new();
                for (real_path, used) in found {
                    let mut name = real_path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    if !names.insert(name.clone()) {
                        let folder = real_path.parent().and_then(Path::file_name).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                        name = format!("{name} ({folder})");
                        // Two folders of the same name as well: numbered.
                        let base = name.clone();
                        let mut n = 2;
                        while !names.insert(name.clone()) {
                            name = format!("{base} {n}");
                            n += 1;
                        }
                    }
                    let hidden = name.starts_with('.');
                    let meta = real_path.metadata().or_else(|_| real_path.symlink_metadata()).ok();
                    let is_dir = meta.as_ref().map(|m| m.is_dir()).unwrap_or(false);
                    let is_symlink = real_path.symlink_metadata().map(|m| m.file_type().is_symlink()).unwrap_or(false);
                    let mut meta_extra = Meta::read(&real_path, meta.as_ref(), is_symlink, false);
                    meta_extra.used = used;
                    batch.push(Entry {
                        meta: meta_extra,
                        path: real_path,
                        is_dir,
                        is_symlink,
                        size: meta.as_ref().map(|m| m.len()).unwrap_or(0),
                        modified: meta.and_then(|m| m.modified().ok()),
                        hidden,
                        name,
                    });
                    if batch.len() >= CHUNK {
                        if tx.send(LoadMsg::Chunk(generation, std::mem::take(&mut batch))).is_err() {
                            return;
                        }
                        batch.reserve(CHUNK);
                    }
                }
            } else {
                let rd = match std::fs::read_dir(&path) {
                    Ok(rd) => rd,
                    Err(e) => {
                        let _ = tx.send(LoadMsg::Error(generation, e.to_string()));
                        return;
                    }
                };
                // The trash view: the home trash, and after it the trash of every other drive.
                let trash_view = crate::fileops::in_trash(&path);
                let others: Vec<std::fs::ReadDir> = if trash_view {
                    crate::fileops::trash_folders().iter().skip(1).filter_map(|t| std::fs::read_dir(t.join("files")).ok()).collect()
                } else {
                    Vec::new()
                };
                // In the trash, two drives' trashes can hold the same name. Names are what the
                // list selects by, so the second is told apart by its drive.
                let mut trash_names = std::collections::HashSet::new();
                for dent in rd.flatten().chain(others.into_iter().flat_map(|r| r.flatten())) {
                let mut name = dent.file_name().to_string_lossy().into_owned();
                if trash_view && !trash_names.insert(name.clone()) {
                    name = format!("{name} ({})", trash_drive(&dent.path()));
                    trash_names.insert(name.clone());
                }
                let is_symlink = dent.file_type().is_ok_and(|t| t.is_symlink());
                let at = dent.path();
                // Looked up from the open folder (`statx` on its descriptor), so the kernel does
                // not walk the whole path again for every file. Only a link by its path, which
                // is followed: one to a directory browses like one.
                let meta = if is_symlink { at.metadata().or_else(|_| dent.metadata()) } else { dent.metadata() }.ok();
                batch.push(entry(at, name, is_symlink, meta, trash_view));
                if batch.len() >= CHUNK {
                    if tx.send(LoadMsg::Chunk(generation, std::mem::take(&mut batch))).is_err() {
                        return; // listing superseded; stop reading
                    }
                    batch.reserve(CHUNK);
                }
            }
            }
            if !batch.is_empty() {
                let _ = tx.send(LoadMsg::Chunk(generation, batch));
            }
            let _ = tx.send(LoadMsg::Done(generation));
        })
        .expect("spawn listing thread");
    rx
}

/// One entry of a folder, from its metadata (what it points to, for a link).
fn entry(path: PathBuf, name: String, is_symlink: bool, meta: Option<std::fs::Metadata>, in_trash: bool) -> Entry {
    Entry {
        meta: Meta::read(&path, meta.as_ref(), is_symlink, in_trash),
        path,
        is_dir: meta.as_ref().is_some_and(|m| m.is_dir()),
        is_symlink,
        size: meta.as_ref().map_or(0, |m| m.len()),
        modified: meta.and_then(|m| m.modified().ok()),
        hidden: name.starts_with('.'),
        name,
    }
}

/// Reads only what has these names in `folder` again, on a thread, for `LoadMsg::Again`.
pub fn spawn_names(folder: PathBuf, generation: u64, names: Vec<OsString>) -> Receiver<LoadMsg> {
    let (tx, rx) = channel();
    std::thread::Builder::new()
        .name("vx-list".into())
        .spawn(move || {
            let read = |name: OsString| {
                let path = folder.join(&name);
                let found = path.symlink_metadata().ok().map(|own| {
                    let link = own.is_symlink();
                    let meta = if link { path.metadata().unwrap_or(own) } else { own };
                    entry(path, name.to_string_lossy().into_owned(), link, Some(meta), false)
                });
                (name, found)
            };
            let _ = tx.send(LoadMsg::Again(generation, names.into_iter().map(read).collect()));
        })
        .expect("spawn listing thread");
    rx
}

/// Files, folders, and the byte total of the FILES ONLY.
///
/// A directory's `size` is its inode, 4 KiB or so on most filesystems, and has nothing to
/// do with what is inside it. Summing it with real file sizes produced a total that was
/// neither the files nor the contents, just quietly wrong by a few KiB per folder. Callers
/// report the folder count separately rather than pretend to a number they do not have;
/// getting the real one means walking every tree, which `dir_size` does for ONE target at a
/// time and cannot do for a live selection.
pub fn selection_totals<'a>(entries: impl Iterator<Item = &'a Entry>) -> (usize, usize, u64) {
    let mut files = 0usize;
    let mut dirs = 0usize;
    let mut bytes = 0u64;
    for e in entries {
        if e.is_dir {
            dirs += 1;
        } else {
            files += 1;
            bytes += e.size;
        }
    }
    (files, dirs, bytes)
}

pub fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 6] = ["B", "KiB", "MiB", "GiB", "TiB", "PiB"];
    let mut v = bytes as f64;
    let mut unit = 0;
    while v >= 1024.0 && unit < UNITS.len() - 1 {
        v /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{v:.1} {}", UNITS[unit])
    }
}

/// Absolute local date/time via the configured strftime pattern. Deliberately never
/// relative ("3 d ago"): the Modified column shows real dates, and chrono handles
/// the local timezone and DST that hand-rolled epoch arithmetic would get wrong.
pub fn format_mtime(t: Option<SystemTime>, fmt: &str) -> String {
    let Some(t) = t else { return String::new() };
    let dt: chrono::DateTime<chrono::Local> = t.into();
    dt.format(fmt).to_string()
}

pub fn state_dir() -> Option<PathBuf> {
    std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")))
        .map(|p| p.join("vantaexplorer"))
}

#[cfg(test)]
mod search_tests {
    use super::*;

    fn collect(root: &Path, needle: &str) -> Vec<String> {
        let (tx, rx) = channel();
        walk_search(root, needle, 1, &tx);
        drop(tx);
        let mut names = Vec::new();
        while let Ok(LoadMsg::Chunk(_, batch)) = rx.recv() {
            names.extend(batch.into_iter().map(|e| e.name));
        }
        names.sort();
        names
    }

    /// The reason results are keyed by relative path: selection is name-keyed, so two files
    /// called the same thing in different subfolders must stay distinguishable.
    #[test]
    fn same_name_in_two_branches_stays_distinct() {
        let tmp = std::env::temp_dir().join(format!("vantaexplorer-search-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(tmp.join("a/deep")).unwrap();
        std::fs::create_dir_all(tmp.join("b")).unwrap();
        std::fs::write(tmp.join("a/deep/rapport.txt"), "x").unwrap();
        std::fs::write(tmp.join("b/rapport.txt"), "x").unwrap();
        std::fs::write(tmp.join("andet.md"), "x").unwrap();

        let hits = collect(&tmp, "rapport");
        assert_eq!(hits, vec!["a/deep/rapport.txt", "b/rapport.txt"]);

        // Case-insensitive, and it reaches the top level too.
        assert_eq!(collect(&tmp, "ANDET"), vec!["andet.md"]);
        assert!(collect(&tmp, "findes-ikke").is_empty());

        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// A symlinked directory pointing at its own ancestor must not send the walk into a loop.
    /// In `VANTAEXPLORER_MEASURE`, or ~/Projects: a name few have, and one with a condition that
    /// needs every file looked at.
    #[test]
    #[ignore = "measures"]
    fn measure_searching() {
        let root = std::env::var_os("VANTAEXPLORER_MEASURE").map_or_else(|| crate::panes::home_dir().join("Projects"), PathBuf::from);
        for needle in ["cargo.toml", "ext:rs", "size:>10m"] {
            let mut best = std::time::Duration::MAX;
            let mut hits = 0;
            for _ in 0..5 {
                let t = std::time::Instant::now();
                hits = collect(&root, needle).len();
                best = best.min(t.elapsed());
            }
            println!("{needle}: {hits} found in {best:?}");
        }
    }

    /// A link is listed as what it points to, and as itself when that is not there.
    #[test]
    fn a_folder_lists_what_its_links_point_to() {
        let tmp = std::env::temp_dir().join(format!("vx-listing-links-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(tmp.join("folder")).unwrap();
        std::fs::write(tmp.join("file"), "12345").unwrap();
        for (to, link) in [("folder", "to folder"), ("file", "to file"), ("nowhere", "dead")] {
            std::os::unix::fs::symlink(tmp.join(to), tmp.join(link)).unwrap();
        }
        let found: Vec<Entry> = spawn_listing(tmp.clone(), 1, None, false).iter().flat_map(|m| if let LoadMsg::Chunk(_, e) = m { e } else { Vec::new() }).collect();
        let get = |n: &str| found.iter().find(|e| e.name == n).unwrap();
        assert_eq!(found.len(), 5);
        assert!(get("folder").is_dir && get("to folder").is_dir && get("to folder").is_symlink);
        assert!(!get("file").is_symlink && get("file").size == 5 && get("to file").size == 5);
        assert!(get("dead").meta.broken_link && !get("dead").is_dir && !get("to file").meta.broken_link);
        assert_eq!(get("to file").meta.target.as_deref(), Some(tmp.join("file").as_path()));
        // Read again by name, each is the same as listed.
        let names = found.iter().map(|e| e.name.clone().into()).collect();
        for m in spawn_names(tmp.clone(), 1, names).iter() {
            let LoadMsg::Again(_, again) = m else { panic!("not what was asked for") };
            for (name, e) in again {
                let (e, was) = (e.unwrap(), get(name.to_str().unwrap()));
                assert_eq!((e.is_dir, e.is_symlink, e.size, e.modified, e.meta.broken_link), (was.is_dir, was.is_symlink, was.size, was.modified, was.meta.broken_link));
            }
        }
        std::fs::remove_dir_all(&tmp).unwrap();
    }

    /// A folder of 50,000 files, some steps down as folders are.
    #[test]
    #[ignore = "measures"]
    fn measure_listing() {
        let top = crate::panes::home_dir().join(format!(".cache/vx-listing-measure-{}", std::process::id()));
        let dir = top.join("some/steps/further/down/as/folders/are");
        std::fs::create_dir_all(&dir).unwrap();
        for i in 0..50_000 {
            std::fs::write(dir.join(format!("file {i}.txt")), "").unwrap();
        }
        let list = || {
            let t = std::time::Instant::now();
            let rx = spawn_listing(dir.clone(), 1, None, false);
            let found: usize = rx.iter().map(|m| if let LoadMsg::Chunk(_, e) = m { e.len() } else { 0 }).sum();
            assert_eq!(found, 50_000);
            t.elapsed()
        };
        println!("50,000 files listed in {:?}", (0..15).map(|_| list()).min().unwrap());
        std::fs::remove_dir_all(&top).unwrap();
    }

    #[test]
    #[cfg(unix)]
    fn symlink_loop_terminates() {
        let tmp = std::env::temp_dir().join(format!("vantaexplorer-loop-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(tmp.join("sub")).unwrap();
        std::fs::write(tmp.join("sub/mål.txt"), "x").unwrap();
        std::os::unix::fs::symlink(&tmp, tmp.join("sub/loop")).unwrap();

        assert_eq!(collect(&tmp, "mål"), vec!["sub/mål.txt"]);
        let _ = std::fs::remove_dir_all(&tmp);
    }
}

#[cfg(test)]
mod selection_tests {
    use super::*;

    #[test]
    fn a_trashed_file_is_told_apart_by_its_drive() {
        assert_eq!(trash_drive(Path::new("/mnt/data1/.Trash-1000/files/a.txt")), "data1");
        assert_eq!(trash_drive(Path::new("/mnt/data1/.Trash/1000/files/a.txt")), "data1");
        assert_eq!(trash_drive(Path::new("/.Trash-1000/files/a.txt")), "/");
    }

    fn entry(name: &str, is_dir: bool, size: u64) -> Entry {
        Entry {
            path: PathBuf::from(name),
            name: name.into(),
            is_dir,
            is_symlink: false,
            size,
            modified: None,
            hidden: false,
            meta: Default::default(),
        }
    }

    /// Sorting by a column read in the background: by the values known, what is not known
    /// last in both directions, folders first.
    #[test]
    fn a_column_read_in_the_background_sorts_what_is_known() {
        use crate::columns::Column;
        use crate::probe::{insert_known, Kind, Value};
        let dir = "/vx-sort-test";
        let mut l = Listing::new(PathBuf::from(dir), 0);
        let file = |n: &str| Entry { path: PathBuf::from(format!("{dir}/{n}")), ..entry(n, false, 1) };
        l.entries = vec![file("a.png"), file("b.png"), file("c.png"), file("d.txt"), Entry { path: PathBuf::from(format!("{dir}/z")), ..entry("z", true, 1) }];
        insert_known(Path::new(&format!("{dir}/a.png")), Kind::Media, 0, Value::Media(Some((1920, 1080)), None, None));
        insert_known(Path::new(&format!("{dir}/b.png")), Kind::Media, 0, Value::Media(Some((3840, 2160)), None, None));
        let names = |l: &Listing| l.entries.iter().map(|e| e.name.clone()).collect::<Vec<_>>();
        l.sort = SortSpec { key: SortKey::Extra(Column::Dimensions), ascending: false };
        l.apply_sort();
        assert_eq!(names(&l), ["z", "b.png", "a.png", "c.png", "d.txt"]);
        l.sort.ascending = true;
        l.apply_sort();
        assert_eq!(names(&l), ["z", "a.png", "b.png", "c.png", "d.txt"], "not known stays last");
    }

    /// The bug this guards: a directory's `size` is its inode, so summing it with file sizes
    /// added a few KiB of nonsense per folder to every mixed selection.
    #[test]
    fn folder_inodes_are_not_counted_as_content() {
        let items = [
            entry("a.txt", false, 1000),
            entry("photos", true, 4096),
            entry("b.txt", false, 500),
            entry("docs", true, 4096),
        ];
        let (files, dirs, bytes) = selection_totals(items.iter());
        assert_eq!((files, dirs), (2, 2));
        assert_eq!(bytes, 1500, "folder inodes must not be in the byte total");
    }

    #[test]
    fn files_only_and_folders_only() {
        let files = [entry("a", false, 7), entry("b", false, 3)];
        assert_eq!(selection_totals(files.iter()), (2, 0, 10));

        let dirs = [entry("x", true, 4096)];
        assert_eq!(selection_totals(dirs.iter()), (0, 1, 0));

        assert_eq!(selection_totals([].iter()), (0, 0, 0));
    }
}
