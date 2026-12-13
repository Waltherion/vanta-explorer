//! The view of each folder: list, tree or grid and how large, remembered per folder rather than
//! per pane (`viewPer` in the settings). A folder without its own view takes the nearest parent's
//! that is marked for its subfolders, else the default, else a list.
//!
//! State, not configuration: `~/.local/state/vantaexplorer/views.json`, next to the session.
//! Several windows share the file. Each writes only the folders it changed, merged into what is
//! on disk, and reads the file again when another window has written it.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use serde::{Deserialize, Serialize};

use crate::panes::{Pane, MAX_ZOOM, MIN_ZOOM};

/// A change is written this long after the last one: Ctrl+scroll changes the zoom every frame.
const SAVE_AFTER: Duration = Duration::from_secs(1);

/// How a folder is shown: the size of its icons, which makes it a list below
/// `panes::GRID_THRESHOLD` and a grid from there, and whether the list is a tree (Ctrl+3).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Look {
    pub zoom: f32,
    pub tree: bool,
    /// Shown in groups (`groups`).
    pub groups: bool,
}

impl Look {
    pub fn list(zoom: f32) -> Self {
        Look { zoom, tree: false, groups: false }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct FolderView {
    pub zoom: f32,
    /// The list is a tree. Written only when it is, so a file from before the tree reads the same.
    #[serde(default, skip_serializing_if = "is_false")]
    pub tree: bool,
    /// Shown in groups. Written only when it is.
    #[serde(default, skip_serializing_if = "is_false")]
    pub groups: bool,
    /// Subfolders without a view of their own take this one.
    #[serde(default)]
    pub subfolders: bool,
}

impl FolderView {
    pub fn look(&self) -> Look {
        Look { zoom: self.zoom, tree: self.tree, groups: self.groups }
    }
}

fn is_false(b: &bool) -> bool {
    !*b
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct File {
    #[serde(default)]
    default: Option<f32>,
    /// The default is a tree.
    #[serde(default, skip_serializing_if = "is_false")]
    default_tree: bool,
    /// The default is shown in groups.
    #[serde(default, skip_serializing_if = "is_false")]
    default_groups: bool,
    #[serde(default)]
    folders: BTreeMap<PathBuf, FolderView>,
}

pub struct Views {
    file: File,
    /// Where it is kept; `None`: nowhere (tests, no state directory).
    path: Option<PathBuf>,
    /// The chooser reads the views and never writes them.
    writable: bool,
    /// How a folder nothing says anything about is shown.
    fallback: Look,
    /// Folders changed here and not yet written; `None` in the set is the default.
    touched: BTreeSet<Option<PathBuf>>,
    changed_at: Option<Instant>,
    /// When the file was last read or written, to notice another window writing it.
    seen: Option<SystemTime>,
    checked_at: Option<Instant>,
    /// Bumped when a menu changes what folders other than the one changed should show, so the
    /// panes look their views up again.
    generation: u64,
}

fn file_path() -> Option<PathBuf> {
    crate::model::state_dir().map(|d| d.join("views.json"))
}

fn modified(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

fn read(path: &Path) -> Option<File> {
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).map_err(|e| log::warn!("views.json: {e}")).ok()
}

impl Views {
    /// The views on disk. `seed`: folders and views to start from when there is no file yet (the
    /// session's panes, so an update changes nothing anyone sees).
    pub fn load(writable: bool, fallback: Look, seed: &[(PathBuf, Look)]) -> Self {
        let path = file_path();
        let mut v = Views::new(path.clone(), writable, fallback);
        match path.as_deref().and_then(|p| read(p).map(|f| (f, modified(p)))) {
            Some((file, seen)) => {
                v.file = file;
                v.seen = seen;
                v.prune();
            }
            None if writable && path.as_deref().is_some_and(|p| !p.exists()) => {
                for (folder, look) in seed {
                    v.set(folder, *look);
                }
                v.save();
            }
            None => {}
        }
        v
    }

    fn new(path: Option<PathBuf>, writable: bool, fallback: Look) -> Self {
        Views {
            file: File::default(),
            path,
            writable,
            fallback,
            touched: BTreeSet::new(),
            changed_at: None,
            seen: None,
            checked_at: None,
            generation: 0,
        }
    }

    #[cfg(test)]
    fn in_memory(fallback: f32) -> Self {
        Views::new(None, true, Look::list(fallback))
    }

    /// Forgets folders that are gone: those whose parent is there without them. A folder on a
    /// drive that is not plugged in keeps its view.
    fn prune(&mut self) {
        self.file.folders.retain(|p, _| !p.parent().is_some_and(|parent| parent.is_dir() && !p.exists()));
    }

    /// The view a folder is shown in, if anything says: its own, the nearest parent's that is
    /// for its subfolders too, or the default.
    pub fn lookup(&self, folder: &Path) -> Option<Look> {
        if let Some(v) = self.file.folders.get(folder) {
            return Some(v.look());
        }
        folder
            .ancestors()
            .skip(1)
            .find_map(|a| self.file.folders.get(a).filter(|v| v.subfolders).map(FolderView::look))
            .or(self.file.default.map(|zoom| Look { zoom, tree: self.file.default_tree, groups: self.file.default_groups }))
    }

    /// The view a folder is shown in.
    pub fn effective(&self, folder: &Path) -> Look {
        self.lookup(folder).unwrap_or(self.fallback)
    }

    pub fn own(&self, folder: &Path) -> Option<FolderView> {
        self.file.folders.get(folder).copied()
    }

    fn touch(&mut self, key: Option<PathBuf>) {
        self.touched.insert(key);
        self.changed_at = Some(Instant::now());
    }

    /// The folder's own view, keeping whether it is for its subfolders too.
    pub fn set(&mut self, folder: &Path, look: Look) {
        if !self.writable || folder.to_str().is_none() {
            return;
        }
        let zoom = look.zoom.clamp(MIN_ZOOM, MAX_ZOOM);
        let subfolders = self.own(folder).is_some_and(|v| v.subfolders);
        self.file.folders.insert(folder.to_path_buf(), FolderView { zoom, tree: look.tree, groups: look.groups, subfolders });
        self.touch(Some(folder.to_path_buf()));
        // Other open panes on this folder or inheriting subfolders pick up the change.
        self.generation += 1;
    }

    /// Whether subfolders without a view of their own take this folder's.
    pub fn set_subfolders(&mut self, folder: &Path, on: bool) {
        if !self.writable || folder.to_str().is_none() {
            return;
        }
        let look = self.effective(folder);
        self.file.folders.insert(folder.to_path_buf(), FolderView { zoom: look.zoom, tree: look.tree, groups: look.groups, subfolders: on });
        self.touch(Some(folder.to_path_buf()));
        self.generation += 1;
    }

    /// The view of every folder nothing else says anything about.
    pub fn set_default(&mut self, look: Look) {
        if !self.writable {
            return;
        }
        self.file.default = Some(look.zoom.clamp(MIN_ZOOM, MAX_ZOOM));
        self.file.default_tree = look.tree;
        self.file.default_groups = look.groups;
        self.touch(None);
        self.generation += 1;
    }

    pub fn forget(&mut self, folder: &Path) {
        if self.file.folders.remove(folder).is_some() {
            self.touch(Some(folder.to_path_buf()));
            self.generation += 1;
        }
    }

    /// Runs once a frame for every pane, before and after the panes are drawn. A folder the pane
    /// has not shown yet gets its view; a view changed in a folder it has (Ctrl+scroll, the keys,
    /// the status bar) becomes that folder's own. `record` false: views are applied only.
    pub fn sync(&mut self, pane: &mut Pane, record: bool) {
        let folder = pane.tab_ref().path();
        let look = pane.look();
        match &pane.view_for {
            Some((p, was, g)) if p == folder && *g == self.generation => {
                if look != *was {
                    if record {
                        self.set(folder, look);
                    }
                    let folder = folder.to_path_buf();
                    pane.view_for = Some((folder, look, self.generation));
                }
            }
            _ => {
                let folder = folder.to_path_buf();
                let look = self.effective(&folder);
                pane.set_look(look);
                pane.view_for = Some((folder, look, self.generation));
            }
        }
    }

    /// Writes what changed once it has stopped changing, and reads the file again when another
    /// window wrote it. Called every turn of the event loop.
    pub fn tick(&mut self) {
        if self.changed_at.is_some_and(|t| t.elapsed() >= SAVE_AFTER) {
            self.save();
            return;
        }
        if self.touched.is_empty() && self.checked_at.is_none_or(|t| t.elapsed() >= SAVE_AFTER) {
            self.checked_at = Some(Instant::now());
            let Some(path) = self.path.clone() else { return };
            let now = modified(&path);
            if now.is_some() && now != self.seen {
                if let Some(file) = read(&path) {
                    self.file = file;
                    self.generation += 1;
                }
                self.seen = now;
            }
        }
    }

    /// Writes the folders changed here into the file as it is now, so another window's changes
    /// to other folders are kept.
    pub fn save(&mut self) {
        self.changed_at = None;
        if self.touched.is_empty() || !self.writable {
            return;
        }
        let Some(path) = self.path.clone() else {
            self.touched.clear();
            return;
        };
        let mut on_disk = read(&path).unwrap_or_default();
        for key in std::mem::take(&mut self.touched) {
            match key {
                None => {
                    on_disk.default = self.file.default;
                    on_disk.default_tree = self.file.default_tree;
                    on_disk.default_groups = self.file.default_groups;
                }
                Some(folder) => match self.file.folders.get(&folder) {
                    Some(v) => {
                        on_disk.folders.insert(folder, *v);
                    }
                    None => {
                        on_disk.folders.remove(&folder);
                    }
                },
            }
        }
        self.file = on_disk;
        let Ok(text) = serde_json::to_string_pretty(&self.file) else { return };
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let tmp = path.with_extension(format!("json.{}", std::process::id()));
        if std::fs::write(&tmp, text).and_then(|_| std::fs::rename(&tmp, &path)).is_err() {
            let _ = std::fs::remove_file(&tmp);
            log::warn!("could not write {}", path.display());
            return;
        }
        self.seen = modified(&path);
    }
}

impl Default for Views {
    /// Views kept nowhere, written nowhere.
    fn default() -> Self {
        Views::new(None, false, Look::list(crate::panes::DEFAULT_ZOOM))
    }
}

impl Drop for Views {
    fn drop(&mut self) {
        self.save();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::panes::DEFAULT_ZOOM;

    #[test]
    fn a_folder_takes_its_own_then_a_marked_parents_then_the_default() {
        let mut v = Views::in_memory(DEFAULT_ZOOM);
        let pics = Path::new("/home/u/Pictures");
        let trip = Path::new("/home/u/Pictures/2026/Rome");
        assert_eq!(v.effective(trip).zoom, DEFAULT_ZOOM, "nothing said: a list");
        v.set(pics, Look::list(128.0));
        assert_eq!(v.effective(pics).zoom, 128.0);
        assert_eq!(v.effective(trip).zoom, DEFAULT_ZOOM, "a parent's own view is its own");
        v.set_subfolders(pics, true);
        assert_eq!(v.effective(trip).zoom, 128.0, "unless it is for its subfolders too");
        v.set(trip, Look::list(20.0));
        assert_eq!(v.effective(trip).zoom, 20.0, "and a folder's own beats it");
        v.set(pics, Look::list(140.0));
        assert!(v.own(pics).unwrap().subfolders, "changing the zoom keeps the mark");
        v.set_default(Look::list(96.0));
        assert_eq!(v.effective(Path::new("/srv")).zoom, 96.0);
        v.forget(trip);
        assert_eq!(v.effective(trip).zoom, 140.0);
    }

    #[test]
    fn applying_a_view_is_not_taken_for_a_change() {
        let mut v = Views::in_memory(DEFAULT_ZOOM);
        let mut pane = Pane::new(PathBuf::from("/a"));
        v.set(Path::new("/b"), Look::list(128.0));
        v.touched.clear();
        v.sync(&mut pane, true);
        assert_eq!(pane.zoom, DEFAULT_ZOOM);
        pane.tab().navigate(PathBuf::from("/b"));
        v.sync(&mut pane, true);
        assert_eq!(pane.zoom, 128.0, "the folder's view is applied");
        assert!(v.touched.is_empty(), "and not recorded as a change");
        pane.zoom = 64.0;
        v.sync(&mut pane, true);
        assert_eq!(v.own(Path::new("/b")).unwrap().zoom, 64.0, "a changed zoom is the folder's own");
        pane.zoom = 80.0;
        let mut read_only = Views::new(None, false, Look::list(DEFAULT_ZOOM));
        read_only.sync(&mut pane, true);
        assert!(read_only.touched.is_empty(), "the chooser writes nothing");
    }

    #[test]
    fn gone_folders_are_forgotten_but_not_those_on_a_missing_drive() {
        let dir = std::env::temp_dir().join(format!("vx-views-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("here")).unwrap();
        let mut v = Views::in_memory(DEFAULT_ZOOM);
        v.set(&dir.join("here"), Look::list(100.0));
        v.set(&dir.join("deleted"), Look::list(100.0));
        v.set(Path::new("/run/media/nobody-vx/USB/Photos"), Look::list(100.0));
        v.prune();
        assert!(v.own(&dir.join("here")).is_some());
        assert!(v.own(&dir.join("deleted")).is_none());
        assert!(v.own(Path::new("/run/media/nobody-vx/USB/Photos")).is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_save_keeps_what_another_window_wrote() {
        let dir = std::env::temp_dir().join(format!("vx-views-save-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("views.json");
        let mut a = Views::new(Some(path.clone()), true, Look::list(DEFAULT_ZOOM));
        let mut b = Views::new(Some(path.clone()), true, Look::list(DEFAULT_ZOOM));
        a.set(Path::new("/a"), Look::list(100.0));
        a.save();
        b.set(Path::new("/b"), Look::list(50.0));
        b.save();
        let file = read(&path).unwrap();
        assert_eq!(file.folders.len(), 2);
        assert_eq!(file.folders[Path::new("/a")].zoom, 100.0);
        b.forget(Path::new("/a"));
        b.save();
        assert_eq!(read(&path).unwrap().folders.len(), 1, "a forgotten folder is removed from the file");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn subfolders_update_other_panes_on_zoom_change() {
        let mut v = Views::in_memory(DEFAULT_ZOOM);
        let parent = Path::new("/home/u/Docs");
        let child = Path::new("/home/u/Docs/Sub");
        let own_child = Path::new("/home/u/Docs/Own");
        v.set(own_child, Look::list(20.0));
        v.set(parent, Look::list(96.0));
        v.set_subfolders(parent, true);
        assert_eq!(v.effective(child).zoom, 96.0);
        assert_eq!(v.effective(own_child).zoom, 20.0, "a subfolder's own view is kept");

        // Another open pane showing an inheriting subfolder follows when the parent's zoom changes.
        let mut pane_parent = Pane::new(parent.to_path_buf());
        let mut pane_child = Pane::new(child.to_path_buf());
        v.sync(&mut pane_parent, true);
        v.sync(&mut pane_child, true);
        assert_eq!(pane_child.zoom, 96.0);
        pane_parent.zoom = 128.0;
        v.sync(&mut pane_parent, true);
        v.sync(&mut pane_child, true);
        assert_eq!(pane_child.zoom, 128.0);
    }

    #[test]
    fn the_tree_is_a_folders_own_as_the_list_and_grid_are() {
        let mut v = Views::in_memory(DEFAULT_ZOOM);
        let mut pane = Pane::new(PathBuf::from("/a"));
        v.sync(&mut pane, true);
        assert!(!pane.tree);
        pane.tree = true;
        v.sync(&mut pane, true);
        assert_eq!(v.own(Path::new("/a")).map(|f| f.look()), Some(Look { zoom: DEFAULT_ZOOM, tree: true, groups: false }), "Ctrl+3 is recorded for the folder");
        pane.tab().navigate(PathBuf::from("/b"));
        v.sync(&mut pane, true);
        assert!(!pane.tree, "another folder has its own view");
        pane.tab().back();
        v.sync(&mut pane, true);
        assert!(pane.tree, "and back in the first it is a tree again");
        // A file from before the tree reads as lists, and a list is written as it was.
        let old: File = serde_json::from_str(r#"{"default": 20.0, "folders": {"/x": {"zoom": 16.0}}}"#).unwrap();
        assert!(!old.default_tree && !old.folders[Path::new("/x")].tree);
        let written = serde_json::to_string(&old).unwrap();
        assert!(!written.contains("tree"), "{written}");
    }
}
