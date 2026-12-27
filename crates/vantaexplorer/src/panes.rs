//! Pane split tree (1-4 panes, free horizontal/vertical splits) + per-pane tabs.
//! Layout, open paths and active tab persist to ~/.local/state/vantaexplorer/session.json.

use crate::watch::Changed;
use crate::model::{spawn_listing, Listing, ListingState, LoadMsg};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SplitDir {
    Horizontal, // side by side (vertical divider)
    Vertical,   // stacked (horizontal divider)
}

/// Where a dragged tab was dropped.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TabDrop {
    /// In pane `.0`'s tab strip, before its tab `.1` (or after the last).
    Strip(usize, usize),
    /// At an edge of pane `.0`: it splits there, the tab in the new pane, which comes first
    /// (left or above) when `.2`.
    Split(usize, SplitDir, bool),
    /// Outside the window.
    Window,
}

#[derive(Serialize, Deserialize)]
pub enum Node {
    Leaf(usize),
    Split {
        dir: SplitDir,
        ratio: f32,
        a: Box<Node>,
        b: Box<Node>,
    },
}

pub struct Tab {
    pub listing: Listing,
    pub rx: Option<Receiver<LoadMsg>>,
    pub history: Vec<PathBuf>,
    pub hist_pos: usize,
    /// Selected entry names (name-keyed so sorting/refresh does not scramble it).
    pub selection: HashSet<String>,
    pub select_anchor: Option<String>,
    /// The moving end of a Shift range (Shift+arrow, Shift+click), with the anchor it was made
    /// from: once the anchor changes, it no longer counts.
    pub select_cursor: Option<(String, String)>,
    /// The entry under the keyboard focus frame when moved independently of the selection.
    /// Show in Groups: the title of the group the keyboard is on, while nothing is marked.
    pub group_cursor: Option<String>,
    /// For the menus: whether the pane shows groups, and whether it can (not in the tree).
    pub groups_menu: (bool, bool),
    pub focus_cursor: Option<String>,
    pub generation: u64,
    /// A reload's rows as they arrive, shown only once all of them are in and sorted. Swapping
    /// them in chunk by chunk made a big folder shrink to its first chunk, jump its scroll and
    /// reorder on every refresh.
    incoming: Vec<crate::model::Entry>,
    /// This reload is swapped in whole. Not for a tab with nothing on screen yet, nor for a
    /// search, whose results are worth seeing as they are found.
    swap_whole: bool,
    /// Breadcrumb edit mode: Some(text) while the path field is open.
    pub path_edit: Option<String>,
    /// Whether the open path field has already been given focus. Runtime-only: focus must be
    /// requested exactly ONCE, see the path-edit block in browser.rs.
    pub path_edit_focused: bool,
    pub typeahead: String,
    /// Search subfolders instead of filtering only this folder. Sticky per tab: once ticked
    /// it stays on for the next search, which is why it is a Tab field and not frame state.
    pub recursive: bool,
    /// The search looks inside the files rather than at their names (`contents`). Sticky per
    /// tab like `recursive`, and only meaning something with it.
    pub contents: bool,
    /// Ctrl+F: the search bar shows, searching subfolders, before anything has been typed.
    pub search_open: bool,
    /// Only this kind of entry is listed (the filter bar's buttons, the palette's Filter by type).
    pub kind: Option<crate::filter::Kind>,
    /// Inline rename: (original name, edit buffer). Also used right after New Folder.
    pub renaming: Option<(String, String)>,
    /// A single click landed on the name of an already-selected file. Held for a moment
    /// rather than renaming at once, so a double-click can cancel it and open instead:
    /// egui fires `clicked()` on a double-click's first press too.
    pub rename_armed: Option<(String, std::time::Instant)>,
    /// The last press in this pane came while it already had the keys: it was the active pane
    /// in a focused window. Only such a click on the selected name starts a rename; the one
    /// that makes the pane or the window active never does.
    pub press_settled: bool,
    /// The last click on an item, and when: a second one on the same item within the
    /// double-click time opens it (`second_click`).
    pub last_click: Option<(PathBuf, std::time::Instant)>,
    /// A file to select and scroll to once the listing arrives, by NAME, because the
    /// visible index it will land on does not exist until the directory has streamed in.
    /// Set when Vanta Explorer is launched pointing at a file; cleared by the view that consumes it.
    pub pending_reveal: Option<String>,
    /// Visible-index the view should scroll to reveal (set by keyboard navigation).
    /// Needed because the lists are virtualized: an off-screen row is never rendered, so
    /// egui's scroll_to_rect has nothing to scroll to.
    pub scroll_to: Option<usize>,
    /// A folder was just opened: mark its first entry once it has arrived (browser::mark_first).
    pub mark_first: bool,
    /// F10 or the Menu key: open this entry's menu once its row is drawn (browser::menu_key).
    pub menu_for: Option<String>,
    /// When it was opened as a new tab, while it grows into the tab strip. Not saved.
    pub opened_at: Option<std::time::Instant>,
    /// What the last reload changed, while the list shows it: new entries light up, gone ones
    /// fade where they stood and the rest move to their new places. Not saved.
    pub change: Option<ListChange>,
    /// A reload of the same folder is under way (`reload`), as against a folder being opened.
    reloading: bool,
    /// The tree view's state: which folders are open, and what they hold (`tree`).
    pub tree: crate::tree::Tree,
    /// Acting as administrator: everything in this tab is read and done as root (`admin`).
    /// Never saved; a tab comes back from a session as an ordinary one.
    pub admin: bool,
}

/// What a reload changed in a folder (`Tab::change`).
pub struct ListChange {
    pub at: std::time::Instant,
    /// Names that were not there before.
    pub added: HashSet<String>,
    /// The listing as it was, in its order then, for where each entry stood and what went.
    pub old: Vec<crate::model::Entry>,
}

/// More changes than this at once are not shown moving: a folder filled or emptied wholesale.
const MAX_SHOWN_CHANGES: usize = 300;

/// The order a folder opens in, coming from one sorted `before`: Recent Files the last opened
/// first, and leaving it, its own columns given back for the usual order.
fn sort_for(path: &Path, before: crate::model::SortSpec) -> crate::model::SortSpec {
    use crate::columns::Column;
    use crate::model::{SortKey, SortSpec};
    if crate::recent::is_recent(path) {
        SortSpec { key: SortKey::Extra(Column::Used), ascending: false }
    } else if matches!(before.key, SortKey::Extra(Column::Used | Column::Location)) {
        SortSpec::default()
    } else {
        before
    }
}

impl Tab {
    pub fn new(path: PathBuf) -> Self {
        let mut t = Self {
            listing: Listing::new(path.clone(), 0),
            rx: None,
            history: vec![path],
            hist_pos: 0,
            selection: HashSet::new(),
            select_anchor: None,
            select_cursor: None,
            focus_cursor: None,
            group_cursor: None,
            groups_menu: (false, true),
            generation: 0,
            incoming: Vec::new(),
            swap_whole: false,
            path_edit: None,
            path_edit_focused: false,
            typeahead: String::new(),
            recursive: false,
            contents: false,
            search_open: false,
            kind: None,
            renaming: None,
            rename_armed: None,
            press_settled: false,
            last_click: None,
            scroll_to: None,
            pending_reveal: None,
            mark_first: false,
            menu_for: None,
            opened_at: None,
            change: None,
            reloading: false,
            tree: Default::default(),
            admin: false,
        };
        t.listing.sort = sort_for(&t.listing.path, t.listing.sort);
        t.reload();
        t
    }

    pub fn path(&self) -> &Path {
        &self.listing.path
    }

