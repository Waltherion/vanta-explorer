//! Recent Files: what was opened from Explorer (`recent.jsonl` in its state folder) together
//! with the desktop's own list (`~/.local/share/recently-used.xbel`, which GTK programs and
//! most others keep) and what is new in Downloads, newest first. A file opened here is written to both, so it shows up under
//! "Recent" in other programs' dialogs too. The chooser writes neither.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

/// The place in the sidebar and the tab's path while it is shown.
pub const PATH: &str = "vantaexplorer://recent";

/// How many are shown.
const SHOWN: usize = 200;
/// How many different files `recent.jsonl` keeps. It is only appended to, so once it holds
/// twice as many lines it is written again with the newest of each.
const KEPT: usize = 300;

/// How far back what came into Downloads is taken in.
const NEW_FOR: Duration = Duration::from_secs(30 * 24 * 60 * 60);
/// What browsers call a download until it is done, and then rename.
const PARTIAL: [&str; 5] = ["part", "crdownload", "download", "partial", "tmp"];
/// FUSE mounts (cloud drives, sshfs): never looked through.
const FUSE_SUPER_MAGIC: u64 = 0x6573_5546;

/// One writer at a time, for the two files.
static WRITING: Mutex<()> = Mutex::new(());

pub fn is_recent(p: &Path) -> bool {
    p.as_os_str() == PATH
}

/// Notes that `path` was opened now.
pub fn log(path: &Path) {
    let path = path.to_path_buf();
    let now = SystemTime::now();
    // The xbel is read and written whole, and the type may be read from the file: not on the
    // frame that opened it.
    let _ = std::thread::Builder::new().name("vx-recent".into()).spawn(move || {
        let _one = WRITING.lock();
        if let Some(file) = jsonl_path() {
            append_jsonl(&file, &path, now);
        }
        // Files unpacked from an archive to open them are not worth remembering elsewhere.
        if !path.starts_with(crate::panes::home_dir().join(".cache")) {
            if let Some(file) = xbel_path() {
                xbel_note(&file, &path, now);
            }
        }
    });
}

/// The recent files that still exist, newest first, with when each was last opened.
pub fn list() -> Vec<(PathBuf, SystemTime)> {
    let mut latest: HashMap<PathBuf, SystemTime> = HashMap::new();
    let jsonl = jsonl_path().and_then(|f| std::fs::read_to_string(f).ok()).unwrap_or_default();
    let xbel = xbel_path().and_then(|f| std::fs::read_to_string(f).ok()).unwrap_or_default();
    for (p, t) in parse_jsonl(&jsonl).into_iter().chain(parse_xbel(&xbel)).chain(downloads()) {
        let at = latest.entry(p).or_insert(t);
        *at = (*at).max(t);
    }
    newest(latest.into_iter().filter(|(p, _)| p.exists()).collect(), SHOWN)
}

/// What came into Downloads in the last `NEW_FOR`, with when.
fn downloads() -> Vec<(PathBuf, SystemTime)> {
    let home = crate::panes::home_dir();
    let dir = crate::panes::xdg_user_dir("DOWNLOAD").unwrap_or_else(|| home.join("Downloads"));
    // xdg-user-dirs points a folder that is not there at $HOME itself: not a Downloads folder.
    if dir == home || !dir.is_dir() || rustix::fs::statfs(&dir).is_ok_and(|s| s.f_type as u64 == FUSE_SUPER_MAGIC) {
        return Vec::new();
    }
    new_in(&dir, SystemTime::now().checked_sub(NEW_FOR).unwrap_or(SystemTime::UNIX_EPOCH))
}

/// The entries straight in `dir` that came in (or changed) since `since`: files, and folders
/// such as an archive unpacked there. Hidden ones and downloads not yet done are left out.
fn new_in(dir: &Path, since: SystemTime) -> Vec<(PathBuf, SystemTime)> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    rd.flatten()
        .filter_map(|e| {
            let path = e.path();
            let name = e.file_name();
            if name.to_string_lossy().starts_with('.') {
                return None;
            }
            if path.extension().and_then(|x| x.to_str()).is_some_and(|x| PARTIAL.iter().any(|p| x.eq_ignore_ascii_case(p))) {
                return None;
            }
            let m = e.metadata().ok()?;
            // Created is when it landed here; a download may keep the server's modified time.
            let t = m.created().ok().into_iter().chain(m.modified().ok()).max()?;
            (t >= since).then_some((path, t))
        })
        .collect()
}

