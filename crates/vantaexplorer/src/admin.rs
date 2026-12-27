//! Acting as administrator, the way Dolphin does it: a tab is switched into it, and everything
//! done in that tab is done as root, until the tab is closed, left, or goes into one's own home.
//!
//! Explorer itself never runs as root. The first administrator tab starts a small helper as
//! root through polkit (`pkexec vantaexplorer --admin-helper`), which asks for the password once.
//! The helper does only what a tab needs: read folders and text files, and write, delete, rename,
//! copy, move, create and change permissions. It takes its orders on its stdin and answers on its
//! stdout, one JSON line each way, so only the Explorer that started it can use it: no socket,
//! nothing another program could find. It lives as long as an administrator tab does, and goes
//! when its stdin closes (the last such tab gone, or Explorer quitting).

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

/// The flag the helper is started with.
pub const HELPER_FLAG: &str = "--admin-helper";

/// The biggest file read through the helper, for the editor and the text preview.
const READ_LIMIT: u64 = 4 << 20;

#[derive(Serialize, Deserialize, Debug)]
pub enum Req {
    List(PathBuf),
    Read(PathBuf),
    Write(PathBuf, Vec<u8>),
    Delete(Vec<PathBuf>),
    Rename(PathBuf, PathBuf),
    Mkdir(PathBuf),
    Touch(PathBuf),
    Copy(Vec<PathBuf>, PathBuf),
    Move(Vec<PathBuf>, PathBuf),
    Chmod(PathBuf, u32),
}

#[derive(Serialize, Deserialize, Debug)]
pub enum Resp {
    Ok,
    Items(Vec<Item>),
    Data(Vec<u8>),
    /// Where the things copied or moved ended up.
    Paths(Vec<PathBuf>),
    Err(String),
}

/// One entry of a folder as the helper read it.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Item {
    pub name: String,
    pub is_dir: bool,
    pub is_symlink: bool,
    pub size: u64,
    pub modified: Option<(i64, u32)>,
    pub created: Option<(i64, u32)>,
    pub accessed: Option<(i64, u32)>,
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    pub target: Option<PathBuf>,
    pub broken: bool,
}

fn stamp(t: std::io::Result<SystemTime>) -> Option<(i64, u32)> {
    let t = t.ok()?;
    Some(match t.duration_since(UNIX_EPOCH) {
        Ok(d) => (d.as_secs() as i64, d.subsec_nanos()),
        Err(e) => (-(e.duration().as_secs() as i64), 0),
    })
}

fn time((s, n): (i64, u32)) -> SystemTime {
    if s >= 0 {
        UNIX_EPOCH + Duration::new(s as u64, n)
    } else {
        UNIX_EPOCH - Duration::from_secs((-s) as u64)
    }
}

impl Item {
    /// The entry as the list shows it.
    pub fn entry(self, folder: &Path) -> crate::model::Entry {
        let path = folder.join(&self.name);
        crate::model::Entry {
            hidden: self.name.starts_with('.'),
            meta: crate::model::Meta {
                changed: 0,
                created: self.created.map(time),
                accessed: self.accessed.map(time),
                mode: self.mode,
                uid: self.uid,
                gid: self.gid,
                target: self.target,
                trashed: None,
                used: None,
                broken_link: self.broken,
                hit: None,
            },
            path,
            is_dir: self.is_dir,
            is_symlink: self.is_symlink,
            size: self.size,
            modified: self.modified.map(time),
            name: self.name,
        }
    }
}

// ----------------------------------------------------------------------------------------------
// The helper, running as root.

/// Runs as the helper: answers requests on stdin until it closes. Never returns.
pub fn helper_main() -> ! {
    let stdin = std::io::stdin();
    let mut out = std::io::stdout().lock();
    // The Explorer waiting for the password knows from this line that it was given.
    let _ = writeln!(out, "ready");
    let _ = out.flush();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let resp = match serde_json::from_str::<Req>(&line) {
            Ok(req) => serve(req),
            Err(e) => Resp::Err(format!("bad request: {e}")),
        };
        let text = serde_json::to_string(&resp).unwrap_or_else(|e| format!("{{\"Err\":\"{e}\"}}"));
        if writeln!(out, "{text}").and_then(|_| out.flush()).is_err() {
            break;
        }
    }
    std::process::exit(0)
}