    pub fn title(&self) -> String {
        if crate::fileops::in_trash(&self.listing.path) {
            return "Trash".into();
        }
        if crate::recent::is_recent(&self.listing.path) {
            return "Recent Files".into();
        }
        if let Some(tag) = crate::tags::of_place(&self.listing.path) {
            return tag;
        }
        self.listing
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.listing.path.to_string_lossy().into_owned())
    }

    /// The entry at `i` of the tab's index space: its own folder's entries from 0, the rows the
    /// tree shows under them from `tree::ROW_BASE`. What the views' indices point into.
    pub fn entry(&self, i: usize) -> Option<&crate::model::Entry> {
        if i >= crate::tree::ROW_BASE {
            self.tree.entry(i)
        } else {
            self.listing.entries.get(i)
        }
    }

    /// Every entry the tab has: its folder's, then the tree's rows under them. Where what is
    /// marked is looked up, so a mark in an open folder counts as one in the folder itself.
    pub fn entries(&self) -> impl Iterator<Item = &crate::model::Entry> {
        self.listing.entries.iter().chain(self.tree.rows().iter().map(|r| &r.entry))
    }

    /// The entry called `name` (`entries`).
    pub fn find(&self, name: &str) -> Option<&crate::model::Entry> {
        self.entries().find(|e| e.name == name)
    }

    /// How many entries `entries` holds.
    pub fn entry_count(&self) -> usize {
        self.listing.entries.len() + self.tree.rows().len()
    }

    /// Starts renaming the entry called `name`: the field holds the name's last part, which is
    /// all of it except for a row in an open folder or a search's result.
    /// A click on the item at `path`: whether it is the second of a double-click, the one
    /// before it on the same item within the double-click time. The pair is used up, so a
    /// third click starts a new one.
    ///
    /// Not egui's `double_clicked`: egui counts any click within twice the double-click time of
    /// the click two before as a triple-click, whatever it landed on. Going into a folder and
    /// back and in again at the same spot then gave triple-clicks only, so no double-click
    /// opened anything, and each of them, as a click on the marked name, set off a rename.
    pub fn second_click(&mut self, path: &Path) -> bool {
        let now = std::time::Instant::now();
        let double = self.last_click.as_ref().is_some_and(|(p, t)| p == path && now.duration_since(*t) < crate::browser::DOUBLE_CLICK);
        self.last_click = if double { None } else { Some((path.to_path_buf(), now)) };
        double
    }

    pub fn start_rename(&mut self, name: &str) {
        let own = name.rsplit('/').next().unwrap_or(name).to_string();
        self.renaming = Some((name.to_string(), own));
    }

    /// Lays the tree's rows out again when something changed, and starts reading the open
    /// folders not read yet (`tree::Tree::sync`).
    pub fn tree_sync(&mut self) -> bool {
        let sort = self.listing.sort;
        let admin = self.admin;
        self.tree.sync(&self.listing.entries, sort, &mut |p: &Path, g: u64| Some(spawn_listing(p.to_path_buf(), g, None, admin)))
    }

    /// Closes `folder` in the tree. What was marked inside it is let go, and the folder itself
    /// marked instead when that was all that was marked, as in Finder.
    pub fn tree_close(&mut self, folder: &Path) {
        let name = self.entries().find(|e| e.path == folder).map(|e| e.name.clone());
        if !self.tree.close(folder) {
            return;
        }
        let Some(name) = name else { return };
        let inside = format!("{name}/");
        let had = self.selection.len();
        self.selection.retain(|n| !n.starts_with(&inside));
        let lost = self.selection.len() != had;
        if lost && self.selection.is_empty() {
            self.selection.insert(name.clone());
        }
        let moved = |n: &mut Option<String>| {
            if n.as_ref().is_some_and(|n| n.starts_with(&inside)) {
                *n = Some(name.clone());
            }
        };
        moved(&mut self.select_anchor);
        moved(&mut self.focus_cursor);
        if self.select_cursor.as_ref().is_some_and(|(a, c)| a.starts_with(&inside) || c.starts_with(&inside)) {
            self.select_cursor = None;
        }
    }

    /// Reads the folder again and, in the tree, every folder open in it (F5).
    pub fn reload_all(&mut self) {
        self.reload();
        let admin = self.admin;
        self.tree.reload_all(&mut |p: &Path, g: u64| Some(spawn_listing(p.to_path_buf(), g, None, admin)));
    }

    /// Reads `dir` again when this tab shows it: its own folder, or one open in the tree.
    /// Returns whether it did.
    pub fn refresh(&mut self, dir: &Path) -> bool {
        self.refresh_changed(dir, &Changed::Whole)
    }

    /// `refresh`, when it is known what changed in it: only that is looked up on the disk.
    pub fn refresh_changed(&mut self, dir: &Path, changed: &Changed) -> bool {
        // A search's hits, an archive's members and the trash's (which come from every drive)
        // are not simply what the folder has.
        let plain = !self.admin && !crate::fileops::in_trash(dir) && !crate::tags::is_gathered(dir) && crate::archive::split(dir).is_none();
        let names = |listing: &Listing| match changed {
            Changed::Names(names) if plain => listing.names_to_read(names),
            _ => None,
        };
        if dir == self.listing.path {
            match names(&self.listing).filter(|_| self.search_query().is_none()) {
                Some(names) => {
                    self.generation += 1;
                    self.listing.generation = self.generation;
                    self.listing.probe_rev = None;
                    self.listing.probe_done = false;
                    self.rx = Some(crate::model::spawn_names(dir.to_path_buf(), self.generation, names));
                }
                None => self.reload(),
            }
            return true;
        }
        let admin = self.admin;
        let names = self.tree.listing(dir).and_then(names);
        self.tree.reload(dir, &mut |p: &Path, g: u64| {
            Some(match &names {
                Some(names) => crate::model::spawn_names(p.to_path_buf(), g, names.clone()),
                None => spawn_listing(p.to_path_buf(), g, None, admin),
            })
        })
    }

    /// Whether `dir`, shown here, is still being read: a reload now would only start it over.
    pub fn busy(&self, dir: &Path) -> bool {
        if dir == self.listing.path {
            self.rx.is_some()
        } else {
            self.tree.busy(dir)
        }
    }

    /// The folders this tab shows: its own and, in the tree, those open in it.
    pub fn shown_folders(&self) -> impl Iterator<Item = &Path> {
        std::iter::once(self.path()).chain(self.tree.watched())
    }

    /// What a reload changed against `before`, the listing as it was, kept in `change` to show.
    fn note_change(&mut self, before: Vec<crate::model::Entry>) {
        let had: HashSet<&str> = before.iter().map(|e| e.name.as_str()).collect();
        let has: HashSet<&str> = self.entries().map(|e| e.name.as_str()).collect();
        let added: HashSet<String> = has.difference(&had).map(|n| n.to_string()).collect();
        let gone = had.difference(&has).count();
        if added.is_empty() && gone == 0 || added.len() + gone > MAX_SHOWN_CHANGES {
            return;
        }
        self.change = Some(ListChange { at: std::time::Instant::now(), added, old: before });
    }

    pub fn reload(&mut self) {
        self.generation += 1;
        let sort = self.listing.sort;
        let old = std::mem::take(&mut self.listing.entries);
        self.swap_whole = !old.is_empty() && self.search_query().is_none();
        self.reloading = self.search_query().is_none();
        self.listing = Listing::new(self.listing.path.clone(), self.generation);
        self.listing.sort = sort;
        self.listing.entries = old;
        self.listing.stale = true;
        self.incoming.clear();
        self.rx = Some(crate::model::spawn_listing_in(
            self.listing.path.clone(),
            self.generation,
            self.search_query(),
            self.admin,
            self.contents,
        ));
    }

    pub fn navigate(&mut self, path: PathBuf) {
        if path == self.listing.path {
            return;
        }
        self.history.truncate(self.hist_pos + 1);
        self.history.push(path.clone());
        self.hist_pos = self.history.len() - 1;
        self.open(path);
    }

    /// The recursive-search needle, or None to list the folder normally.
    pub fn search_query(&self) -> Option<String> {
        (self.recursive && !self.typeahead.is_empty()).then(|| self.typeahead.clone())
    }

    fn open(&mut self, path: PathBuf) {
        self.selection.clear();
        self.select_anchor = None;
        self.select_cursor = None;
        self.focus_cursor = None;
        self.path_edit = None;
        self.pending_reveal = None;
        self.mark_first = true;
        self.menu_for = None;
        // A rename waiting for its moment, or open, was for a row of the folder left.
        self.rename_armed = None;
        self.renaming = None;
        self.last_click = None;
        // Latent bug: the filter used to survive navigation, so a new folder could open
        // looking half-empty for no visible reason.
        self.typeahead.clear();
        self.kind = None;
        self.recursive = false;
        self.contents = false;
        self.search_open = false;
        self.generation += 1;
        self.change = None;
        self.reloading = false;
        // The tree's rows are named from this folder; which folders are open is kept.
        self.tree.reset();
        let sort = sort_for(&path, self.listing.sort);
        self.listing = Listing::new(path.clone(), self.generation);
        self.listing.sort = sort;
        // Going into one's own home ends acting as administrator (see `admin::in_home`).
        if self.admin && crate::admin::in_home(&path) {
            self.admin = false;
        }
        self.rx = Some(spawn_listing(path, self.generation, self.search_query(), self.admin));
    }

    pub fn can_back(&self) -> bool {
        self.hist_pos > 0
    }

    pub fn can_forward(&self) -> bool {
        self.hist_pos + 1 < self.history.len()
    }

    pub fn back(&mut self) {
        if self.can_back() {
            self.hist_pos -= 1;
            self.open(self.history[self.hist_pos].clone());
        }
    }

    pub fn forward(&mut self) {
        if self.can_forward() {
            self.hist_pos += 1;
            self.open(self.history[self.hist_pos].clone());
        }
    }

    pub fn up(&mut self) {
        // The trash is a place of its own, not a folder inside ~/.local/share; Recent Files and
        // the tags have no parent either.
        if crate::fileops::in_trash(&self.listing.path) || crate::tags::is_gathered(&self.listing.path) {
            return;
        }
        if let Some(parent) = self.listing.path.parent() {
            // The folder just left stays marked, so Right (or Enter) goes straight back in.
            let child = self.listing.path.file_name().map(|n| n.to_string_lossy().into_owned());
            self.navigate(parent.to_path_buf());
            self.pending_reveal = child;
        }
    }

    /// Drain pending chunks. Returns true when anything arrived (caller renders directly).
    pub fn poll(&mut self) -> bool {
        let mut dirty = false;
        let mut done = false;
        let mut changed_from = None;
        // The folder's own listing; the tree's folders are read on their own, below.
        while let Some(Ok(msg)) = self.rx.as_ref().map(Receiver::try_recv) {
            match msg {
                LoadMsg::Chunk(generation, mut chunk) => {
                    if generation == self.generation {
                        if self.listing.stale && self.swap_whole {
                            // A reload: the old rows stay on screen until the new ones are all in.
                            self.incoming.append(&mut chunk);
                        } else {
                            if self.listing.stale {
                                self.listing.entries.clear();
                                self.listing.stale = false;
                            }
                            self.listing.entries.append(&mut chunk);
                            dirty = true;
                        }
                    }
                }
                LoadMsg::Done(generation) => {
                    if generation == self.generation {
                        // A reload of a folder that was empty streamed straight in: nothing was before.
                        let mut before = Vec::new();
                        if self.listing.stale {
                            // Everything is in: one swap, already sorted below, so the list
                            // changes once. An empty `incoming` is a folder that emptied.
                            before = std::mem::replace(&mut self.listing.entries, std::mem::take(&mut self.incoming));
                            self.listing.stale = false;
                        }
                        self.listing.state = ListingState::Ready;
                        self.listing.apply_sort();
                        if std::mem::take(&mut self.reloading) {
                            changed_from = Some(before);
                        }
                        done = true;
                        dirty = true;
                    }
                }
                LoadMsg::Again(generation, read) => {
                    if generation == self.generation {
                        changed_from = self.listing.take_again(None, read);
                        done = true;
                        dirty = true;
                    }
                }
                LoadMsg::Error(generation, e) => {
                    if generation == self.generation {
                        self.incoming.clear();
                        self.listing.state = ListingState::Error;
                        self.listing.error = Some(e);
                        done = true;
                        dirty = true;
                    }
                }
            }
        }
        if done {
            self.rx = None;
            crate::columns::fill_new_listing(self);
            // The tree lays its rows out under the folder's entries as they now are.
            self.tree.touch();
        }
        // The folders open in the tree, read in the background as this one is.
        let (arrived, read_again) = self.tree.poll();
        dirty |= arrived;
        if self.tree.is_on() && (changed_from.is_some() || read_again) {
            // In the tree a change is measured over every row shown: what was laid out before
            // (the rows are still as they were) against what is laid out now.
            let before = self.tree.flat(changed_from.as_deref().unwrap_or(&self.listing.entries));
            self.tree.touch();
            self.tree_sync();
            self.note_change(before);
        } else if let Some(before) = changed_from {
            self.note_change(before);
        }
        dirty
    }
}

