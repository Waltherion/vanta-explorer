//! What Vanta Viewer and Vanta Paper do with a file: a picture opened in the viewer, a picture or
//! video put up as the wallpaper, and the mark on the file that is the wallpaper now.
//!
//! Each is offered only where that app is installed. Vanta Paper is spoken to over its socket
//! (`vanta_config::ctl`), and what it shows is read from the state it keeps for other programs:
//! `$XDG_STATE_HOME/vantapaper/wallpapers/<screen>.source`, the path of the file on each screen.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// How often what Vanta Paper wrote is read again, while the window is drawn.
const CHECK: Duration = Duration::from_secs(2);

/// A Vanta program: beside this one, or in PATH.
fn program(name: &str) -> Option<PathBuf> {
    let beside = std::env::current_exe().ok().and_then(|e| Some(e.parent()?.join(name)));
    let path = std::env::var_os("PATH").unwrap_or_default();
    beside.into_iter().chain(std::env::split_paths(&path).map(|d| d.join(name))).find(|p| p.is_file())
}

fn viewer() -> Option<&'static Path> {
    static FOUND: OnceLock<Option<PathBuf>> = OnceLock::new();
    FOUND.get_or_init(|| program("vantaviewer")).as_deref()
}

fn paper() -> bool {
    static FOUND: OnceLock<bool> = OnceLock::new();
    *FOUND.get_or_init(|| program("vantapaper").is_some())
}

/// A picture Vanta Viewer opens. It plays no videos.
fn picture(path: &Path) -> bool {
    let odd = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("dds") || e.eq_ignore_ascii_case("ff"));
    vanta_hdr::decode::is_supported(path) && !vanta_hdr::decode::is_video(path) && !odd
}

/// Whether "Open in Vanta Viewer" is offered on these.
pub fn viewable<'a>(paths: impl IntoIterator<Item = &'a Path>) -> bool {
    let mut any = false;
    viewer().is_some() && paths.into_iter().all(|p| { any = true; picture(p) }) && any
}

/// Whether "Set as wallpaper" is offered on this.
pub fn can_be_wallpaper(path: &Path) -> bool {
    paper() && vanta_config::theme::is_wallpaper(path)
}

/// Opens these in Vanta Viewer: one with its folder to leaf through, several as a set.
pub fn view(paths: &[PathBuf]) -> Result<(), String> {
    let program = viewer().ok_or("Vanta Viewer is not installed")?;
    let mut child = std::process::Command::new(program).args(paths).stdin(std::process::Stdio::null()).spawn().map_err(|e| format!("Vanta Viewer: {e}"))?;
    std::thread::spawn(move || child.wait());
    Ok(())
}

/// Puts `path` up on every screen, on a thread; what came of it is said as an action's end is.
pub fn put_up(path: PathBuf, wake: impl Fn() + Send + 'static) {
    let _ = std::thread::Builder::new().name("vx-paper".into()).spawn(move || {
        let said = match path.to_str().filter(|p| !p.contains('\n')) {
            None => "The file's name cannot be sent to Vanta Paper".to_string(),
            Some(p) => match vanta_config::ctl::send("vantapaper", &format!("show {p}")) {
                Ok(r) if r == "ok" => "Set as wallpaper".into(),
                Ok(r) => format!("Vanta Paper: {r}"),
                Err(_) => "Vanta Paper is not running".into(),
            },
        };
        crate::actions::say(said);
        wake();
        // It writes what is up once the picture is; the mark follows then.
        std::thread::sleep(CHECK);
        wake();
    });
}

struct Up {
    /// What is on the screens, links followed.
    files: Vec<PathBuf>,
    read: Option<Instant>,
}

static UP: Mutex<Up> = Mutex::new(Up { files: Vec::new(), read: None });

/// Reads what is up again when it is time to. `screens`: the names of those connected; the file
/// of a screen unplugged long ago stays behind.
pub fn refresh(screens: impl FnOnce() -> Vec<String>) {
    let mut up = UP.lock().unwrap_or_else(|e| e.into_inner());
    if up.read.is_some_and(|t| t.elapsed() < CHECK) {
        return;
    }
    up.read = Some(Instant::now());
    up.files = read_up(&vanta_config::paths::state_home().join("vantapaper/wallpapers"), &screens());
}

fn read_up(dir: &Path, screens: &[String]) -> Vec<PathBuf> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut out: Vec<PathBuf> = rd
        .flatten()
        .filter_map(|e| {
            let name = e.file_name();
            let screen = name.to_str()?.strip_suffix(".source")?;
            if !screens.is_empty() && !screens.iter().any(|s| s == screen) {
                return None;
            }
            let source = std::fs::read_to_string(e.path()).ok()?;
            std::fs::canonicalize(source.trim_end_matches('\n')).ok()
        })
        .collect();
    out.sort();
    out.dedup();
    out
}

/// Whether `path` is the wallpaper of a screen now.
pub fn is_up(path: &Path) -> bool {
    let up = UP.lock().unwrap_or_else(|e| e.into_inner());
    // Asked for every row drawn: links are followed only for a file of the same name, which
    // leaves out a link with a name of its own.
    up.files.iter().any(|f| f == path || (f.file_name() == path.file_name() && std::fs::canonicalize(path).is_ok_and(|p| p == *f)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_paper_says_is_up() {
        let dir = std::env::temp_dir().join(format!("vx-paper-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("state")).unwrap();
        std::fs::create_dir_all(dir.join("theme")).unwrap();
        for f in ["a.png", "b.png", "old.png"] {
            std::fs::write(dir.join("theme").join(f), "x").unwrap();
        }
        std::os::unix::fs::symlink(dir.join("theme"), dir.join("current")).unwrap();
        let dir = std::fs::canonicalize(&dir).unwrap();
        let state = |screen: &str, file: &str| std::fs::write(dir.join("state").join(screen), format!("{}\n", dir.join(file).display())).unwrap();
        state("DP-1.source", "current/a.png");
        state("DP-2.source", "theme/a.png");
        state("HDMI-A-1.source", "theme/old.png");
        state("DP-1", "theme/b.png");
        let screens = ["DP-1".to_string(), "DP-2".to_string()];
        assert_eq!(read_up(&dir.join("state"), &screens), [dir.join("theme/a.png")]);
        assert_eq!(read_up(&dir.join("state"), &[]).len(), 2);
        assert!(read_up(&dir.join("nowhere"), &screens).is_empty());

        UP.lock().unwrap().files = read_up(&dir.join("state"), &screens);
        assert!(is_up(&dir.join("theme/a.png")) && is_up(&dir.join("current/a.png")));
        assert!(!is_up(&dir.join("theme/b.png")) && !is_up(&dir.join("theme/old.png")));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn pictures_are_viewed_and_videos_are_not() {
        assert!(picture(Path::new("/a/b.AVIF")) && picture(Path::new("/a/b.jpg")));
        assert!(!picture(Path::new("/a/b.mkv")) && !picture(Path::new("/a/b.txt")) && !picture(Path::new("/a/b.dds")));
    }
}
