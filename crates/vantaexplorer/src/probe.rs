//! Background reading for the columns that open files or walk folders (`columns::Column`):
//! how many items a folder holds, a picture's or video's size and length, its color (HDR or
//! not), a PDF's pages, the files' state in git, and with `folderSizes` everything inside a
//! folder added up.
//!
//! Asked for as rows are drawn, like the thumbnails: what is not known yet is queued, the rows
//! show nothing there until it is, and what scrolled away before its turn is never read. Two
//! workers, so a big folder being added up does not hold up the quick ones. All on the UI
//! thread's side lives here, kept per thread, so the columns need no handle passed to them.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Condvar, Mutex};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Kind {
    /// What a folder holds, counted.
    Items,
    /// A picture's, video's or sound's size and length.
    Media,
    /// A picture's or video's transfer function, primaries and brightness, from its header.
    Color,
    /// A PDF's pages.
    Pages,
    /// The state in git of everything in a folder.
    Git,
    /// Everything inside a folder added up.
    Tree,
    /// Its comment and tags (`xdg`), stamped with `xdg::stamp`.
    Attrs,
}

#[derive(Clone, Debug)]
pub enum Value {
    Count(u64),
    /// Picture size, length in seconds, and a video's frames per second.
    Media(Option<(u32, u32)>, Option<f64>, Option<f64>),
    Color(vanta_hdr::decode::ColorInfo),
    Pages(u32),
    /// Name in the folder, and its state ("modified", "untracked" ...). A folder holding
    /// changed files is "modified".
    Git(Arc<HashMap<String, &'static str>>),
    Bytes(u64),
    Attrs(Arc<crate::xdg::Attrs>),
    /// Nothing to show: not that kind of file, unreadable, or a folder another drive is
    /// mounted on (not added up, it could be a network drive).
    Nothing,
}

/// What is read, and the stamp that says it is still true: a file's modification time, or for
/// git the folder listing's generation.
type Key = (PathBuf, Kind, u64);

struct Queue {
    jobs: Vec<Key>,
    /// The one being read now, so it is not queued a second time meanwhile.
    current: Option<Key>,
}

type Shared = Arc<(Mutex<Queue>, Condvar)>;

struct Probes {
    /// 0: the quick ones, 1: folders added up.
    queues: [Shared; 2],
    rx: mpsc::Receiver<(Key, Value)>,
    done: HashMap<Key, Value>,
    /// Asked for this frame and not known, in the order asked: the order they are read in.
    wanted: Vec<Key>,
    wanted_set: HashSet<Key>,
    /// Counts what has come in, so widths fitted to what is known are fitted again.
    revision: u64,
}

thread_local! {
    static PROBES: RefCell<Option<Probes>> = const { RefCell::new(None) };
}

fn start() -> Probes {
    let (tx, rx) = mpsc::channel();
    let queues: [Shared; 2] = [0, 1].map(|_| Arc::new((Mutex::new(Queue { jobs: Vec::new(), current: None }), Condvar::new())));
    for (i, q) in queues.iter().enumerate() {
        let q = q.clone();
        let tx = tx.clone();
        let _ = std::thread::Builder::new().name(if i == 0 { "vx-probe" } else { "vx-tree" }.into()).spawn(move || worker(q, tx));
    }
    Probes { queues, rx, done: HashMap::new(), wanted: Vec::new(), wanted_set: HashSet::new(), revision: 0 }
}

fn worker(q: Shared, tx: mpsc::Sender<(Key, Value)>) {
    loop {
        let key = {
            let (lock, cv) = &*q;
            let mut g = lock.lock().unwrap_or_else(|e| e.into_inner());
            while g.jobs.is_empty() {
                g = cv.wait(g).unwrap_or_else(|e| e.into_inner());
            }
            let key = g.jobs.remove(0);
            g.current = Some(key.clone());
            key
        };
        let value = read(&key.0, key.1);
        {
            let (lock, _) = &*q;
            lock.lock().unwrap_or_else(|e| e.into_inner()).current = None;
        }
        if tx.send((key, value)).is_err() {
            return;
        }
    }
}

/// What `kind` is for `path`, read now (on a worker).
fn read(path: &Path, kind: Kind) -> Value {
    match kind {
        Kind::Items => std::fs::read_dir(path).map_or(Value::Nothing, |rd| Value::Count(rd.count() as u64)),
        Kind::Media => {
            // The image crate reads the common pictures' headers itself; ffmpeg the rest.
            if let Ok(r) = image::ImageReader::open(path).and_then(|r| r.with_guessed_format()) {
                if r.format().is_some() {
                    if let Ok((w, h)) = r.into_dimensions() {
                        return Value::Media(Some((w, h)), None, None);
                    }
                }
            }
            match vanta_hdr::decode::media_info(path) {
                Some(m) => Value::Media(m.size, m.secs, m.fps),
                None => Value::Nothing,
            }
        }
        Kind::Color => vanta_hdr::decode::color_info(path).map_or(Value::Nothing, Value::Color),
        Kind::Pages => {
            let pages = glib::filename_to_uri(path, None)
                .ok()
                .and_then(|uri| poppler::Document::from_file(&uri, None).ok())
                .map(|d| d.n_pages());
            pages.map_or(Value::Nothing, |n| Value::Pages(n.max(0) as u32))
        }
        Kind::Git => git_states(path).map_or(Value::Nothing, |m| Value::Git(Arc::new(m))),
        Kind::Attrs => {
            let attrs = crate::xdg::read(path);
            crate::tags::saw(path, &attrs.tags);
            Value::Attrs(Arc::new(attrs))
        }
        Kind::Tree => tree_bytes(path).map_or(Value::Nothing, Value::Bytes),
    }
}

/// The state of each changed thing directly in `dir`, by name, from `git status`. None outside
/// a repository.
fn git_states(dir: &Path) -> Option<HashMap<String, &'static str>> {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["status", "--porcelain=v1", "-z", "--untracked-files=normal", "--no-renames", "--", "."])
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let prefix = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["rev-parse", "--show-prefix"])
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default();
    let mut states = HashMap::new();
    for rec in out.stdout.split(|&b| b == 0).filter(|r| r.len() > 3) {
        let (x, y) = (rec[0], rec[1]);
        let path = String::from_utf8_lossy(&rec[3..]);
        // Paths are from the top of the repository; what is in this folder starts with its prefix.
        let Some(rest) = path.strip_prefix(prefix.as_str()) else { continue };
        let mut parts = rest.splitn(2, '/');
        let Some(name) = parts.next().filter(|n| !n.is_empty()) else { continue };
        let deeper = parts.next().is_some_and(|p| !p.is_empty());
        let state = match (x, y) {
            _ if deeper => "modified",
            (b'?', b'?') => "untracked",
            (b'U', _) | (_, b'U') | (b'A', b'A') | (b'D', b'D') => "conflict",
            (b'A', _) => "added",
            (b'D', _) | (_, b'D') => "deleted",
            (_, b'M') => "modified",
            (b'M', _) | (b'R', _) | (b'C', _) | (b'T', _) => "staged",
            _ => "modified",
        };
        // A folder is "modified" whatever is in it; a file keeps the first state it is given.
        states.entry(name.to_string()).or_insert(state);
    }
    Some(states)
}

