//! Drives taken out of the sidebar with "Hide", remembered by the filesystem's UUID (or the
//! partition's, for a filesystem without one), which stays the same wherever and under whatever
//! device name the drive turns up. "Show hidden drives" in the section's menu shows them again,
//! marked, so one can be brought back.
//!
//! State, not configuration: `~/.local/state/vantaexplorer/hidden-drives.json`, beside the
//! session and the folder views. Several windows share it: each writes the whole set when it
//! changes it, and reads the file again when another window has written it.
//!
//! The same file keeps the order the drives were put in with "Move up" and "Move down", by the
//! same keys, so a drive keeps its place whether it is mounted or not and wherever it turns up.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use serde::{Deserialize, Serialize};

/// How often the file is looked at for another window's change.
const CHECK: Duration = Duration::from_secs(2);

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct File {
    #[serde(default)]
    hidden: BTreeSet<String>,
    /// The drives as the user arranged them, each by its first key.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    order: Vec<String>,
}

/// Where a drive known by any of `keys` stands in `order`.
fn place(order: &[String], keys: &[String]) -> Option<usize> {
    keys.iter().filter_map(|k| order.iter().position(|o| o == k)).min()
}

/// `order` with every drive of `shown` in it: one never moved goes right after the drive it
/// comes after in `shown`, or first.
fn merged(order: &[String], shown: &[Vec<String>]) -> Vec<String> {
    let mut full = order.to_vec();
    let mut prev: Option<usize> = None;
    for keys in shown {
        match place(&full, keys) {
            Some(p) => prev = Some(p),
            None => {
                let Some(k) = keys.first() else { continue };
                let at = prev.map_or(0, |p| p + 1);
                full.insert(at, k.clone());
                prev = Some(at);
            }
        }
    }
    full
}

pub struct Hidden {
    file: File,
    /// Where it is kept; `None`: nowhere (no state folder).
    path: Option<PathBuf>,
    /// When the file was last read or written, to notice another window writing it.
    seen: Option<SystemTime>,
    checked_at: Instant,
}

