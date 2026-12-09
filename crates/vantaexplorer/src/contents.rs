//! Searching inside files: every text file under a folder that holds what is typed, with the
//! first line that does. The words of the query are looked for as one phrase, without regard to
//! case; its conditions (`ext:`, `size:`, `mod:`, see `filter::Query`) pick which files are read
//! at all.
//!
//! No index: the folder is walked and the files read as the search runs, on several threads,
//! results coming in as they are found. To stay quick and harmless it keeps to the folder's own
//! filesystem (a cloud drive mounted inside is not downloaded to be searched), leaves out hidden
//! folders below the one searched and folders that are only build output or caches, and reads
//! no file that is big or binary.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};

use crate::model::{Entry, LoadMsg, Meta};

/// Files bigger than this are not read: logs and dumps, not what one searches for words in.
const MAX_FILE: u64 = 8 << 20;
/// How much of a file is looked at to tell text from binary.
const SNIFF: usize = 8192;
/// The longest a found line is shown.
const LINE_CHARS: usize = 200;
/// How many found files go to the list at a time.
const BATCH: usize = 64;

/// Folders never searched: build output, dependencies and caches, which are big and never what
/// is meant.
const SKIP: &[&str] = &["node_modules", "target", "__pycache__", "venv", "build", "dist"];

pub fn search(root: &Path, typed: &str, generation: u64, tx: &Sender<LoadMsg>) {
    let query = crate::filter::Query::parse(typed);
    let needle = query.text.clone();
    if needle.is_empty() {
        return;
    }
    let Some(dev) = dev_of(root) else { return };
    let files = Arc::new(Mutex::new(Vec::<PathBuf>::new()));
    let walked = Arc::new(AtomicBool::new(false));
    let stop = Arc::new(AtomicBool::new(false));
    let workers = std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(2, 8);

    std::thread::scope(|s| {
        for _ in 0..workers {
            let (files, walked, stop, tx, needle, query) = (files.clone(), walked.clone(), stop.clone(), tx.clone(), needle.clone(), &query);
            s.spawn(move || {
                let mut found = Vec::new();
                loop {
                    if stop.load(Ordering::Relaxed) {
                        return;
                    }
                    let next = files.lock().unwrap_or_else(|e| e.into_inner()).pop();
                    let Some(path) = next else {
                        if walked.load(Ordering::Acquire) && files.lock().unwrap_or_else(|e| e.into_inner()).is_empty() {
                            break;
                        }
                        std::thread::sleep(std::time::Duration::from_millis(5));
                        continue;
                    };
                    if let Some(entry) = look_in(root, &path, &needle, query) {
                        found.push(entry);
                        if found.len() >= BATCH && tx.send(LoadMsg::Chunk(generation, std::mem::take(&mut found))).is_err() {
                            // The tab moved on: nobody waits for the rest.
                            stop.store(true, Ordering::Relaxed);
                            return;
                        }
                    }
                }
                if !found.is_empty() {
                    let _ = tx.send(LoadMsg::Chunk(generation, found));
                }
            });
        }
        walk(root, dev, &files, &stop);
        walked.store(true, Ordering::Release);
    });
}

fn dev_of(p: &Path) -> Option<u64> {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(p).ok().map(|m| m.dev())
}

/// Puts every file under `root` worth reading in `files` for the workers.
fn walk(root: &Path, dev: u64, files: &Mutex<Vec<PathBuf>>, stop: &AtomicBool) {
    use std::os::unix::fs::MetadataExt;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        if stop.load(Ordering::Relaxed) {
            return;
        }
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        let mut here = Vec::new();
        for de in rd.flatten() {
            let Ok(ft) = de.file_type() else { continue };
            if ft.is_symlink() {
                continue;
            }
            let name = de.file_name();
            let name = name.to_string_lossy();
            if ft.is_dir() {
                let same_fs = de.metadata().is_ok_and(|m| m.dev() == dev);
                if same_fs && !name.starts_with('.') && !SKIP.contains(&name.as_ref()) {
                    stack.push(de.path());
                }
            } else if ft.is_file() {
                here.push(de.path());
            }
        }
        files.lock().unwrap_or_else(|e| e.into_inner()).extend(here);
    }
}

