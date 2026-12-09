//! Drives taken out of the sidebar with "Hide", remembered by the filesystem's UUID (or the
//! partition's, for a filesystem without one), which stays the same wherever and under whatever
//! device name the drive turns up. "Show hidden drives" in the section's menu shows them again,
//! marked, so one can be brought back.
//!
//! State, not configuration: `~/.local/state/vantaexplorer/hidden-drives.json`, beside the
//! session and the folder views. Several windows share it: each writes the whole set when it
//! changes it, and reads the file again when another window has written it.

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
    fn nothing_is_written_without_a_state_folder() {
        let mut h = Hidden::at(None);
        h.hide(&keys(&["x"]));
        assert!(h.contains(&keys(&["x"])));
        assert!(!h.poll());
    }
}
