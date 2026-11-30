//! What the filter bar lets through: names matching what is typed, plainly or by letters that
//! begin words (`rank`), and entries of one kind (`Kind`).

use crate::model::Entry;

/// A kind of file the list can be narrowed to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Folders,
    Images,
    Videos,
    Audio,
    Documents,
    Archives,
    Code,
}

impl Kind {
    pub const ALL: [Kind; 7] = [Kind::Folders, Kind::Images, Kind::Videos, Kind::Audio, Kind::Documents, Kind::Archives, Kind::Code];

    pub fn title(self) -> &'static str {
        match self {
            Kind::Folders => "Folders",
            Kind::Images => "Images",
            Kind::Videos => "Videos",
            Kind::Audio => "Audio",
            Kind::Documents => "Documents",
            Kind::Archives => "Archives",
            Kind::Code => "Code",
        }
    }

    /// Whether `e` is of this kind: folders by being one, archives as Extract knows them, the
    /// rest by their extension.
    pub fn holds(self, e: &Entry) -> bool {
        if self == Kind::Folders {
            return e.is_dir;
        }
        if e.is_dir {
            return false;
        }
        if self == Kind::Archives {
            return crate::fileops::is_archive(&e.path);
        }
        let ext = match e.name.rsplit_once('.') {
            Some((stem, ext)) if !stem.is_empty() => ext.to_ascii_lowercase(),
            _ => return false,
        };
        let list: &[&str] = match self {
            Kind::Images => &[
                "png", "jpg", "jpeg", "gif", "webp", "avif", "heic", "heif", "jxl", "bmp", "tif", "tiff", "svg", "ico",
                "exr", "hdr", "raw", "cr2", "cr3", "nef", "arw", "dng", "psd", "kra", "xcf",
            ],
            Kind::Videos => &["mp4", "mkv", "webm", "mov", "avi", "m4v", "wmv", "flv", "ts", "m2ts", "mpg", "mpeg", "3gp", "ogv"],
            Kind::Audio => &["mp3", "flac", "ogg", "opus", "wav", "m4a", "aac", "wma", "alac", "aiff", "ape", "mka"],
            Kind::Documents => &[
                "pdf", "doc", "docx", "odt", "rtf", "txt", "md", "xls", "xlsx", "ods", "csv", "ppt", "pptx", "odp", "epub",
                "djvu", "tex",
            ],
            Kind::Code => &[
                "rs", "py", "js", "mjs", "ts", "tsx", "jsx", "c", "h", "cc", "cpp", "hpp", "cs", "go", "java", "kt", "swift",
                "rb", "php", "lua", "sh", "bash", "fish", "zsh", "pl", "zig", "nim", "hs", "ml", "sql", "html", "css",
                "scss", "json", "jsonc", "toml", "yaml", "yml", "xml", "ini", "conf", "nix", "glsl", "frag", "vert", "wgsl",
                "hlsl", "cmake", "mk", "gradle", "vue", "svelte", "dart", "r", "jl", "ex", "exs", "el", "vim",
            ],
            Kind::Folders | Kind::Archives => &[],
        };
        list.contains(&ext.as_str())
    }
}

/// How `name` matches `typed` (already lowercase): 0 when it holds it as it is typed, 1 when
/// its letters are found in order, each going on from the one before or beginning a word
/// ("vet" in "Vanta Explorer Test", "batren" in "batch_rename"), `None` when not at all.
pub fn rank(name: &str, typed: &str) -> Option<u8> {
    if typed.is_empty() || name.to_lowercase().contains(typed) {
        return Some(0);
    }
    let chars: Vec<char> = name.chars().collect();
    // Where words begin: after anything not a letter or digit, at a capital after a small
    // letter (camelCase), and where digits begin or end.
    let starts: Vec<bool> = (0..chars.len())
        .map(|i| {
            i == 0 || {
                let (a, b) = (chars[i - 1], chars[i]);
                !a.is_alphanumeric() || (a.is_lowercase() && b.is_uppercase()) || (a.is_ascii_digit() != b.is_ascii_digit())
            }
        })
        .collect();
    let lower: Vec<char> = chars.iter().map(|c| c.to_lowercase().next().unwrap_or(*c)).collect();
    let query: Vec<char> = typed.chars().filter(|c| !c.is_whitespace()).collect();
    let mut failed = std::collections::HashSet::new();
    word_match(&query, &lower, &starts, 0, None, &mut failed).then_some(1)
}

/// Whether `q` from `qi` on is found after position `last` (the letter matched before), each
/// letter right after the one before it or at a word start. `failed` remembers what was tried.
fn word_match(q: &[char], t: &[char], starts: &[bool], qi: usize, last: Option<usize>, failed: &mut std::collections::HashSet<(usize, Option<usize>)>) -> bool {
    if qi == q.len() {
        return true;
    }
    if failed.contains(&(qi, last)) {
        return false;
    }
    let from = last.map_or(0, |l| l + 1);
    // Going on from the letter before.
    if last.is_some() && from < t.len() && t[from] == q[qi] && word_match(q, t, starts, qi + 1, Some(from), failed) {
        return true;
    }
    // Or beginning a word further on.
    for p in from..t.len() {
        if starts[p] && t[p] == q[qi] && word_match(q, t, starts, qi + 1, Some(p), failed) {
            return true;
        }
    }
    failed.insert((qi, last));
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_then_by_word_starts() {
        assert_eq!(rank("Vanta Explorer Test Folder", "explorer"), Some(0));
        assert_eq!(rank("Vanta Explorer Test Folder", "vet"), Some(1));
        assert_eq!(rank("batch_rename.rs", "batren"), Some(1));
        assert_eq!(rank("myFileName.txt", "mfn"), Some(1));
        assert_eq!(rank("IMG_2024_05.jpg", "img2024"), Some(1));
        // Letters inside words, out of order, or not there: no match.
        assert_eq!(rank("Explorer", "plr"), None);
        assert_eq!(rank("Vanta Explorer", "ev"), None);
        assert_eq!(rank("notes.md", "xyz"), None);
    }

    #[test]
    fn kinds_by_extension() {
        let e = |name: &str, dir: bool| Entry {
            name: name.into(),
            path: std::path::PathBuf::from("/x").join(name),
            is_dir: dir,
            is_symlink: false,
            size: 0,
            modified: None,
            hidden: false,
            meta: Default::default(),
        };
        assert!(Kind::Images.holds(&e("a.JPG", false)));
        assert!(Kind::Archives.holds(&e("b.tar.zst", false)));
        assert!(Kind::Folders.holds(&e("c", true)));
        assert!(!Kind::Images.holds(&e("photos.jpg", true)));
        assert!(!Kind::Code.holds(&e(".rs", false)));
        assert!(Kind::Code.holds(&e("main.rs", false)));
    }
}