/// The entry for `path` when it is a text file meeting the conditions that holds `needle`.
fn look_in(root: &Path, path: &Path, needle: &str, query: &crate::filter::Query) -> Option<Entry> {
    let meta = std::fs::metadata(path).ok()?;
    if meta.len() > MAX_FILE || meta.len() == 0 {
        return None;
    }
    let entry = entry_for(root, path, &meta);
    if !query.passes(&entry) {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    let hit = find(&bytes, needle)?;
    Some(Entry { meta: Meta { hit: Some(hit), ..entry.meta }, ..entry })
}

fn entry_for(root: &Path, path: &Path, meta: &std::fs::Metadata) -> Entry {
    let file_name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    Entry {
        name: path.strip_prefix(root).unwrap_or(path).to_string_lossy().into_owned(),
        path: path.to_path_buf(),
        is_dir: false,
        is_symlink: false,
        size: meta.len(),
        modified: meta.modified().ok(),
        hidden: file_name.starts_with('.'),
        meta: Meta::read(path, Some(meta), false, false),
    }
}

/// Where `needle` (lowercase) first is in `bytes`, as its line number (from 1) and that line,
/// trimmed and cut short; None for binary content or no match.
pub fn find(bytes: &[u8], needle: &str) -> Option<(u32, String)> {
    if bytes[..bytes.len().min(SNIFF)].contains(&0) {
        return None;
    }
    let text = String::from_utf8_lossy(bytes);
    // Lowercased line by line, so the line found is the one the match is in even where
    // lowercasing changes a text's length.
    for (i, line) in text.lines().enumerate() {
        if line.to_lowercase().contains(needle) {
            let shown: String = line.trim().chars().take(LINE_CHARS).collect();
            return Some((i as u32 + 1, shown));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fresh(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("vx-contents-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn the_first_line_holding_it_is_found() {
        assert_eq!(find(b"one\n  Two Faktura here  \nfaktura again", "faktura"), Some((2, "Two Faktura here".into())));
        assert_eq!(find(b"nothing", "faktura"), None);
        assert_eq!(find(b"\x00\x01faktura", "faktura"), None, "binary is not searched");
        assert_eq!(find("Ærø kommune".as_bytes(), "ærø"), Some((1, "Ærø kommune".into())));
    }

    #[test]
    fn a_folder_is_searched_through_but_not_its_caches() {
        let d = fresh("walk");
        std::fs::create_dir_all(d.join("notes/deeper")).unwrap();
        std::fs::create_dir_all(d.join("node_modules")).unwrap();
        std::fs::create_dir_all(d.join(".cache")).unwrap();
        std::fs::write(d.join("notes/deeper/a.md"), "# Plan\nbuy the tent\n").unwrap();
        std::fs::write(d.join("notes/b.txt"), "nothing here").unwrap();
        std::fs::write(d.join("node_modules/c.js"), "tent").unwrap();
        std::fs::write(d.join(".cache/d"), "tent").unwrap();
        std::fs::write(d.join("e.pdf.txt"), "Tent in the title").unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        search(&d, "tent", 7, &tx);
        drop(tx);
        let mut found: Vec<(String, u32)> = rx
            .iter()
            .flat_map(|m| match m {
                LoadMsg::Chunk(7, entries) => entries,
                _ => Vec::new(),
            })
            .map(|e| (e.name, e.meta.hit.unwrap().0))
            .collect();
        found.sort();
        assert_eq!(found, [("e.pdf.txt".to_string(), 1), ("notes/deeper/a.md".to_string(), 2)]);

        // The conditions pick which files are read.
        let (tx, rx) = std::sync::mpsc::channel();
        search(&d, "tent ext:md", 8, &tx);
        drop(tx);
        let names: Vec<String> = rx.iter().flat_map(|m| if let LoadMsg::Chunk(_, e) = m { e } else { Vec::new() }).map(|e| e.name).collect();
        assert_eq!(names, ["notes/deeper/a.md"]);
        std::fs::remove_dir_all(&d).unwrap();
    }
}