fn modified(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

impl Hidden {
    /// The set in the state folder.
    pub fn load() -> Self {
        Self::at(crate::model::state_dir().map(|d| d.join("hidden-drives.json")))
    }

    /// The set kept at `path`.
    pub fn at(path: Option<PathBuf>) -> Self {
        let mut h = Hidden { file: File::default(), path, seen: None, checked_at: Instant::now() };
        h.read();
        h
    }

    fn read(&mut self) {
        let Some(path) = &self.path else { return };
        self.seen = modified(path);
        self.file = std::fs::read_to_string(path)
            .ok()
            .and_then(|t| serde_json::from_str(&t).map_err(|e| log::warn!("hidden-drives.json: {e}")).ok())
            .unwrap_or_default();
    }

    fn save(&mut self) {
        let Some(path) = &self.path else { return };
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let Ok(text) = serde_json::to_string_pretty(&self.file) else { return };
        let tmp = path.with_extension("json.tmp");
        if std::fs::write(&tmp, text).and_then(|_| std::fs::rename(&tmp, path)).is_err() {
            log::warn!("could not write {}", path.display());
        }
        self.seen = modified(path);
    }

    /// Reads the file again if another window changed it. Returns whether the set changed.
    pub fn poll(&mut self) -> bool {
        if self.checked_at.elapsed() < CHECK {
            return false;
        }
        self.checked_at = Instant::now();
        let Some(path) = &self.path else { return false };
        if modified(path) == self.seen {
            return false;
        }
        let before = self.file.clone();
        self.read();
        self.file != before
    }

    /// Whether a drive known by any of `keys` is hidden.
    pub fn contains(&self, keys: &[String]) -> bool {
        keys.iter().any(|k| self.file.hidden.contains(k))
    }

    /// Hides the drive by its first key (the filesystem's UUID when it has one).
    pub fn hide(&mut self, keys: &[String]) {
        if let Some(k) = keys.first() {
            if self.file.hidden.insert(k.clone()) {
                self.save();
            }
        }
    }

    /// Shows the drive again, whichever of its keys it was hidden by.
    pub fn unhide(&mut self, keys: &[String]) {
        let before = self.file.hidden.len();
        self.file.hidden.retain(|k| !keys.contains(k));
        if self.file.hidden.len() != before {
            self.save();
        }
    }

    pub fn is_empty(&self) -> bool {
        self.file.hidden.is_empty()
    }

    /// The drives of `shown` (their keys, in the order they come by default) in the order the
    /// user put them in: indices into `shown`.
    pub fn arrange(&self, shown: &[Vec<String>]) -> Vec<usize> {
        let full = merged(&self.file.order, shown);
        let mut idx: Vec<usize> = (0..shown.len()).collect();
        idx.sort_by_key(|&i| place(&full, &shown[i]).unwrap_or(usize::MAX));
        idx
    }

    /// Swaps drive `from` of `shown` (as the sidebar lists them) with drive `to`, and keeps it.
    pub fn swap(&mut self, shown: &[Vec<String>], from: usize, to: usize) {
        let (Some(a), Some(b)) = (shown.get(from), shown.get(to)) else { return };
        let mut full = merged(&self.file.order, shown);
        let (Some(pa), Some(pb)) = (place(&full, a), place(&full, b)) else { return };
        full.swap(pa, pb);
        if full != self.file.order {
            self.file.order = full;
            self.save();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(k: &[&str]) -> Vec<String> {
        k.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn hidden_drives_survive_a_restart_and_come_back_when_unhidden() {
        let dir = std::env::temp_dir().join(format!("vx-hidden-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("hidden-drives.json");

        let mut h = Hidden::at(Some(path.clone()));
        assert!(h.is_empty());
        h.hide(&keys(&["4816422F19BDB219", "part-uuid"]));
        assert!(h.contains(&keys(&["4816422F19BDB219"])));
        // Hidden by the filesystem's UUID only: the partition's is a second name for it.
        assert!(!h.contains(&keys(&["part-uuid"])));

        // A new window (or the next start) reads the same.
        let mut again = Hidden::at(Some(path.clone()));
        assert!(again.contains(&keys(&["other", "4816422F19BDB219"])));
        again.unhide(&keys(&["4816422F19BDB219"]));
        assert!(Hidden::at(Some(path.clone())).is_empty());

        // The first window sees the other's change once it looks.
        h.checked_at = Instant::now() - CHECK;
        // The two writes may fall in the same tick of the file's clock; make it differ.
        h.seen = Some(SystemTime::UNIX_EPOCH);
        assert!(h.poll());
        assert!(!h.contains(&keys(&["4816422F19BDB219"])));

        // A broken file is an empty set, not a crash.
        std::fs::write(&path, "{ not json").unwrap();
        assert!(Hidden::at(Some(path)).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn moved_drives_keep_their_place() {
        let dir = std::env::temp_dir().join(format!("vx-order-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("hidden-drives.json");
        let shown = vec![keys(&["root"]), keys(&["a", "a-part"]), keys(&["b"])];
        let mut h = Hidden::at(Some(path.clone()));
        assert_eq!(h.arrange(&shown), [0, 1, 2]);
        // b up past a.
        h.swap(&shown, 2, 1);
        assert_eq!(h.arrange(&shown), [0, 2, 1]);
        // Kept, and found by any of a drive's keys, as Hide finds it.
        let again = Hidden::at(Some(path.clone()));
        let other = vec![keys(&["root"]), keys(&["other", "a"]), keys(&["b"]), keys(&["new"])];
        // A drive never moved follows the one it comes after by default.
        assert_eq!(again.arrange(&other), [0, 2, 3, 1]);
        let first_new = vec![keys(&["new"]), keys(&["root"]), keys(&["a"]), keys(&["b"])];
        assert_eq!(again.arrange(&first_new), [0, 1, 3, 2]);
        // Hiding still works beside the order.
        let mut h = again;
        h.hide(&keys(&["b"]));
        assert!(Hidden::at(Some(path.clone())).contains(&keys(&["b"])));
        assert_eq!(Hidden::at(Some(path)).arrange(&shown), [0, 2, 1]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn nothing_is_written_without_a_state_folder() {
        let mut h = Hidden::at(None);
        h.hide(&keys(&["x"]));
        assert!(h.contains(&keys(&["x"])));
        assert!(!h.poll());
    }
}