/// What a pane shows its folder as, in the order of Ctrl+1 to Ctrl+4.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewKind {
    List,
    Grid,
    Tree,
    Map,
}

pub struct Pane {
    pub tabs: Vec<Tab>,
    pub active_tab: usize,
    pub show_hidden: bool,
    /// Name and Size column widths, per pane, panes have different widths, so a single
    /// global setting cannot fit them all. Modified takes the remainder.
    pub col_name_w: f32,
    pub col_size_w: f32,
    /// Modified's width when optional columns follow it (0: what its dates want). Without
    /// them it takes the room left, as the last column does.
    pub col_modified_w: f32,
    /// The optional columns' widths dragged by hand; the rest have the width their text wants.
    pub col_extra_w: std::collections::HashMap<crate::columns::Column, f32>,
    /// Icon size in points. ctrl+scroll drives this continuously; crossing GRID_THRESHOLD
    /// flips the pane from list to grid, so there is one control rather than a mode switch
    /// plus a size slider.
    pub zoom: f32,
    /// Folders of the tabs closed in this pane, newest last, for Ctrl+Shift+T. Not saved.
    pub closed_tabs: Vec<PathBuf>,
    /// The folder whose view was last applied, the zoom it was, and the views' generation then
    /// (see `views::Views::sync`). Not saved.
    pub view_for: Option<(PathBuf, crate::views::Look, u64)>,
    /// A tab just closed, shrinking out of the tab strip where it stood: its place, title,
    /// whether it was the open one, and since when. Not saved.
    pub closing_tab: Option<(usize, String, bool, std::time::Instant)>,
    /// The disk map shown instead of the list, tree or grid (Ctrl+4), with the walk it is
    /// drawn from. Saved as whether it was showing.
    pub map: Option<crate::diskmap::Map>,
    /// The list shows its folders' contents in place (the tree view, Ctrl+3). Only for the
    /// list: a zoom into the grid shows the grid, and zooming back out the tree again.
    pub tree: bool,
    /// Show in Groups (`groups`): sections by the column sorted by. Not in the tree.
    pub groups: bool,
}

impl Pane {
    pub fn new(path: PathBuf) -> Self {
        Self {
            tabs: vec![Tab::new(path)],
            active_tab: 0,
            show_hidden: false,
            col_name_w: DEFAULT_COL_NAME_W,
            col_size_w: DEFAULT_COL_SIZE_W,
            col_modified_w: 0.0,
            col_extra_w: Default::default(),
            zoom: DEFAULT_ZOOM,
            closed_tabs: Vec::new(),
            view_for: None,
            closing_tab: None,
            map: None,
            tree: false,
            groups: false,
        }
    }

    /// Closes tab `i` (never the last one) and remembers its folder for Ctrl+Shift+T.
    pub fn close_tab(&mut self, i: usize) {
        if self.tabs.len() <= 1 || i >= self.tabs.len() {
            return;
        }
        let was_open = i == self.active_tab;
        let t = self.tabs.remove(i);
        self.closing_tab = Some((i, t.title(), was_open, std::time::Instant::now()));
        self.closed_tabs.push(t.path().to_path_buf());
        if self.closed_tabs.len() > 20 {
            self.closed_tabs.remove(0);
        }
        if self.active_tab >= self.tabs.len() {
            self.active_tab = self.tabs.len() - 1;
        }
    }

    /// Opens a new tab at `path` after the others and goes to it; it grows into the tab strip.
    pub fn open_tab(&mut self, path: PathBuf) {
        let mut tab = Tab::new(path);
        tab.opened_at = Some(std::time::Instant::now());
        self.tabs.push(tab);
        self.active_tab = self.tabs.len() - 1;
    }

    /// Takes tab `i` out, dragged somewhere else; it shrinks out of the strip where it stood.
    /// The pane may be left without tabs: the caller closes it then.
    pub fn take_tab(&mut self, i: usize) -> Tab {
        let was_open = i == self.active_tab;
        let t = self.tabs.remove(i);
        if !self.tabs.is_empty() {
            self.closing_tab = Some((i, t.title(), was_open, std::time::Instant::now()));
        }
        if self.active_tab > i || self.active_tab >= self.tabs.len() {
            self.active_tab = self.active_tab.saturating_sub(1);
        }
        t
    }

    /// Puts `tab` in at place `at` and opens it; it grows into the strip.
    pub fn insert_tab(&mut self, at: usize, mut tab: Tab) {
        tab.opened_at = Some(std::time::Instant::now());
        let at = at.min(self.tabs.len());
        self.tabs.insert(at, tab);
        self.active_tab = at;
    }

    /// Moves the active tab one place left (`-1`) or right (`1`) along the strip, stopping at
    /// either end. Returns whether it moved.
    pub fn move_tab(&mut self, delta: isize) -> bool {
        let n = self.tabs.len();
        if n <= 1 {
            return false;
        }
        let to = self.active_tab as isize + delta;
        if to < 0 || to as usize >= n {
            return false;
        }
        let to = to as usize;
        self.tabs.swap(self.active_tab, to);
        self.active_tab = to;
        true
    }

    pub fn tab(&mut self) -> &mut Tab {
        &mut self.tabs[self.active_tab]
    }

    pub fn tab_ref(&self) -> &Tab {
        &self.tabs[self.active_tab]
    }

    pub fn is_grid(&self) -> bool {
        self.zoom >= GRID_THRESHOLD
    }

    /// The list is shown as a tree.
    pub fn is_tree(&self) -> bool {
        self.tree && !self.is_grid()
    }

    /// What the pane shows its folder as.
    pub fn view_kind(&self) -> ViewKind {
        if self.map.is_some() {
            ViewKind::Map
        } else if self.is_grid() {
            ViewKind::Grid
        } else if self.is_tree() {
            ViewKind::Tree
        } else {
            ViewKind::List
        }
    }

    /// Shows the folder as `kind`: what Ctrl+1 to Ctrl+4 and the toolbar's buttons do. The disk
    /// map goes over the view that was there and, asked for again, away from it. The tree is the
    /// list with its folders opened in place, so it is the list's size.
    pub fn show_as(&mut self, kind: ViewKind) {
        match kind {
            ViewKind::Map => {
                self.map = if self.map.is_some() { None } else { Some(crate::diskmap::Map::new()) };
            }
            ViewKind::Grid => {
                self.map = None;
                self.tree = false;
                if !self.is_grid() {
                    self.zoom = GRID_DEFAULT;
                }
            }
            ViewKind::List | ViewKind::Tree => {
                self.map = None;
                self.tree = kind == ViewKind::Tree;
                if self.is_grid() {
                    self.zoom = DEFAULT_ZOOM;
                }
            }
        }
    }

    /// How this pane shows its folder, as the folder views remember it.
    pub fn look(&self) -> crate::views::Look {
        crate::views::Look { zoom: self.zoom, tree: self.tree, groups: self.groups }
    }

    /// Shown in groups now: asked for, and not a tree.
    pub fn grouped(&self) -> bool {
        self.groups && !self.is_tree()
    }

    pub fn set_look(&mut self, look: crate::views::Look) {
        self.zoom = look.zoom;
        self.tree = look.tree;
        self.groups = look.groups;
    }
}

pub struct Workspace {
    pub panes: Vec<Pane>,
    pub tree: Node,
    pub active: usize,
    /// Sidebar width in points; dragged by the user, persisted with the layout.
    pub sidebar_width: f32,
    /// The preview panel is WINDOW-level, not per pane: it always shows the ACTIVE pane's
    /// selection, so one panel and one decoded texture serve every pane.
    pub preview_open: bool,
    pub preview_w: f32,
    /// F9: the sidebar out of the way, its width kept for when it comes back.
    pub sidebar_hidden: bool,
    /// Last frame's pane geometry (index, left, top), written by the layout pass.
    /// Runtime-only; used to cycle panes in VISUAL reading order (see visual_order).
    pub visual_rects: Vec<(usize, f32, f32)>,
    /// Last frame's pane rectangles, for Ctrl+Alt+arrows (`neighbor`). Runtime-only.
    pub pane_boxes: Vec<(usize, egui::Rect)>,
    /// A pane just split off, growing out of the divider, and since when. Runtime-only.
    pub opening: Option<(usize, std::time::Instant)>,
    /// A pane closing, folding into the divider, and since when: it goes from the layout once
    /// it has (`close_now`). Runtime-only.
    pub closing: Option<(usize, std::time::Instant)>,
}

/// Which way Ctrl+arrow goes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Dir {
    Left,
    Right,
    Up,
    Down,
}

impl Workspace {
    pub fn single(path: PathBuf) -> Self {
        Self {
            panes: vec![Pane::new(path)],
            tree: Node::Leaf(0),
            active: 0,
            sidebar_width: DEFAULT_SIDEBAR_W,
            preview_open: false,
            preview_w: DEFAULT_PREVIEW_W,
            sidebar_hidden: false,
            visual_rects: Vec::new(),
            pane_boxes: Vec::new(),
            opening: None,
            closing: None,
        }
    }

    /// The pane that lies `dir` of the active one on screen: of those beside it on that side,
    /// the nearest, and of those the one most level with it. None at the edge.
    pub fn neighbor(&self, dir: Dir) -> Option<usize> {
        let from = self.pane_boxes.iter().find(|(i, _)| *i == self.active)?.1;
        let overlap = |a: egui::Rangef, b: egui::Rangef| a.max.min(b.max) - a.min.max(b.min);
        self.pane_boxes
            .iter()
            .filter(|(i, _)| *i != self.active && *i < self.panes.len())
            .filter_map(|&(i, r)| {
                let (gap, side_by_side, offset) = match dir {
                    Dir::Right => (r.min.x - from.max.x, overlap(from.y_range(), r.y_range()), (r.center().y - from.center().y).abs()),
                    Dir::Left => (from.min.x - r.max.x, overlap(from.y_range(), r.y_range()), (r.center().y - from.center().y).abs()),
                    Dir::Down => (r.min.y - from.max.y, overlap(from.x_range(), r.x_range()), (r.center().x - from.center().x).abs()),
                    Dir::Up => (from.min.y - r.max.y, overlap(from.x_range(), r.x_range()), (r.center().x - from.center().x).abs()),
                };
                (gap >= -1.0 && side_by_side > 1.0).then_some((i, gap.round(), offset))
            })
            .min_by(|a, b| (a.1, a.2).partial_cmp(&(b.1, b.2)).unwrap_or(std::cmp::Ordering::Equal))
            .map(|(i, ..)| i)
    }