fn newest(mut all: Vec<(PathBuf, SystemTime)>, n: usize) -> Vec<(PathBuf, SystemTime)> {
    all.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    all.truncate(n);
    all
}

fn jsonl_path() -> Option<PathBuf> {
    crate::model::state_dir().map(|d| d.join("recent.jsonl"))
}

fn xbel_path() -> Option<PathBuf> {
    let data = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| crate::panes::home_dir().join(".local/share"));
    Some(data.join("recently-used.xbel"))
}

// --- recent.jsonl ---------------------------------------------------------------------------

fn jsonl_line(path: &Path, t: SystemTime) -> String {
    let ts = t.duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    format!("{{\"ts\":{ts},\"path\":{}}}\n", serde_json::to_string(&path.to_string_lossy()).unwrap_or_default())
}

fn parse_jsonl(text: &str) -> Vec<(PathBuf, SystemTime)> {
    text.lines()
        .filter_map(|line| {
            let v: serde_json::Value = serde_json::from_str(line).ok()?;
            let p = PathBuf::from(v["path"].as_str()?);
            let t = SystemTime::UNIX_EPOCH + Duration::from_secs(v["ts"].as_u64().unwrap_or(0));
            Some((p, t))
        })
        .collect()
}

fn append_jsonl(file: &Path, path: &Path, now: SystemTime) {
    use std::io::Write;
    if let Some(dir) = file.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(file) {
        let _ = f.write_all(jsonl_line(path, now).as_bytes());
    }
    let Ok(text) = std::fs::read_to_string(file) else { return };
    if let Some(trimmed) = trim_jsonl(&text) {
        let tmp = file.with_extension("jsonl.tmp");
        if std::fs::write(&tmp, trimmed).is_ok() {
            let _ = std::fs::rename(&tmp, file);
        }
    }
}

/// The file written again with the newest line of each of the `KEPT` newest files, once it has
/// grown to twice that; None while it is not that long.
fn trim_jsonl(text: &str) -> Option<String> {
    if text.lines().count() <= KEPT * 2 {
        return None;
    }
    let mut latest: HashMap<PathBuf, SystemTime> = HashMap::new();
    for (p, t) in parse_jsonl(text) {
        let at = latest.entry(p).or_insert(t);
        *at = (*at).max(t);
    }
    let mut kept = newest(latest.into_iter().collect(), KEPT);
    kept.reverse();
    Some(kept.iter().map(|(p, t)| jsonl_line(p, *t)).collect())
}

// --- recently-used.xbel ---------------------------------------------------------------------

const APP_NAME: &str = "Vanta Explorer";

fn parse_xbel(text: &str) -> Vec<(PathBuf, SystemTime)> {
    let Ok(doc) = roxmltree::Document::parse(text) else { return Vec::new() };
    doc.descendants()
        .filter(|n| n.has_tag_name("bookmark"))
        .filter_map(|n| {
            let path = uri_to_path(n.attribute("href")?)?;
            let t = ["visited", "modified", "added"].iter().filter_map(|a| n.attribute(*a)).filter_map(parse_time).max()?;
            Some((path, t))
        })
        .collect()
}

fn parse_time(s: &str) -> Option<SystemTime> {
    chrono::DateTime::parse_from_rfc3339(s).ok().map(SystemTime::from)
}

fn format_time(t: SystemTime) -> String {
    chrono::DateTime::<chrono::Utc>::from(t).format("%Y-%m-%dT%H:%M:%S%.6fZ").to_string()
}

