//! Archives opened as folders: a zip, tarball, 7z, rar or iso (`fileops::is_archive`) browses
//! like a folder of its own, read-only. Its path is the archive's with the path inside it
//! after (`~/a.zip/docs/x.txt`), so the breadcrumb, Up and the history work as anywhere.
//!
//! Read with libarchive, which pacman itself depends on, so it is on every Arch system, and
//! which reads every format bsdtar does (compressing and unpacking whole archives are in
//! `fileops`, through bsdtar). What is opened, previewed, copied or dragged out of an archive
//! is unpacked first, into a cache that keeps one copy per archive and member, and the
//! unpacked file is what the rest of the app gets.

use std::collections::HashMap;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[repr(C)]
struct RawArchive {
    _p: [u8; 0],
}
#[repr(C)]
struct RawEntry {
    _p: [u8; 0],
}

#[link(name = "archive")]
extern "C" {
    fn archive_read_new() -> *mut RawArchive;
    fn archive_read_support_filter_all(a: *mut RawArchive) -> c_int;
    fn archive_read_support_format_all(a: *mut RawArchive) -> c_int;
    fn archive_read_open_filename(a: *mut RawArchive, name: *const c_char, block: usize) -> c_int;
    fn archive_read_next_header(a: *mut RawArchive, entry: *mut *mut RawEntry) -> c_int;
    fn archive_read_data(a: *mut RawArchive, buf: *mut c_void, len: usize) -> isize;
    fn archive_read_data_skip(a: *mut RawArchive) -> c_int;
    fn archive_read_free(a: *mut RawArchive) -> c_int;
    fn archive_error_string(a: *mut RawArchive) -> *const c_char;
    fn archive_entry_pathname_utf8(e: *mut RawEntry) -> *const c_char;
    fn archive_entry_pathname(e: *mut RawEntry) -> *const c_char;
    fn archive_entry_size(e: *mut RawEntry) -> i64;
    fn archive_entry_mtime(e: *mut RawEntry) -> i64;
    fn archive_entry_filetype(e: *mut RawEntry) -> u32;
}

const ARCHIVE_EOF: c_int = 1;
const ARCHIVE_WARN: c_int = -20;
const AE_IFMT: u32 = 0o170000;
const AE_IFREG: u32 = 0o100000;
const AE_IFDIR: u32 = 0o040000;

/// An archive open for reading, freed when dropped.
struct Reader(*mut RawArchive);

impl Reader {
    fn open(path: &Path) -> Result<Self, String> {
        use std::os::unix::ffi::OsStrExt;
        let name = CString::new(path.as_os_str().as_bytes()).map_err(|_| "a NUL in the path".to_string())?;
        // SAFETY: a fresh handle, set up and opened as libarchive's documentation says.
        unsafe {
            let a = archive_read_new();
            if a.is_null() {
                return Err("libarchive: no memory".into());
            }
            let r = Reader(a);
            archive_read_support_filter_all(a);
            archive_read_support_format_all(a);
            if archive_read_open_filename(a, name.as_ptr(), 64 * 1024) < ARCHIVE_WARN {
                return Err(r.error());
            }
            Ok(r)
        }
    }

    fn error(&self) -> String {
        // SAFETY: the handle is alive; the string is owned by it.
        let s = unsafe { archive_error_string(self.0) };
        if s.is_null() {
            "could not read the archive".into()
        } else {
            unsafe { CStr::from_ptr(s) }.to_string_lossy().into_owned()
        }
    }