fn serve(req: Req) -> Resp {
    let done = |r: Result<(), String>| r.map_or_else(Resp::Err, |_| Resp::Ok);
    match req {
        Req::List(p) => list_here(&p).map_or_else(Resp::Err, Resp::Items),
        Req::Read(p) => read_here(&p).map_or_else(Resp::Err, Resp::Data),
        Req::Write(p, data) => done(write_here(&p, &data)),
        Req::Delete(paths) => done(paths.iter().try_for_each(|p| delete_here(p))),
        Req::Rename(from, to) => done(rename_here(&from, &to)),
        Req::Mkdir(p) => done(std::fs::create_dir(&p).map_err(|e| e.to_string())),
        Req::Touch(p) => done(std::fs::OpenOptions::new().write(true).create_new(true).open(&p).map(|_| ()).map_err(|e| e.to_string())),
        Req::Copy(from, dest) => transfer_here(&from, &dest, false).map_or_else(Resp::Err, Resp::Paths),
        Req::Move(from, dest) => transfer_here(&from, &dest, true).map_or_else(Resp::Err, Resp::Paths),
        Req::Chmod(p, mode) => {
            use std::os::unix::fs::PermissionsExt;
            done(std::fs::set_permissions(&p, std::fs::Permissions::from_mode(mode)).map_err(|e| e.to_string()))
        }
    }
}

pub(crate) fn list_here(folder: &Path) -> Result<Vec<Item>, String> {
    use std::os::unix::fs::MetadataExt;
    let rd = std::fs::read_dir(folder).map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    for dent in rd.flatten() {
        let path = dent.path();
        let is_symlink = dent.file_type().map(|t| t.is_symlink()).unwrap_or(false);
        // Followed, so a link to a folder opens like one; the link itself when it leads nowhere.
        let followed = std::fs::metadata(&path);
        let broken = is_symlink && followed.is_err();
        let Ok(m) = followed.or_else(|_| dent.metadata()) else { continue };
        out.push(Item {
            name: dent.file_name().to_string_lossy().into_owned(),
            is_dir: m.is_dir(),
            is_symlink,
            size: m.len(),
            modified: stamp(m.modified()),
            created: stamp(m.created()),
            accessed: stamp(m.accessed()),
            mode: m.mode(),
            uid: m.uid(),
            gid: m.gid(),
            target: if is_symlink { std::fs::read_link(&path).ok() } else { None },
            broken,
        });
    }
    Ok(out)
}

fn read_here(path: &Path) -> Result<Vec<u8>, String> {
    use std::io::Read;
    let f = std::fs::File::open(path).map_err(|e| e.to_string())?;
    if f.metadata().map_err(|e| e.to_string())?.len() > READ_LIMIT {
        return Err("Too large to open here".into());
    }
    let mut data = Vec::new();
    f.take(READ_LIMIT).read_to_end(&mut data).map_err(|e| e.to_string())?;
    Ok(data)
}

/// Writes `data` as the new content of `path` (the file a link points at): beside it first and
/// renamed over it, keeping its owner and permissions. A new file is root's, readable by all.
pub(crate) fn write_here(path: &Path, data: &[u8]) -> Result<(), String> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let target = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let dir = target.parent().ok_or("no folder")?;
    let name = target.file_name().ok_or("no file name")?.to_string_lossy().into_owned();
    let tmp = dir.join(format!(".{name}.vx-admin-{}.tmp", std::process::id()));
    let old = std::fs::metadata(&target).ok();
    let attempt = (|| -> std::io::Result<()> {
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
        match &old {
            Some(m) => {
                std::os::unix::fs::chown(&tmp, Some(m.uid()), Some(m.gid()))?;
                std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(m.mode() & 0o7777))?;
            }
            None => std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o644))?,
        }
        std::fs::rename(&tmp, &target)
    })();
    attempt.map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        e.to_string()
    })
}

fn delete_here(path: &Path) -> Result<(), String> {
    let m = std::fs::symlink_metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let r = if m.is_dir() { std::fs::remove_dir_all(path) } else { std::fs::remove_file(path) };
    r.map_err(|e| format!("{}: {e}", path.display()))
}

fn rename_here(from: &Path, to: &Path) -> Result<(), String> {
    if std::fs::symlink_metadata(to).is_ok() {
        return Err(format!("{} already exists", to.file_name().unwrap_or_default().to_string_lossy()));
    }
    std::fs::rename(from, to).map_err(|e| e.to_string())
}

