//! The tree view (Ctrl+3): the list with its folders opened in place, as in Finder's list view,
//! Dolphin's Details view and Windows Explorer. It is the list in every other way: the same
//! columns, titles, sorting, rows and marking, only each folder has a small triangle before its
//! name, and opening it puts what it holds right under it, a step further in.
//!
//! This module is the tree's state and the arithmetic of it, kept apart from the drawing
//! (`browser::show_rows_view`) so it can be tested without a window. A tab (`panes::Tab`) owns a
//! `Tree`. What the tab's own folder holds stays in its listing, as for the list; what an open
//! folder holds is read here, in the background with the same listing code (`model::spawn_listing`),
//! and laid out as rows under the top level. Those rows continue the tab's index space at
//! `ROW_BASE` (`Tab::entry`), so everything that works on the indices the list draws (marking,
//! the keys, the rubber band, the menus) works on them unchanged.
//!
//! A row's name is its path from the tab's folder ("Photos/2026/rome.jpg"), as a search result's
//! is, because marking is by name and two `notes.txt` in two folders must stay two. The rows show
//! only the last part.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;

use crate::model::{Entry, Listing, ListingState, LoadMsg, SortKey, SortSpec};

/// Where the rows under the top level begin in a tab's index space (`Tab::entry`): far past
/// anything a folder can hold, so a listing still coming in never runs into them.
pub const ROW_BASE: usize = usize::MAX / 2;

/// Opening every level under a folder at once (Shift+click on its triangle, or `*`) stops once
/// this many folders are open, counting the one it began from ...
pub const EXPAND_FOLDERS: usize = 200;
/// ... and leaves a folder closed whose rows would take what is shown under it past this many,
/// so `*` on `/` fills the list with a good look at the top of it and not with the whole disk.
pub const EXPAND_ROWS: usize = 5000;

/// A row under the top level: what it shows, and how many steps in it is (1 for what a folder of
/// the tab's own holds).
pub struct Row {
    pub entry: Entry,
    pub depth: usize,
}

/// A folder read for the tree.
struct Kid {
    /// Its entries, sorted as the tab's are, their names starting with `prefix`.
    listing: Listing,
    /// The name of the folder's own row, which the names of its entries begin with.
    prefix: String,
    rx: Option<Receiver<LoadMsg>>,
    generation: u64,
    /// What a read has brought so far: the rows change once, when all of it is in.
    incoming: Vec<Entry>,
    /// Read again (a change on disk, F5), as against read the first time: what changed is
    /// shown as it is in the list (`Tab::change`).
    reloading: bool,
}

/// Every level under a folder being opened, as its folders are read (`Tree::expand_all`).
struct Expand {
    root: PathBuf,
    /// The folders it opened (not the ones already open).
    opened: HashSet<PathBuf>,
    /// The rows it has shown so far.
    rows: usize,
    show_hidden: bool,
    /// A cap was reached: nothing more is opened.
    full: bool,
}

#[derive(Default)]
pub struct Tree {
    /// The folders open, by their whole path. Kept for as long as the tab lives and whatever
    /// folder it shows, so Back or Forward to a folder finds it opened as it was left, and so is
    /// a subfolder gone into that was open in its parent. Never saved.
    pub open: HashSet<PathBuf>,
    /// Folders opened or closed a moment ago, whose triangle turns and whose rows unfold or fold
    /// away (`browser::tree_motion`). A folder still being read stays here until it is in.
    pub moving: HashSet<PathBuf>,
    /// `*` was pressed in the pane: open every level under the folder at the keys.
    pub star: bool,
    /// Shown as a tree now: the pane is in the tree view and no search takes its place. Set by
    /// the view every frame (`set_on`).
    on: bool,
    /// The folders read for the tree, by path.
    kids: HashMap<PathBuf, Kid>,
    /// Folders closed while still drawn, folding away; their rows go once they have.
    folding: HashSet<PathBuf>,
    /// The rows under the top level, depth first, as `sync` laid them out last.
    rows: Vec<Row>,
    /// Where the rows under each open folder of the top level lie in `rows`, every level under
    /// it included. By path rather than place, so a new order of the top level (a sort, a
    /// folder's size arriving) does not need them laid out again.
    spans: HashMap<PathBuf, Range<usize>>,
    expanding: Option<Expand>,
    /// Something changed what the rows are: they are laid out again at the next `sync`.
    dirty: bool,
    /// The order the folders' entries were last sorted in: key, ascending, folders first.
    sorted_by: Option<(SortKey, bool, bool)>,
    generation: u64,
}