/// Every file inside `dir` added up, not following links and staying on its drive. None for a
/// folder another drive is mounted on.
fn tree_bytes(dir: &Path) -> Option<u64> {
    use std::os::unix::fs::MetadataExt;
    let top = std::fs::symlink_metadata(dir).ok()?;
    let parent_dev = dir.parent().and_then(|p| std::fs::metadata(p).ok()).map(|m| m.dev());
    if parent_dev.is_some_and(|d| d != top.dev()) {
        return None;
    }
    let total = *crate::dir_size::add_up(&[dir.to_path_buf()], &std::sync::atomic::AtomicBool::new(false), |_| {})?.first()?;
    crate::dir_size::remember(dir, total);
    Some(total.bytes)
}

/// What `kind` is for `path` with `stamp` (`Key`), if it is known. Otherwise it is asked for,
/// to be read in the order asked once this frame is drawn (`end_frame`).
pub fn get(path: &Path, kind: Kind, stamp: u64) -> Option<Value> {
    PROBES.with(|p| {
        let mut p = p.borrow_mut();
        let p = p.get_or_insert_with(start);
        let key = (path.to_path_buf(), kind, stamp);
        if let Some(v) = p.done.get(&key) {
            return Some(v.clone());
        }
        if p.wanted_set.insert(key.clone()) {
            p.wanted.push(key);
        }
        None
    })
}

/// Puts a value in as if a worker had read it, for tests that need one known.
#[cfg(test)]
pub fn insert_known(path: &Path, kind: Kind, stamp: u64, value: Value) {
    PROBES.with(|p| {
        p.borrow_mut().get_or_insert_with(start).done.insert((path.to_path_buf(), kind, stamp), value);
    })
}

