//! Who keeps a drive from being unmounted: "target is busy" says only that something does.
//!
//! The answer is in /proc, the same place fuser and lsof look, read directly rather than by
//! running either (they may not be installed, and their output is not meant to be parsed). A
//! process holds a mount when its working folder, its root, its program, an open file or a
//! mapped file (a library, a memory-mapped video) is under the mountpoint. Processes of other
//! users cannot be read and are skipped; what is left is what the user can do something about.
//!
//! `scan` takes the root of the tree to read as an argument, so the tests give it a fake /proc
//! made of plain folders and symbolic links in a temporary folder.

use std::path::{Path, PathBuf};

/// A process holding the mount.
#[derive(Clone, Debug, PartialEq)]
pub struct Holder {
    pub pid: u32,
    /// Its name as the kernel keeps it (`comm`, 15 characters at most).
    pub name: String,
    /// Its working folder, when that is what holds the mount: a shell sitting in it. Said in the
    /// message, since it is the one thing the user has to go and change by hand.
    pub inside: Option<PathBuf>,
}

/// Every process under `proc_root` holding something under `mountpoint`, by process number.
pub fn scan(proc_root: &Path, mountpoint: &Path) -> Vec<Holder> {
    let Ok(dir) = std::fs::read_dir(proc_root) else { return Vec::new() };
    let mut out: Vec<Holder> = dir
        .flatten()
        .filter_map(|e| e.file_name().to_str()?.parse::<u32>().ok())
        .filter_map(|pid| holder(&proc_root.join(pid.to_string()), pid, mountpoint))
        .collect();
    out.sort_by_key(|h| h.pid);
    out
}

fn holder(dir: &Path, pid: u32, mountpoint: &Path) -> Option<Holder> {
    let under = |p: &Path| p.starts_with(mountpoint);
    let link = |name: &str| std::fs::read_link(dir.join(name)).ok().map(strip_deleted);
    let cwd = link("cwd").filter(|p| under(p));
    let held = cwd.is_some()
        || link("root").is_some_and(|p| under(&p) && p != Path::new("/"))
        || link("exe").is_some_and(|p| under(&p))
        || std::fs::read_dir(dir.join("fd"))
            .map(|fds| fds.flatten().any(|fd| std::fs::read_link(fd.path()).is_ok_and(|p| under(&strip_deleted(p)))))
            .unwrap_or(false)
        || maps_hold(&dir.join("maps"), mountpoint);
    if !held {
        return None;
    }
    let name = std::fs::read_to_string(dir.join("comm")).map(|c| c.trim_end().to_string()).unwrap_or_else(|_| format!("process {pid}"));
    Some(Holder { pid, name, inside: cwd })
}

/// A path the kernel shows for a file deleted while open ends in " (deleted)".
fn strip_deleted(p: PathBuf) -> PathBuf {
    match p.to_str().and_then(|s| s.strip_suffix(" (deleted)")) {
        Some(s) => PathBuf::from(s),
        None => p,
    }
}

/// Whether a mapping in `/proc/<pid>/maps` is a file under the mountpoint. The path is the sixth
/// field and runs to the end of the line, spaces and all.
fn maps_hold(maps: &Path, mountpoint: &Path) -> bool {
    let Ok(text) = std::fs::read_to_string(maps) else { return false };
    text.lines().any(|line| {
        let path = line.splitn(6, ' ').nth(5).map(str::trim_start).unwrap_or("");
        path.starts_with('/') && strip_deleted(PathBuf::from(path)).starts_with(mountpoint)
    })
}

