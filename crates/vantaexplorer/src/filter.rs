//! What the filter bar lets through: names matching what is typed, plainly or by letters that
//! begin words (`rank`), and entries of one kind (`Kind`). HDR is a kind too, known only once a
//! file's header has been read (`probe`), so that filter shows what is known and lets the rest
//! in as they are read.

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
    /// Pictures and videos brighter than SDR: PQ, HLG, scene-linear, or with a gain map.
    Hdr,
}

impl Kind {
    pub const ALL: [Kind; 8] = [Kind::Folders, Kind::Images, Kind::Videos, Kind::Audio, Kind::Documents, Kind::Archives, Kind::Code, Kind::Hdr];

    pub fn title(self) -> &'static str {
        match self {
            Kind::Folders => "Folders",
            Kind::Images => "Images",
            Kind::Videos => "Videos",
            Kind::Audio => "Audio",
            Kind::Documents => "Documents",
            Kind::Archives => "Archives",
            Kind::Code => "Code",
            Kind::Hdr => "HDR",
        }
    }

    /// Whether `e` is of this kind: folders by being one, archives as Extract knows them, HDR by
    /// what its header says (asked for here, so every candidate in the folder is read, not only
    /// the ones on screen), the rest by their extension.
    pub fn holds(self, e: &Entry) -> bool {
        if self == Kind::Folders {
            return e.is_dir;
        }
        if self == Kind::Hdr {
            return crate::columns::hdr_state(e, true) == Some(true);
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
            Kind::Folders | Kind::Archives | Kind::Hdr => &[],
        };
        list.contains(&ext.as_str())
    }
}

/// What is typed in the filter or the search, taken apart: words to look for, and conditions on
/// the files written as `ext:pdf` (or `ext:jpg,png`), `size:>10m` (`<`, `>`, with b, k, m, g or t),
/// and `mod:<7d` (changed less than seven days ago; `>` for longer ago; h, d, w, mo or y, days
/// when bare). The conditions can stand anywhere among the words.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Query {
    /// The words, lowercase, as typed between the conditions.
    pub text: String,
    pub ext: Vec<String>,
    pub size: Option<(std::cmp::Ordering, u64)>,
    pub modified: Option<(std::cmp::Ordering, std::time::Duration)>,
}

impl Query {
    pub fn parse(typed: &str) -> Query {
        let mut q = Query::default();
        let mut words = Vec::new();
        for token in typed.split_whitespace() {
            let lower = token.to_lowercase();
            let taken = if let Some(v) = lower.strip_prefix("ext:") {
                q.ext.extend(v.split(',').map(|e| e.trim_start_matches('.').to_string()).filter(|e| !e.is_empty()));
                true
            } else if let Some(v) = lower.strip_prefix("size:") {
                q.size = bound(v, size_unit);
                q.size.is_some()
            } else if let Some(v) = lower.strip_prefix("mod:") {
                q.modified = bound(v, age_unit);
                q.modified.is_some()
            } else {
                false
            };
            // Half typed ("size:>"), it is still a word until it means something.
            if !taken && !lower.starts_with("ext:") {
                words.push(lower);
            }
        }
        q.text = words.join(" ");
        q
    }

    /// Whether `e` meets the conditions (the words are matched elsewhere). A folder has no
    /// extension, and its size is not known here, so those leave folders out.
    pub fn passes(&self, e: &Entry) -> bool {
        self.passes_name(&e.path.file_name().unwrap_or_default().to_string_lossy(), e.is_dir) && self.passes_facts(e)
    }

    /// The conditions the name alone answers.
    pub fn passes_name(&self, file: &str, is_dir: bool) -> bool {
        if self.ext.is_empty() {
            return true;
        }
        let file = file.to_lowercase();
        !is_dir && self.ext.iter().any(|x| file.strip_suffix(x.as_str()).is_some_and(|stem| stem.ends_with('.')))
    }

    /// The conditions that take the file's size and date.
    pub fn passes_facts(&self, e: &Entry) -> bool {
        if let Some((cmp, limit)) = self.size {
            if e.is_dir || e.size.cmp(&limit) != cmp {
                return false;
            }
        }
        if let Some((cmp, limit)) = self.modified {
            let Some(age) = e.modified.and_then(|m| m.elapsed().ok()) else { return false };
            if age.cmp(&limit) != cmp {
                return false;
            }
        }
        true
    }
}

/// `>10m`, `<7d`: the comparison and the amount, its unit read by `unit`.
fn bound<T>(v: &str, unit: fn(f64, &str) -> Option<T>) -> Option<(std::cmp::Ordering, T)> {
    let (cmp, rest) = match v.chars().next()? {
        '>' => (std::cmp::Ordering::Greater, &v[1..]),
        '<' => (std::cmp::Ordering::Less, &v[1..]),
        _ => return None,
    };
    let split = rest.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(rest.len());
    let n: f64 = rest[..split].parse().ok()?;
    Some((cmp, unit(n, &rest[split..])?))
}