/// What `kind` is for `path`, if it is known, without asking for it.
pub fn known(path: &Path, kind: Kind, stamp: u64) -> Option<Value> {
    PROBES.with(|p| p.borrow().as_ref().and_then(|p| p.done.get(&(path.to_path_buf(), kind, stamp)).cloned()))
}

/// Bumped whenever something has been read, to fit widths to it again.
pub fn revision() -> u64 {
    PROBES.with(|p| p.borrow().as_ref().map_or(0, |p| p.revision))
}

/// A file's stamp: its modification time in nanoseconds.
pub fn stamp(t: Option<std::time::SystemTime>) -> u64 {
    t.and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos() as u64)
}

/// Takes what the workers have read. True when anything came, for a new frame.
pub fn poll() -> bool {
    PROBES.with(|p| {
        let mut p = p.borrow_mut();
        let Some(p) = p.as_mut() else { return false };
        let mut any = false;
        while let Ok((key, value)) = p.rx.try_recv() {
            p.done.insert(key, value);
            any = true;
        }
        if any {
            p.revision += 1;
        }
        // A long session in many folders: start over rather than keep everything ever read.
        if p.done.len() > 50_000 {
            p.done.clear();
        }
        any
    })
}

/// Hands the workers what this frame asked for and does not have, in the order asked; what
/// was queued before and not asked again (scrolled away, another folder) is dropped.
pub fn end_frame() {
    PROBES.with(|p| {
        let mut p = p.borrow_mut();
        let Some(p) = p.as_mut() else { return };
        let wanted = std::mem::take(&mut p.wanted);
        p.wanted_set.clear();
        for (i, q) in p.queues.iter().enumerate() {
            let (lock, cv) = &**q;
            let mut g = lock.lock().unwrap_or_else(|e| e.into_inner());
            let current = g.current.clone();
            g.jobs = wanted
                .iter()
                .filter(|k| (k.1 == Kind::Tree) == (i == 1) && Some(*k) != current.as_ref())
                .cloned()
                .collect();
            if !g.jobs.is_empty() {
                cv.notify_one();
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A still picture has no frame rate, whatever ffmpeg says of it; what moves has. The latter
    /// is made by ffmpeg, and left out where that is not installed.
    #[test]
    fn only_what_moves_has_a_frame_rate() {
        let dir = std::env::temp_dir().join(format!("vx-fps-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let png = dir.join("still.png");
        image::RgbImage::from_fn(64, 36, |x, y| image::Rgb([x as u8 * 3, y as u8 * 7, 90])).save(&png).unwrap();
        for ext in ["jxl", "avif", "webp", "png"] {
            let still = dir.join(format!("new.{ext}"));
            crate::convert::write(&png, &still, &crate::convert::Choice { ext: ext.into(), quality: 90, longest: None }).unwrap();
            assert!(matches!(read(&still, Kind::Media), Value::Media(Some((64, 36)), None, None)), "{ext}");
        }
        for (name, codec) in [("film.mkv", "ffv1"), ("moves.avif", "libaom-av1 -cpu-used 8")] {
            let args = format!("-v error -y -f lavfi -i testsrc2=s=64x36:d=0.5:r=10 -c:v {codec} {name}");
            let made = std::process::Command::new("ffmpeg").current_dir(&dir).args(args.split_whitespace()).status();
            if made.is_ok_and(|s| s.success()) {
                let Value::Media(Some((64, 36)), _, fps) = read(&dir.join(name), Kind::Media) else { panic!("{name} is not read") };
                assert_eq!(fps, Some(10.0), "{name}");
            }
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_folder_adds_up_what_is_in_it_and_below() {
        let tmp = std::env::temp_dir().join(format!("vx-tree-{}", std::process::id()));
        std::fs::create_dir_all(tmp.join("a/b")).unwrap();
        std::fs::write(tmp.join("one"), [0u8; 10]).unwrap();
        std::fs::write(tmp.join("a/two"), [0u8; 20]).unwrap();
        std::fs::write(tmp.join("a/b/three"), [0u8; 30]).unwrap();
        assert_eq!(tree_bytes(&tmp), Some(60));
        assert!(matches!(read(&tmp, Kind::Items), Value::Count(2)));
        std::fs::remove_dir_all(&tmp).unwrap();
    }

    #[test]
    fn the_work_tree_s_own_changes_are_seen() {
        // This crate is in a repository; its own folder answers, whatever its state.
        assert!(git_states(Path::new(env!("CARGO_MANIFEST_DIR"))).is_some());
        assert!(git_states(Path::new("/")).is_none());
    }
}