    pub fn active_pane(&mut self) -> &mut Pane {
        let i = self.active.min(self.panes.len() - 1);
        &mut self.panes[i]
    }

    /// Pane indices in VISUAL reading order (left-to-right, top-to-bottom), from the
    /// geometry the layout pass recorded last frame. Tree order is only a fallback (first
    /// frame / stale counts): it follows split nesting, so e.g. a 2x2 grid built as a
    /// vertical split of two horizontal splits would cycle column-wise, not reading order.
    pub fn visual_order(&self) -> Vec<usize> {
        if self.visual_rects.len() == self.panes.len() {
            let mut v = self.visual_rects.clone();
            // Same row when tops are within a few px (splits at equal ratio are exact,
            // but keep a small epsilon so float noise can't split a row in two).
            const ROW_EPS: f32 = 4.0;
            v.sort_by(|a, b| {
                if (a.2 - b.2).abs() > ROW_EPS {
                    a.2.partial_cmp(&b.2).unwrap_or(std::cmp::Ordering::Equal)
                } else {
                    a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal)
                }
            });
            return v.into_iter().map(|(i, _, _)| i).collect();
        }
        let mut out = Vec::new();
        fn traverse(n: &Node, out: &mut Vec<usize>) {
            match n {
                Node::Leaf(idx) => out.push(*idx),
                Node::Split { a, b, .. } => {
                    traverse(a, out);
                    traverse(b, out);
                }
            }
        }
        traverse(&self.tree, &mut out);
        out
    }

    /// Split pane `idx`; the new pane opens at the same path.
    ///
    /// Placement rule: if the whole layout is a pure strip in one
    /// direction and the requested split runs across it, the split escalates to the root, so
    /// the new pane spans the full width/height instead of quartering one cell. In mixed
    /// layouts the split stays local, which keeps grids (e.g. 2x2) constructible.
    pub fn split(&mut self, idx: usize, dir: SplitDir) {
        let idx = self.settle_closing(idx);
        let path = self.panes[idx].tab_ref().path().to_path_buf();
        let new_idx = self.panes.len();
        self.panes.push(Pane::new(path));

        let escalate = matches!(strip_dir(&self.tree), Some(d) if d != dir);
        if escalate {
            let old = std::mem::replace(&mut self.tree, Node::Leaf(usize::MAX));
            self.tree = Node::Split {
                dir,
                ratio: 0.5,
                a: Box::new(old),
                b: Box::new(Node::Leaf(new_idx)),
            };
        } else {
            replace_leaf(&mut self.tree, idx, |leaf| Node::Split {
                dir,
                ratio: 0.5,
                a: Box::new(leaf),
                b: Box::new(Node::Leaf(new_idx)),
            });
        }
        self.active = new_idx;
        self.opening = Some((new_idx, std::time::Instant::now()));
    }

    /// Moves tab `t` of pane `from` where it was dropped, or with `copy` (Ctrl held) opens
    /// its folder there in a new tab instead. A pane left without tabs closes. Returns the
    /// folder to open in a new window, when it was dropped outside this one. Dragging a pane's
    /// only tab onto itself, or the window's only tab out of it, does nothing.
    pub fn drop_tab(&mut self, from: usize, t: usize, to: TabDrop, copy: bool) -> Option<PathBuf> {
        if self.closing.is_some() || from >= self.panes.len() || t >= self.panes[from].tabs.len() {
            return None;
        }
        let path = self.panes[from].tabs[t].path().to_path_buf();
        let lone = self.panes[from].tabs.len() == 1;
        let take = |ws: &mut Self| if copy { Tab::new(path.clone()) } else { ws.panes[from].take_tab(t) };
        match to {
            TabDrop::Window => {
                if copy {
                    return Some(path);
                }
                if lone && self.panes.len() == 1 {
                    return None;
                }
                drop(take(self));
                if self.panes[from].tabs.is_empty() {
                    self.close_now(from);
                }
                Some(path)
            }
            TabDrop::Strip(p, at) if p == from && !copy => {
                // Moved along its own strip: straight there, nothing shrinking or growing.
                let pane = &mut self.panes[from];
                let tab = pane.tabs.remove(t);
                let at = if at > t { at - 1 } else { at }.min(pane.tabs.len());
                pane.tabs.insert(at, tab);
                pane.active_tab = at;
                self.active = from;
                None
            }
            TabDrop::Strip(p, at) => {
                if p >= self.panes.len() {
                    return None;
                }
                let tab = take(self);
                self.panes[p].insert_tab(at, tab);
                self.active = p;
                if self.panes[from].tabs.is_empty() {
                    self.close_now(from);
                }
                None
            }
            TabDrop::Split(p, dir, before) => {
                if p >= self.panes.len() || (p == from && lone && !copy) {
                    return None;
                }
                let tab = take(self);
                self.split_with(p, dir, before, tab, from);
                if self.panes[from].tabs.is_empty() {
                    self.close_now(from);
                }
                None
            }
        }
    }

    /// Splits pane `p` at its edge (`dir`, first when `before`) with a new pane holding `tab`,
    /// looking as pane `like` does.
    fn split_with(&mut self, p: usize, dir: SplitDir, before: bool, tab: Tab, like: usize) {
        let mut pane = Pane::new(tab.path().to_path_buf());
        pane.tabs = vec![tab];
        if let Some(like) = self.panes.get(like) {
            pane.zoom = like.zoom;
            pane.tree = like.tree;
            pane.show_hidden = like.show_hidden;
        }
        let new_idx = self.panes.len();
        self.panes.push(pane);
        replace_leaf(&mut self.tree, p, |leaf| {
            let new = Node::Leaf(new_idx);
            let (a, b) = if before { (new, leaf) } else { (leaf, new) };
            Node::Split { dir, ratio: 0.5, a: Box::new(a), b: Box::new(b) }
        });
        self.active = new_idx;
        // A pane grows out of the divider only as the second of its split.
        if !before {
            self.opening = Some((new_idx, std::time::Instant::now()));
        }
    }

    /// A tab from another window, dropped here as `to` says (None, or outside: at the end of the
    /// active pane), opened on `path`.
    pub fn receive_tab(&mut self, path: PathBuf, to: Option<TabDrop>) {
        if self.closing.is_some() {
            return;
        }
        let tab = Tab::new(path);
        match to {
            Some(TabDrop::Strip(p, at)) if p < self.panes.len() => {
                self.panes[p].insert_tab(at, tab);
                self.active = p;
            }
            Some(TabDrop::Split(p, dir, before)) if p < self.panes.len() => self.split_with(p, dir, before, tab, p),
            _ => {
                let a = self.active.min(self.panes.len().saturating_sub(1));
                let at = self.panes[a].tabs.len();
                self.panes[a].insert_tab(at, tab);
            }
        }
    }

    /// Carries out an order from `vantaexplorer ctl`. An error is told to whoever gave it.
    pub fn carry_out(&mut self, order: crate::windows::Order) -> Result<(), String> {
        use crate::windows::Order;
        match order {
            Order::Open { path, tab } => {
                let pane = self.active_pane();
                pane.map = None;
                if tab {
                    pane.open_tab(path);
                } else {
                    pane.tab().navigate(path);
                }
            }
            Order::Reveal(path) => {
                let (Some(folder), Some(name)) = (path.parent(), path.file_name()) else {
                    return Err(format!("{} is in no folder", path.display()));
                };
                // A tab that shows the whole folder already, the one in front first; a filter or
                // a search somebody is in the middle of is left alone.
                let shows = |t: &Tab| t.path() == folder && t.typeahead.is_empty() && t.kind.is_none() && !t.search_open;
                let active = self.active.min(self.panes.len() - 1);
                let panes = std::iter::once(active).chain((0..self.panes.len()).filter(|&i| i != active));
                let found = panes.into_iter().find_map(|p| {
                    let pane = &self.panes[p];
                    let front = Some(pane.active_tab).filter(|&t| pane.tabs.get(t).is_some_and(shows));
                    front.or_else(|| pane.tabs.iter().position(shows)).map(|t| (p, t))
                });
                match found {
                    Some((p, t)) => {
                        self.active = p;
                        self.panes[p].active_tab = t;
                    }
                    None => self.active_pane().open_tab(folder.to_path_buf()),
                }
                let pane = self.active_pane();
                pane.map = None;
                let name = name.to_string_lossy().into_owned();
                pane.show_hidden |= name.starts_with('.');
                pane.tab().pending_reveal = Some(name);
            }
            Order::Select(paths) => {
                let tab = self.active_pane().tab();
                let mut names = Vec::new();
                for p in &paths {
                    let listed = tab.entries().find(|e| e.path == *p).map(|e| e.name.clone());
                    // Made a moment ago, it may not be in the list yet.
                    let coming = || p.file_name().filter(|_| p.parent() == Some(tab.path())).map(|n| n.to_string_lossy().into_owned());
                    names.push(listed.or_else(coming).ok_or_else(|| format!("{} is not in the folder shown, {}", p.display(), tab.path().display()))?);
                }
                tab.selection = names.iter().cloned().collect();
                tab.select_anchor = None;
                tab.select_cursor = None;
                tab.focus_cursor = None;
                // Scrolls to the first; the others stay marked (`browser`).
                tab.pending_reveal = names.into_iter().next();
            }
        }
        Ok(())
    }

    /// Closes pane `idx` the way the keys and buttons do: it folds into the divider first
    /// (`closing`), and the keys go to another pane at once. `show_workspace` takes it out
    /// of the layout once it has folded, or at once with the animations off.
    pub fn close(&mut self, idx: usize) {
        if self.panes.len() <= 1 {
            return;
        }
        let idx = self.settle_closing(idx);
        if self.panes.len() <= 1 || idx >= self.panes.len() {
            return;
        }
        self.closing = Some((idx, std::time::Instant::now()));
        if self.active == idx {
            // The pane before it on screen, or after it when it is the first.
            let order = self.visual_order();
            let pos = order.iter().position(|&i| i == idx);
            let next = match pos {
                Some(p) if p > 0 => order.get(p - 1),
                Some(p) => order.get(p + 1),
                None => None,
            };
            self.active = next.copied().unwrap_or(if idx == 0 { 1 } else { 0 });
        }
    }

    /// A pane still folding away goes now, before something else changes the layout. Returns
    /// where pane `idx` is after it (the panes after the one that went move down one).
    pub fn settle_closing(&mut self, idx: usize) -> usize {
        match self.closing.take() {
            Some((gone, _)) => {
                self.close_now(gone);
                if idx > gone { idx - 1 } else { idx }
            }
            None => idx,
        }
    }

    /// Takes pane `idx` out of the layout at once.
    pub fn close_now(&mut self, idx: usize) {
        if self.panes.len() <= 1 || idx >= self.panes.len() {
            return;
        }
        let active = self.active;
        self.opening = None;
        remove_leaf(&mut self.tree, idx);
        self.panes.remove(idx);
        // Re-number leaves above the removed index.
        fix_indices(&mut self.tree, idx);
        self.active = if active > idx { active - 1 } else { active };
        if self.active >= self.panes.len() {
            self.active = self.panes.len() - 1;
        }
    }

    pub fn poll(&mut self) -> bool {
        let mut dirty = false;
        for pane in &mut self.panes {
            for tab in &mut pane.tabs {
                dirty |= tab.poll();
            }
        }
        dirty
    }
}

