//! Live folder refresh: reload a tab when something ELSE changes the folder it shows.
//!
//! Vanta Explorer's own operations already reload after themselves; this is for the download that
//! finishes, the file Krita saves, the script that writes. One non-recursive inotify watch per
//! visible folder. Events are debounced (a `cp` of 500 files must cost one reload, not 500)
//! and drained from `about_to_wait`, which already wakes at least every 100 ms, so no
//! event-loop proxy is needed (the Wayland on-demand-render trap is handled by the caller
//! marking the frame dirty).

use notify::{RecursiveMode, Watcher as _};
use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};
use std::time::{Duration, Instant};

/// Reload once the folder has been quiet this long ...
const QUIET: Duration = Duration::from_millis(200);
/// ... or at least this often while it keeps changing (a long download never goes quiet).
const MAX_WAIT: Duration = Duration::from_secs(1);

/// So many names changed in a folder are kept; past that it is read again whole.
const MOST_NAMES: usize = 500;

/// What changed in a folder.
#[derive(Clone, Debug, PartialEq)]
pub enum Changed {
    /// What has these names, made, written, renamed or gone.
    Names(HashSet<OsString>),
    /// The folder itself, or more than was kept count of.
    Whole,
}

impl Changed {
    fn add(&mut self, more: Changed) {
        match (&mut *self, more) {
            (Changed::Names(have), Changed::Names(more)) => {
                have.extend(more);
                if have.len() > MOST_NAMES {
                    *self = Changed::Whole;
                }
            }
            _ => *self = Changed::Whole,
        }
    }
}

/// A folder's changes since it was last read: the first, the last, and what.
struct Pending {
    first: Instant,
    last: Instant,
    what: Changed,
}

/// What the kernel told: something at this path, or that it could not keep up.
enum Told {
    Path(PathBuf),
    Lost,
}

pub struct Watch {
    inner: Option<notify::RecommendedWatcher>,
    rx: Receiver<Told>,
    watched: HashSet<PathBuf>,
    /// Folders that could not be watched (virtual folders, gone folders); not retried every
    /// tick, only after they leave and re-enter the wanted set.
    failed: HashSet<PathBuf>,
    pending: HashMap<PathBuf, Pending>,
}

impl Watch {
    pub fn new() -> Self {
        let (tx, rx) = channel();
        let inner = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
            if let Ok(ev) = res {
                // inotify reports opens and reads too. Our OWN listing scan opens the folder,
                // so passing Access events through turns every reload into the next reload:
                // a self-sustaining loop at the debounce interval (measured, 17 reloads for
                // 6 real changes, continuing after the last one).
                if matches!(ev.kind, notify::EventKind::Access(_)) {
                    return;
                }
                log::trace!("fs event {:?} {:?}", ev.kind, ev.paths);
                if ev.need_rescan() {
                    let _ = tx.send(Told::Lost);
                }
                for p in ev.paths {
                    let _ = tx.send(Told::Path(p));
                }
            }
        });
        let inner = match inner {
            Ok(w) => Some(w),
            Err(e) => {
                log::warn!("folder watching unavailable: {e}");
                None
            }
        };
        Self {
            inner,
            rx,
            watched: HashSet::new(),
            failed: HashSet::new(),
            pending: HashMap::new(),
        }
    }

    /// Make the watched set equal to `want`: the folders currently on screen.
    pub fn sync<'a>(&mut self, want: impl Iterator<Item = &'a Path>) {
        let Some(w) = self.inner.as_mut() else { return };
        let want: HashSet<PathBuf> = want.map(Path::to_path_buf).collect();
        for gone in self.watched.difference(&want).cloned().collect::<Vec<_>>() {
            let _ = w.unwatch(&gone);
            self.watched.remove(&gone);
            self.pending.remove(&gone);
        }
        self.failed.retain(|p| want.contains(p));
        for new in want.difference(&self.watched).cloned().collect::<Vec<_>>() {
            if self.failed.contains(&new) {
                continue;
            }
            match w.watch(&new, RecursiveMode::NonRecursive) {
                Ok(()) => {
                    self.watched.insert(new);
                }
                Err(e) => {
                    log::debug!("cannot watch {}: {e}", new.display());
                    self.failed.insert(new);
                }
            }
        }
    }

    /// Folders whose changes have settled enough to read them again now, and what changed.
    pub fn poll(&mut self) -> Vec<(PathBuf, Changed)> {
        while let Ok(told) = self.rx.try_recv() {
            let Told::Path(p) = told else {
                // The queue ran over: anything may have changed in any of them.
                for dir in self.watched.clone() {
                    self.note(dir, Changed::Whole);
                }
                continue;
            };
            // Non-recursive watches deliver direct children (and the folder itself, which can be
            // one open in the tree under another that is watched).
            if let (Some(dir), Some(name)) = (p.parent().filter(|d| self.watched.contains(*d)), p.file_name()) {
                self.note(dir.to_path_buf(), Changed::Names(HashSet::from([name.to_os_string()])));
            }
            if self.watched.contains(&p) {
                self.note(p, Changed::Whole);
            }
        }
        let now = Instant::now();
        let due = |p: &Pending| now.duration_since(p.last) >= QUIET || now.duration_since(p.first) >= MAX_WAIT;
        let due: Vec<PathBuf> = self.pending.iter().filter(|(_, p)| due(p)).map(|(d, _)| d.clone()).collect();
        due.into_iter().filter_map(|d| self.pending.remove_entry(&d)).map(|(d, p)| (d, p.what)).collect()
    }

    fn note(&mut self, dir: PathBuf, what: Changed) {
        let now = Instant::now();
        match self.pending.entry(dir) {
            Entry::Occupied(mut p) => {
                p.get_mut().last = now;
                p.get_mut().what.add(what);
            }
            Entry::Vacant(v) => {
                v.insert(Pending { first: now, last: now, what });
            }
        }
    }

    /// The caller could not read this folder right now (a listing is still streaming);
    /// try again on a later tick.
    pub fn defer(&mut self, dir: PathBuf, what: Changed) {
        self.note(dir, what);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn external_write_is_reported_once_after_quiet() {
        let dir = std::env::temp_dir().join("vantaexplorer-watch-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut w = Watch::new();
        if w.inner.is_none() {
            return; // no inotify here; nothing to test
        }
        w.sync([dir.as_path()].into_iter());
        // A burst of writes must collapse into one reload.
        for i in 0..20 {
            std::fs::write(dir.join(format!("f{i}")), b"x").unwrap();
        }
        // Wait for the first report, then keep listening a while to catch any second one.
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut reports = 0;
        let mut settle: Option<Instant> = None;
        while Instant::now() < deadline {
            for (d, what) in w.poll() {
                assert_eq!(d, dir);
                let Changed::Names(names) = what else { panic!("the names were lost") };
                assert_eq!(names.len(), 20);
                reports += 1;
            }
            if reports > 0 && settle.is_none() {
                settle = Some(Instant::now() + QUIET * 3);
            }
            if settle.is_some_and(|s| Instant::now() >= s) {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(reports, 1, "a burst of writes must cost exactly one reload");
    }

    #[test]
    fn too_many_names_are_the_whole_folder() {
        let names = |r: std::ops::Range<usize>| Changed::Names(r.map(|i| i.to_string().into()).collect());
        let mut c = names(0..3);
        c.add(names(2..5));
        assert_eq!(c, names(0..5));
        c.add(names(0..MOST_NAMES + 1));
        assert_eq!(c, Changed::Whole);
        c.add(names(0..1));
        assert_eq!(c, Changed::Whole);
    }
}