/// A name for `name` in `dir` that is not taken: the name itself, or "name (2)", "name (3)"…,
/// the number before the extension.
pub(crate) fn free_name(dir: &Path, name: &str) -> PathBuf {
    let first = dir.join(name);
    if std::fs::symlink_metadata(&first).is_err() {
        return first;
    }
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    };
    (2..)
        .map(|n| dir.join(format!("{stem} ({n}){ext}")))
        .find(|p| std::fs::symlink_metadata(p).is_err())
        .unwrap_or(first)
}

/// Copies or moves each of `from` into folder `dest`, keeping owners, permissions and times
/// (`cp -a`, `mv`). Nothing is overwritten: a name already there gets a number.
fn transfer_here(from: &[PathBuf], dest: &Path, moving: bool) -> Result<Vec<PathBuf>, String> {
    let mut placed = Vec::new();
    for src in from {
        let name = src.file_name().ok_or("no file name")?.to_string_lossy().into_owned();
        if moving && src.parent() == Some(dest) {
            continue;
        }
        let to = free_name(dest, &name);
        let out = if moving {
            Command::new("/usr/bin/mv").arg("-T").arg("--").arg(src).arg(&to).output()
        } else {
            Command::new("/usr/bin/cp").args(["-a", "-T", "--"]).arg(src).arg(&to).output()
        }
        .map_err(|e| e.to_string())?;
        if !out.status.success() {
            return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
        }
        placed.push(to);
    }
    Ok(placed)
}

// ----------------------------------------------------------------------------------------------
// Explorer's side.

const OFF: u8 = 0;
const STARTING: u8 = 1;
const READY: u8 = 2;

static STATE: AtomicU8 = AtomicU8::new(OFF);
static HELPER: Mutex<Option<Helper>> = Mutex::new(None);
/// What went wrong the last time it was started, for the toast; taken once.
static FAILED: Mutex<Option<String>> = Mutex::new(None);
/// Set once the helper has come up, so the tabs waiting for it read their folders.
static JUST_READY: AtomicU8 = AtomicU8::new(0);
static WAKE: OnceLock<egui::Context> = OnceLock::new();

struct Helper {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

impl Helper {
    /// Ends it: its stdin closed first, which is what it stops on, and then waited for on a thread
    /// of its own, so no zombie is left and the window never waits for it.
    fn end(self) {
        let Helper { mut child, stdin, stdout } = self;
        drop(stdin);
        drop(stdout);
        let _ = std::thread::Builder::new().name("vx-admin-end".into()).spawn(move || {
            let _ = child.wait();
        });
    }
}

/// The context to draw again when the helper comes up or fails.
pub fn set_wake(ctx: &egui::Context) {
    let _ = WAKE.set(ctx.clone());
}

fn wake() {
    if let Some(c) = WAKE.get() {
        c.request_repaint();
    }
}

pub fn ready() -> bool {
    STATE.load(Ordering::Acquire) == READY
}

pub fn starting() -> bool {
    STATE.load(Ordering::Acquire) == STARTING
}

/// True once after the helper came up.
pub fn take_ready() -> bool {
    JUST_READY.swap(0, Ordering::AcqRel) == 1
}

/// Why the helper did not come up, once.
pub fn take_failure() -> Option<String> {
    FAILED.lock().unwrap_or_else(|e| e.into_inner()).take()
}

/// Starts the helper, which has polkit ask for the password, unless it runs or is starting.
pub fn start() {
    if STATE.compare_exchange(OFF, STARTING, Ordering::AcqRel, Ordering::Acquire).is_err() {
        return;
    }
    let _ = std::thread::Builder::new().name("vx-admin".into()).spawn(|| {
        match spawn() {
            Ok(h) => {
                *HELPER.lock().unwrap_or_else(|e| e.into_inner()) = Some(h);
                STATE.store(READY, Ordering::Release);
                JUST_READY.store(1, Ordering::Release);
            }
            Err(e) => {
                log::warn!("admin: {e}");
                *FAILED.lock().unwrap_or_else(|e| e.into_inner()) = Some(e);
                STATE.store(OFF, Ordering::Release);
            }
        }
        wake();
    });
}

fn spawn() -> Result<Helper, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut child = Command::new("pkexec")
        .arg(&exe)
        .arg(HELPER_FLAG)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("Could not start pkexec: {e}"))?;
    let stdin = child.stdin.take().ok_or("no stdin")?;
    let mut stdout = BufReader::new(child.stdout.take().ok_or("no stdout")?);
    let mut first = String::new();
    let _ = stdout.read_line(&mut first);
    if first.trim() != "ready" {
        // pkexec ends with 126 when the dialog was closed, 127 when not authorized. Its stdin
        // is closed first, so a helper that did start but said something else ends too.
        drop(stdin);
        let code = child.wait().ok().and_then(|s| s.code());
        return Err(match code {
            Some(126) | Some(127) => "Not authorized as administrator".into(),
            _ => "The administrator helper did not start".into(),
        });
    }
    Ok(Helper { child, stdin, stdout })
}