/// A local file's path from a `file://` URI; None for anything else.
pub fn uri_to_path(uri: &str) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    let rest = uri.strip_prefix("file://")?;
    // "file://host/path": only the local machine's files.
    let rest = &rest[rest.find('/')?..];
    let b = rest.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Some(v) = std::str::from_utf8(&b[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    Some(PathBuf::from(std::ffi::OsString::from_vec(out)))
}

/// A path as a `file://` URI, everything but the unreserved characters and `/` escaped, so it
/// needs no escaping in XML either.
fn path_to_uri(path: &Path) -> String {
    use std::os::unix::ffi::OsStrExt;
    let mut out = String::from("file://");
    for &c in path.as_os_str().as_bytes() {
        if c.is_ascii_alphanumeric() || b"-._~/".contains(&c) {
            out.push(c as char);
        } else {
            out.push_str(&format!("%{c:02X}"));
        }
    }
    out
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&apos;")
}

const EMPTY_XBEL: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<xbel version=\"1.0\"\n      xmlns:bookmark=\"http://www.freedesktop.org/standards/desktop-bookmarks\"\n      xmlns:mime=\"http://www.freedesktop.org/standards/shared-mime-info\"\n>\n</xbel>\n";

/// Notes `path` as opened at `now` in the xbel file, changing nothing else in it. A file that
/// cannot be read as XML is left alone, and so is the result if it does not read back.
fn xbel_note(file: &Path, path: &Path, now: SystemTime) {
    let text = match std::fs::read_to_string(file) {
        Ok(t) if !t.trim().is_empty() => t,
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return,
        _ => EMPTY_XBEL.to_string(),
    };
    let mime = crate::apps::mime_for(path).unwrap_or_else(|| crate::apps::UNKNOWN.to_string());
    let Some(new) = xbel_with(&text, path, &mime, now) else { return };
    let tmp = file.with_extension("xbel.vx-tmp");
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let Ok(mut f) = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp) else { return };
        if f.write_all(new.as_bytes()).is_err() {
            let _ = std::fs::remove_file(&tmp);
            return;
        }
    }
    if std::fs::rename(&tmp, file).is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
}

/// `text` with `path` noted as opened at `now`: its bookmark's times and Explorer's count
/// brought up to date, or a bookmark added at the end. None when either does not read as XML.
fn xbel_with(text: &str, path: &Path, mime: &str, now: SystemTime) -> Option<String> {
    let doc = roxmltree::Document::parse(text).ok()?;
    let root = doc.root_element();
    if !root.has_tag_name("xbel") {
        return None;
    }
    let href = path_to_uri(path);
    let t = format_time(now);
    // (where, how much to take out, what to put in), applied from the end so the earlier
    // places stay where they are.
    let mut edits: Vec<(usize, usize, String)> = Vec::new();
    let existing = root.children().find(|n| n.has_tag_name("bookmark") && n.attribute("href") == Some(href.as_str()));
    match existing {
        Some(b) => {
            for name in ["modified", "visited"] {
                match b.attribute_node(name) {
                    Some(a) => {
                        let r = a.range_value();
                        edits.push((r.start, r.len(), t.clone()));
                    }
                    None => {
                        let after_href = b.attribute_node("href")?.range_value().end + 1;
                        edits.push((after_href, 0, format!(" {name}=\"{t}\"")));
                    }
                }
            }
            let apps = b.descendants().find(|n| n.has_tag_name("applications"));
            let ours = apps.and_then(|a| a.children().find(|n| n.has_tag_name("application") && n.attribute("name") == Some(APP_NAME)));
            match (apps, ours) {
                (_, Some(app)) => {
                    if let Some(a) = app.attribute_node("modified") {
                        let r = a.range_value();
                        edits.push((r.start, r.len(), t.clone()));
                    }
                    if let Some(a) = app.attribute_node("count") {
                        let r = a.range_value();
                        let n: u64 = a.value().parse().unwrap_or(0);
                        edits.push((r.start, r.len(), (n + 1).to_string()));
                    }
                }
                (Some(apps), None) => {
                    let r = apps.range();
                    let close = r.start + text[r.clone()].rfind("</")?;
                    edits.push((close, 0, format!("  {}\n        ", application(&t))));
                }
                (None, None) => {}
            }
        }
        None => {
            let r = root.range();
            let close = r.start + text[r.clone()].rfind("</")?;
            let block = format!(
                "  <bookmark href=\"{href}\" added=\"{t}\" modified=\"{t}\" visited=\"{t}\">\n    <info>\n      <metadata owner=\"http://freedesktop.org\">\n        <mime:mime-type type=\"{}\"/>\n        <bookmark:applications>\n          {}\n        </bookmark:applications>\n      </metadata>\n    </info>\n  </bookmark>\n",
                xml_escape(mime),
                application(&t),
            );
            edits.push((close, 0, block));
        }
    }
    edits.sort_by_key(|e| std::cmp::Reverse(e.0));
    let mut out = text.to_string();
    for (at, len, with) in edits {
        out.replace_range(at..at + len, &with);
    }
    roxmltree::Document::parse(&out).ok()?;
    Some(out)
}