/// Some(dir) when every Split in the tree runs the same direction (a pure strip);
/// None for a single leaf or a mixed layout.
fn strip_dir(node: &Node) -> Option<SplitDir> {
    fn walk(node: &Node, acc: &mut Option<SplitDir>) -> bool {
        match node {
            Node::Leaf(_) => true,
            Node::Split { dir, a, b, .. } => {
                match acc {
                    None => *acc = Some(*dir),
                    Some(d) if *d == *dir => {}
                    _ => return false,
                }
                walk(a, acc) && walk(b, acc)
            }
        }
    }
    let mut acc = None;
    if walk(node, &mut acc) {
        acc
    } else {
        None
    }
}

fn replace_leaf(node: &mut Node, target: usize, f: impl FnOnce(Node) -> Node + Copy) {
    match node {
        Node::Leaf(i) if *i == target => {
            let old = std::mem::replace(node, Node::Leaf(usize::MAX));
            *node = f(old);
        }
        Node::Leaf(_) => {}
        Node::Split { a, b, .. } => {
            replace_leaf(a, target, f);
            replace_leaf(b, target, f);
        }
    }
}

fn remove_leaf(node: &mut Node, target: usize) {
    if let Node::Split { a, b, .. } = node {
        if matches!(**a, Node::Leaf(i) if i == target) {
            *node = std::mem::replace(b, Node::Leaf(usize::MAX));
            return;
        }
        if matches!(**b, Node::Leaf(i) if i == target) {
            *node = std::mem::replace(a, Node::Leaf(usize::MAX));
            return;
        }
        remove_leaf(a, target);
        remove_leaf(b, target);
    }
}

fn fix_indices(node: &mut Node, removed: usize) {
    match node {
        Node::Leaf(i) => {
            if *i > removed {
                *i -= 1;
            }
        }
        Node::Split { a, b, .. } => {
            fix_indices(a, removed);
            fix_indices(b, removed);
        }
    }
}

// --- session persistence ---

#[derive(Serialize, Deserialize)]
struct SessionTab {
    history: Vec<String>,
    hist_pos: usize,
}

#[derive(Serialize, Deserialize)]
struct SessionPane {
    #[serde(default)]
    tabs: Vec<SessionTab>,
    paths: Vec<String>,
    active_tab: usize,
    show_hidden: bool,
    #[serde(default = "default_col_name_w")]
    col_name_w: f32,
    #[serde(default = "default_col_size_w")]
    col_size_w: f32,
    #[serde(default)]
    col_modified_w: f32,
    /// The optional columns' widths dragged by hand, by their names in the settings.
    #[serde(default)]
    col_extra_w: std::collections::BTreeMap<String, f32>,
    #[serde(default = "default_zoom")]
    zoom: f32,
    /// The disk map was showing; it is read again on the next start.
    #[serde(default)]
    map: bool,
    /// The list was a tree; which folders were open in it is not kept.
    #[serde(default)]
    tree: bool,
    /// Shown in groups (`groups`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    groups: bool,
}

pub const DEFAULT_SIDEBAR_W: f32 = 220.0;
/// Icon sizes. Below the threshold a pane is a list; at or above it becomes a grid.
pub const DEFAULT_ZOOM: f32 = 16.0;
pub const MIN_ZOOM: f32 = 14.0;
pub const MAX_ZOOM: f32 = 256.0;
pub const GRID_THRESHOLD: f32 = 40.0;
/// The size a grid opens at: a comfortable one rather than the threshold itself, which would be
/// a grid of postage stamps.
pub const GRID_DEFAULT: f32 = GRID_THRESHOLD * 2.4;

pub const DEFAULT_PREVIEW_W: f32 = 260.0;
pub const MIN_PREVIEW_W: f32 = 140.0;
/// The list must keep at least this much room, so the preview can never swallow the pane.
pub const MIN_LIST_W: f32 = 180.0;
pub const DEFAULT_COL_NAME_W: f32 = 420.0;
pub const DEFAULT_COL_SIZE_W: f32 = 90.0;

#[derive(Serialize, Deserialize)]
struct Session {
    panes: Vec<SessionPane>,
    tree: Node,
    active: usize,
    #[serde(default = "default_sidebar_w")]
    sidebar_width: f32,
    #[serde(default)]
    preview_open: bool,
    #[serde(default = "default_preview_w")]
    preview_w: f32,
    #[serde(default)]
    sidebar_hidden: bool,
}

fn default_sidebar_w() -> f32 {
    DEFAULT_SIDEBAR_W
}
fn default_col_name_w() -> f32 {
    DEFAULT_COL_NAME_W
}
fn default_col_size_w() -> f32 {
    DEFAULT_COL_SIZE_W
}
fn default_preview_w() -> f32 {
    DEFAULT_PREVIEW_W
}
fn default_zoom() -> f32 {
    DEFAULT_ZOOM
}

fn session_path() -> Option<PathBuf> {
    crate::model::state_dir().map(|d| d.join("session.json"))
}