    /// The next member: its path inside, normalized (`normal`), its type, size and date.
    /// None at the end.
    fn next(&mut self) -> Result<Option<Member>, String> {
        let mut e: *mut RawEntry = std::ptr::null_mut();
        // SAFETY: the handle is alive; the entry is valid until the next call.
        let r = unsafe { archive_read_next_header(self.0, &mut e) };
        if r == ARCHIVE_EOF {
            return Ok(None);
        }
        if r < ARCHIVE_WARN {
            return Err(self.error());
        }
        let raw = unsafe {
            let p = archive_entry_pathname_utf8(e);
            let p = if p.is_null() { archive_entry_pathname(e) } else { p };
            if p.is_null() { String::new() } else { CStr::from_ptr(p).to_string_lossy().into_owned() }
        };
        let kind = unsafe { archive_entry_filetype(e) } & AE_IFMT;
        let size = unsafe { archive_entry_size(e) }.max(0) as u64;
        let mtime = unsafe { archive_entry_mtime(e) };
        Ok(Some(Member {
            is_dir: kind == AE_IFDIR || raw.ends_with('/'),
            is_file: kind == AE_IFREG || kind == 0,
            path: normal(&raw),
            size,
            mtime: (mtime > 0).then(|| UNIX_EPOCH + Duration::from_secs(mtime as u64)),
        }))
    }

    /// The current member's contents, into `out`.
    fn copy_to(&mut self, out: &mut impl std::io::Write) -> Result<(), String> {
        let mut buf = vec![0u8; 256 * 1024];
        loop {
            // SAFETY: the buffer is as long as said.
            let n = unsafe { archive_read_data(self.0, buf.as_mut_ptr().cast(), buf.len()) };
            if n == 0 {
                return Ok(());
            }
            if n < 0 {
                return Err(self.error());
            }
            out.write_all(&buf[..n as usize]).map_err(|e| e.to_string())?;
        }
    }

    fn skip(&mut self) {
        // SAFETY: the handle is alive.
        unsafe { archive_read_data_skip(self.0) };
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        // SAFETY: freed once, here.
        unsafe { archive_read_free(self.0) };
    }
}

/// One thing in an archive.
#[derive(Clone, Debug)]
struct Member {
    /// Its path inside, `a/b/c.txt`, without `./`, a leading `/` or a trailing one.
    path: String,
    is_dir: bool,
    is_file: bool,
    size: u64,
    mtime: Option<SystemTime>,
}

/// A path as an archive writes it, made plain: no `./`, no leading or trailing `/`, no empty
/// parts. A `..` is kept, so `safe` can refuse it.
fn normal(raw: &str) -> String {
    raw.split('/').filter(|p| !p.is_empty() && *p != ".").collect::<Vec<_>>().join("/")
}

/// Whether a member's path stays inside the folder it is unpacked into: no `..`, nothing
/// absolute. An archive can say anything.
fn safe(rel: &str) -> bool {
    !rel.is_empty() && Path::new(rel).components().all(|c| matches!(c, Component::Normal(_)))
}

/// What an archive holds, read once per archive as it is on disk (its size and date), the
/// last few kept.
fn members(archive: &Path) -> Result<std::sync::Arc<Vec<Member>>, String> {
    type Key = (PathBuf, u64, Option<SystemTime>);
    static READ: Mutex<Vec<(Key, std::sync::Arc<Vec<Member>>)>> = Mutex::new(Vec::new());
    let meta = std::fs::metadata(archive).map_err(|e| e.to_string())?;
    let key = (archive.to_path_buf(), meta.len(), meta.modified().ok());
    if let Some(hit) = READ.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|(k, _)| *k == key) {
        return Ok(hit.1.clone());
    }
    let mut r = Reader::open(archive)?;
    let mut all = Vec::new();
    while let Some(m) = r.next()? {
        if !m.path.is_empty() {
            all.push(m);
        }
        r.skip();
    }
    let all = std::sync::Arc::new(all);
    let mut read = READ.lock().unwrap_or_else(|e| e.into_inner());
    read.retain(|(k, _)| k.0 != key.0);
    read.push((key, all.clone()));
    if read.len() > 8 {
        read.remove(0);
    }
    Ok(all)
}

/// An archive and the path inside it, when `path` is in one (or is one): the archive file is
/// the nearest part of the path that is a file and an archive. None for a real folder or file.
pub fn split(path: &Path) -> Option<(PathBuf, String)> {
    if std::fs::metadata(path).is_ok_and(|m| m.is_dir()) {
        return None;
    }
    for a in path.ancestors() {
        match std::fs::metadata(a) {
            Ok(m) if m.is_file() && crate::fileops::is_archive(a) => {
                let inner = path.strip_prefix(a).ok()?.to_string_lossy().into_owned();
                return Some((a.to_path_buf(), normal(&inner)));
            }
            // A real folder above: the path is not in an archive.
            Ok(m) if m.is_dir() => return None,
            _ => {}
        }
    }
    None
}

