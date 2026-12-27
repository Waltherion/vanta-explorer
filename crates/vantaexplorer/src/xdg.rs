//! The comment and the tags a file or folder carries with it, in the extended attributes
//! freedesktop.org names (`user.xdg.comment`, `user.xdg.tags`), where Dolphin and Gwenview keep
//! them too. Read in the background as rows come into view (`probe::Kind::Attrs`), and written
//! through the file operations (`fileops::OpKind::SetAttr`), so Ctrl+Z gives the old ones back.
//!
//! They stay with the file when it is moved on a drive that has extended attributes, and are
//! not there at all on one without (FAT, most network mounts).

use std::path::{Path, PathBuf};

use rustix::io::Errno;

/// Which attribute.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Attr {
    Comment,
    Tags,
}

impl Attr {
    fn name(self) -> &'static str {
        match self {
            Attr::Comment => "user.xdg.comment",
            Attr::Tags => "user.xdg.tags",
        }
    }
}

/// One attribute of one file as it is to be; None: taken away.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    pub path: PathBuf,
    pub attr: Attr,
    pub value: Option<String>,
}

/// Both, as the listing shows them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Attrs {
    pub comment: String,
    pub tags: Vec<String>,
}

pub fn read(path: &Path) -> Attrs {
    Attrs {
        comment: get(path, Attr::Comment).unwrap_or_default(),
        tags: get(path, Attr::Tags).map(|t| split_tags(&t)).unwrap_or_default(),
    }
}

/// The attribute's text; None when there is none, or it cannot be read.
pub fn get(path: &Path, attr: Attr) -> Option<String> {
    // Nearly all are short; the kernel's limit is 64 KiB.
    for room in [1024, 64 * 1024] {
        let mut buf = vec![0u8; room];
        match rustix::fs::getxattr(path, attr.name(), &mut buf[..]) {
            Ok(n) => {
                buf.truncate(n);
                let text = String::from_utf8_lossy(&buf).trim_end_matches('\0').to_string();
                return (!text.is_empty()).then_some(text);
            }
            Err(Errno::RANGE) => continue,
            Err(_) => return None,
        }
    }
    None
}

/// Makes the change, and says in words why it could not.
pub fn set(change: &Change) -> Result<(), String> {
    let name = change.attr.name();
    let done = match change.value.as_deref().filter(|v| !v.is_empty()) {
        Some(v) => rustix::fs::setxattr(&change.path, name, v.as_bytes(), rustix::fs::XattrFlags::empty()),
        None => match rustix::fs::removexattr(&change.path, name) {
            Err(Errno::NODATA) => Ok(()),
            r => r,
        },
    };
    done.map_err(|e| match e {
        Errno::NOTSUP => "the drive it is on keeps no comments or tags".into(),
        Errno::NOSPC | Errno::DQUOT | Errno::TOOBIG => "there is no room for it beside the file".into(),
        Errno::PERM | Errno::ACCESS => "you may not write to it".into(),
        Errno::ROFS => "the drive it is on is read-only".into(),
        e => e.to_string(),
    })
}

/// The comment and tags of `from` put on `to`, a copy of it. A drive that keeps none loses them,
/// as it does other things the file had.
pub fn carry(from: &Path, to: &Path) {
    for attr in [Attr::Comment, Attr::Tags] {
        if let Some(v) = get(from, attr) {
            let _ = rustix::fs::setxattr(to, attr.name(), v.as_bytes(), rustix::fs::XattrFlags::empty());
        }
    }
}

/// Whether a comment or tags may be written to `path`: it may be written to itself. Not a
/// promise that the drive keeps them (`set`).
pub fn writable(path: &Path) -> bool {
    rustix::fs::access(path, rustix::fs::Access::WRITE_OK).is_ok()
}

/// `"a, b"` as the tags in it, in the order written, each once.
pub fn split_tags(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for t in text.split(',').map(str::trim).filter(|t| !t.is_empty()) {
        if !out.iter().any(|o| o == t) {
            out.push(t.to_string());
        }
    }
    out
}

/// A comment on one line, for a column.
pub fn one_line(comment: &str) -> String {
    comment.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The stamp what is read is good for: an attribute changes when the file was last changed in
/// any way (ctime), not when its contents were (mtime).
pub fn stamp(meta: &std::fs::Metadata) -> u64 {
    use std::os::unix::fs::MetadataExt;
    (meta.ctime().max(0) as u64).wrapping_mul(1_000_000_000).wrapping_add(meta.ctime_nsec().max(0) as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attributes_go_in_and_come_out() {
        let dir = std::env::temp_dir().join(format!("vx-xdg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("a file.txt");
        std::fs::write(&f, "x").unwrap();
        assert_eq!(read(&f), Attrs::default());
        let put = |attr, value: Option<&str>| set(&Change { path: f.clone(), attr, value: value.map(String::from) });
        if let Err(e) = put(Attr::Comment, Some("Fra ferien: æøå\nlinje to")) {
            // A temporary folder without extended attributes has nothing to test, and says so.
            assert_eq!(e, "the drive it is on keeps no comments or tags");
            return;
        }
        let before = stamp(&std::fs::metadata(&f).unwrap());
        put(Attr::Tags, Some("holiday, 2026,holiday")).unwrap();
        assert!(stamp(&std::fs::metadata(&f).unwrap()) >= before);
        let a = read(&f);
        assert_eq!(a.comment, "Fra ferien: æøå\nlinje to");
        assert_eq!(one_line(&a.comment), "Fra ferien: æøå linje to");
        assert_eq!(a.tags, ["holiday", "2026"]);
        // Longer than the first try has room for.
        let long = "ord ".repeat(500);
        if put(Attr::Comment, Some(&long)).is_ok() {
            assert_eq!(get(&f, Attr::Comment).as_deref(), Some(long.as_str()));
        }
        put(Attr::Comment, None).unwrap();
        put(Attr::Comment, None).unwrap();
        put(Attr::Tags, Some("")).unwrap();
        assert_eq!(read(&f), Attrs::default());
        assert!(set(&Change { path: dir.join("gone"), attr: Attr::Tags, value: Some("x".into()) }).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tags_are_read_as_dolphin_writes_them() {
        assert_eq!(split_tags("work,to do, ,æble/grøn,work"), ["work", "to do", "æble/grøn"]);
        assert!(split_tags("").is_empty());
    }
}