/// Serialize on the caller's thread, write on another one.
///
/// This runs every 30s from the frame loop, and `create_dir_all` + `write` are blocking disk
/// IO. Doing them inline stalled a frame at a fixed interval, a periodic hitch that had
/// nothing to do with what was on screen, which is why it showed up just as much on a folder
/// with nothing to decode. Building the struct and the JSON is pure CPU and stays here, so the
/// snapshot is still exactly the state of this frame.
/// Saves the session. `wait`: written before returning, for when the app is about to exit; the
/// periodic save writes on a thread instead. Either way the file is written beside the old one
/// and renamed over it, so a crash mid-write never leaves an empty session, and a session that
/// has not changed since the last save is not written at all.
pub fn save(ws: &Workspace, wait: bool) {
    let Some(path) = session_path() else { return };
    let session = Session {
        panes: ws
            .panes
            .iter()
            .map(|p| SessionPane {
                paths: p.tabs.iter().map(|t| t.path().to_string_lossy().into_owned()).collect(),
                tabs: p.tabs.iter().map(|t| {
                    let start = t.history.len().saturating_sub(100);
                    let hist_pos = t.hist_pos.saturating_sub(start);
                    SessionTab {
                        history: t.history.iter().skip(start).map(|p| p.to_string_lossy().into_owned()).collect(),
                        hist_pos,
                    }
                }).collect(),
                active_tab: p.active_tab,
                show_hidden: p.show_hidden,
                col_name_w: p.col_name_w,
                col_size_w: p.col_size_w,
                col_modified_w: p.col_modified_w,
                col_extra_w: p.col_extra_w.iter().map(|(c, w)| (c.id().to_string(), *w)).collect(),
                zoom: p.zoom,
                map: p.map.is_some(),
                tree: p.tree,
                groups: p.groups,
            })
            .collect(),
        tree: clone_tree(&ws.tree),
        active: ws.active,
        sidebar_width: ws.sidebar_width,
        preview_open: ws.preview_open,
        preview_w: ws.preview_w,
        sidebar_hidden: ws.sidebar_hidden,
    };
    let Ok(json) = serde_json::to_string_pretty(&session) else { return };
    static LAST: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());
    {
        let mut last = LAST.lock().unwrap();
        if *last == json {
            return;
        }
        *last = json.clone();
    }
    let write = move || {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        // Its own name per write: the periodic save may still be writing when the exit save runs.
        static SEQ: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let tmp = path.with_extension(format!("json.{}.tmp", SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
        if std::fs::write(&tmp, json).is_ok() {
            let _ = std::fs::rename(&tmp, &path);
        }
    };
    if wait {
        write();
    } else {
        std::thread::Builder::new().name("vx-session".into()).spawn(write).ok();
    }
}

fn clone_tree(n: &Node) -> Node {
    match n {
        Node::Leaf(i) => Node::Leaf(*i),
        Node::Split { dir, ratio, a, b } => Node::Split {
            dir: *dir,
            ratio: *ratio,
            a: Box::new(clone_tree(a)),
            b: Box::new(clone_tree(b)),
        },
    }
}

/// Held for as long as this process is the window that keeps the session: the first one
/// started without a folder. The kernel lets go of it when the process ends, crash or not.
pub struct SessionLock(#[allow(dead_code)] std::fs::File);

/// The session's lock, if no other window holds it.
pub fn lock_session() -> Option<SessionLock> {
    use std::os::fd::AsRawFd;
    let dir = crate::model::state_dir()?;
    let _ = std::fs::create_dir_all(&dir);
    let file = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(dir.join("session.lock")).ok()?;
    let taken = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0;
    taken.then_some(SessionLock(file))
}

/// A window that does not keep the session: one tab on `path`, but with the look the session
/// has (sidebar and preview width, zoom, hidden files), read and never written.
pub fn single_like_session(path: PathBuf) -> Workspace {
    let saved = load(path.clone());
    let mut ws = Workspace::single(path);
    ws.sidebar_width = saved.sidebar_width;
    ws.preview_open = saved.preview_open;
    ws.preview_w = saved.preview_w;
    ws.sidebar_hidden = saved.sidebar_hidden;
    if let Some(from) = saved.panes.get(saved.active.min(saved.panes.len().saturating_sub(1))) {
        let pane = ws.active_pane();
        pane.zoom = from.zoom;
        pane.tree = from.tree;
        pane.show_hidden = from.show_hidden;
        pane.col_name_w = from.col_name_w;
        pane.col_size_w = from.col_size_w;
    }
    ws
}

pub fn load(fallback: PathBuf) -> Workspace {
    let restore = || -> Option<Workspace> {
        let json = std::fs::read_to_string(session_path()?).ok()?;
        let s: Session = serde_json::from_str(&json).ok()?;
        if s.panes.is_empty() {
            return None;
        }
        let panes: Vec<Pane> = s
            .panes
            .into_iter()
            .map(|sp| {
                let mut tabs: Vec<Tab> = if !sp.tabs.is_empty() {
                    sp.tabs.into_iter().filter_map(|st| {
                        if st.history.is_empty() { return None; }
                        let history: Vec<PathBuf> = st.history.into_iter().map(PathBuf::from).collect();
                        let hist_pos = st.hist_pos.min(history.len().saturating_sub(1));
                        let mut tab = Tab::new(history[hist_pos].clone());
                        tab.history = history;
                        tab.hist_pos = hist_pos;
                        Some(tab)
                    }).collect()
                } else {
                    sp.paths.iter().map(PathBuf::from).filter(|p| p.is_dir()).map(Tab::new).collect()
                };
                if tabs.is_empty() {
                    tabs.push(Tab::new(home_dir()));
                }
                Pane {
                    active_tab: sp.active_tab.min(tabs.len() - 1),
                    tabs,
                    show_hidden: sp.show_hidden,
                    col_name_w: sp.col_name_w.max(60.0),
                    col_size_w: sp.col_size_w.max(40.0),
                    col_modified_w: sp.col_modified_w.clamp(0.0, 800.0),
                    col_extra_w: sp
                        .col_extra_w
                        .iter()
                        .filter_map(|(id, w)| Some((crate::columns::Column::parse_any(id)?, w.clamp(30.0, 800.0))))
                        .collect(),
                    zoom: sp.zoom.clamp(MIN_ZOOM, MAX_ZOOM),
                    closed_tabs: Vec::new(),
                    view_for: None,
                    closing_tab: None,
                    map: sp.map.then(crate::diskmap::Map::new),
                    tree: sp.tree,
                    groups: sp.groups,
                }
            })
            .collect();
        // Validate the tree references exactly the pane indices we have.
        let mut seen = Vec::new();
        collect_leaves(&s.tree, &mut seen);
        seen.sort_unstable();
        if seen != (0..panes.len()).collect::<Vec<_>>() {
            return None;
        }
        Some(Workspace {
            active: s.active.min(panes.len() - 1),
            panes,
            tree: s.tree,
            sidebar_width: s.sidebar_width.clamp(140.0, 600.0),
            preview_open: s.preview_open,
            preview_w: s.preview_w.max(MIN_PREVIEW_W),
            sidebar_hidden: s.sidebar_hidden,
            visual_rects: Vec::new(),
            pane_boxes: Vec::new(),
            opening: None,
            closing: None,
        })
    };
    restore().unwrap_or_else(|| Workspace::single(fallback))
}

fn collect_leaves(n: &Node, out: &mut Vec<usize>) {
    match n {
        Node::Leaf(i) => out.push(*i),
        Node::Split { a, b, .. } => {
            collect_leaves(a, out);
            collect_leaves(b, out);
        }
    }
}

pub fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}

/// The folders xdg-user-dirs names: its key, the name it has when it names none, and the icon.
pub const USER_DIRS: [(&str, &str, &str); 8] = [
    ("DESKTOP", "Desktop", "user-desktop"),
    ("DOCUMENTS", "Documents", "folder-documents"),
    ("DOWNLOAD", "Downloads", "folder-download"),
    ("MUSIC", "Music", "folder-music"),
    ("PICTURES", "Pictures", "folder-pictures"),
    ("PUBLICSHARE", "Public", "folder-publicshare"),
    ("TEMPLATES", "Templates", "folder-templates"),
    ("VIDEOS", "Videos", "folder-videos"),
];

/// Home and the folders xdg-user-dirs names, with the icon each is drawn with: where the
/// sidebar has them, the list and the grid draw them the same. One that xdg-user-dirs points at
/// Home itself (a folder it does not have) stays Home.
pub fn special_folders() -> Vec<(PathBuf, &'static str)> {
    let home = home_dir();
    let mut out = vec![(home.clone(), "user-home")];
    for (key, fallback_name, icon) in USER_DIRS {
        let path = xdg_user_dir(key).unwrap_or_else(|| home.join(fallback_name));
        if !out.iter().any(|(p, _)| *p == path) {
            out.push((path, icon));
        }
    }
    out
}

/// A folder xdg-user-dirs names (`key` as in `XDG_<key>_DIR`: "DOWNLOAD", "PICTURES" ...), read
/// from `user-dirs.dirs`; None when it names none.
pub fn xdg_user_dir(key: &str) -> Option<PathBuf> {
    let home = home_dir();
    let config_home = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).filter(|p| p.is_absolute()).unwrap_or_else(|| home.join(".config"));
    let conf = std::fs::read_to_string(config_home.join("user-dirs.dirs")).ok()?;
    let prefix = format!("XDG_{key}_DIR=");
    conf.lines().find_map(|l| {
        let val = l.trim().strip_prefix(&prefix)?.trim_matches('"');
        Some(PathBuf::from(val.replace("$HOME", &home.to_string_lossy())))
    })
}

/// Standard XDG Base Directory fallbacks when the environment leaves them unset.
const XDG_DEFAULTS: &[(&str, &str)] = &[
    ("XDG_CONFIG_HOME", ".config"),
    ("XDG_DATA_HOME", ".local/share"),
    ("XDG_CACHE_HOME", ".cache"),
    ("XDG_STATE_HOME", ".local/state"),
];

fn lookup_env(name: &str) -> Option<String> {
    if let Ok(v) = std::env::var(name) {
        if !v.is_empty() {
            return Some(v);
        }
    }
    if name == "HOME" {
        return Some(home_dir().to_string_lossy().into_owned());
    }
    XDG_DEFAULTS
        .iter()
        .find(|&&(k, _)| k == name)
        .map(|&(_, rel)| home_dir().join(rel).to_string_lossy().into_owned())
}

fn is_var_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}