/// Whether a click opens `path` as a folder: an archive file.
pub fn opens_as_folder(path: &Path) -> bool {
    crate::fileops::is_archive(path) && std::fs::metadata(path).is_ok_and(|m| m.is_file())
}

/// What is directly in `inner` of `archive`: each name, whether it is a folder, its size and
/// date. Folders an archive only implies (it lists `a/b.txt` but not `a/`) are there too.
pub fn list(archive: &Path, inner: &str) -> Result<Vec<(String, bool, u64, Option<SystemTime>)>, String> {
    let all = members(archive)?;
    let prefix = if inner.is_empty() { String::new() } else { format!("{inner}/") };
    let mut out: Vec<(String, bool, u64, Option<SystemTime>)> = Vec::new();
    let mut at: HashMap<String, usize> = HashMap::new();
    for m in all.iter() {
        let Some(rest) = m.path.strip_prefix(&prefix) else { continue };
        if rest.is_empty() {
            continue;
        }
        let (name, deeper) = match rest.split_once('/') {
            Some((n, _)) => (n, true),
            None => (rest, false),
        };
        let is_dir = deeper || m.is_dir;
        match at.get(name) {
            Some(&i) => {
                // A folder listed after something in it: its own date wins.
                if !deeper && m.is_dir {
                    out[i].3 = m.mtime;
                }
            }
            None => {
                at.insert(name.to_string(), out.len());
                out.push((name.to_string(), is_dir, if is_dir { 0 } else { m.size }, if deeper { None } else { m.mtime }));
            }
        }
    }
    Ok(out)
}

/// Where a member of `archive` is unpacked to: one folder per archive as it is on disk, the
/// member at its own path inside it, so the same member is unpacked once.
fn cache_dir(archive: &Path) -> Option<PathBuf> {
    use std::hash::{Hash, Hasher};
    let meta = std::fs::metadata(archive).ok()?;
    let mut h = std::collections::hash_map::DefaultHasher::new();
    archive.hash(&mut h);
    meta.len().hash(&mut h);
    meta.modified().ok().hash(&mut h);
    Some(unpacked_root()?.join(format!("{:016x}", h.finish())))
}

/// The folder every archive's members are unpacked under.
fn unpacked_root() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from).or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))?;
    Some(base.join("vantaexplorer/from-archives"))
}

/// Whether `path` is in an archive (the archive file itself is not), or is a member unpacked
/// from one for the clipboard: a link to either would point at nothing that lasts.
pub fn inside(path: &Path) -> bool {
    split(path).is_some_and(|(_, inner)| !inner.is_empty()) || unpacked_root().is_some_and(|r| path.starts_with(r))
}