/// Starts reading a folder for the tree; `None` reads nothing (the tests feed `landed`).
pub type Reader<'a> = &'a mut dyn FnMut(&Path, u64) -> Option<Receiver<LoadMsg>>;

impl Tree {
    pub fn is_on(&self) -> bool {
        self.on
    }

    /// Turns the tree on or off for the tab. Off, what was read for it is let go; which
    /// folders are open is kept, for when it is on again.
    pub fn set_on(&mut self, on: bool) {
        if self.on != on {
            self.on = on;
            self.let_go();
        }
    }

    /// The tab shows another folder: the names read for the last one are relative to it, so
    /// they go. What is open stays.
    pub fn reset(&mut self) {
        self.let_go();
    }

    fn let_go(&mut self) {
        self.kids.clear();
        self.folding.clear();
        self.moving.clear();
        self.rows.clear();
        self.spans.clear();
        self.expanding = None;
        self.star = false;
        self.dirty = true;
    }

    /// The row at `i` of the tab's index space, if `i` is one of the tree's.
    pub fn entry(&self, i: usize) -> Option<&Entry> {
        self.rows.get(i.checked_sub(ROW_BASE)?).map(|r| &r.entry)
    }

    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    /// Whether `folder` is open (and not folding away).
    pub fn is_open(&self, folder: &Path) -> bool {
        self.open.contains(folder)
    }

    /// Whether `folder` is open and shows it: one that could not be read is drawn closed, and
    /// opening it reads it again.
    pub fn shows_contents(&self, folder: &Path) -> bool {
        self.open.contains(folder) && self.state(folder) != Some(ListingState::Error)
    }

    /// Open, or still folding away: its rows are laid out.
    fn shows_open(&self, folder: &Path) -> bool {
        self.open.contains(folder) || self.folding.contains(folder)
    }

    /// How far reading `folder` for the tree has got; `None`: it has not been asked for.
    pub fn state(&self, folder: &Path) -> Option<ListingState> {
        self.kids.get(folder).map(|k| k.listing.state)
    }

    /// Why `folder` could not be read, when it could not.
    pub fn error(&self, folder: &Path) -> Option<&str> {
        self.kids.get(folder).and_then(|k| k.listing.error.as_deref())
    }

    /// The sizes of what `folder` holds added up, for the Usage bars of its rows.
    pub fn total(&self, folder: &Path) -> u64 {
        self.kids.get(folder).map_or(0, |k| k.listing.entries.iter().map(|e| e.size).sum())
    }

    /// The folders on screen in the tree, open or folding away, to watch for changes.
    pub fn watched(&self) -> impl Iterator<Item = &Path> {
        self.kids.keys().filter(|p| self.shows_open(p)).map(PathBuf::as_path)
    }

    /// Whether a read of `folder` is still under way.
    pub fn busy(&self, folder: &Path) -> bool {
        self.kids.get(folder).is_some_and(|k| k.rx.is_some())
    }

    /// What was read of `folder`, when it is one of the tree's.
    pub fn listing(&self, folder: &Path) -> Option<&Listing> {
        self.kids.get(folder).map(|k| &k.listing)
    }

    /// The folders' listings, for what is filled in after they are read (folder sizes). Call
    /// `touch` after changing them.
    pub fn listings_mut(&mut self) -> impl Iterator<Item = &mut Listing> {
        self.kids.values_mut().map(|k| &mut k.listing)
    }

    /// The rows are laid out again at the next `sync`.
    pub fn touch(&mut self) {
        self.dirty = true;
    }

