//! The trash emptying itself (`trashMaxAge`): what has been in it longer than so many days is
//! deleted for good, in every trash folder there is. Off (0) unless it is set.
//!
//! One thread, started the first time the setting is on: it looks when the window opens and
//! then every hour. A setting changed while the window is open waits a while before it counts,
//! so stepping through the choices in Settings deletes nothing on the way.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Once;
use std::time::{Duration, Instant};

use chrono::NaiveDateTime;

/// How often the trash is looked through.
const EVERY: Duration = Duration::from_secs(60 * 60);
/// How long a changed setting is left alone before it counts.
const SETTLE: Duration = Duration::from_secs(5 * 60);
/// How often the thread looks at the setting.
const TICK: Duration = Duration::from_secs(10);

static DAYS: AtomicU32 = AtomicU32::new(0);
static START: Once = Once::new();

/// The setting as it is now, in days; 0: off. Called every frame, by the file manager only.
pub fn set(days: u32) {
    DAYS.store(days, Ordering::Relaxed);
    if days > 0 {
        START.call_once(|| {
            let _ = std::thread::Builder::new().name("trash-age".into()).spawn(run);
        });
    }
}

fn run() {
    let mut days = DAYS.load(Ordering::Relaxed);
    // What the window opened with counts at once.
    let mut due = Instant::now();
    loop {
        let now = DAYS.load(Ordering::Relaxed);
        if now != days {
            days = now;
            due = Instant::now() + SETTLE;
        } else if days > 0 && Instant::now() >= due {
            for (path, when) in purge(&crate::fileops::trash_folders(), days, chrono::Local::now().naive_local()) {
                log::info!("trash: deleted {}, there since {when}", path.display());
            }
            due = Instant::now() + EVERY;
        }
        std::thread::sleep(TICK);
    }
}

/// Deletes what has been in `folders` for `days` days or more at `now` (local time, as the
/// trash writes it). Returns what went, and when it had been trashed. An item whose date cannot
/// be read stays, and so does the record of one that could not be deleted.
fn purge(folders: &[PathBuf], days: u32, now: NaiveDateTime) -> Vec<(PathBuf, NaiveDateTime)> {
    let mut gone = Vec::new();
    if days == 0 {
        return gone;
    }
    for root in folders {
        let Ok(rd) = std::fs::read_dir(root.join("info")) else { continue };
        for info in rd.flatten().map(|e| e.path()) {
            let Some(when) = trashed_at(&info) else { continue };
            if now.signed_duration_since(when) < chrono::Duration::days(days.into()) {
                continue;
            }
            let Some(name) = info.file_stem() else { continue };
            let file = root.join("files").join(name);
            match crate::fileops::remove_any(&file) {
                Ok(()) => {
                    let _ = std::fs::remove_file(&info);
                    gone.push((file, when));
                }
                Err(e) if file.symlink_metadata().is_ok() => log::warn!("trash: {} stays: {e}", file.display()),
                // Only its record was left, or another window was first.
                Err(_) => {
                    let _ = std::fs::remove_file(&info);
                }
            }
        }
    }
    gone
}

/// When the item with this `.trashinfo` was trashed, from what is written in it.
fn trashed_at(info: &Path) -> Option<NaiveDateTime> {
    if info.extension()? != "trashinfo" {
        return None;
    }
    let text = std::fs::read_to_string(info).ok()?;
    let date = text.lines().find_map(|l| l.strip_prefix("DeletionDate="))?.trim();
    // Seconds only by the specification; some programs write fractions after them.
    NaiveDateTime::parse_from_str(date.get(..19)?, "%Y-%m-%dT%H:%M:%S").ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_is_old_enough_goes() {
        let root = std::env::temp_dir().join(format!("vx-trash-age-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("files/old folder/in")).unwrap();
        std::fs::create_dir_all(root.join("info")).unwrap();
        let outside = root.join("outside.txt");
        std::fs::write(&outside, "kept").unwrap();
        std::fs::write(root.join("files/old folder/in/a"), "a").unwrap();
        std::os::unix::fs::symlink(&outside, root.join("files/link")).unwrap();
        for f in ["new.txt", "edge.txt", "undated.txt", "ahead.txt", "unknown.txt"] {
            std::fs::write(root.join("files").join(f), f).unwrap();
        }
        let info = |name: &str, date: &str| std::fs::write(root.join(format!("info/{name}.trashinfo")), format!("[Trash Info]\nPath=/x/{name}\n{date}\n")).unwrap();
        info("old folder", "DeletionDate=2026-11-01T10:00:00");
        info("link", "DeletionDate=2026-11-01T10:00:00.123");
        info("new.txt", "DeletionDate=2026-12-20T10:00:00");
        info("edge.txt", "DeletionDate=2026-11-27T12:00:01");
        info("undated.txt", "DeletionDate=yesterday");
        info("ahead.txt", "DeletionDate=2030-01-01T10:00:00");
        info("ghost", "DeletionDate=2026-11-01T10:00:00");
        let now = NaiveDateTime::parse_from_str("2026-12-27T12:00:00", "%Y-%m-%dT%H:%M:%S").unwrap();
        let folders = [root.clone(), root.join("no such trash")];

        assert!(purge(&folders, 0, now).is_empty(), "off deletes nothing");
        let mut gone: Vec<_> = purge(&folders, 30, now).into_iter().map(|(p, _)| p.file_name().unwrap().to_owned()).collect();
        gone.sort();
        assert_eq!(gone, ["link", "old folder"]);
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), "kept", "a link goes, not what it points at");
        for f in ["new.txt", "edge.txt", "undated.txt", "ahead.txt", "unknown.txt"] {
            assert!(root.join("files").join(f).exists(), "{f} stays");
        }
        assert!(!root.join("info/old folder.trashinfo").exists());
        assert!(!root.join("info/ghost.trashinfo").exists());
        assert!(root.join("info/new.txt.trashinfo").exists());
        assert!(purge(&folders, 30, now).is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }
}
