//! What folders hold, added up: for what is marked and Properties (`DirSize`) and, a folder at a
//! time, for the Size column (`probe`). Several threads share the walk, since it is mostly
//! waiting for one folder after another.
//!
//! What was found is kept in `folder-sizes.json` in the state folder, and shown until the folder
//! has been added up again: last week's number says more than none, and a list sorted by size
//! starts out in nearly the right order.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// Progress is told this often; the UI polls it at about that rate.
const TELL: Duration = Duration::from_millis(100);
/// Of a folder this full, the count is told (and a cancel heard) along the way.
const STEP: u64 = 1024;
/// Folders read on one thread before others are started: most are smaller than that.
const ALONE: usize = 24;

#[derive(Clone, Copy, Default, Debug, PartialEq, Serialize, Deserialize)]
pub struct Total {
    pub bytes: u64,
    pub files: u64,
}

/// The sums of one root, added to by every thread.
#[derive(Default)]
struct Sum(AtomicU64, AtomicU64);

/// Folders waiting to be read, each with the root it is under, and how many are being read.
struct Work {
    dirs: Vec<(PathBuf, usize)>,
    busy: usize,
    /// Threads with nothing to do until there is more.
    waiting: usize,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Adds up everything in each of `roots`, on the root's own filesystem only: a home folder must
/// not lead on into every drive and network mount under it (a cloud drive can take minutes).
/// `tell` hears the sum of all of them as it grows. None when it was canceled.
pub fn add_up(roots: &[PathBuf], cancel: &AtomicBool, tell: impl FnMut(Total)) -> Option<Vec<Total>> {
    let most = std::thread::available_parallelism().map_or(4, |n| n.get()).min(8);
    add_up_on(most, roots, cancel, tell)
}

fn add_up_on(threads: usize, roots: &[PathBuf], cancel: &AtomicBool, mut tell: impl FnMut(Total)) -> Option<Vec<Total>> {
    use std::os::unix::fs::MetadataExt;
    let sums: Vec<Sum> = roots.iter().map(|_| Sum::default()).collect();
    let devs: Vec<Option<u64>> = roots.iter().map(|r| std::fs::metadata(r).ok().map(|m| m.dev())).collect();
    let dirs = roots.iter().cloned().enumerate().filter(|(i, _)| devs[*i].is_some()).map(|(i, r)| (r, i)).collect();
    let work = Mutex::new(Work { dirs, busy: 0, waiting: 0 });
    let more = Condvar::new();
    let stopped = || cancel.load(Ordering::Relaxed);

    let read = |dir: &Path, root: usize, tick: &mut dyn FnMut()| -> Vec<(PathBuf, usize)> {
        let mut found = Vec::new();
        let mut here = Total::default();
        let add = |here: &mut Total| {
            sums[root].0.fetch_add(here.bytes, Ordering::Relaxed);
            sums[root].1.fetch_add(here.files, Ordering::Relaxed);
            *here = Total::default();
        };
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            // A link is counted as itself (DirEntry::metadata does not follow it), so one to a
            // parent cannot loop.
            let Ok(meta) = entry.metadata() else { continue };
            if meta.is_dir() {
                if Some(meta.dev()) == devs[root] {
                    found.push((entry.path(), root));
                }
                continue;
            }
            here.bytes += meta.len();
            here.files += 1;
            if here.files == STEP {
                add(&mut here);
                tick();
                if stopped() {
                    return Vec::new();
                }
            }
        }
        add(&mut here);
        found
    };
    let so_far = || sums.iter().fold(Total::default(), |t, s| Total { bytes: t.bytes + s.0.load(Ordering::Relaxed), files: t.files + s.1.load(Ordering::Relaxed) });
    let mut told = Instant::now();
    let mut tick = || {
        if told.elapsed() >= TELL {
            told = Instant::now();
            tell(so_far());
        }
    };