    /// Opens `folder`; one that could not be read is read again. Returns whether it was closed.
    pub fn open(&mut self, folder: &Path) -> bool {
        if self.kids.get(folder).is_some_and(|k| k.listing.state == ListingState::Error) {
            self.kids.remove(folder);
            self.moving.insert(folder.to_path_buf());
            self.dirty = true;
        }
        if !self.open.insert(folder.to_path_buf()) {
            return false;
        }
        self.folding.remove(folder);
        self.moving.insert(folder.to_path_buf());
        self.dirty = true;
        true
    }

    /// Closes `folder`; its rows fold away (`settle` lets them go). Returns whether it was open.
    pub fn close(&mut self, folder: &Path) -> bool {
        if !self.open.remove(folder) {
            return false;
        }
        if self.on && self.kids.contains_key(folder) {
            self.folding.insert(folder.to_path_buf());
            self.moving.insert(folder.to_path_buf());
        } else {
            self.moving.remove(folder);
        }
        // Opening every level under it, or under one of its folders, ends here.
        if self.expanding.as_ref().is_some_and(|x| x.root.starts_with(folder)) {
            self.expanding = None;
        }
        self.dirty = true;
        true
    }

    /// `folder` has finished turning: its rows go if it was folding away.
    pub fn settle(&mut self, folder: &Path) {
        self.moving.remove(folder);
        if self.folding.remove(folder) {
            self.dirty = true;
        }
    }

    /// Opens `folder` and, as each level is read, every folder under it, up to the caps
    /// (`EXPAND_FOLDERS`, `EXPAND_ROWS`). Hidden folders only when hidden files are shown; a
    /// folder that is a link is left closed, as a link back up would never end.
    pub fn expand_all(&mut self, folder: &Path, show_hidden: bool) {
        self.open(folder);
        self.expanding = Some(Expand { root: folder.to_path_buf(), opened: HashSet::new(), rows: 0, show_hidden, full: false });
        if self.state(folder) == Some(ListingState::Ready) {
            self.expand_step(folder);
        }
    }

    /// `folder`, under a folder being opened all the way down, has been read: its folders are
    /// opened in turn, and those read already looked into at once.
    fn expand_step(&mut self, folder: &Path) {
        let Some(ex) = self.expanding.as_mut() else { return };
        if !folder.starts_with(&ex.root) {
            return;
        }
        let Some(kid) = self.kids.get(folder).filter(|k| k.listing.state == ListingState::Ready) else {
            self.expand_check();
            return;
        };
        let n = kid.listing.entries.len();
        let mut deeper = Vec::new();
        if folder != ex.root && ex.rows + n > EXPAND_ROWS {
            // Its rows would go past the cap: a folder it opened itself stays closed, and nothing
            // more is opened. What is still on its way is kept if it fits in what is left.
            ex.full = true;
            if ex.opened.remove(folder) {
                self.open.remove(folder);
                self.moving.remove(folder);
                self.kids.remove(folder);
                self.dirty = true;
            }
        } else {
            ex.rows += n;
            for e in kid.listing.entries.iter().filter(|e| e.is_dir && !e.is_symlink && (ex.show_hidden || !e.hidden)) {
                if ex.full || ex.opened.len() + 1 >= EXPAND_FOLDERS {
                    ex.full = true;
                    break;
                }
                if self.open.insert(e.path.clone()) {
                    ex.opened.insert(e.path.clone());
                    self.dirty = true;
                }
                deeper.push(e.path.clone());
            }
        }
        for d in deeper {
            if self.state(&d) == Some(ListingState::Ready) {
                self.expand_step(&d);
            }
        }
        self.expand_check();
    }

    /// Opening all the way down is over once nothing it opened is still being read.
    fn expand_check(&mut self) {
        let Some(ex) = &self.expanding else { return };
        let reading = |p: &PathBuf| self.kids.get(p).is_none_or(|k| k.listing.state == ListingState::Loading);
        if !reading(&ex.root) && !ex.opened.iter().any(reading) {
            self.expanding = None;
        }
    }

