//! The list's columns as they were arranged by hand: the order dragged by their titles (for
//! every folder), and with automatic widths each folder's columns dragged to a width of their
//! own. State, not configuration: `~/.local/state/vantaexplorer/columns.json`, next to the
//! views. Several windows share it; each writes what it changed into what is on disk.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::columns::Column;

/// A change is written this long after the last one: dragging changes a width every frame.
const SAVE_AFTER: Duration = Duration::from_secs(1);

/// What `Name` is called among the widths; the other columns by their ids.
pub const NAME: &str = "name";

#[derive(Default, Serialize, Deserialize)]
struct File {
    #[serde(default)]
    order: Vec<String>,
    #[serde(default)]
    folders: BTreeMap<PathBuf, BTreeMap<String, f32>>,
}

#[derive(Default)]
struct State {
    file: File,
    loaded: bool,
    /// The order changed here, and the folders whose widths did, not yet written.
    order_touched: bool,
    touched: BTreeSet<PathBuf>,
    changed_at: Option<Instant>,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
}

fn file_path() -> Option<PathBuf> {
    crate::model::state_dir().map(|d| d.join("columns.json"))
}

fn read() -> File {
    file_path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|t| serde_json::from_str(&t).map_err(|e| log::warn!("columns.json: {e}")).ok())
        .unwrap_or_default()
}

fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    STATE.with(|s| {
        let mut s = s.borrow_mut();
        if !s.loaded {
            s.file = read();
            s.loaded = true;
        }
        f(&mut s)
    })
}

/// The order the columns were dragged into, for `columns::for_folder`.
pub fn order() -> Vec<Column> {
    with(|s| s.file.order.iter().filter_map(|id| Column::parse_any(id)).collect())
}

pub fn set_order(order: &[Column]) {
    with(|s| {
        s.file.order = order.iter().map(|c| c.id().to_string()).collect();
        s.order_touched = true;
        s.changed_at = Some(Instant::now());
    });
}

/// The widths dragged in `folder`, by `NAME` or a column's id.
pub fn widths(folder: &Path) -> BTreeMap<String, f32> {
    with(|s| s.file.folders.get(folder).cloned().unwrap_or_default())
}

/// A column dragged to `width` in `folder`, or with `None` given back to the automatic width.
pub fn set_width(folder: &Path, column: &str, width: Option<f32>) {
    with(|s| {
        let widths = s.file.folders.entry(folder.to_path_buf()).or_default();
        match width {
            Some(w) => {
                widths.insert(column.to_string(), w);
            }
            None => {
                widths.remove(column);
            }
        }
        if widths.is_empty() {
            s.file.folders.remove(folder);
        }
        s.touched.insert(folder.to_path_buf());
        s.changed_at = Some(Instant::now());
    });
}

/// Writes what changed once it has been still for a moment; called every frame.
pub fn tick() {
    let due = with(|s| s.changed_at.is_some_and(|t| t.elapsed() >= SAVE_AFTER));
    if due {
        save();
    }
}

/// What changed here, written into what is on disk (another window may have written since).
pub fn save() {
    let Some(path) = file_path() else { return };
    with(|s| {
        if s.changed_at.take().is_none() {
            return;
        }
        let mut disk = read();
        if std::mem::take(&mut s.order_touched) {
            disk.order = s.file.order.clone();
        }
        for folder in std::mem::take(&mut s.touched) {
            match s.file.folders.get(&folder) {
                Some(w) => {
                    disk.folders.insert(folder, w.clone());
                }
                None => {
                    disk.folders.remove(&folder);
                }
            }
        }
        // Folders that are gone keep nothing.
        disk.folders.retain(|p, _| p.exists());
        s.file = disk;
        let Ok(text) = serde_json::to_string_pretty(&s.file) else { return };
        let tmp = path.with_extension("json.tmp");
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if std::fs::write(&tmp, text).and_then(|_| std::fs::rename(&tmp, &path)).is_err() {
            log::warn!("columns.json: could not write {}", path.display());
        }
    });
}