/// "Held by fish (in /run/media/w/Stick/Fotos), mpv": one name per program (a shell open in two
/// places is named with both), at most four, and how many more after.
pub fn describe(holders: &[Holder]) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    for h in holders {
        let part = match &h.inside {
            Some(dir) => format!("{} (in {})", h.name, dir.display()),
            None => h.name.clone(),
        };
        // The same program again without a folder adds nothing; with one it says where else.
        if parts.contains(&part) || (h.inside.is_none() && parts.iter().any(|p| p == &h.name || p.starts_with(&format!("{} (in ", h.name)))) {
            continue;
        }
        parts.push(part);
    }
    if parts.is_empty() {
        return None;
    }
    let more = parts.len().saturating_sub(4);
    parts.truncate(4);
    let mut s = format!("Held by {}", parts.join(", "));
    if more > 0 {
        s.push_str(&format!(" and {more} more"));
    }
    Some(s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    /// A fake /proc: each process a folder with comm, the links it has, its fds and maps.
    struct Fake(PathBuf);

    impl Fake {
        fn new(name: &str) -> Self {
            let root = std::env::temp_dir().join(format!("vx-holders-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(&root).unwrap();
            Fake(root)
        }

        fn process(&self, pid: u32, comm: &str, cwd: &str, fds: &[&str], maps: &[&str]) -> PathBuf {
            let dir = self.0.join(pid.to_string());
            std::fs::create_dir_all(dir.join("fd")).unwrap();
            std::fs::write(dir.join("comm"), format!("{comm}\n")).unwrap();
            symlink(cwd, dir.join("cwd")).unwrap();
            symlink("/", dir.join("root")).unwrap();
            symlink("/usr/bin/true", dir.join("exe")).unwrap();
            for (i, f) in fds.iter().enumerate() {
                symlink(f, dir.join("fd").join(i.to_string())).unwrap();
            }
            let maps: String = maps.iter().map(|m| format!("7f0000000000-7f0000001000 r--p 00000000 103:05 1234                      {m}\n")).collect();
            std::fs::write(dir.join("maps"), maps).unwrap();
            dir
        }
    }

    impl Drop for Fake {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn finds_who_holds_the_mount_and_how() {
        let fake = Fake::new("scan");
        let stick = Path::new("/run/media/w/Stick");
        fake.process(100, "fish", "/run/media/w/Stick/Fotos", &["/dev/pts/1"], &[]);
        fake.process(200, "mpv", "/home/w", &["/dev/null", "/run/media/w/Stick/film.mkv"], &[]);
        fake.process(300, "bash", "/home/w", &[], &[]);
        // A video deleted while it plays is still held, and so is a mapped file with a space.
        fake.process(400, "vlc", "/home/w", &["/run/media/w/Stick/old.mkv (deleted)"], &[]);
        fake.process(500, "viewer", "/", &[], &["/run/media/w/Stick/Pictures/big one.exr"]);
        // A folder of the same name beside it is not under it.
        fake.process(600, "less", "/run/media/w/Stick2", &["/run/media/w/Stick2/notes"], &[]);
        // A process gone half way (no comm) is still named, by its number.
        let gone = fake.process(700, "x", "/run/media/w/Stick", &[], &[]);
        std::fs::remove_file(gone.join("comm")).unwrap();
        // Not a process at all.
        std::fs::create_dir_all(fake.0.join("sys")).unwrap();

        let found = scan(&fake.0, stick);
        let pids: Vec<u32> = found.iter().map(|h| h.pid).collect();
        assert_eq!(pids, [100, 200, 400, 500, 700]);
        assert_eq!(found[0].inside.as_deref(), Some(Path::new("/run/media/w/Stick/Fotos")));
        assert_eq!(found[1].inside, None);
        assert_eq!(found[4].name, "process 700");
        assert_eq!(
            describe(&found).unwrap(),
            "Held by fish (in /run/media/w/Stick/Fotos), mpv, vlc, viewer and 1 more"
        );
    }

    #[test]
    fn a_process_that_cannot_be_read_is_skipped() {
        let fake = Fake::new("unreadable");
        // Another user's process: its links cannot be read, which here is their not being there.
        std::fs::create_dir_all(fake.0.join("42")).unwrap();
        std::fs::write(fake.0.join("42/comm"), "sshd\n").unwrap();
        assert!(scan(&fake.0, Path::new("/run/media/w/Stick")).is_empty());
        assert!(scan(&fake.0.join("missing"), Path::new("/x")).is_empty());
    }

    #[test]
    fn the_message_names_each_program_once() {
        let h = |pid, name: &str, inside: Option<&str>| Holder { pid, name: name.into(), inside: inside.map(PathBuf::from) };
        let list = [h(1, "fish", Some("/m/a")), h(2, "fish", Some("/m/b")), h(3, "fish", None), h(4, "mpv", None), h(5, "mpv", None)];
        assert_eq!(describe(&list).unwrap(), "Held by fish (in /m/a), fish (in /m/b), mpv");
        assert_eq!(describe(&[]), None);
    }

    #[test]
    fn this_process_holds_its_own_working_folder() {
        let here = std::env::current_dir().unwrap();
        let found = scan(Path::new("/proc"), &here);
        assert!(found.iter().any(|h| h.pid == std::process::id()));
    }
}