/// Lets the helper go: no administrator tab is left.
pub fn stop() {
    let h = HELPER.lock().unwrap_or_else(|e| e.into_inner()).take();
    STATE.store(OFF, Ordering::Release);
    if let Some(h) = h {
        h.end();
    }
}

/// One request and its answer. Calls from several threads take turns.
pub fn call(req: &Req) -> Result<Resp, String> {
    let mut guard = HELPER.lock().unwrap_or_else(|e| e.into_inner());
    let h = guard.as_mut().ok_or("Not acting as administrator")?;
    let line = serde_json::to_string(req).map_err(|e| e.to_string())?;
    let sent = writeln!(h.stdin, "{line}").and_then(|_| h.stdin.flush());
    let mut answer = String::new();
    let got = sent.and_then(|_| h.stdout.read_line(&mut answer));
    match got {
        Ok(n) if n > 0 => serde_json::from_str(&answer).map_err(|e| e.to_string()),
        _ => {
            // It is gone (killed, or the system took it down): no more administrator.
            if let Some(h) = guard.take() {
                h.end();
            }
            STATE.store(OFF, Ordering::Release);
            Err("The administrator helper stopped".into())
        }
    }
}

fn expect_ok(r: Result<Resp, String>) -> Result<(), String> {
    match r? {
        Resp::Ok => Ok(()),
        Resp::Err(e) => Err(e),
        _ => Err("unexpected answer".into()),
    }
}

pub fn list(folder: &Path) -> Result<Vec<crate::model::Entry>, String> {
    match call(&Req::List(folder.to_path_buf()))? {
        Resp::Items(items) => Ok(items.into_iter().map(|i| i.entry(folder)).collect()),
        Resp::Err(e) => Err(e),
        _ => Err("unexpected answer".into()),
    }
}

pub fn read(path: &Path) -> Result<Vec<u8>, String> {
    match call(&Req::Read(path.to_path_buf()))? {
        Resp::Data(d) => Ok(d),
        Resp::Err(e) => Err(e),
        _ => Err("unexpected answer".into()),
    }
}

pub fn write(path: &Path, data: &[u8]) -> Result<(), String> {
    expect_ok(call(&Req::Write(path.to_path_buf(), data.to_vec())))
}

pub fn delete(paths: &[PathBuf]) -> Result<(), String> {
    expect_ok(call(&Req::Delete(paths.to_vec())))
}

pub fn rename(from: &Path, to: &Path) -> Result<(), String> {
    expect_ok(call(&Req::Rename(from.to_path_buf(), to.to_path_buf())))
}

/// A new folder or empty file in `parent`, named as Explorer names new ones.
pub fn create(parent: &Path, folder: bool) -> Result<PathBuf, String> {
    let path = free_name(parent, if folder { "New Folder" } else { "New File" });
    expect_ok(call(&if folder { Req::Mkdir(path.clone()) } else { Req::Touch(path.clone()) }))?;
    Ok(path)
}

pub fn chmod(path: &Path, mode: u32) -> Result<(), String> {
    expect_ok(call(&Req::Chmod(path.to_path_buf(), mode)))
}

pub fn transfer(from: &[PathBuf], dest: &Path, moving: bool) -> Result<Vec<PathBuf>, String> {
    let req = if moving { Req::Move(from.to_vec(), dest.to_path_buf()) } else { Req::Copy(from.to_vec(), dest.to_path_buf()) };
    match call(&req)? {
        Resp::Paths(p) => Ok(p),
        Resp::Err(e) => Err(e),
        _ => Err("unexpected answer".into()),
    }
}

/// Whether an error is about rights: where acting as administrator would help.
pub fn denied(error: &str) -> bool {
    error.contains("Permission denied") || error.contains("Operation not permitted") || error.contains("os error 13") || error.contains("os error 1)")
}