fn size_unit(n: f64, unit: &str) -> Option<u64> {
    let mult: f64 = match unit {
        "" | "b" => 1.0,
        "k" | "kb" => 1024.0,
        "m" | "mb" => 1024.0 * 1024.0,
        "g" | "gb" => 1024.0 * 1024.0 * 1024.0,
        "t" | "tb" => 1024.0 * 1024.0 * 1024.0 * 1024.0,
        _ => return None,
    };
    Some((n * mult) as u64)
}

fn age_unit(n: f64, unit: &str) -> Option<std::time::Duration> {
    let hours: f64 = match unit {
        "h" => 1.0,
        "" | "d" => 24.0,
        "w" => 24.0 * 7.0,
        "mo" => 24.0 * 30.0,
        "y" => 24.0 * 365.0,
        _ => return None,
    };
    Some(std::time::Duration::from_secs_f64(n * hours * 3600.0))
}

thread_local! {
    static PARSED: std::cell::RefCell<(String, Query)> = std::cell::RefCell::new((String::new(), Query::default()));
}

/// `typed` taken apart, kept from the last time: the filter asks once per entry.
pub fn query(typed: &str) -> Query {
    PARSED.with(|p| {
        let mut p = p.borrow_mut();
        if p.0 != typed {
            *p = (typed.to_string(), Query::parse(typed));
        }
        p.1.clone()
    })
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

    #[test]
    fn conditions_are_taken_out_of_what_is_typed() {
        use std::cmp::Ordering::{Greater, Less};
        let q = Query::parse("Faktura ext:PDF,.docx size:>1.5m mod:<30d 2026");
        assert_eq!(q.text, "faktura 2026");
        assert_eq!(q.ext, ["pdf", "docx"]);
        assert_eq!(q.size, Some((Greater, 1_572_864)));
        assert_eq!(q.modified, Some((Less, std::time::Duration::from_secs(30 * 86_400))));
        // Half typed, it is a word until it means something; a word with a colon stays one.
        assert_eq!(Query::parse("size:>").text, "size:>");
        assert_eq!(Query::parse("12:30").text, "12:30");
        assert_eq!(Query::parse("plain words"), Query { text: "plain words".into(), ..Default::default() });
    }

    #[test]
    fn conditions_let_through_what_meets_them() {
        let now = std::time::SystemTime::now();
        let e = |name: &str, size: u64, days: u64, dir: bool| Entry {
            name: name.into(),
            path: std::path::PathBuf::from("/x").join(name),
            is_dir: dir,
            is_symlink: false,
            size,
            modified: Some(now - std::time::Duration::from_secs(days * 86_400)),
            hidden: false,
            meta: Default::default(),
        };
        let q = Query::parse("ext:pdf size:>1m mod:<7d");
        assert!(q.passes(&e("a.PDF", 2 << 20, 1, false)));
        assert!(!q.passes(&e("a.pdf", 1000, 1, false)), "too small");
        assert!(!q.passes(&e("a.pdf", 2 << 20, 30, false)), "too old");
        assert!(!q.passes(&e("a.txt", 2 << 20, 1, false)), "another kind");
        assert!(!q.passes(&e("pdf", 2 << 20, 1, true)), "a folder");
        assert!(Query::parse("mod:>1y").passes(&e("old.txt", 0, 400, false)));
    }

    #[test]
    fn hdr_lets_through_what_is_known_to_be_hdr_and_the_rest_once_read() {
        use crate::probe::{insert_known, Kind as P, Value};
        use vanta_hdr::decode::ColorInfo;
        use vanta_hdr::{Primaries, Tf};
        let e = |name: &str| Entry {
            name: name.into(),
            path: std::path::PathBuf::from("/nowhere/vx-hdr-filter").join(name),
            is_dir: false,
            is_symlink: false,
            size: 0,
            modified: None,
            hidden: false,
            meta: Default::default(),
        };
        let pq = ColorInfo { tf: Tf::Pq, primaries: Some(Primaries::Bt2020), gain_map: false, max_nits: None };
        let sdr = ColorInfo { tf: Tf::Srgb, primaries: Some(Primaries::Bt709), gain_map: false, max_nits: None };
        let (hdr, plain, later, text) = (e("sunset.avif"), e("cat.jpg"), e("clip.mkv"), e("notes.txt"));
        insert_known(&hdr.path, P::Color, 0, Value::Color(pq));
        insert_known(&plain.path, P::Color, 0, Value::Color(sdr));
        assert!(Kind::Hdr.holds(&hdr));
        assert!(!Kind::Hdr.holds(&plain));
        // Not read yet: left out for now, and asked for.
        assert!(!Kind::Hdr.holds(&later));
        assert!(!Kind::Hdr.holds(&text));
        insert_known(&later.path, P::Color, 0, Value::Color(pq));
        assert!(Kind::Hdr.holds(&later));
        assert_eq!(crate::columns::hdr_state(&text, false), Some(false), "a text file is never read");
    }
}