    // A small folder is done sooner than threads are started.
    for _ in 0..ALONE {
        let Some((dir, root)) = lock(&work).dirs.pop() else { break };
        if stopped() {
            return None;
        }
        let found = read(&dir, root, &mut tick);
        lock(&work).dirs.extend(found);
        tick();
    }
    if !lock(&work).dirs.is_empty() {
        let share = |tick: &mut dyn FnMut()| {
            let mut g = lock(&work);
            while !stopped() {
                match g.dirs.pop() {
                    Some((dir, root)) => {
                        g.busy += 1;
                        drop(g);
                        let found = read(&dir, root, tick);
                        tick();
                        g = lock(&work);
                        g.busy -= 1;
                        g.dirs.extend(found);
                        // One folder more is this thread's own next.
                        if g.waiting > 0 && (g.dirs.len() > 1 || g.busy == 0) {
                            more.notify_all();
                        }
                    }
                    None if g.busy == 0 => break,
                    None => {
                        g.waiting += 1;
                        g = more.wait_timeout(g, TELL).unwrap_or_else(PoisonError::into_inner).0;
                        g.waiting -= 1;
                        drop(g);
                        tick();
                        g = lock(&work);
                    }
                }
            }
        };
        std::thread::scope(|s| {
            for _ in 1..threads {
                // One that cannot be started leaves its share to the others.
                let _ = std::thread::Builder::new().name("vx-dirsize".into()).spawn_scoped(s, || share(&mut || {}));
            }
            share(&mut tick);
        });
    }
    (!stopped()).then(|| sums.iter().map(|s| Total { bytes: s.0.load(Ordering::Relaxed), files: s.1.load(Ordering::Relaxed) }).collect())
}

/// What was found the last times, by folder, with when that was (seconds since 1970).
type Found = HashMap<PathBuf, (Total, u64)>;

/// So many folders are remembered, the latest found.
const KEEP: usize = 5000;

struct Known {
    found: Found,
    /// Found here, and not in the file yet.
    new: Found,
}

static KNOWN: Mutex<Option<Known>> = Mutex::new(None);
/// A write is on its way, and how long what is found is gathered for it.
static WRITING: AtomicBool = AtomicBool::new(false);
const GATHER: Duration = Duration::from_secs(5);

fn file() -> Option<PathBuf> {
    // The tests share one process, and none of them may touch the real one.
    if cfg!(test) {
        return None;
    }
    crate::model::state_dir().map(|d| d.join("folder-sizes.json"))
}

fn read_file(path: &Path) -> Found {
    let text = std::fs::read_to_string(path).ok();
    text.and_then(|t| serde_json::from_str(&t).map_err(|e| log::warn!("{}: {e}", path.display())).ok()).unwrap_or_default()
}

/// What `folder` held when it was last added up, today or in another session.
pub fn remembered(folder: &Path) -> Option<Total> {
    let mut g = lock(&KNOWN);
    let k = g.get_or_insert_with(|| Known { found: file().map(|f| read_file(&f)).unwrap_or_default(), new: Found::new() });
    k.found.get(folder).map(|f| f.0)
}

pub fn remember(folder: &Path, total: Total) {
    remembered(folder);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    if let Some(k) = lock(&KNOWN).as_mut() {
        k.found.insert(folder.into(), (total, now));
        k.new.insert(folder.into(), (total, now));
    }
    if file().is_some() && !WRITING.swap(true, Ordering::AcqRel) {
        let _ = std::thread::Builder::new().name("vx-sizes".into()).spawn(|| {
            std::thread::sleep(GATHER);
            WRITING.store(false, Ordering::Release);
            flush();
        });
    }
}

/// The latest `KEEP` of both.
fn merged(mut old: Found, new: Found) -> Found {
    for (folder, f) in new {
        if old.get(&folder).is_none_or(|o| o.1 <= f.1) {
            old.insert(folder, f);
        }
    }
    if old.len() > KEEP {
        let mut when: Vec<u64> = old.values().map(|f| f.1).collect();
        when.sort_unstable_by(|a, b| b.cmp(a));
        let oldest = when[KEEP - 1];
        old.retain(|_, f| f.1 >= oldest);
    }
    old
}

/// Writes what was found, into the file as another window may have left it. Called when the
/// window closes too.
pub fn flush() {
    let new = lock(&KNOWN).as_mut().map(|k| std::mem::take(&mut k.new)).unwrap_or_default();
    let Some(path) = file().filter(|_| !new.is_empty()) else { return };
    let Ok(text) = serde_json::to_string(&merged(read_file(&path), new)) else { return };
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let tmp = path.with_extension(format!("json.{}.tmp", std::process::id()));
    if let Err(e) = std::fs::write(&tmp, text).and_then(|_| std::fs::rename(&tmp, &path)) {
        log::warn!("could not write {}: {e}", path.display());
        let _ = std::fs::remove_file(&tmp);
    }
}