/// Whether `path` is in one's own home, where the administrator tab ends: files made there as
/// root would be root's, in a folder that should hold only one's own.
pub fn in_home(path: &Path) -> bool {
    let home = crate::panes::home_dir();
    path.starts_with(&home)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fresh(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("vx-admin-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn requests_and_answers_go_through_json() {
        let reqs = [Req::List("/etc".into()), Req::Write("/etc/x".into(), vec![1, 2, 0, 255]), Req::Copy(vec!["/a b".into()], "/c".into())];
        for r in reqs {
            let line = serde_json::to_string(&r).unwrap();
            assert!(!line.contains('\n'));
            let back: Req = serde_json::from_str(&line).unwrap();
            assert_eq!(format!("{back:?}"), format!("{r:?}"));
        }
    }

    #[test]
    fn a_folder_reads_as_the_list_shows_it() {
        let d = fresh("list");
        std::fs::write(d.join("a.conf"), "x = 1\n").unwrap();
        std::fs::create_dir(d.join("sub")).unwrap();
        std::os::unix::fs::symlink(d.join("gone"), d.join("broken")).unwrap();
        let mut items = list_here(&d).unwrap();
        items.sort_by(|a, b| a.name.cmp(&b.name));
        let names: Vec<&str> = items.iter().map(|i| i.name.as_str()).collect();
        assert_eq!(names, ["a.conf", "broken", "sub"]);
        assert!(items[1].is_symlink && items[1].broken);
        assert!(items[2].is_dir);
        let e = items[0].clone().entry(&d);
        assert_eq!(e.path, d.join("a.conf"));
        assert_eq!(e.size, 6);
        assert_eq!(e.modified, std::fs::metadata(d.join("a.conf")).unwrap().modified().ok());
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn writing_keeps_the_mode_and_follows_a_link() {
        use std::os::unix::fs::PermissionsExt;
        let d = fresh("write");
        std::fs::write(d.join("real"), "old").unwrap();
        std::fs::set_permissions(d.join("real"), std::fs::Permissions::from_mode(0o600)).unwrap();
        std::os::unix::fs::symlink(d.join("real"), d.join("link")).unwrap();
        write_here(&d.join("link"), b"new").unwrap();
        assert_eq!(std::fs::read_to_string(d.join("real")).unwrap(), "new");
        assert!(std::fs::symlink_metadata(d.join("link")).unwrap().file_type().is_symlink());
        assert_eq!(std::fs::metadata(d.join("real")).unwrap().permissions().mode() & 0o777, 0o600);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn nothing_is_overwritten() {
        let d = fresh("free");
        assert_eq!(free_name(&d, "hosts"), d.join("hosts"));
        std::fs::write(d.join("hosts"), "").unwrap();
        std::fs::write(d.join("a.conf"), "").unwrap();
        assert_eq!(free_name(&d, "hosts"), d.join("hosts (2)"));
        assert_eq!(free_name(&d, "a.conf"), d.join("a (2).conf"));
        std::fs::create_dir(d.join("into")).unwrap();
        std::fs::write(d.join("into/a.conf"), "there").unwrap();
        let placed = transfer_here(&[d.join("a.conf")], &d.join("into"), false).unwrap();
        assert_eq!(placed, [d.join("into/a (2).conf")]);
        assert_eq!(std::fs::read_to_string(d.join("into/a.conf")).unwrap(), "there");
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn ending_the_helper_never_waits_for_it() {
        // `cat` stands in for the helper: like it, it runs until its stdin closes. Ending it
        // used to wait for it with its stdin still open, and the window froze on Leave.
        let mut child = Command::new("cat").stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        let pid = child.id();
        let h = Helper { stdin: child.stdin.take().unwrap(), stdout: BufReader::new(child.stdout.take().unwrap()), child };
        let start = std::time::Instant::now();
        h.end();
        assert!(start.elapsed() < Duration::from_millis(200));
        let gone = (0..50).any(|_| {
            std::thread::sleep(Duration::from_millis(20));
            !Path::new(&format!("/proc/{pid}")).exists()
        });
        assert!(gone, "it ended once its stdin closed");
    }

    #[test]
    fn rights_errors_are_told_from_others() {
        assert!(denied("Permission denied (os error 13)"));
        assert!(denied("Operation not permitted (os error 1)"));
        assert!(!denied("No such file or directory (os error 2)"));
        assert!(!denied("No space left on device (os error 28)"));
    }
}