fn application(t: &str) -> String {
    format!("<bookmark:application name=\"{APP_NAME}\" exec=\"&apos;xdg-open %u&apos;\" modified=\"{t}\" count=\"1\"/>")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(secs: u64) -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_secs(secs)
    }

    #[test]
    fn what_is_new_in_downloads() {
        let dir = std::env::temp_dir().join(format!("vx-recent-dl-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("unpacked")).unwrap();
        for f in ["film.mkv", "half.mkv.part", ".hidden", "page.crdownload"] {
            std::fs::write(dir.join(f), "").unwrap();
        }
        let mut found: Vec<String> = new_in(&dir, at(0)).into_iter().map(|(p, _)| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
        found.sort();
        assert_eq!(found, ["film.mkv", "unpacked"]);
        assert!(new_in(&dir, SystemTime::now() + Duration::from_secs(60)).is_empty(), "nothing that old");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn uris_go_both_ways() {
        let p = Path::new("/home/u/Mine billeder/æble & co.png");
        let uri = path_to_uri(p);
        assert_eq!(uri, "file:///home/u/Mine%20billeder/%C3%A6ble%20%26%20co.png");
        assert_eq!(uri_to_path(&uri).as_deref(), Some(p));
        assert_eq!(uri_to_path("https://example.com/x"), None);
    }

    #[test]
    fn a_new_file_is_added_and_an_old_one_brought_up_to_date() {
        let p = Path::new("/home/u/a b.txt");
        let first = xbel_with(EMPTY_XBEL, p, "text/plain", at(1_000)).unwrap();
        assert_eq!(parse_xbel(&first), [(p.to_path_buf(), at(1_000))]);
        let second = xbel_with(&first, p, "text/plain", at(2_000)).unwrap();
        assert_eq!(parse_xbel(&second), [(p.to_path_buf(), at(2_000))]);
        assert!(second.contains("count=\"2\""), "{second}");
        assert_eq!(second.matches("<bookmark ").count(), 1);
    }

    #[test]
    fn another_programs_bookmark_keeps_what_it_had() {
        let gtk = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<xbel version=\"1.0\"\n      xmlns:bookmark=\"http://www.freedesktop.org/standards/desktop-bookmarks\"\n      xmlns:mime=\"http://www.freedesktop.org/standards/shared-mime-info\"\n>\n  <bookmark href=\"file:///home/u/x.pdf\" added=\"2026-11-01T10:00:00.000000Z\" modified=\"2026-11-01T10:00:00.000000Z\" visited=\"2026-11-01T10:00:00.000000Z\">\n    <info>\n      <metadata owner=\"http://freedesktop.org\">\n        <mime:mime-type type=\"application/pdf\"/>\n        <bookmark:applications>\n          <bookmark:application name=\"Papers\" exec=\"&apos;papers %u&apos;\" modified=\"2026-11-01T10:00:00.000000Z\" count=\"3\"/>\n        </bookmark:applications>\n      </metadata>\n    </info>\n  </bookmark>\n</xbel>\n";
        let out = xbel_with(gtk, Path::new("/home/u/x.pdf"), "application/pdf", at(1_900_000_000)).unwrap();
        assert!(out.contains("name=\"Papers\" exec=\"&apos;papers %u&apos;\" modified=\"2026-11-01T10:00:00.000000Z\" count=\"3\""));
        assert!(out.contains(&format!("name=\"{APP_NAME}\"")));
        assert!(out.contains("added=\"2026-11-01T10:00:00.000000Z\""));
        assert_eq!(parse_xbel(&out)[0].1, at(1_900_000_000));
        assert_eq!(xbel_with("<xbel><bookmark", Path::new("/x"), "text/plain", at(1)), None, "a broken file is left alone");
    }

    #[test]
    fn the_log_is_cut_down_to_the_newest_of_each() {
        let mut text = String::new();
        for i in 0..(KEPT * 2) as u64 {
            text.push_str(&jsonl_line(Path::new(&format!("/f/{}", i % 10)), at(i)));
        }
        assert_eq!(trim_jsonl(&text), None, "not yet");
        for i in 0..(KEPT as u64 + 5) {
            text.push_str(&jsonl_line(Path::new(&format!("/g/{i}")), at(10_000 + i)));
        }
        let cut = trim_jsonl(&text).unwrap();
        let kept = parse_jsonl(&cut);
        assert_eq!(kept.len(), KEPT);
        assert_eq!(kept.last().unwrap(), &(PathBuf::from(format!("/g/{}", KEPT + 4)), at(10_000 + KEPT as u64 + 4)), "newest last, as appended");
    }
}