    /// Lays the rows out again from `top` (the tab's own entries, in their order) when
    /// something changed, sorting what was read in `sort` when that changed, and starts reading
    /// the open folders not read yet with `read`. Returns whether the rows were laid out again.
    pub fn sync(&mut self, top: &[Entry], sort: SortSpec, read: Reader) -> bool {
        if !self.on {
            return false;
        }
        let by = (sort.key, sort.ascending, crate::model::folders_first());
        if self.sorted_by != Some(by) {
            self.sorted_by = Some(by);
            for kid in self.kids.values_mut() {
                kid.listing.sort = sort;
                kid.listing.apply_sort();
            }
            self.dirty = true;
        }
        if !self.dirty {
            return false;
        }
        self.dirty = false;
        self.rows.clear();
        self.spans.clear();
        let mut missing = Vec::new();
        let (open, folding) = (&self.open, &self.folding);
        let opened = |p: &Path| open.contains(p) || folding.contains(p);
        for e in top {
            if e.is_dir && opened(&e.path) {
                let start = self.rows.len();
                lay_out(&self.kids, &opened, &mut self.rows, &mut missing, &e.path, &e.name, 1);
                if self.rows.len() > start {
                    self.spans.insert(e.path.clone(), start..self.rows.len());
                }
            }
        }
        for (path, prefix) in missing {
            self.generation += 1;
            let generation = self.generation;
            let rx = read(&path, generation);
            let mut listing = Listing::new(path.clone(), generation);
            listing.sort = sort;
            self.kids.insert(path, Kid { listing, prefix, rx, generation, incoming: Vec::new(), reloading: false });
        }
        true
    }

    /// Reads `folder` again if it was read for the tree. Its rows stay as they are until all
    /// of it is in. Returns whether it was.
    pub fn reload(&mut self, folder: &Path, read: Reader) -> bool {
        let Some(kid) = self.kids.get_mut(folder) else { return false };
        self.generation += 1;
        kid.generation = self.generation;
        kid.incoming.clear();
        kid.reloading = kid.listing.state == ListingState::Ready;
        kid.rx = read(folder, self.generation);
        true
    }

    /// Reads every folder shown open again (F5).
    pub fn reload_all(&mut self, read: Reader) {
        let folders: Vec<PathBuf> = self.watched().map(Path::to_path_buf).collect();
        for f in folders {
            self.reload(&f, &mut *read);
        }
    }

    /// Takes in what the reads have brought. Returns whether anything arrived, and whether a
    /// folder read again is in (its change is to be shown).
    pub fn poll(&mut self) -> (bool, bool) {
        let mut done = Vec::new();
        let mut again = Vec::new();
        for (path, kid) in &mut self.kids {
            let Some(rx) = &kid.rx else { continue };
            while let Ok(msg) = rx.try_recv() {
                match msg {
                    LoadMsg::Chunk(g, mut chunk) if g == kid.generation => kid.incoming.append(&mut chunk),
                    LoadMsg::Done(g) if g == kid.generation => {
                        done.push((path.clone(), Ok(std::mem::take(&mut kid.incoming))));
                        break;
                    }
                    LoadMsg::Error(g, e) if g == kid.generation => {
                        done.push((path.clone(), Err(e)));
                        break;
                    }
                    LoadMsg::Again(g, read) if g == kid.generation => {
                        kid.rx = None;
                        kid.reloading = false;
                        again.push((path.clone(), kid.listing.take_again(Some(&kid.prefix), read).is_some()));
                        break;
                    }
                    _ => {}
                }
            }
        }
        let any = !done.is_empty() || !again.is_empty();
        let mut reloaded = false;
        for (path, came_or_went) in again {
            reloaded |= came_or_went;
            self.dirty = true;
            self.expand_step(&path);
        }
        for (path, result) in done {
            reloaded |= self.landed(&path, result);
        }
        (any, reloaded)
    }

    /// `folder` has been read: its entries take their names from its row and are sorted, or it
    /// is marked as unreadable. Returns whether it was a read again.
    fn landed(&mut self, folder: &Path, result: Result<Vec<Entry>, String>) -> bool {
        let Some(kid) = self.kids.get_mut(folder) else { return false };
        kid.rx = None;
        let again = std::mem::take(&mut kid.reloading);
        match result {
            Ok(mut entries) => {
                for e in &mut entries {
                    e.name = format!("{}/{}", kid.prefix, e.name);
                }
                kid.listing.entries = entries;
                kid.listing.state = ListingState::Ready;
                kid.listing.error = None;
                kid.listing.apply_sort();
            }
            Err(e) => {
                kid.listing.entries.clear();
                kid.listing.state = ListingState::Error;
                kid.listing.error = Some(e);
            }
        }
        self.dirty = true;
        self.expand_step(folder);
        again
    }

