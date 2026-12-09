//! An app's log: `~/.local/state/vanta/<app>.log`, every line with the time it was written.
//!
//! The apps write what they do to their standard error. Started from the compositor's config,
//! that goes wherever the compositor's own output goes, which is nowhere a person looks. So the
//! standard error is turned into a pipe at start, and a thread writes each line that comes
//! through it to the file, with the time in front, and on to the standard error the app was
//! started with, so a terminal or the journal still sees it as before.
//!
//! The file is kept small: past `LIMIT` it becomes `<app>.log.1`, replacing the one before, and a
//! new one is begun. A panic is written to the file straight from the panic hook, since the
//! process may be gone before the thread has read it.
//!
//! A program the app starts and lets go of should get [`for_child`] as its standard error, not
//! the pipe: the pipe lives only as long as the app, and a program that outlives it would find
//! nobody reading at the other end. Its next warning then fails with a broken pipe, which some
//! programs take badly (an Electron app shows an error dialog).

use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::os::fd::{FromRawFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

/// How big the log may grow before it is set aside and begun again.
const LIMIT: u64 = 1024 * 1024;

/// The app's name, once the log is started.
static APP: OnceLock<&'static str> = OnceLock::new();

/// The standard error the app was started with, for the panic hook: the one at 2 is the pipe.
static ORIGINAL: Mutex<Option<File>> = Mutex::new(None);

/// Where `app`'s log is.
pub fn path(app: &str) -> PathBuf {
    crate::paths::state_home().join("vanta").join(format!("{app}.log"))
}

/// The time now, local, to the millisecond.
fn stamp() -> String {
    let mut tv = libc::timeval { tv_sec: 0, tv_usec: 0 };
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe {
        libc::gettimeofday(&mut tv, std::ptr::null_mut());
        libc::localtime_r(&tv.tv_sec, &mut tm);
    }
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03}",
        tm.tm_year + 1900,
        tm.tm_mon + 1,
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min,
        tm.tm_sec,
        tv.tv_usec / 1000
    )
}

fn open(path: &Path) -> Option<File> {
    OpenOptions::new().create(true).append(true).open(path).ok()
}

/// Sets the old log aside when it has grown past the limit, so the new one starts empty.
fn rotate_if_big(path: &Path) {
    if std::fs::metadata(path).is_ok_and(|m| m.len() > LIMIT) {
        let _ = std::fs::rename(path, path.with_extension("log.1"));
    }
}

/// A standard error for a program the app starts and lets go of: the log file itself, opened for
/// appending, not the pipe. `None` when the log was never started, so the child gets whatever
/// the app has.
pub fn for_child() -> Option<File> {
    let app = APP.get()?;
    open(&path(app))
}

/// Starts the log for `app`. Nothing changes if the folder cannot be made or the pipe cannot be
/// had: the app then writes to its standard error alone, as it always did.
pub fn start(app: &'static str, version: &str) {
    if APP.get().is_some() {
        return;
    }
    let path = path(app);
    if let Some(dir) = path.parent() {
        if std::fs::create_dir_all(dir).is_err() {
            return;
        }
    }
    rotate_if_big(&path);
    let Some(mut file) = open(&path) else { return };
    let mut fds = [0; 2];
    // Close-on-exec on the read end only; the write end is fd 2 below and follows the usual rules.
    if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
        return;
    }
    let (read, write) = (fds[0], fds[1]);
    let saved = unsafe { libc::fcntl(2, libc::F_DUPFD_CLOEXEC, 3) };
    if saved < 0 || unsafe { libc::dup2(write, 2) } < 0 {
        unsafe {
            libc::close(read);
            libc::close(write);
            if saved >= 0 {
                libc::close(saved);
            }
        }
        return;
    }
    unsafe { libc::close(write) };
    let _ = APP.set(app);
    let original = unsafe { File::from(OwnedFd::from_raw_fd(saved)) };
    *ORIGINAL.lock().unwrap_or_else(|e| e.into_inner()) = original.try_clone().ok();
    let pipe = unsafe { File::from(OwnedFd::from_raw_fd(read)) };
    let _ = writeln!(file, "{} -- {app} {version} started", stamp());
    std::thread::Builder::new()
        .name("log".into())
        .spawn(move || {
            let mut original = original;
            let mut written = file.metadata().map_or(0, |m| m.len());
            // Never stops reading while the app runs, whatever becomes of the file: a pipe nobody
            // reads fills up, and the next line written to it would hold the app still.
            let mut file = Some(file);
            for line in BufReader::new(pipe).lines() {
                let Ok(line) = line else { continue };
                let _ = writeln!(original, "{line}");
                let entry = format!("{} {line}\n", stamp());
                written += entry.len() as u64;
                if written > LIMIT {
                    drop(file.take());
                    rotate_if_big(&path);
                    file = open(&path);
                    written = entry.len() as u64;
                }
                if let Some(f) = file.as_mut() {
                    let _ = f.write_all(entry.as_bytes());
                }
            }
        })
        .ok();
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let at = info.location().map_or(String::new(), |l| format!(" at {}:{}", l.file(), l.line()));
        let what = info
            .payload()
            .downcast_ref::<&str>()
            .map(|s| s.to_string())
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_default();
        let thread = std::thread::current().name().unwrap_or("unnamed").to_string();
        if let Some(mut f) = open(&self::path(app)) {
            let _ = writeln!(f, "{} {app}: panic in thread {thread}{at}: {what}", stamp());
        }
        // The usual message too, where the standard error was before the log took it.
        if let Some(o) = ORIGINAL.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            let _ = writeln!(o, "{app}: panic in thread {thread}{at}: {what}");
        } else {
            default(info);
        }
    }));
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_stamp_reads_as_a_date_and_a_time() {
        let s = super::stamp();
        assert_eq!(s.len(), "2026-12-04 15:04:05.123".len(), "{s}");
        assert_eq!(&s[4..5], "-");
        assert_eq!(&s[10..11], " ");
        assert_eq!(&s[19..20], ".");
    }
}
