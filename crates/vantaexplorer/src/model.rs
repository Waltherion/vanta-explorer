//! Directory listing model. Listing runs on a background thread and streams entries to the
//! UI in chunks, so the first rows appear immediately even in huge directories.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::SystemTime;

const CHUNK: usize = 2048;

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

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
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

    /// Folders before files (the `foldersFirst` setting, on unless turned off), then by the
    /// active key.
    pub fn apply_sort(&mut self) {
        let spec = self.sort;
        let folders_first = FOLDERS_FIRST.load(std::sync::atomic::Ordering::Relaxed);
        // A column sorted by its text (Type, Owner ...): each entry's text found once, not at
        // every comparison.
        if let SortKey::Extra(c) = spec.key {
            // Read in the background: by what is known now, what is not (yet) after the rest
            // whichever way it is sorted, by name.
            if c.probed() {
                let folder = self.path.clone();
                let generation = self.generation;
                let mut keyed: Vec<(Option<f64>, Entry)> = std::mem::take(&mut self.entries)
                    .into_iter()
                    .map(|e| (crate::columns::probe_order(c, &e, &folder, generation, false), e))
                    .collect();
                keyed.sort_by(|(ka, a), (kb, b)| {
                    (if folders_first { b.is_dir.cmp(&a.is_dir) } else { std::cmp::Ordering::Equal })
                        .then_with(|| match (ka, kb) {
                            (Some(x), Some(y)) => {
                                let ord = x.total_cmp(y);
                                if spec.ascending { ord } else { ord.reverse() }
                            }
                            (Some(_), None) => std::cmp::Ordering::Less,
                            (None, Some(_)) => std::cmp::Ordering::Greater,
                            (None, None) => std::cmp::Ordering::Equal,
                        })
                        .then_with(|| natural_cmp(&a.name, &b.name))
                });
                self.entries = keyed.into_iter().map(|(_, e)| e).collect();
                return;
            }
            if c.sorts_by_text() {
                let mut keyed: Vec<(String, Entry)> =
                    std::mem::take(&mut self.entries).into_iter().map(|e| (c.text(&e, "").unwrap_or_default(), e)).collect();
                keyed.sort_by(|(ka, a), (kb, b)| {
                    (if folders_first { b.is_dir.cmp(&a.is_dir) } else { std::cmp::Ordering::Equal }).then_with(|| {
                        let ord = ka.cmp(kb).then_with(|| natural_cmp(&a.name, &b.name));
                        if spec.ascending { ord } else { ord.reverse() }
                    })
                });
                self.entries = keyed.into_iter().map(|(_, e)| e).collect();
                return;
            }
        }
        self.entries.sort_unstable_by(|a, b| {
            (if folders_first { b.is_dir.cmp(&a.is_dir) } else { std::cmp::Ordering::Equal })
                .then_with(|| {
                    let ord = match spec.key {
                        SortKey::Name => natural_cmp(&a.name, &b.name),
                        SortKey::Size => a.size.cmp(&b.size).then_with(|| natural_cmp(&a.name, &b.name)),
                        SortKey::Modified => a.modified.cmp(&b.modified).then_with(|| natural_cmp(&a.name, &b.name)),
                        SortKey::Extra(c) => c.compare(a, b).then_with(|| natural_cmp(&a.name, &b.name)),
                    };
                    if spec.ascending { ord } else { ord.reverse() }
                })
        });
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

/// Case-insensitive compare with numeric runs compared as numbers, so "file2" < "file10".
pub(crate) fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    let mut ai = a.chars().flat_map(|c| c.to_lowercase()).peekable();
    let mut bi = b.chars().flat_map(|c| c.to_lowercase()).peekable();
    loop {
        match (ai.peek().copied(), bi.peek().copied()) {
            (None, None) => return std::cmp::Ordering::Equal,
            (None, Some(_)) => return std::cmp::Ordering::Less,
            (Some(_), None) => return std::cmp::Ordering::Greater,
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                let mut xn: u64 = 0;
                let mut yn: u64 = 0;
                while let Some(d) = ai.peek().and_then(|c| c.to_digit(10)) {
                    xn = xn.saturating_mul(10).saturating_add(d as u64);
                    ai.next();
                }
                while let Some(d) = bi.peek().and_then(|c| c.to_digit(10)) {
                    yn = yn.saturating_mul(10).saturating_add(d as u64);
                    bi.next();
                }
                match xn.cmp(&yn) {
                    std::cmp::Ordering::Equal => {}
                    ord => return ord,
                }
            }
            (Some(x), Some(y)) => {
                match x.cmp(&y) {
                    std::cmp::Ordering::Equal => {
                        ai.next();
                        bi.next();
                    }
                    ord => return ord,
                }
            }
        }
    }
}

/// Spawn a background read of `path`. Chunks arrive on the receiver; poll it from
/// `about_to_wait` and render DIRECTLY on new data (the Wayland on-demand-render trap).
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
            let entry_path = de.path();
            let file_name = de.file_name().to_string_lossy().into_owned();
            let ft = de.file_type().ok();
            let is_symlink = ft.map(|t| t.is_symlink()).unwrap_or(false);
            let meta = de.metadata().ok();
            let is_dir = meta.as_ref().map(|m| m.is_dir()).unwrap_or(false);

            if is_dir && !is_symlink {
                stack.push(entry_path.clone());
            }
            if !file_name.to_lowercase().contains(&needle) {
                continue;
            }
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
            if !query.passes(&entry) {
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
            if crate::recent::is_recent(&path) {
                // Names are what the list selects by: a second file of the same name is told
                // apart by the folder it is in.
                let mut names = std::collections::HashSet::new();
                for (real_path, used) in crate::recent::list() {
                    let mut name = real_path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    if !names.insert(name.clone()) {
                        let folder = real_path.parent().and_then(Path::file_name).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                        name = format!("{name} ({folder})");
                        names.insert(name.clone());
                    }
                    let hidden = name.starts_with('.');
                    let meta = real_path.metadata().or_else(|_| real_path.symlink_metadata()).ok();
                    let is_dir = meta.as_ref().map(|m| m.is_dir()).unwrap_or(false);
                    let is_symlink = real_path.symlink_metadata().map(|m| m.file_type().is_symlink()).unwrap_or(false);
                    let mut meta_extra = Meta::read(&real_path, meta.as_ref(), is_symlink, false);
                    meta_extra.used = Some(used);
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
                let hidden = name.starts_with('.');
                let ft = dent.file_type().ok();
                let is_symlink = ft.map(|t| t.is_symlink()).unwrap_or(false);
                // metadata() follows symlinks, so a link to a directory browses like one.
                let meta = dent.path().metadata().or_else(|_| dent.metadata()).ok();
                let is_dir = meta.as_ref().map(|m| m.is_dir()).unwrap_or(false);
                batch.push(Entry {
                    meta: Meta::read(&dent.path(), meta.as_ref(), is_symlink, trash_view),
                    path: dent.path(),
                    is_dir,
                    is_symlink,
                    size: meta.as_ref().map(|m| m.len()).unwrap_or(0),
                    modified: meta.and_then(|m| m.modified().ok()),
                    hidden,
                    name,
                });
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
