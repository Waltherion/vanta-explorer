//! What is in a folder, for the preview panel when a folder is marked: how many folders and
//! files, the first names, and the first pictures for a mosaic. Read on a thread of its own, so
//! a folder of a hundred thousand files does not hold up a frame, and kept per thread for the
//! one folder the preview shows, so nothing has to be passed down to it.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::SystemTime;

/// Names listed under the counts.
pub const NAMES: usize = 15;
/// Pictures in the mosaic.
pub const PICTURES: usize = 9;

/// One of the first entries of a folder.
pub struct Item {
    pub name: String,
    pub path: PathBuf,
    pub is_dir: bool,
}

/// What a folder holds.
#[derive(Default)]
pub struct Peek {
    pub folders: usize,
    pub files: usize,
    /// The first `NAMES`, folders first, by name as the list sorts them.
    pub first: Vec<Item>,
    /// The first `PICTURES` files with thumbnails, in the same order, with their dates for the
    /// thumbnail cache's key.
    pub pictures: Vec<(PathBuf, Option<SystemTime>)>,
    /// The folder could not be read.
    pub failed: bool,
}

/// The folder asked for, and whether hidden entries count, and its date: a change to any of
/// them is a new read.
type Key = (PathBuf, bool, Option<SystemTime>);

struct Reading {
    key: Key,
    rx: Option<Receiver<Peek>>,
    cancel: Arc<AtomicBool>,
    done: Option<Arc<Peek>>,
}

thread_local! {
    static CURRENT: RefCell<Option<Reading>> = const { RefCell::new(None) };
}

/// What `dir` holds, or None while it is being read. `stamp` is the folder's modification
/// time, so a folder that changes is read again. A read for another folder stops the one in
/// flight.
pub fn get(ctx: &egui::Context, dir: &Path, show_hidden: bool, stamp: Option<SystemTime>) -> Option<Arc<Peek>> {
    let key: Key = (dir.to_path_buf(), show_hidden, stamp);
    CURRENT.with(|c| {
        let mut c = c.borrow_mut();
        if c.as_ref().is_none_or(|r| r.key != key) {
            if let Some(old) = c.take() {
                old.cancel.store(true, Ordering::Relaxed);
            }
            let (tx, rx) = channel();
            let cancel = Arc::new(AtomicBool::new(false));
            let (dir, stop, ctx) = (dir.to_path_buf(), Arc::clone(&cancel), ctx.clone());
            let started = std::thread::Builder::new().name("vx-peek".into()).spawn(move || {
                let peek = read(&dir, show_hidden, &stop);
                if !stop.load(Ordering::Relaxed) && tx.send(peek).is_ok() {
                    ctx.request_repaint();
                }
            });
            if let Err(e) = started {
                log::warn!("could not start reading the folder for the preview: {e}");
            }
            *c = Some(Reading { key, rx: Some(rx), cancel, done: None });
        }
        let r = c.as_mut()?;
        if let Some(peek) = r.rx.as_ref().and_then(|rx| rx.try_recv().ok()) {
            r.done = Some(Arc::new(peek));
            r.rx = None;
        }
        r.done.clone()
    })
}

/// Reads `dir` through, counting as it goes; only the names are kept, to sort them and take
/// the first.
fn read(dir: &Path, show_hidden: bool, stop: &AtomicBool) -> Peek {
    let Ok(rd) = std::fs::read_dir(dir) else { return Peek { failed: true, ..Default::default() } };
    let mut all: Vec<Item> = Vec::new();
    for e in rd.flatten() {
        if stop.load(Ordering::Relaxed) {
            return Peek::default();
        }
        let name = e.file_name().to_string_lossy().into_owned();
        if !show_hidden && name.starts_with('.') {
            continue;
        }
        let path = e.path();
        // A link counts as what it points to, as the list shows it.
        let is_dir = e.file_type().is_ok_and(|t| t.is_dir() || (t.is_symlink() && path.is_dir()));
        all.push(Item { name, path, is_dir });
    }
    all.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| crate::model::natural_cmp(&a.name, &b.name)));
    let folders = all.iter().filter(|i| i.is_dir).count();
    let pictures = all
        .iter()
        .filter(|i| !i.is_dir && crate::thumbs::thumbable(&i.path))
        .take(PICTURES)
        .map(|i| (i.path.clone(), std::fs::metadata(&i.path).and_then(|m| m.modified()).ok()))
        .collect();
    let files = all.len() - folders;
    all.truncate(NAMES);
    Peek { folders, files, first: all, pictures, failed: false }
}

/// "3 folders, 1 file", leaving out what there is none of.
pub fn counts(folders: usize, files: usize) -> String {
    let plural = |n: usize, w: &str| format!("{n} {w}{}", if n == 1 { "" } else { "s" });
    match (folders, files) {
        (0, 0) => "Empty".into(),
        (0, f) => plural(f, "file"),
        (d, 0) => plural(d, "folder"),
        (d, f) => format!("{}, {}", plural(d, "folder"), plural(f, "file")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_is_counted_and_its_first_names_kept_in_order() {
        let d = std::env::temp_dir().join(format!("vantaexplorer-peek-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("b-folder")).unwrap();
        std::fs::create_dir_all(d.join(".hidden-folder")).unwrap();
        for n in ["file10.txt", "file2.txt", "photo.png", ".dot"] {
            std::fs::write(d.join(n), b"").unwrap();
        }
        let p = read(&d, false, &AtomicBool::new(false));
        assert_eq!((p.folders, p.files), (1, 3));
        let names: Vec<&str> = p.first.iter().map(|i| i.name.as_str()).collect();
        assert_eq!(names, ["b-folder", "file2.txt", "file10.txt", "photo.png"]);
        assert_eq!(p.pictures.len(), 1);
        let all = read(&d, true, &AtomicBool::new(false));
        assert_eq!((all.folders, all.files), (2, 4));
        assert!(read(&d.join("not-there"), false, &AtomicBool::new(false)).failed);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn counts_read_as_people_say_them() {
        assert_eq!(counts(0, 0), "Empty");
        assert_eq!(counts(1, 0), "1 folder");
        assert_eq!(counts(3, 1), "3 folders, 1 file");
    }
}