/// Recursive size of one or more directories, computed off the UI thread.
///
/// Takes a SET of roots, not a single path: the selection summary needs the total for
/// everything selected at once, and running one walk per folder would race and thrash. A new
/// set cancels the walk in flight, so changing selection does not leave workers running.
pub struct DirSize {
    /// The directories being measured. Empty means idle.
    roots: Vec<PathBuf>,
    rx: Option<Receiver<Total>>,
    cancel: Option<Arc<AtomicBool>>,
    /// Until `done`: what they held last time, or what has been counted once that is more.
    pub bytes: u64,
    pub files: u64,
    pub done: bool,
    before: Total,
    /// The latest sum heard. It may come in one poll and the end of the count in the next.
    counted: Option<Total>,
}

impl DirSize {
    pub fn new() -> Self {
        Self { roots: Vec::new(), rx: None, cancel: None, bytes: 0, files: 0, done: true, before: Total::default(), counted: None }
    }

    /// True when the result on hand is for exactly these roots.
    pub fn matches(&self, roots: &[PathBuf]) -> bool {
        self.roots == roots
    }

    pub fn start(&mut self, roots: Vec<PathBuf>) {
        if self.roots == roots {
            return;
        }
        if let Some(c) = &self.cancel {
            c.store(true, Ordering::Relaxed);
        }
        // Only when every one of them is remembered: half a sum is no better than none.
        let before = roots.iter().map(|r| remembered(r)).collect::<Option<Vec<Total>>>().unwrap_or_default();
        self.before = before.iter().fold(Total::default(), |t, b| Total { bytes: t.bytes + b.bytes, files: t.files + b.files });
        self.roots = roots.clone();
        self.bytes = self.before.bytes;
        self.files = self.before.files;
        self.done = false;
        self.counted = None;

        let (tx, rx) = channel();
        let cancel = Arc::new(AtomicBool::new(false));
        self.rx = Some(rx);
        self.cancel = Some(cancel.clone());

        std::thread::Builder::new()
            .name("vx-dirsize".into())
            .spawn(move || {
                let told = tx.clone();
                let Some(found) = add_up(&roots, &cancel, move |t| {
                    let _ = told.send(t);
                }) else { return };
                let mut all = Total::default();
                for (root, t) in roots.iter().zip(found) {
                    remember(root, t);
                    all = Total { bytes: all.bytes + t.bytes, files: all.files + t.files };
                }
                let _ = tx.send(all);
            })
            .expect("spawn dirsize thread");
    }

    /// Stops a count going on under `mountpoint`, before the drive there is unmounted: the walk
    /// holds the folders it is reading open.
    pub fn stop_under(&mut self, mountpoint: &Path) {
        if !self.roots.iter().any(|r| r.starts_with(mountpoint)) {
            return;
        }
        if let Some(c) = self.cancel.take() {
            c.store(true, Ordering::Relaxed);
        }
        self.roots.clear();
        self.rx = None;
        self.done = true;
    }

