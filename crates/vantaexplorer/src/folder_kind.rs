//! What a folder is, for its icon: a git repository, one that may not be opened, or one whose
//! name says it holds games or projects. The first two are asked of the disk on a thread of
//! their own, so a slow drive never holds the window up; until the answer is there, the folder
//! goes by its name alone.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::{Duration, Instant};

pub const LOCKED: &str = "folder-locked";
pub const GIT: &str = "folder-git";
pub const GAMES: &str = "folder-games";
pub const DEVELOPMENT: &str = "folder-development";

/// An answer is asked for again once it is this old and the folder is still being drawn.
const FRESH: Duration = Duration::from_secs(3);
/// So many folders are remembered; past that it starts over.
const MOST: usize = 10_000;

struct Known {
    icon: Option<&'static str>,
    at: Instant,
    asked: bool,
}

pub struct FolderKinds {
    ask: Sender<PathBuf>,
    answers: Receiver<(PathBuf, Option<&'static str>)>,
    known: HashMap<PathBuf, Known>,
}

impl FolderKinds {
    pub fn new() -> Self {
        let (ask, asked) = channel::<PathBuf>();
        let (tell, answers) = channel();
        std::thread::Builder::new()
            .name("vx-folder-kind".into())
            .spawn(move || {
                for path in asked {
                    let icon = look(&path);
                    if tell.send((path, icon)).is_err() {
                        return;
                    }
                }
            })
            .expect("spawn folder kind worker");
        Self { ask, answers, known: HashMap::new() }
    }

    /// The icon name for `path`, when it is more than a plain folder. Returns at once.
    pub fn get(&mut self, path: &Path) -> Option<&'static str> {
        if let Some(k) = self.known.get_mut(path) {
            if !k.asked && k.at.elapsed() >= FRESH {
                k.asked = self.ask.send(path.to_path_buf()).is_ok();
            }
            return k.icon;
        }
        if self.known.len() >= MOST {
            self.known.clear();
        }
        let icon = by_name(path);
        let asked = self.ask.send(path.to_path_buf()).is_ok();
        self.known.insert(path.to_path_buf(), Known { icon, at: Instant::now(), asked });
        icon
    }

    /// Takes in the answers. Returns whether any folder's icon changed.
    pub fn poll(&mut self) -> bool {
        let mut changed = false;
        while let Ok((path, icon)) = self.answers.try_recv() {
            if let Some(k) = self.known.get_mut(&path) {
                changed |= k.icon != icon;
                *k = Known { icon, at: Instant::now(), asked: false };
            }
        }
        changed
    }
}

/// Asks the disk: one that may not be read or entered, else one with a `.git` in it (a file in a
/// worktree or submodule), else by its name.
fn look(path: &Path) -> Option<&'static str> {
    use rustix::fs::{access, Access};
    if access(path, Access::READ_OK | Access::EXEC_OK) == Err(rustix::io::Errno::ACCESS) {
        return Some(LOCKED);
    }
    if path.join(".git").symlink_metadata().is_ok() {
        return Some(GIT);
    }
    by_name(path)
}

fn by_name(path: &Path) -> Option<&'static str> {
    if path == Path::new("/dev") {
        return None;
    }
    match path.file_name()?.to_str()?.to_lowercase().as_str() {
        "games" | "spil" | "steam" | "steamlibrary" | "steamapps" | "lutris" | "heroic" | "roms" => Some(GAMES),
        "projects" | "projekter" | "development" | "developer" | "dev" | "code" | "src" | "source" | "repos" | "repositories" => Some(DEVELOPMENT),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_is_known_by_its_name_and_by_what_is_in_it() {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!("vx-folder-kind-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for d in ["Games", "Projects", "plain", "repo/.git", "src/.git", "locked"] {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        assert_eq!(look(&root.join("Games")), Some(GAMES));
        assert_eq!(look(&root.join("Projects")), Some(DEVELOPMENT));
        assert_eq!(look(&root.join("plain")), None);
        assert_eq!(look(&root.join("repo")), Some(GIT));
        assert_eq!(look(&root.join("src")), Some(GIT), "what is in it goes before its name");
        assert_eq!(look(&root.join("not there")), None);
        assert_eq!(by_name(Path::new("/dev")), None, "the system's devices");
        assert_eq!(by_name(Path::new("/")), None);
        let locked = root.join("locked");
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
        // Root may open anything.
        if std::fs::read_dir(&locked).is_err() {
            assert_eq!(look(&locked), Some(LOCKED));
        }

        // Asked for while drawing: nothing at first, then the answer, once.
        let mut kinds = FolderKinds::new();
        assert_eq!(kinds.get(&root.join("repo")), None);
        let start = Instant::now();
        while !kinds.poll() {
            assert!(start.elapsed() < Duration::from_secs(5), "no answer");
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(kinds.get(&root.join("repo")), Some(GIT));
        assert!(!kinds.poll());

        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::remove_dir_all(&root).unwrap();
    }
}