    /// The entries in the order shown with nothing filtered: each of `top` followed by the rows
    /// under it. What a change is measured against (`Tab::note_change`).
    pub fn flat(&self, top: &[Entry]) -> Vec<Entry> {
        let mut out = Vec::with_capacity(top.len() + self.rows.len());
        for e in top {
            out.push(e.clone());
            if let Some(r) = self.spans.get(&e.path) {
                out.extend(self.rows[r.clone()].iter().map(|r| r.entry.clone()));
            }
        }
        out
    }
}

/// Puts the rows of `folder` (named `name`) and of every open folder under it into `rows`,
/// `depth` steps in. A folder open but not read yet goes into `missing`, with its name.
fn lay_out(
    kids: &HashMap<PathBuf, Kid>,
    open: &dyn Fn(&Path) -> bool,
    rows: &mut Vec<Row>,
    missing: &mut Vec<(PathBuf, String)>,
    folder: &Path,
    name: &str,
    depth: usize,
) {
    let Some(kid) = kids.get(folder) else {
        missing.push((folder.to_path_buf(), name.to_string()));
        return;
    };
    for e in &kid.listing.entries {
        rows.push(Row { entry: e.clone(), depth });
        if e.is_dir && open(&e.path) {
            lay_out(kids, open, rows, missing, &e.path, &e.name, depth + 1);
        }
    }
}

/// What the tree shows, in order, as indices into the tab's index space (the tab's own entries,
/// then the rows from `ROW_BASE`), each with how many steps in it is.
///
/// `shown`: whether an entry is listed at all (hidden files only when they are shown); one that
/// is not takes everything under it along. `matches`: whether the filter (typed letters, a kind,
/// the chooser's) lets it through; a folder it does not is still shown when something open
/// under it is, so a match is never shown without the way to it.
pub fn flatten(top: &[Entry], tree: &Tree, shown: impl Fn(&Entry) -> bool, matches: impl Fn(&Entry) -> bool) -> (Vec<usize>, Vec<usize>) {
    // Everything laid out, depth first: (index, depth, listed, matched).
    let mut all: Vec<(usize, usize, bool, bool)> = Vec::with_capacity(top.len() + tree.rows.len());
    for (i, e) in top.iter().enumerate() {
        all.push((i, 0, shown(e), matches(e)));
        if let Some(r) = tree.spans.get(&e.path) {
            for k in r.clone() {
                let row = &tree.rows[k];
                all.push((ROW_BASE + k, row.depth, shown(&row.entry), matches(&row.entry)));
            }
        }
    }
    // What is under an entry not listed is not listed either.
    let mut cut: Option<usize> = None;
    for item in all.iter_mut() {
        if cut.is_some_and(|d| item.1 > d) {
            item.2 = false;
            continue;
        }
        cut = (!item.2).then_some(item.1);
    }
    // From the end: an entry is kept when it is listed and matches, or something kept is under
    // it. `below[d]`: something at depth `d` was kept since the last entry less deep.
    let deepest = all.iter().map(|a| a.1).max().unwrap_or(0);
    let mut below = vec![false; deepest + 2];
    let mut keep = vec![false; all.len()];
    for (k, &(_, depth, listed, matched)) in all.iter().enumerate().rev() {
        let under = below[depth + 1];
        below[depth + 1..].iter_mut().for_each(|b| *b = false);
        keep[k] = listed && (matched || under);
        if keep[k] {
            below[depth] = true;
        }
    }
    all.iter().zip(keep).filter(|(_, k)| *k).map(|(&(i, d, ..), _)| (i, d)).unzip()
}

/// What Right or Left does in the tree.
#[derive(Debug, PartialEq)]
pub enum Arrow {
    /// Open the folder at this row.
    Open(usize),
    /// Close the folder at this row.
    Close(usize),
    /// Move the marking to this row.
    To(usize),
    /// Out to the parent folder, as Left does in the list: a row of the top level has no
    /// parent row.
    Up,
    Nothing,
}