    pub fn poll(&mut self) -> bool {
        let Some(rx) = self.rx.as_ref().filter(|_| !self.done) else { return false };
        let mut last = None;
        let ended = loop {
            match rx.try_recv() {
                Ok(t) => last = Some(t),
                Err(e) => break e == TryRecvError::Disconnected,
            }
        };
        self.done = ended;
        self.counted = last.or(self.counted);
        // While it counts, what was there last time stands until there is more than that.
        if let Some(t) = self.counted.filter(|t| ended || t.bytes >= self.before.bytes) {
            (self.bytes, self.files) = (t.bytes, t.files);
        }
        last.is_some() || ended
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn count(roots: &[PathBuf], threads: usize) -> Vec<Total> {
        add_up_on(threads, roots, &AtomicBool::new(false), |_| {}).unwrap()
    }

    /// The walk as it was, one folder after another: what the threads are held to.
    fn plain(root: &Path) -> Total {
        let mut t = Total::default();
        let mut dirs = vec![root.to_path_buf()];
        while let Some(d) = dirs.pop() {
            for e in std::fs::read_dir(d).unwrap().flatten() {
                let m = e.metadata().unwrap();
                if m.is_dir() {
                    dirs.push(e.path());
                } else {
                    t = Total { bytes: t.bytes + m.len(), files: t.files + 1 };
                }
            }
        }
        t
    }

    #[test]
    fn several_threads_find_what_one_does() {
        let tmp = std::env::temp_dir().join(format!("vx-dirsize-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        // Wide and deep enough that the threads are started.
        for i in 0..60 {
            let d = tmp.join(format!("one/{}/{i}", i % 7));
            std::fs::create_dir_all(d.join("inner/most")).unwrap();
            std::fs::write(d.join("a"), vec![0; i]).unwrap();
            std::fs::write(d.join("inner/most/b"), vec![0; 100]).unwrap();
        }
        std::os::unix::fs::symlink(&tmp, tmp.join("one/loop")).unwrap();
        std::fs::create_dir_all(tmp.join("two")).unwrap();
        std::fs::write(tmp.join("two/c"), [0; 5]).unwrap();
        let roots = [tmp.join("one"), tmp.join("two"), tmp.join("gone")];
        let want = [plain(&roots[0]), Total { bytes: 5, files: 1 }, Total::default()];
        assert_eq!(want[0].files, 121);
        for threads in [1, 2, 8] {
            assert_eq!(count(&roots, threads), want, "{threads} threads");
        }
        // Canceled, it says nothing rather than something wrong.
        assert_eq!(add_up(&roots, &AtomicBool::new(true), |_| {}), None);
        std::fs::remove_dir_all(&tmp).unwrap();
    }

    #[test]
    fn last_time_s_size_stands_until_it_is_counted_again() {
        let tmp = std::env::temp_dir().join(format!("vx-dirsize-again-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        std::fs::write(tmp.join("a"), [0; 30]).unwrap();
        remember(&tmp, Total { bytes: 1000, files: 4 });
        let mut d = DirSize::new();
        d.start(vec![tmp.clone()]);
        assert_eq!((d.bytes, d.files, d.done), (1000, 4, false));
        while !d.done {
            d.poll();
            std::thread::yield_now();
        }
        assert_eq!((d.bytes, d.files), (30, 1));
        assert_eq!(remembered(&tmp), Some(Total { bytes: 30, files: 1 }));
        std::fs::remove_dir_all(&tmp).unwrap();
    }

    /// The window may look between the last sum and the end of the count.
    #[test]
    fn a_smaller_sum_stands_when_the_end_comes_later() {
        let (tx, rx) = channel();
        let before = Total { bytes: 1000, files: 4 };
        let mut d = DirSize { rx: Some(rx), bytes: 1000, files: 4, done: false, before, ..DirSize::new() };
        tx.send(Total { bytes: 30, files: 1 }).unwrap();
        d.poll();
        assert_eq!((d.bytes, d.files, d.done), (1000, 4, false));
        drop(tx);
        assert!(d.poll());
        assert_eq!((d.bytes, d.files, d.done), (30, 1, true));
    }

    #[test]
    fn the_latest_are_kept() {
        let of = |n: std::ops::Range<u64>, bytes| (n.clone().map(|i| (PathBuf::from(format!("/{i}")), (Total { bytes, files: 1 }, i)))).collect::<Found>();
        let m = merged(of(0..KEEP as u64, 1), of(10..KEEP as u64 + 10, 2));
        assert_eq!(m.len(), KEEP);
        assert!(!m.contains_key(Path::new("/9")) && m[Path::new("/10")].0.bytes == 2);
        // What is in the file comes back as it was.
        let text = serde_json::to_string(&m).unwrap();
        assert_eq!(serde_json::from_str::<Found>(&text).unwrap(), m);
    }

    /// `VANTAEXPLORER_MEASURE`, or the home folder's Projects.
    #[test]
    #[ignore = "measures"]
    fn measure_adding_up() {
        let root = std::env::var_os("VANTAEXPLORER_MEASURE").map_or_else(|| crate::panes::home_dir().join("Projects"), PathBuf::from);
        let best = |f: &dyn Fn() -> Total| {
            (0..5)
                .map(|_| {
                    let t = Instant::now();
                    let total = f();
                    (t.elapsed(), total.files)
                })
                .min()
                .unwrap()
        };
        println!("as before: {:?}", best(&|| plain(&root)));
        for threads in [1, 2, 4, 8, 16] {
            println!("{threads} threads: {:?}", best(&|| count(std::slice::from_ref(&root), threads)[0]));
        }
    }
}