fn is_var_cont(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// Expands `$VAR`, `${VAR}` and a leading `~` in a typed path; unknown variables stay as written.
/// Spaces are kept: a name may begin or end with one.
pub fn expand_path(s: &str) -> PathBuf {
    expand_path_with(s, &home_dir(), lookup_env)
}

fn expand_path_with(s: &str, home: &std::path::Path, lookup: impl Fn(&str) -> Option<String>) -> PathBuf {
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'$' {
            if i + 1 < bytes.len() && bytes[i + 1] == b'{' {
                if let Some(rel_end) = bytes[i + 2..].iter().position(|&b| b == b'}') {
                    let name = &s[i + 2..i + 2 + rel_end];
                    let valid = !name.is_empty()
                        && is_var_start(name.as_bytes()[0])
                        && name.as_bytes()[1..].iter().all(|&b| is_var_cont(b));
                    if valid {
                        if let Some(val) = lookup(name) {
                            out.push_str(&val);
                            i += 3 + rel_end;
                            continue;
                        }
                    }
                }
            } else if i + 1 < bytes.len() && is_var_start(bytes[i + 1]) {
                let mut end = i + 2;
                while end < bytes.len() && is_var_cont(bytes[end]) {
                    end += 1;
                }
                let name = &s[i + 1..end];
                if let Some(val) = lookup(name) {
                    out.push_str(&val);
                    i = end;
                    continue;
                }
            }
        }
        // Step by one full UTF-8 scalar value so non-ASCII folder names stay intact.
        let ch = s[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    if out == "~" {
        return home.to_path_buf();
    }
    if let Some(rest) = out.strip_prefix("~/") {
        return home.join(rest);
    }
    PathBuf::from(out)
}

/// Environment variables (plus standard XDG fallbacks) whose value is an existing absolute folder.
pub fn env_dir_vars() -> Vec<(String, PathBuf)> {
    let mut vars: std::collections::BTreeMap<String, PathBuf> = std::collections::BTreeMap::new();
    for &(name, _) in XDG_DEFAULTS {
        if let Some(val) = lookup_env(name) {
            let p = PathBuf::from(&val);
            if p.is_absolute() && p.is_dir() {
                vars.insert(name.to_string(), p);
            }
        }
    }
    for (name, val) in std::env::vars() {
        if val.starts_with('/') {
            let p = PathBuf::from(&val);
            if p.is_dir() {
                vars.insert(name, p);
            }
        }
    }
    vars.into_iter().collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn orders_from_ctl() {
        use crate::windows::Order;
        let mut ws = Workspace::single("/usr".into());
        // The folder is shown: no new tab. One that is filtered is not disturbed.
        ws.carry_out(Order::Reveal("/usr/bin".into())).unwrap();
        assert_eq!((ws.active_pane().tabs.len(), ws.active_pane().tab().pending_reveal.as_deref()), (1, Some("bin")));
        ws.active_pane().tab().typeahead = "li".into();
        ws.carry_out(Order::Reveal("/usr/.hidden".into())).unwrap();
        assert_eq!((ws.active_pane().tabs.len(), ws.active_pane().active_tab, ws.active_pane().show_hidden), (2, 1, true));

        ws.carry_out(Order::Open { path: "/etc".into(), tab: true }).unwrap();
        ws.carry_out(Order::Open { path: "/var".into(), tab: false }).unwrap();
        assert_eq!((ws.active_pane().tabs.len(), ws.active_pane().tab().path()), (3, Path::new("/var")));

        ws.carry_out(Order::Select(vec!["/var/log".into(), "/var/lib".into()])).unwrap();
        assert_eq!(ws.active_pane().tab().selection.len(), 2);
        assert!(ws.carry_out(Order::Select(vec!["/var/log".into(), "/etc/fstab".into()])).unwrap_err().contains("/etc/fstab"));
        assert_eq!(ws.active_pane().tab().selection.len(), 2, "all or nothing");
    }

    #[test]
    fn the_views_follow_one_another() {
        use super::{ViewKind, Workspace, DEFAULT_ZOOM, GRID_DEFAULT};
        let mut ws = Workspace::single(std::path::PathBuf::from("/"));
        let p = &mut ws.panes[0];
        p.zoom = DEFAULT_ZOOM;
        for kind in [ViewKind::Grid, ViewKind::Tree, ViewKind::List, ViewKind::Grid] {
            p.show_as(kind);
            assert_eq!(p.view_kind(), kind);
        }
        // A size the user chose is kept when the view asked for is the one shown.
        p.zoom = GRID_DEFAULT * 1.5;
        p.show_as(ViewKind::Grid);
        assert_eq!(p.zoom, GRID_DEFAULT * 1.5);
        // The map goes over the view and away from it again; another view closes it.
        p.show_as(ViewKind::Map);
        assert_eq!(p.view_kind(), ViewKind::Map);
        p.show_as(ViewKind::Map);
        assert_eq!(p.view_kind(), ViewKind::Grid);
        p.show_as(ViewKind::Map);
        p.show_as(ViewKind::Tree);
        assert_eq!((p.view_kind(), p.zoom), (ViewKind::Tree, DEFAULT_ZOOM));
    }

    #[test]
    fn dropping_a_tab() {
        use super::{SplitDir, TabDrop, Workspace};
        let (a, b, c) = (std::path::PathBuf::from("/"), std::path::PathBuf::from("/tmp"), std::path::PathBuf::from("/usr"));
        let paths = |ws: &Workspace, p: usize| ws.panes[p].tabs.iter().map(|t| t.path().to_path_buf()).collect::<Vec<_>>();
        let mut ws = Workspace::single(a.clone());
        ws.panes[0].open_tab(b.clone());
        ws.panes[0].open_tab(c.clone());
        // Along its own strip: /usr first.
        assert_eq!(ws.drop_tab(0, 2, TabDrop::Strip(0, 0), false), None);
        assert_eq!(paths(&ws, 0), [c.clone(), a.clone(), b.clone()]);
        assert_eq!(ws.panes[0].active_tab, 0);
        // To the left edge: a new pane before it, with the tab.
        ws.drop_tab(0, 2, TabDrop::Split(0, SplitDir::Horizontal, true), false);
        assert_eq!(ws.panes.len(), 2);
        assert_eq!(paths(&ws, 1), [b.clone()]);
        assert!(matches!(&ws.tree, super::Node::Split { a, .. } if matches!(**a, super::Node::Leaf(1))));
        // Its only tab moved back: the pane closes.
        ws.drop_tab(1, 0, TabDrop::Strip(0, 1), false);
        assert_eq!(ws.panes.len(), 1);
        assert_eq!(paths(&ws, 0), [c.clone(), b.clone(), a.clone()]);
        // Out of the window: gone from here, its folder to open there; a copy stays.
        assert_eq!(ws.drop_tab(0, 1, TabDrop::Window, false), Some(b.clone()));
        assert_eq!(paths(&ws, 0), [c.clone(), a.clone()]);
        assert_eq!(ws.drop_tab(0, 0, TabDrop::Window, true), Some(c.clone()));
        assert_eq!(ws.panes[0].tabs.len(), 2);
        // The window's only tab stays.
        ws.panes[0].tabs.truncate(1);
        ws.panes[0].active_tab = 0;
        assert_eq!(ws.drop_tab(0, 0, TabDrop::Window, false), None);
        assert_eq!(ws.drop_tab(0, 0, TabDrop::Split(0, SplitDir::Vertical, false), false), None);
        assert_eq!(ws.panes[0].tabs.len(), 1);
    }

    #[test]
    fn visual_order_is_reading_order_not_tree_order() {
        // A 2x2 grid built as a horizontal split of two vertical splits: tree order walks
        // column-wise (TL, BL, TR, BR); the visual order must read row-wise.
        let mut ws = super::Workspace::single(std::env::temp_dir());
        for _ in 0..3 {
            ws.panes.push(super::Pane::new(std::env::temp_dir()));
        }
        ws.visual_rects = vec![
            (0, 0.0, 0.0),     // top-left
            (1, 0.0, 300.0),   // bottom-left
            (2, 500.0, 0.0),   // top-right
            (3, 500.0, 300.0), // bottom-right
        ];
        assert_eq!(ws.visual_order(), vec![0, 2, 1, 3]);
    }

    #[test]
    fn visual_order_tolerates_float_noise_in_rows() {
        let mut ws = super::Workspace::single(std::env::temp_dir());
        ws.panes.push(super::Pane::new(std::env::temp_dir()));
        ws.visual_rects = vec![(0, 500.0, 0.5), (1, 0.0, 0.0)]; // same row, 0.5px apart
        assert_eq!(ws.visual_order(), vec![1, 0]);
    }

    #[test]
    fn a_reload_notes_what_came_and_what_went() {
        let entry = |name: &str| crate::model::Entry {
            name: name.into(),
            path: std::env::temp_dir().join(name),
            is_dir: false,
            is_symlink: false,
            size: 0,
            modified: None,
            hidden: false,
            meta: Default::default(),
        };
        let mut tab = super::Tab::new(std::env::temp_dir());
        tab.listing.entries = vec![entry("a"), entry("c"), entry("d")];
        tab.note_change(vec![entry("a"), entry("b"), entry("c")]);
        let ch = tab.change.as_ref().expect("a change");
        assert_eq!(ch.added.iter().map(String::as_str).collect::<Vec<_>>(), vec!["d"]);
        assert_eq!(ch.old.len(), 3);
        // The same names again: nothing to show.
        tab.change = None;
        tab.note_change(vec![entry("a"), entry("c"), entry("d")]);
        assert!(tab.change.is_none());
    }

    #[test]
    fn a_closed_pane_folds_away_first_and_the_keys_stay_put() {
        let tmp = std::env::temp_dir();
        let mut ws = super::Workspace::single(tmp.clone());
        ws.split(0, super::SplitDir::Horizontal); // 0 | 1
        ws.split(1, super::SplitDir::Horizontal); // 0 | 1 | 2
        assert_eq!(ws.panes.len(), 3);
        ws.active = 2;
        ws.close(0);
        // Still there while it folds; the keys stay where they were.
        assert_eq!(ws.panes.len(), 3);
        assert_eq!(ws.active, 2);
        // Gone once settled, and the active pane is the same pane under its new number.
        assert_eq!(ws.settle_closing(2), 1);
        assert_eq!(ws.panes.len(), 2);
        assert_eq!(ws.active, 1);
        // Closing the active one hands the keys to another pane at once.
        ws.close(1);
        assert_eq!(ws.active, 0);
        ws.settle_closing(0);
        assert_eq!(ws.panes.len(), 1);
        assert_eq!(ws.active, 0);
    }

    fn boxed(rects: &[(f32, f32, f32, f32)]) -> super::Workspace {
        let mut ws = super::Workspace::single(std::env::temp_dir());
        for _ in 1..rects.len() {
            ws.panes.push(super::Pane::new(std::env::temp_dir()));
        }
        ws.pane_boxes = rects.iter().enumerate().map(|(i, &(x0, y0, x1, y1))| (i, egui::Rect::from_min_max(egui::pos2(x0, y0), egui::pos2(x1, y1)))).collect();
        ws
    }

    #[test]
    fn ctrl_arrows_go_where_the_panes_are() {
        use super::Dir::*;
        // 0 1
        // 2 3
        let mut ws = boxed(&[(0.0, 0.0, 498.0, 298.0), (502.0, 0.0, 1000.0, 298.0), (0.0, 302.0, 498.0, 600.0), (502.0, 302.0, 1000.0, 600.0)]);
        assert_eq!(ws.neighbor(Right), Some(1));
        assert_eq!(ws.neighbor(Down), Some(2));
        assert_eq!(ws.neighbor(Left), None);
        assert_eq!(ws.neighbor(Up), None);
        ws.active = 3;
        assert_eq!(ws.neighbor(Left), Some(2));
        assert_eq!(ws.neighbor(Up), Some(1));
        // A tall one on the left, two on the right: from the lower right, Left is the tall one;
        // from the tall one, Right is the one most level with it, the upper on a tie.
        let mut ws = boxed(&[(0.0, 0.0, 498.0, 600.0), (502.0, 0.0, 1000.0, 298.0), (502.0, 302.0, 1000.0, 600.0)]);
        ws.active = 2;
        assert_eq!(ws.neighbor(Left), Some(0));
        ws.active = 0;
        assert_eq!(ws.neighbor(Right), Some(1));
    }

    use super::*;

    fn leaves(ws: &Workspace) -> Vec<usize> {
        let mut v = Vec::new();
        collect_leaves(&ws.tree, &mut v);
        v
    }

    #[test]
    fn perpendicular_split_on_pure_strip_escalates_to_root() {
        // A|B side by side, then a top/bottom split -> full-width bottom row.
        let mut ws = Workspace::single(std::env::temp_dir());
        ws.split(0, SplitDir::Horizontal); // A|B
        ws.split(1, SplitDir::Vertical); // a split across a strip escalates to the root
        match &ws.tree {
            Node::Split {
                dir: SplitDir::Vertical,
                a,
                b,
                ..
            } => {
                assert!(matches!(
                    **a,
                    Node::Split {
                        dir: SplitDir::Horizontal,
                        ..
                    }
                ));
                assert!(matches!(**b, Node::Leaf(2)));
            }
            _ => panic!("expected root V split"),
        }
        assert_eq!(leaves(&ws).len(), 3);
    }

    #[test]
    fn mixed_layout_splits_locally_so_grids_work() {
        // (A|B)/C, then split C left/right -> 2x2, NOT a full-height column.
        let mut ws = Workspace::single(std::env::temp_dir());
        ws.split(0, SplitDir::Horizontal);
        ws.split(1, SplitDir::Vertical);
        ws.split(2, SplitDir::Horizontal);
        match &ws.tree {
            Node::Split {
                dir: SplitDir::Vertical,
                b,
                ..
            } => {
                assert!(matches!(
                    **b,
                    Node::Split {
                        dir: SplitDir::Horizontal,
                        ..
                    }
                ));
            }
            _ => panic!("expected root V with H bottom row"),
        }
        assert_eq!(leaves(&ws).len(), 4);
    }

    #[test]
    fn parallel_split_stays_local() {
        let mut ws = Workspace::single(std::env::temp_dir());
        ws.split(0, SplitDir::Horizontal);
        ws.split(1, SplitDir::Horizontal); // three columns, no escalation
        assert_eq!(leaves(&ws).len(), 3);
        assert!(matches!(
            ws.tree,
            Node::Split {
                dir: SplitDir::Horizontal,
                ..
            }
        ));
    }

    #[test]
    fn no_pane_cap() {
        let mut ws = Workspace::single(std::env::temp_dir());
        for i in 0..7 {
            ws.split(i, SplitDir::Horizontal);
        }
        assert_eq!(ws.panes.len(), 8);
    }

    #[test]
    fn moving_a_tab_along_the_strip() {
        let mut pane = Pane::new(PathBuf::from("/a"));
        assert!(!pane.move_tab(-1));
        assert!(!pane.move_tab(1));
        pane.open_tab(PathBuf::from("/b"));
        pane.open_tab(PathBuf::from("/c"));
        // Active tab is /c at index 2.
        assert!(!pane.move_tab(1));
        assert!(pane.move_tab(-1));
        assert_eq!(pane.active_tab, 1);
        assert!(pane.move_tab(-1));
        assert_eq!(pane.active_tab, 0);
        assert!(!pane.move_tab(-1));
        let paths: Vec<_> = pane.tabs.iter().map(|t| t.path()).collect();
        assert_eq!(paths, [Path::new("/c"), Path::new("/a"), Path::new("/b")]);
        assert!(pane.move_tab(1));
        assert_eq!(pane.active_tab, 1);
    }

    /// Two clicks on the same item make a double-click, a third starts over, and clicks on
    /// two items never do: going in and out of a folder fast at the same spot keeps opening.
    #[test]
    fn a_double_click_is_two_clicks_on_the_same_item() {
        let mut tab = Tab::new(PathBuf::from("/a"));
        let (x, y) = (Path::new("/a/x"), Path::new("/a/y"));
        assert!(!tab.second_click(x));
        assert!(tab.second_click(x), "the second on the same item");
        assert!(!tab.second_click(x), "a third starts a new pair");
        assert!(tab.second_click(x));
        assert!(!tab.second_click(y));
        assert!(!tab.second_click(x), "not after a click on another item");
        tab.last_click = Some((x.to_path_buf(), std::time::Instant::now() - crate::browser::DOUBLE_CLICK));
        assert!(!tab.second_click(x), "nor after the double-click time");
        tab.rename_armed = Some(("x".into(), std::time::Instant::now()));
        tab.navigate(PathBuf::from("/b"));
        assert!(tab.rename_armed.is_none() && tab.last_click.is_none(), "a rename for the folder left is let go");
    }

    #[test]
    fn navigation_ends_a_search() {
        let mut tab = Tab::new(PathBuf::from("/a"));
        tab.typeahead = "note".into();
        tab.recursive = true;
        tab.search_open = true;
        tab.navigate(PathBuf::from("/b"));
        assert!(tab.typeahead.is_empty());
        assert!(!tab.recursive);
        assert!(!tab.search_open);
    }

    /// Polls `tab` (and lays its tree out) until `done` says so, or two seconds have gone.
    fn wait(tab: &mut Tab, done: impl Fn(&Tab) -> bool) -> bool {
        for _ in 0..400 {
            tab.poll();
            tab.tree_sync();
            if done(tab) {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        false
    }

    /// The names, sizes and dates of the rows of `tab`, in their order.
    fn rows(tab: &Tab) -> Vec<(String, u64, Option<std::time::SystemTime>, bool)> {
        tab.entries().map(|e| (e.name.clone(), e.size, e.modified, e.is_symlink)).collect()
    }

    /// Reading only what changed ends where reading all of it does, in the list and in a folder
    /// open in the tree, and leaves the rest alone.
    #[test]
    fn what_changed_is_read_again_and_nothing_else() {
        let root = std::env::temp_dir().join(format!("vx-again-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("A")).unwrap();
        for f in ["b.txt", "c.txt", "d.txt", "A/x.txt", "A/y.txt"] {
            std::fs::write(root.join(f), "x").unwrap();
        }
        std::os::unix::fs::symlink(root.join("b.txt"), root.join("link")).unwrap();
        let mut tab = Tab::new(root.clone());
        tab.tree.set_on(true);
        tab.tree.open(&root.join("A"));
        assert!(wait(&mut tab, |t| t.rx.is_none() && t.find("A/x.txt").is_some()));

        let changed = |names: &[&str]| Changed::Names(names.iter().map(|n| n.into()).collect());
        std::fs::write(root.join("a new.txt"), "new").unwrap();
        std::fs::write(root.join("b.txt"), "longer").unwrap();
        std::fs::remove_file(root.join("c.txt")).unwrap();
        // Not told of: it is not looked at.
        std::fs::write(root.join("d.txt"), "quietly longer").unwrap();
        assert!(tab.refresh_changed(&root, &changed(&["a new.txt", "b.txt", "c.txt", "never.tmp"])));
        assert!(tab.busy(&root) && tab.find("c.txt").is_some(), "the rows stay until it is read");
        assert!(wait(&mut tab, |t| t.rx.is_none()));
        assert_eq!(tab.find("b.txt").unwrap().size, 6);
        assert_eq!(tab.find("link").unwrap().size, 6, "a link is looked up with the rest");
        assert_eq!(tab.find("d.txt").unwrap().size, 1);
        assert!(tab.find("c.txt").is_none() && tab.find("never.tmp").is_none());
        assert!(tab.change.as_ref().is_some_and(|c| c.added.len() == 1 && c.added.contains("a new.txt")), "what came is shown coming");

        // In the tree, by the names its rows have.
        std::fs::write(root.join("A/z.txt"), "zz").unwrap();
        std::fs::remove_file(root.join("A/x.txt")).unwrap();
        assert!(tab.refresh_changed(&root.join("A"), &changed(&["z.txt", "x.txt"])));
        assert!(wait(&mut tab, |t| t.find("A/z.txt").is_some()));
        assert!(tab.find("A/x.txt").is_none() && tab.find("A/y.txt").is_some());

        // All of it read again: the same, and what was not told of.
        tab.refresh_changed(&root, &changed(&["d.txt"]));
        assert!(wait(&mut tab, |t| t.rx.is_none()));
        let again = rows(&tab);
        tab.refresh(&root);
        tab.refresh(&root.join("A"));
        assert!(wait(&mut tab, |t| t.rx.is_none() && !t.busy(&root.join("A"))));
        assert_eq!(rows(&tab), again);
        assert!(again.iter().any(|r| r.0 == "d.txt" && r.1 == 14));
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// A folder of 20,000 files where one keeps growing, as a download does.
    #[test]
    #[ignore = "measures"]
    fn measure_a_live_refresh() {
        let root = home_dir().join(format!(".cache/vx-again-measure-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        for i in 0..20_000 {
            std::fs::write(root.join(format!("file {i}.txt")), "x").unwrap();
        }
        let mut tab = Tab::new(root.clone());
        while tab.rx.is_some() {
            tab.poll();
        }
        for (what, changed) in [("all of it", Changed::Whole), ("the one", Changed::Names(["file 7.txt".into()].into()))] {
            let best = (0..10)
                .map(|_| {
                    let t = std::time::Instant::now();
                    tab.refresh_changed(&root, &changed);
                    while tab.rx.is_some() {
                        tab.poll();
                        std::thread::yield_now();
                    }
                    t.elapsed()
                })
                .min();
            println!("reading {what} again: {:?}", best.unwrap());
        }
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn the_folders_open_in_the_tree_survive_back_and_forward() {
        let root = std::env::temp_dir().join(format!("vx-tree-tab-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("A/Deep")).unwrap();
        std::fs::create_dir_all(root.join("B")).unwrap();
        std::fs::write(root.join("A/x.txt"), "x").unwrap();
        let mut tab = Tab::new(root.clone());
        tab.tree.set_on(true);
        assert!(wait(&mut tab, |t| t.rx.is_none()));
        tab.tree.open(&root.join("A"));
        assert!(wait(&mut tab, |t| t.find("A/x.txt").is_some()), "an open folder's rows are named from the tab's folder");
        assert!(tab.find("A/Deep").is_some_and(|e| e.is_dir));

        tab.navigate(root.join("B"));
        assert!(tab.find("A/x.txt").is_none(), "another folder shows none of them");
        tab.back();
        assert!(wait(&mut tab, |t| t.find("A/x.txt").is_some()), "back in the folder, A is open again");
        tab.forward();
        tab.back();
        assert!(wait(&mut tab, |t| t.find("A/x.txt").is_some()), "and after Forward and Back again");

        // Closing a folder lets go of what was marked inside it, and marks the folder instead.
        tab.selection = ["A/x.txt".to_string()].into_iter().collect();
        tab.select_anchor = Some("A/x.txt".into());
        tab.tree_close(&root.join("A"));
        assert_eq!(tab.selection.iter().collect::<Vec<_>>(), [&"A".to_string()]);
        assert_eq!(tab.select_anchor.as_deref(), Some("A"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn expand_path_handles_tilde_env_braces_and_unknown_vars() {
        let home = Path::new("/home/alice");
        let env = |name: &str| match name {
            "HOME" => Some("/home/alice".to_string()),
            "XDG_CONFIG_HOME" => Some("/home/alice/.config".to_string()),
            "USER" => Some("alice".to_string()),
            "HAS_DOLLAR" => Some("/srv/$USER".to_string()),
            _ => None,
        };
        let exp = |s: &str| super::expand_path_with(s, home, env);

        assert_eq!(exp("~"), PathBuf::from("/home/alice"));
        assert_eq!(exp("~/Billeder"), PathBuf::from("/home/alice/Billeder"));
        assert_eq!(exp("$XDG_CONFIG_HOME/vanta"), PathBuf::from("/home/alice/.config/vanta"));
        assert_eq!(exp("${XDG_CONFIG_HOME}/hypr"), PathBuf::from("/home/alice/.config/hypr"));
        assert_eq!(exp("/mnt/$USER/Øvelser "), PathBuf::from("/mnt/alice/Øvelser "));
        assert_eq!(exp("$UNKNOWN/foo"), PathBuf::from("$UNKNOWN/foo"));
        assert_eq!(exp("${UNKNOWN}/foo"), PathBuf::from("${UNKNOWN}/foo"));
        assert_eq!(exp("${BAD-NAME}/foo"), PathBuf::from("${BAD-NAME}/foo"));
        assert_eq!(exp("$HAS_DOLLAR/sub"), PathBuf::from("/srv/$USER/sub"));
    }
}