/// What Right (`right`) or Left does at row `at` of what is shown, `depths` being each row's
/// depth: Right opens a closed folder and goes to the first row in an open one; Left closes an
/// open folder and goes to the folder a row is in, or out of the tab's folder from its top
/// level. A file is never opened by an arrow.
pub fn arrow(depths: &[usize], folder: impl Fn(usize) -> bool, open: impl Fn(usize) -> bool, at: usize, right: bool) -> Arrow {
    let Some(&depth) = depths.get(at) else { return Arrow::Nothing };
    if right {
        if !folder(at) {
            Arrow::Nothing
        } else if !open(at) {
            Arrow::Open(at)
        } else if depths.get(at + 1).is_some_and(|&d| d == depth + 1) {
            Arrow::To(at + 1)
        } else {
            Arrow::Nothing
        }
    } else if folder(at) && open(at) {
        Arrow::Close(at)
    } else {
        (0..at).rev().find(|&i| depths[i] < depth).map_or(Arrow::Up, Arrow::To)
    }
}

/// The part of an entry's name a row shows: the last, in the tree; all of it elsewhere (a
/// search's results show their path, which is the point of them).
pub fn own_name(name: &str, tree: bool) -> &str {
    if tree {
        name.rsplit('/').next().unwrap_or(name)
    } else {
        name
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Meta;

    fn entry(path: &str, is_dir: bool, size: u64) -> Entry {
        let p = PathBuf::from(path);
        let name = p.file_name().unwrap().to_string_lossy().into_owned();
        Entry { hidden: name.starts_with('.'), name, path: p, is_dir, is_symlink: false, size, modified: None, meta: Meta::default() }
    }

    /// A tree on, with `top` and what each folder in `content` holds read already.
    fn read(tree: &mut Tree, top: &[Entry], content: &[(&str, Vec<Entry>)]) {
        tree.set_on(true);
        // Each pass lays out what is read and asks for what is open and not read yet.
        for _ in 0..10 {
            let mut asked = Vec::new();
            tree.sync(top, SortSpec::default(), &mut |p: &Path, _: u64| {
                asked.push(p.to_path_buf());
                None
            });
            if asked.is_empty() {
                break;
            }
            for p in asked {
                let found = content.iter().find(|(f, _)| Path::new(f) == p).map(|(_, e)| e.clone()).unwrap_or_default();
                tree.landed(&p, Ok(found));
            }
        }
    }

    fn names(tree: &Tree, top: &[Entry], (idx, depths): (Vec<usize>, Vec<usize>)) -> Vec<(String, usize)> {
        idx.iter().zip(depths).map(|(&i, d)| (if i >= ROW_BASE { tree.entry(i).unwrap().name.clone() } else { top[i].name.clone() }, d)).collect()
    }

    fn sample() -> (Vec<Entry>, Vec<(&'static str, Vec<Entry>)>) {
        let top = vec![entry("/r/Docs", true, 0), entry("/r/Pics", true, 0), entry("/r/a.txt", false, 5)];
        let content = vec![
            ("/r/Docs", vec![entry("/r/Docs/Old", true, 0), entry("/r/Docs/b.txt", false, 1)]),
            ("/r/Docs/Old", vec![entry("/r/Docs/Old/c.txt", false, 1)]),
            ("/r/Pics", vec![entry("/r/Pics/d.jpg", false, 1)]),
        ];
        (top, content)
    }

    #[test]
    fn open_folders_lay_out_their_rows_under_them_a_step_further_in() {
        let (top, content) = sample();
        let mut tree = Tree::default();
        tree.open(Path::new("/r/Docs"));
        tree.open(Path::new("/r/Docs/Old"));
        read(&mut tree, &top, &content);
        let shown = names(&tree, &top, flatten(&top, &tree, |_| true, |_| true));
        let want = [("Docs", 0), ("Docs/Old", 1), ("Docs/Old/c.txt", 2), ("Docs/b.txt", 1), ("Pics", 0), ("a.txt", 0)];
        assert_eq!(shown, want.iter().map(|(n, d)| (n.to_string(), *d)).collect::<Vec<_>>());
        // A folder open under a closed one stays open, out of sight.
        tree.close(Path::new("/r/Docs"));
        tree.settle(Path::new("/r/Docs"));
        read(&mut tree, &top, &content);
        let shown = names(&tree, &top, flatten(&top, &tree, |_| true, |_| true));
        assert_eq!(shown.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>(), ["Docs", "Pics", "a.txt"]);
        assert!(tree.is_open(Path::new("/r/Docs/Old")));
    }

    #[test]
    fn a_closed_folder_keeps_its_rows_until_it_has_folded_away() {
        let (top, content) = sample();
        let mut tree = Tree::default();
        tree.open(Path::new("/r/Pics"));
        read(&mut tree, &top, &content);
        tree.close(Path::new("/r/Pics"));
        read(&mut tree, &top, &content);
        assert_eq!(flatten(&top, &tree, |_| true, |_| true).0.len(), 4, "still drawn while it folds");
        assert!(!tree.is_open(Path::new("/r/Pics")));
        tree.settle(Path::new("/r/Pics"));
        read(&mut tree, &top, &content);
        assert_eq!(flatten(&top, &tree, |_| true, |_| true).0.len(), 3);
    }

    #[test]
    fn each_level_is_sorted_as_the_list_is() {
        let top = vec![entry("/r/F", true, 0)];
        let content = vec![("/r/F", vec![entry("/r/F/small", false, 1), entry("/r/F/Sub", true, 0), entry("/r/F/big", false, 9), entry("/r/F/mid", false, 5)])];
        let mut tree = Tree::default();
        tree.open(Path::new("/r/F"));
        read(&mut tree, &top, &content);
        let level = |tree: &Tree| tree.rows().iter().map(|r| r.entry.name.clone()).collect::<Vec<_>>();
        assert_eq!(level(&tree), ["F/Sub", "F/big", "F/mid", "F/small"], "folders first, then by name");
        let by_size = SortSpec { key: SortKey::Size, ascending: false };
        tree.sync(&top, by_size, &mut |_: &Path, _: u64| None);
        assert_eq!(level(&tree), ["F/Sub", "F/big", "F/mid", "F/small"], "a new order sorts every level again");
    }

    #[test]
    fn a_filter_keeps_the_folders_on_the_way_to_what_it_finds() {
        let (top, content) = sample();
        let mut tree = Tree::default();
        tree.open(Path::new("/r/Docs"));
        tree.open(Path::new("/r/Docs/Old"));
        tree.open(Path::new("/r/Pics"));
        read(&mut tree, &top, &content);
        let wanted = |e: &Entry| ["c.txt", "Pics"].contains(&own_name(&e.name, true));
        let shown = names(&tree, &top, flatten(&top, &tree, |_| true, wanted));
        assert_eq!(shown.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>(), ["Docs", "Docs/Old", "Docs/Old/c.txt", "Pics"], "Pics matches by its own name");
        // A folder not shown (hidden) takes what is under it along, matches and all.
        let shown = names(&tree, &top, flatten(&top, &tree, |e| !e.name.ends_with("Old"), wanted));
        assert_eq!(shown.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>(), ["Pics"]);
    }

    #[test]
    fn right_and_left_open_close_and_walk_the_levels() {
        // Docs (open), Docs/Old (closed), Docs/b.txt, a.txt
        let depths = [0, 1, 1, 0];
        let folder = |i: usize| i <= 1;
        let open = |i: usize| i == 0;
        assert_eq!(arrow(&depths, folder, open, 1, true), Arrow::Open(1), "Right opens a closed folder");
        assert_eq!(arrow(&depths, folder, open, 0, true), Arrow::To(1), "and goes into an open one");
        assert_eq!(arrow(&depths, folder, open, 2, true), Arrow::Nothing, "a file is not opened");
        assert_eq!(arrow(&depths, folder, open, 0, false), Arrow::Close(0), "Left closes an open folder");
        assert_eq!(arrow(&depths, folder, open, 2, false), Arrow::To(0), "and goes to the folder a row is in");
        assert_eq!(arrow(&depths, folder, open, 1, false), Arrow::To(0));
        assert_eq!(arrow(&depths, folder, open, 3, false), Arrow::Up, "out of the folder from the top level");
        // An open folder with nothing shown in it has nowhere to go.
        assert_eq!(arrow(&[0, 0], |_| true, |i| i == 0, 0, true), Arrow::Nothing);
    }

    #[test]
    fn opening_every_level_stops_at_the_caps() {
        // A folder of 30 folders of 30 folders of 30 files: 931 folders, 27930 rows in all.
        let mut content: Vec<(String, Vec<Entry>)> = Vec::new();
        let sub = |p: &str, n: usize, dirs: bool| (0..n).map(|i| entry(&format!("{p}/{}{i:02}", if dirs { "d" } else { "f" }), dirs, 1)).collect::<Vec<_>>();
        content.push(("/r/top".into(), sub("/r/top", 30, true)));
        for i in 0..30 {
            let a = format!("/r/top/d{i:02}");
            content.push((a.clone(), sub(&a, 30, true)));
            for j in 0..30 {
                let b = format!("{a}/d{j:02}");
                content.push((b.clone(), sub(&b, 30, false)));
            }
        }
        // A link back up is not followed.
        let mut link = entry("/r/top/loop", true, 0);
        link.is_symlink = true;
        content[0].1.push(link);
        let content: Vec<(&str, Vec<Entry>)> = content.iter().map(|(p, e)| (p.as_str(), e.clone())).collect();
        let top = vec![entry("/r/top", true, 0)];
        let mut tree = Tree::default();
        tree.set_on(true);
        tree.expand_all(Path::new("/r/top"), false);
        read(&mut tree, &top, &content);
        assert!(tree.open.len() <= EXPAND_FOLDERS, "{} folders open", tree.open.len());
        assert!(tree.open.len() > 30, "it went more than one level down");
        let rows = flatten(&top, &tree, |_| true, |_| true).0.len() - 1;
        assert!(rows <= EXPAND_ROWS + 31, "{rows} rows");
        assert!(!tree.is_open(Path::new("/r/top/loop")));
        assert!(tree.expanding.is_none(), "it is over once nothing is being read");
        // Opening a folder by hand afterwards opens that one only.
        let closed = (0..30).map(|i| format!("/r/top/d{i:02}")).find(|p| !tree.is_open(Path::new(p)));
        if let Some(p) = closed {
            tree.open(Path::new(&p));
            read(&mut tree, &top, &content);
            assert!(!tree.is_open(&Path::new(&p).join("d00")));
        }
    }

    #[test]
    fn a_folder_that_cannot_be_read_is_shown_closed_and_read_again_when_opened() {
        let top = vec![entry("/r/Locked", true, 0)];
        let mut tree = Tree::default();
        tree.set_on(true);
        tree.open(Path::new("/r/Locked"));
        tree.sync(&top, SortSpec::default(), &mut |_: &Path, _: u64| None);
        tree.landed(Path::new("/r/Locked"), Err("Permission denied".into()));
        assert_eq!(tree.error(Path::new("/r/Locked")), Some("Permission denied"));
        assert!(tree.is_open(Path::new("/r/Locked")) && !tree.shows_contents(Path::new("/r/Locked")));
        tree.open(Path::new("/r/Locked"));
        let mut asked = 0;
        tree.sync(&top, SortSpec::default(), &mut |_: &Path, _: u64| {
            asked += 1;
            None
        });
        assert_eq!(asked, 1, "opened again, it is read again");
        assert_eq!(tree.error(Path::new("/r/Locked")), None);
    }

    #[test]
    fn rows_continue_the_tabs_index_space() {
        let (top, content) = sample();
        let mut tree = Tree::default();
        tree.open(Path::new("/r/Pics"));
        read(&mut tree, &top, &content);
        assert_eq!(tree.entry(ROW_BASE).unwrap().name, "Pics/d.jpg");
        assert_eq!(tree.rows()[0].depth, 1);
        assert!(tree.entry(2).is_none(), "below ROW_BASE is the tab's own listing");
        assert_eq!(own_name("Pics/d.jpg", true), "d.jpg");
        assert_eq!(own_name("Pics/d.jpg", false), "Pics/d.jpg");
    }
}