/// `wanted` members of `archive` (files or folders, with all in them) unpacked into its cache
/// folder (`cache_dir`), each at its own path there; returns where each is. One pass through
/// the archive for all of them; what is unpacked already is not unpacked again.
fn unpack(archive: &Path, wanted: &[String]) -> Result<Vec<PathBuf>, String> {
    let dir = cache_dir(archive).ok_or("no cache folder")?;
    let places: Vec<PathBuf> = wanted.iter().map(|w| dir.join(w)).collect();
    let all = members(archive)?;
    let under = |p: &str| wanted.iter().any(|w| p == w || p.starts_with(&format!("{w}/")));
    // Only what is not there yet, so opening a file a second time is instant.
    let missing: Vec<&Member> = all.iter().filter(|m| m.is_file && under(&m.path) && !dir.join(&m.path).exists()).collect();
    for m in all.iter().filter(|m| m.is_dir && under(&m.path)) {
        if safe(&m.path) {
            let _ = std::fs::create_dir_all(dir.join(&m.path));
        }
    }
    if !missing.is_empty() {
        let mut r = Reader::open(archive)?;
        let mut left: std::collections::HashSet<&str> = missing.iter().map(|m| m.path.as_str()).collect();
        while !left.is_empty() {
            let Some(m) = r.next()? else { break };
            if !left.remove(m.path.as_str()) || !safe(&m.path) {
                r.skip();
                continue;
            }
            let to = dir.join(&m.path);
            if let Some(parent) = to.parent() {
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            // Written beside and renamed into place, so a half-written file is never taken
            // for an unpacked one.
            let part = to.with_extension("vx-part");
            let mut f = std::fs::File::create(&part).map_err(|e| e.to_string())?;
            let wrote = r.copy_to(&mut f);
            drop(f);
            if let Err(e) = wrote {
                let _ = std::fs::remove_file(&part);
                return Err(e);
            }
            std::fs::rename(&part, &to).map_err(|e| e.to_string())?;
            if let Some(t) = m.mtime {
                let _ = std::fs::File::options().write(true).open(&to).and_then(|f| f.set_modified(t));
            }
        }
    }
    Ok(places)
}

/// `paths` as real files: one in an archive is unpacked (`unpack`) and its unpacked copy given
/// instead; anything else is given as it is. Order kept; one that could not be unpacked is
/// left out, with why.
pub fn materialize(paths: &[PathBuf]) -> (Vec<PathBuf>, Option<String>) {
    let mut out = Vec::new();
    let mut failed = None;
    for p in paths {
        match split(p) {
            Some((archive, inner)) if !inner.is_empty() => match unpack(&archive, std::slice::from_ref(&inner)) {
                Ok(mut places) => out.append(&mut places),
                Err(e) => failed = Some(e),
            },
            _ => out.push(p.clone()),
        }
    }
    (out, failed)
}

/// Unpacked copies a day old or more go, at start: they were for opening or copying then.
pub fn clean_cache() {
    let Some(base) = std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from).or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache"))) else { return };
    let Ok(rd) = std::fs::read_dir(base.join("vantaexplorer/from-archives")) else { return };
    for d in rd.flatten() {
        let old = d.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|age| age > Duration::from_secs(24 * 3600));
        if old {
            let _ = std::fs::remove_dir_all(d.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn zip_with(dir: &Path) -> PathBuf {
        std::fs::create_dir_all(dir.join("src/docs")).unwrap();
        std::fs::write(dir.join("src/top.txt"), b"top").unwrap();
        std::fs::write(dir.join("src/docs/inner.txt"), b"inner text").unwrap();
        let zip = dir.join("t.zip");
        let ok = std::process::Command::new("bsdtar").arg("-a").arg("-cf").arg(&zip).arg("-C").arg(dir.join("src")).args(["top.txt", "docs"]).status().unwrap();
        assert!(ok.success());
        zip
    }

    #[test]
    fn an_archive_lists_and_unpacks_like_a_folder() {
        let tmp = std::env::temp_dir().join(format!("vx-arch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let zip = zip_with(&tmp);
        let mut top = list(&zip, "").unwrap();
        top.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(top.iter().map(|e| (e.0.as_str(), e.1)).collect::<Vec<_>>(), vec![("docs", true), ("top.txt", false)]);
        let inside = list(&zip, "docs").unwrap();
        assert_eq!(inside.len(), 1);
        assert_eq!((inside[0].0.as_str(), inside[0].2), ("inner.txt", 10));
        assert_eq!(split(&zip.join("docs/inner.txt")), Some((zip.clone(), "docs/inner.txt".into())));
        assert_eq!(split(&tmp), None);
        let (got, err) = materialize(&[zip.join("docs/inner.txt")]);
        assert!(err.is_none(), "{err:?}");
        assert_eq!(std::fs::read(&got[0]).unwrap(), b"inner text");
        let (got, _) = materialize(&[zip.join("docs")]);
        assert!(got[0].join("inner.txt").is_file());
        let _ = std::fs::remove_dir_all(cache_dir(&zip).unwrap());
        std::fs::remove_dir_all(&tmp).unwrap();
    }

    #[test]
    fn a_member_cannot_climb_out() {
        assert!(safe("a/b.txt"));
        assert!(!safe("../etc/passwd"));
        assert!(!safe("a/../../x"));
        assert_eq!(normal("./a//b/"), "a/b");
    }
}
