//! The list's columns beyond Name, Size and Modified (the `columns` setting): what each is
//! called, what it shows for an entry, and how it sorts. The free ones read what the listing
//! already has (`model::Meta`); the others are read from the files in the background
//! (`probe`), as they come into view.

use crate::model::Entry;
use std::cmp::Ordering;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Column {
    /// Always there.
    Size,
    /// Always there.
    Modified,
    Type,
    Extension,
    Created,
    Accessed,
    Permissions,
    Owner,
    Group,
    Target,
    Items,
    Dimensions,
    Duration,
    /// A picture's or video's transfer function, primaries and peak brightness.
    Color,
    Pages,
    Git,
    Usage,
    /// The comment the file carries (`xdg`).
    Comment,
    /// In the trash: the folder an item was trashed from.
    DeletedFrom,
    /// In the trash: when it was trashed.
    DeletedOn,
    /// In Recent Files and under a tag: the folder a file is in.
    Location,
    /// In Recent Files: when it was last opened, or came into Downloads.
    Used,
}

impl Column {
    /// The ones that can be ticked, in the order the titles' menu lists them.
    pub const OPTIONAL: [Column; 16] = [
        Column::Type,
        Column::Extension,
        Column::Created,
        Column::Accessed,
        Column::Permissions,
        Column::Owner,
        Column::Group,
        Column::Target,
        Column::Items,
        Column::Dimensions,
        Column::Duration,
        Column::Color,
        Column::Pages,
        Column::Git,
        Column::Usage,
        Column::Comment,
    ];

    /// The column a setting names (`"type"`, `"permissions"` ...). The trash's own are not
    /// set: the trash shows them by itself.
    pub fn parse(id: &str) -> Option<Self> {
        Some(match id.trim().to_ascii_lowercase().as_str() {
            "type" => Column::Type,
            "extension" => Column::Extension,
            "created" => Column::Created,
            "accessed" => Column::Accessed,
            "permissions" => Column::Permissions,
            "owner" => Column::Owner,
            "group" => Column::Group,
            "target" => Column::Target,
            "items" => Column::Items,
            "dimensions" => Column::Dimensions,
            "duration" => Column::Duration,
            "color" => Column::Color,
            "pages" => Column::Pages,
            "git" => Column::Git,
            "usage" => Column::Usage,
            "comment" => Column::Comment,
            _ => return None,
        })
    }

    /// Its name in the settings, and in the saved session for the trash's own.
    pub fn id(self) -> &'static str {
        match self {
            Column::Size => "size",
            Column::Modified => "modified",
            Column::Type => "type",
            Column::Extension => "extension",
            Column::Created => "created",
            Column::Accessed => "accessed",
            Column::Permissions => "permissions",
            Column::Owner => "owner",
            Column::Group => "group",
            Column::Target => "target",
            Column::Items => "items",
            Column::Dimensions => "dimensions",
            Column::Duration => "duration",
            Column::Color => "color",
            Column::Pages => "pages",
            Column::Git => "git",
            Column::Usage => "usage",
            Column::Comment => "comment",
            Column::DeletedFrom => "deletedFrom",
            Column::DeletedOn => "deletedOn",
            Column::Location => "location",
            Column::Used => "used",
        }
    }

    /// `parse`, and the trash's own too (`id`).
    pub fn parse_any(id: &str) -> Option<Self> {
        match id {
            "size" => Some(Column::Size),
            "modified" => Some(Column::Modified),
            "deletedFrom" => Some(Column::DeletedFrom),
            "deletedOn" => Some(Column::DeletedOn),
            "location" => Some(Column::Location),
            "used" => Some(Column::Used),
            _ => Self::parse(id),
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Column::Size => "Size",
            Column::Modified => "Modified",
            Column::Type => "Type",
            Column::Extension => "Ext",
            Column::Created => "Created",
            Column::Accessed => "Accessed",
            Column::Permissions => "Permissions",
            Column::Owner => "Owner",
            Column::Group => "Group",
            Column::Target => "Link to",
            Column::Items => "Items",
            Column::Dimensions => "Dimensions",
            Column::Duration => "Duration",
            Column::Color => "Color",
            Column::Pages => "Pages",
            Column::Git => "Git",
            Column::Usage => "Usage",
            Column::Comment => "Comment",
            Column::DeletedFrom => "Deleted from",
            Column::DeletedOn => "Deleted",
            Column::Location => "Folder",
            Column::Used => "When",
        }
    }

    /// Numbers, aligned on their right so the digits line up.
    pub fn right_aligned(self) -> bool {
        matches!(self, Column::Size | Column::Items | Column::Dimensions | Column::Duration | Column::Pages)
    }

    /// The widest that is usual for it, to measure the column by (`ColNeed`); longer text is
    /// cut short. None: a fixed width, `fixed_width`.
    pub fn sample(self, date_format: &str) -> Option<String> {
        let date = || crate::model::format_mtime(Some(std::time::SystemTime::now()), date_format);
        Some(match self {
            Column::Size => "1023.9 MiB".into(),
            Column::Modified => date(),
            Column::Type => "Markdown document".into(),
            Column::Extension => "jpeg".into(),
            Column::Created | Column::Accessed | Column::DeletedOn | Column::Used => date(),
            Column::Permissions => "rwxr-xr-x".into(),
            Column::Owner | Column::Group => "walther".into(),
            Column::Target => "/usr/share/applications".into(),
            Column::Items => "10000 items".into(),
            Column::Dimensions => "10000 × 10000".into(),
            Column::Duration => "10:00:00".into(),
            Column::Color => "HLG · BT.2020 · 1000 nits".into(),
            Column::Pages => "10000".into(),
            Column::Git => "untracked".into(),
            Column::DeletedFrom | Column::Location => "~/Documents/Projects".into(),
            Column::Comment => "A note about the file, as long".into(),
            Column::Usage => return None,
        })
    }

    /// The width of a column without text to measure (`sample`).
    pub fn fixed_width(self) -> f32 {
        match self {
            Column::Usage => 110.0,
            _ => 80.0,
        }
    }

    /// Whether a click on its title sorts by it: all but Color and Comment. The ones read in the background
    /// (`probed`) sort as their values come in.
    pub fn sortable(self) -> bool {
        !matches!(self, Column::Color | Column::Comment)
    }

    /// Read in the background (`probe`), and sorted by what has been read (`probe_order`).
    pub fn probed(self) -> bool {
        matches!(self, Column::Items | Column::Dimensions | Column::Duration | Column::Pages | Column::Git)
    }

    /// Sorted by the text it shows, worked out once per entry (`Listing::apply_sort`).
    pub fn sorts_by_text(self) -> bool {
        matches!(self, Column::Type | Column::Extension | Column::Owner | Column::Group)
    }

    /// The order it sorts in, ties by name in the caller. Usage sorts as Size does.
    pub fn compare(self, a: &Entry, b: &Entry) -> Ordering {
        match self {
            Column::Size => a.size.cmp(&b.size),
            Column::Modified => a.modified.cmp(&b.modified),
            Column::Type => type_name(a).cmp(&type_name(b)),
            Column::Extension => extension(a).cmp(&extension(b)),
            Column::Created => a.meta.created.cmp(&b.meta.created),
            Column::Accessed => a.meta.accessed.cmp(&b.meta.accessed),
            Column::Permissions => (a.meta.mode & 0o7777).cmp(&(b.meta.mode & 0o7777)),
            Column::Owner => user_name(a.meta.uid).cmp(&user_name(b.meta.uid)),
            Column::Group => group_name(a.meta.gid).cmp(&group_name(b.meta.gid)),
            Column::Target => a.meta.target.cmp(&b.meta.target),
            Column::Usage => a.size.cmp(&b.size),
            Column::DeletedFrom => a.meta.trashed.as_ref().map(|t| &t.0).cmp(&b.meta.trashed.as_ref().map(|t| &t.0)),
            Column::DeletedOn => a.meta.trashed.as_ref().map(|t| t.1).cmp(&b.meta.trashed.as_ref().map(|t| t.1)),
            Column::Location => a.path.parent().cmp(&b.path.parent()),
            Column::Used => a.meta.used.cmp(&b.meta.used),
            Column::Items | Column::Dimensions | Column::Duration | Column::Color | Column::Pages | Column::Git | Column::Comment => Ordering::Equal,
        }
    }

    /// What it shows for `e`, for the free ones. None for the ones read in the background
    /// (`probe`) and for Usage, which is drawn.
    pub fn text(self, e: &Entry, date_format: &str) -> Option<String> {
        let date = |t| crate::model::format_mtime(t, date_format);
        Some(match self {
            Column::Size if e.is_dir => match SHOW_FOLDER_SIZES.load(std::sync::atomic::Ordering::Relaxed) {
                true => folder_size_text(e),
                false => String::new(),
            },
            Column::Size => crate::model::human_size(e.size),
            Column::Modified => date(e.modified),
            Column::Type => type_name(e),
            Column::Extension => extension(e),
            Column::Created => date(e.meta.created),
            Column::Accessed => date(e.meta.accessed),
            Column::Permissions => permissions(e.meta.mode),
            Column::Owner => user_name(e.meta.uid),
            Column::Group => group_name(e.meta.gid),
            Column::Target => e.meta.target.as_ref().map(|t| t.to_string_lossy().into_owned()).unwrap_or_default(),
            Column::DeletedFrom => e.meta.trashed.as_ref().and_then(|t| t.0.parent()).map(home_short).unwrap_or_default(),
            Column::DeletedOn => e.meta.trashed.as_ref().map(|t| date(Some(t.1))).unwrap_or_default(),
            Column::Location => e.path.parent().map(home_short).unwrap_or_default(),
            Column::Used => date(e.meta.used),
            Column::Items | Column::Dimensions | Column::Duration | Column::Color | Column::Pages | Column::Git | Column::Usage | Column::Comment => return None,
        })
    }
}

/// What a cell shows for `e` in `folder`: the free columns from what the listing read, the
/// others from what has been read in the background (`probe`), with `ask` asked for when not
/// yet (a row drawn; measuring a column only looks). Empty when there is nothing to show (yet).
/// `git_stamp` is the folder listing's generation.
pub fn cell_text(c: Column, e: &Entry, date_format: &str, folder: &Path, git_stamp: u64, ask: bool) -> String {
    use crate::probe::{stamp, Kind, Value};
    let get = |p: &Path, k: Kind, st: u64| if ask { crate::probe::get(p, k, st) } else { crate::probe::known(p, k, st) };
    if let Some(t) = c.text(e, date_format) {
        return t;
    }
    let st = stamp(e.modified);
    match c {
        Column::Items if e.is_dir => match get(&e.path, Kind::Items, st) {
            Some(Value::Count(1)) => "1 item".into(),
            Some(Value::Count(n)) => format!("{n} items"),
            _ => String::new(),
        },
        Column::Dimensions | Column::Duration if !e.is_dir && is_media(e) => match get(&e.path, Kind::Media, st) {
            Some(Value::Media(Some((w, h)), ..)) if c == Column::Dimensions => format!("{w} × {h}"),
            Some(Value::Media(_, Some(secs), _)) if c == Column::Duration => duration(secs),
            _ => String::new(),
        },
        Column::Color if may_be_hdr(e) => match get(&e.path, Kind::Color, st) {
            Some(Value::Color(info)) => color_text(&info),
            _ => String::new(),
        },
        Column::Pages if !e.is_dir && extension(e) == "pdf" => match get(&e.path, Kind::Pages, st) {
            Some(Value::Pages(n)) => n.to_string(),
            _ => String::new(),
        },
        Column::Git => match get(folder, Kind::Git, git_stamp) {
            // By the entry's name in `folder`: a row in a folder open in the tree is named by its
            // path from the tab's folder, and is looked up in its own folder by its own name.
            Some(Value::Git(states)) => states
                .get(e.name.as_str())
                .or_else(|| e.path.file_name().and_then(|n| states.get(n.to_str()?)))
                .map(|s| s.to_string())
                .unwrap_or_default(),
            _ => String::new(),
        },
        Column::Comment => match get(&e.path, Kind::Attrs, e.meta.changed) {
            Some(Value::Attrs(a)) => crate::xdg::one_line(&a.comment),
            _ => String::new(),
        },
        _ => String::new(),
    }
}

/// What `e` sorts by in a column read in the background (`probed`): a folder's items, a
/// picture's or video's pixels, a length, pages, or a git state (conflicts first, then
/// changes, untracked last). None when there is nothing, or it has not been read yet; with
/// `ask`, what has not been read is asked for. `git_stamp` is the listing's generation.
pub fn probe_order(c: Column, e: &Entry, folder: &Path, git_stamp: u64, ask: bool) -> Option<f64> {
    use crate::probe::{stamp, Kind, Value};
    let get = |p: &Path, k: Kind, st: u64| if ask { crate::probe::get(p, k, st) } else { crate::probe::known(p, k, st) };
    let st = stamp(e.modified);
    match c {
        Column::Items if e.is_dir => match get(&e.path, Kind::Items, st)? {
            Value::Count(n) => Some(n as f64),
            _ => None,
        },
        Column::Dimensions | Column::Duration if !e.is_dir && is_media(e) => match get(&e.path, Kind::Media, st)? {
            Value::Media(Some((w, h)), ..) if c == Column::Dimensions => Some(w as f64 * h as f64 + w as f64 / 1e6),
            Value::Media(_, Some(secs), _) if c == Column::Duration => Some(secs),
            _ => None,
        },
        Column::Pages if !e.is_dir && extension(e) == "pdf" => match get(&e.path, Kind::Pages, st)? {
            Value::Pages(n) => Some(n as f64),
            _ => None,
        },
        Column::Git => match get(folder, Kind::Git, git_stamp)? {
            Value::Git(states) => {
                let state = states.get(e.name.as_str()).or_else(|| e.path.file_name().and_then(|n| states.get(n.to_str()?)))?;
                let rank = ["conflict", "modified", "deleted", "staged", "added", "untracked"].iter().position(|s| s == state).unwrap_or(1);
                Some(rank as f64)
            }
            _ => None,
        },
        _ => None,
    }
}

/// Whether `e` can have a value in `c` (a probed column): a file has no items, a folder no
/// pages. What cannot is not waited for before the sort is final.
fn may_have(c: Column, e: &Entry) -> bool {
    match c {
        Column::Items => e.is_dir,
        Column::Dimensions | Column::Duration => !e.is_dir && is_media(e),
        Column::Pages => !e.is_dir && extension(e) == "pdf",
        _ => true,
    }
}

/// A listing sorted by a column read in the background: every entry's value asked for, not
/// only the rows in view, and the listing sorted again as they come in, at most a few times a
/// second so the rows do not jump about under the pointer while many arrive. The folders open
/// in the tree likewise.
/// Returns whether a sort is held back for now, for a frame to be asked for when it is due.
pub fn sort_as_read(tab: &mut crate::panes::Tab) -> bool {
    let crate::model::SortKey::Extra(c) = tab.listing.sort.key else { return false };
    if !c.probed() {
        return false;
    }
    if resort_as_read(&mut tab.listing, c) {
        tab.tree.touch();
    }
    let mut nested = false;
    for listing in tab.tree.listings_mut() {
        nested |= resort_as_read(listing, c);
    }
    if nested {
        tab.tree.touch();
    }
    tab.listing.probe_rev.is_none() || tab.tree.listings_mut().any(|l| l.probe_rev.is_none())
}

/// `sort_as_read` for one listing. Returns whether it was sorted again.
fn resort_as_read(listing: &mut crate::model::Listing, c: Column) -> bool {
    let revision = crate::probe::revision();
    if listing.probe_rev == Some(revision) && listing.probe_done {
        return false;
    }
    let folder = listing.path.clone();
    let mut known = 0;
    let mut wanted = 0;
    for e in listing.entries.iter().filter(|e| may_have(c, e)) {
        wanted += 1;
        // Git is one read for the folder: asking it for every entry would ask it once.
        if probe_order(c, e, &folder, listing.generation, true).is_some() || probe_answered(c, e, &folder, listing.generation) {
            known += 1;
        }
    }
    let done = known == wanted;
    let changed = known != listing.probe_known;
    let due = listing.probe_sorted_at.is_none_or(|t| t.elapsed() >= std::time::Duration::from_millis(400));
    listing.probe_rev = Some(revision);
    listing.probe_done = done;
    if changed && (due || done) {
        listing.probe_known = known;
        listing.probe_sorted_at = Some(std::time::Instant::now());
        listing.apply_sort();
        return true;
    }
    if changed {
        // Not yet: looked at again next frame, when it may be due.
        listing.probe_rev = None;
    }
    false
}

/// Whether the background has read `e` for `c` and found nothing to sort by (not a picture
/// after all, a clean file in git): it is known, and goes last.
fn probe_answered(c: Column, e: &Entry, folder: &Path, git_stamp: u64) -> bool {
    use crate::probe::{known, stamp, Kind};
    let st = stamp(e.modified);
    match c {
        Column::Items => known(&e.path, Kind::Items, st).is_some(),
        Column::Dimensions | Column::Duration => known(&e.path, Kind::Media, st).is_some(),
        Column::Pages => known(&e.path, Kind::Pages, st).is_some(),
        Column::Git => known(folder, Kind::Git, git_stamp).is_some(),
        _ => true,
    }
}

/// A file whose header may say it is HDR, by its name: the pictures vanta-hdr reads a transfer
/// function, a profile or a gain map from, and video. Only these are read for the Color column,
/// the HDR mark and the HDR filter.
pub fn may_be_hdr(e: &Entry) -> bool {
    const EXTS: &[&str] = &["avif", "heic", "heif", "avci", "jxl", "png", "exr", "hdr", "jpg", "jpeg", "webp", "tif", "tiff"];
    !e.is_dir && {
        let ext = extension(e);
        EXTS.contains(&ext.as_str()) || crate::filter::Kind::Videos.holds(e)
    }
}

/// Whether `e` is HDR, once its header has been read (`probe`): `None` until then, and for a
/// file that cannot be. With `ask`, one not read yet is asked for.
pub fn hdr_state(e: &Entry, ask: bool) -> Option<bool> {
    use crate::probe::{stamp, Kind, Value};
    if !may_be_hdr(e) {
        return Some(false);
    }
    let st = stamp(e.modified);
    let v = if ask { crate::probe::get(&e.path, Kind::Color, st) } else { crate::probe::known(&e.path, Kind::Color, st) };
    match v? {
        Value::Color(info) => Some(info.is_hdr()),
        _ => Some(false),
    }
}

/// What the Color column shows: the transfer function ("Gain map" for an SDR picture that has
/// one), the primaries when they are named, and the peak in nits when the file says it.
pub fn color_text(c: &vanta_hdr::decode::ColorInfo) -> String {
    use vanta_hdr::{Primaries, Tf};
    let tf = match c.tf {
        Tf::Pq => "PQ",
        Tf::Hlg => "HLG",
        Tf::Linear => "Linear",
        Tf::Srgb if c.gain_map => "Gain map",
        Tf::Srgb => "SDR",
    };
    let mut parts = vec![tf.to_string()];
    if let Some(p) = c.primaries {
        parts.push(match p {
            Primaries::Bt709 => "BT.709",
            Primaries::Bt2020 => "BT.2020",
            Primaries::DisplayP3 => "P3",
        }.into());
    }
    if let Some(n) = c.max_nits {
        parts.push(format!("{n:.0} nits"));
    }
    parts.join(" · ")
}

/// A picture, video or sound, by its name.
fn is_media(e: &Entry) -> bool {
    crate::apps::mime_by_name(&e.name).is_some_and(|m| m.starts_with("image/") || m.starts_with("video/") || m.starts_with("audio/"))
}

/// `1:02:03`, or `2:03` under an hour.
fn duration(secs: f64) -> String {
    let s = secs.round() as u64;
    let (h, m, s) = (s / 3600, s / 60 % 60, s % 60);
    if h > 0 { format!("{h}:{m:02}:{s:02}") } else { format!("{m}:{s:02}") }
}

/// Frames per second as players write them: `60`, `23.976`, `29.97`, at most three decimals
/// and no trailing zeros.
pub fn frame_rate(fps: f64) -> String {
    let s = format!("{fps:.3}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// The Size column for a folder whose contents are added up: "…" until they are, or what they
/// came to last time with a "~" before it, "—" for one
/// that is not added up (another drive is mounted on it).
pub fn folder_size_text(e: &Entry) -> String {
    use crate::probe::{known, stamp, Kind, Value};
    match known(&e.path, Kind::Tree, stamp(e.modified)) {
        Some(Value::Bytes(b)) => crate::model::human_size(b),
        Some(_) => "—".into(),
        // Last time's, until it has been added up again.
        None => crate::dir_size::remembered(&e.path).map_or_else(|| "…".into(), |t| format!("~{}", crate::model::human_size(t.bytes))),
    }
}

static FILL_SIZES: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static SHOW_FOLDER_SIZES: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether folders are added up (`folderSizes`, or the Usage column), for a listing read
/// again to have the sizes known already before it is first drawn (`fill_new_listing`), and
/// whether the Size column shows them (`folderSizes`).
pub fn set_fill_sizes(fill: bool, show: bool) {
    FILL_SIZES.store(fill, std::sync::atomic::Ordering::Relaxed);
    SHOW_FOLDER_SIZES.store(show, std::sync::atomic::Ordering::Relaxed);
}

/// `set_fill_sizes` for the `folderSizes` setting and the columns shown (`colstate::shown`).
pub fn update_fill(folder_sizes: bool, setting: &[Column]) {
    let usage = crate::colstate::shown(setting).contains(&Column::Usage);
    set_fill_sizes(folder_sizes || usage, folder_sizes);
}

/// A listing just read: the folder sizes already known go in before it is drawn, so sorting by
/// size does not show the folders in the wrong places for a frame.
pub fn fill_new_listing(tab: &mut crate::panes::Tab) {
    if FILL_SIZES.load(std::sync::atomic::Ordering::Relaxed) {
        fill_folder_sizes(tab, false);
    }
}

/// Folders' sizes added up (`probe`) into the listing, and into the folders open in the tree,
/// so the Size column, sorting by it and the Usage bars have them. With `ask`, the ones not
/// known are asked for. Sorted again when it changed anything and the listing is sorted by size.
pub fn fill_folder_sizes(tab: &mut crate::panes::Tab, ask: bool) {
    let by_size = matches!(tab.listing.sort.key, crate::model::SortKey::Size | crate::model::SortKey::Extra(Column::Usage));
    if fill_sizes_in(&mut tab.listing, ask) && by_size {
        tab.listing.apply_sort();
        tab.tree.touch();
    }
    let mut nested = false;
    for listing in tab.tree.listings_mut() {
        if fill_sizes_in(listing, ask) {
            nested = true;
            if by_size {
                listing.apply_sort();
            }
        }
    }
    if nested {
        tab.tree.touch();
    }
}

/// `fill_folder_sizes` for one listing. Returns whether a size changed.
fn fill_sizes_in(listing: &mut crate::model::Listing, ask: bool) -> bool {
    use crate::probe::{get, known, stamp, Kind, Value};
    let mut changed = false;
    for e in listing.entries.iter_mut().filter(|e| e.is_dir) {
        let st = stamp(e.modified);
        let v = if ask { get(&e.path, Kind::Tree, st) } else { known(&e.path, Kind::Tree, st) };
        let bytes = match v {
            Some(Value::Bytes(b)) => Some(b),
            Some(_) => None,
            None => crate::dir_size::remembered(&e.path).map(|t| t.bytes),
        };
        if let Some(b) = bytes {
            if e.size != b {
                e.size = b;
                changed = true;
            }
        }
    }
    changed
}

/// The columns after Name in a folder: Size and Modified, the trash's own in the trash (and
/// Recent Files' own first there), then
/// the ones set, in the order `arranged` puts them (dragged by their titles); one it does not
/// mention goes after the one it follows here.
pub fn for_folder(set: &[Column], folder: &Path, arranged: &[Column]) -> Vec<Column> {
    let mut base = vec![Column::Size, Column::Modified];
    if crate::fileops::in_trash(folder) {
        base.extend([Column::DeletedFrom, Column::DeletedOn]);
    }
    if crate::recent::is_recent(folder) {
        base = vec![Column::Used, Column::Location, Column::Size, Column::Modified];
    }
    if crate::tags::of_place(folder).is_some() {
        base = vec![Column::Location, Column::Size, Column::Modified];
    }
    base.extend(set.iter().copied().filter(|c| !matches!(c, Column::Size | Column::Modified)));
    arrange(&base, arranged)
}

/// `base` in the order `arranged` gives, the ones it leaves out placed after their neighbor in
/// `base` (or first, when that is the first).
fn arrange(base: &[Column], arranged: &[Column]) -> Vec<Column> {
    let mut out: Vec<Column> = arranged.iter().copied().filter(|c| base.contains(c)).collect();
    let mut seen = std::collections::HashSet::new();
    out.retain(|c| seen.insert(*c));
    for (i, c) in base.iter().enumerate() {
        if out.contains(c) {
            continue;
        }
        let at = base[..i].iter().rev().find_map(|p| out.iter().position(|o| o == p)).map_or(0, |p| p + 1);
        out.insert(at, *c);
    }
    out
}

/// `~/Documents` for a folder in the home folder, the path as it is otherwise.
fn home_short(p: &Path) -> String {
    match std::env::var_os("HOME").map(std::path::PathBuf::from).and_then(|h| p.strip_prefix(h).ok().map(Path::to_path_buf)) {
        Some(rest) if rest.as_os_str().is_empty() => "~".into(),
        Some(rest) => format!("~/{}", rest.to_string_lossy()),
        None => p.to_string_lossy().into_owned(),
    }
}

fn extension(e: &Entry) -> String {
    if e.is_dir {
        return String::new();
    }
    Path::new(&e.name).extension().map(|x| x.to_string_lossy().to_lowercase()).unwrap_or_default()
}

/// `rwxr-xr-x` from the mode bits, with the set-id and sticky bits where `ls` shows them.
fn permissions(mode: u32) -> String {
    if mode == 0 {
        return String::new();
    }
    let bit = |m: u32, c: char| if mode & m != 0 { c } else { '-' };
    let special = |exec: bool, set: bool, on: char, off: char| match (exec, set) {
        (true, true) => on,
        (false, true) => off,
        (true, false) => 'x',
        (false, false) => '-',
    };
    [
        bit(0o400, 'r'),
        bit(0o200, 'w'),
        special(mode & 0o100 != 0, mode & 0o4000 != 0, 's', 'S'),
        bit(0o040, 'r'),
        bit(0o020, 'w'),
        special(mode & 0o010 != 0, mode & 0o2000 != 0, 's', 'S'),
        bit(0o004, 'r'),
        bit(0o002, 'w'),
        special(mode & 0o001 != 0, mode & 0o1000 != 0, 't', 'T'),
    ]
    .into_iter()
    .collect()
}

/// What kind of file it is, as the desktop names it ("PNG image", "Markdown document"), from
/// shared-mime-info. Read once per type.
pub fn type_name(e: &Entry) -> String {
    if e.is_dir {
        return "Folder".into();
    }
    let Some(mime) = crate::apps::mime_by_name(&e.name) else {
        return match extension(e) {
            x if x.is_empty() => "File".into(),
            x => format!("{} file", x.to_uppercase()),
        };
    };
    static NAMES: Mutex<Option<HashMap<String, String>>> = Mutex::new(None);
    let mut names = NAMES.lock().unwrap_or_else(|e| e.into_inner());
    let names = names.get_or_insert_with(HashMap::new);
    if let Some(n) = names.get(&mime) {
        return n.clone();
    }
    let name = mime_comment(&mime).unwrap_or_else(|| mime.clone());
    names.insert(mime, name.clone());
    name
}

/// The English description shared-mime-info has for `mime`, from its own file
/// (`/usr/share/mime/image/png.xml`), the first `<comment>` without a language.
fn mime_comment(mime: &str) -> Option<String> {
    let dirs = std::env::var("XDG_DATA_DIRS").unwrap_or_else(|_| "/usr/local/share:/usr/share".into());
    let home = std::env::var("XDG_DATA_HOME").ok().or_else(|| std::env::var("HOME").ok().map(|h| format!("{h}/.local/share")));
    for dir in home.into_iter().chain(dirs.split(':').map(str::to_string)) {
        let Ok(text) = std::fs::read_to_string(format!("{dir}/mime/{mime}.xml")) else { continue };
        let Ok(doc) = roxmltree::Document::parse(&text) else { continue };
        let found = doc
            .descendants()
            .find(|n| n.has_tag_name("comment") && n.attributes().all(|a| a.name() != "lang"))
            .and_then(|n| n.text())
            .map(|t| capitalize(t.trim()));
        if found.is_some() {
            return found;
        }
    }
    None
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => String::new(),
    }
}

/// A user's login name, read once each; the number when there is none.
pub fn user_name(uid: u32) -> String {
    static USERS: Mutex<Option<HashMap<u32, String>>> = Mutex::new(None);
    let mut users = USERS.lock().unwrap_or_else(|e| e.into_inner());
    users
        .get_or_insert_with(HashMap::new)
        .entry(uid)
        .or_insert_with(|| {
            let mut buf = vec![0u8; 4096];
            let mut pwd: libc::passwd = unsafe { std::mem::zeroed() };
            let mut out: *mut libc::passwd = std::ptr::null_mut();
            let rc = unsafe { libc::getpwuid_r(uid, &mut pwd, buf.as_mut_ptr().cast(), buf.len(), &mut out) };
            if rc == 0 && !out.is_null() {
                unsafe { std::ffi::CStr::from_ptr(pwd.pw_name) }.to_string_lossy().into_owned()
            } else {
                uid.to_string()
            }
        })
        .clone()
}

/// A group's name, read once each; the number when there is none.
pub fn group_name(gid: u32) -> String {
    static GROUPS: Mutex<Option<HashMap<u32, String>>> = Mutex::new(None);
    let mut groups = GROUPS.lock().unwrap_or_else(|e| e.into_inner());
    groups
        .get_or_insert_with(HashMap::new)
        .entry(gid)
        .or_insert_with(|| {
            let mut buf = vec![0u8; 4096];
            let mut grp: libc::group = unsafe { std::mem::zeroed() };
            let mut out: *mut libc::group = std::ptr::null_mut();
            let rc = unsafe { libc::getgrgid_r(gid, &mut grp, buf.as_mut_ptr().cast(), buf.len(), &mut out) };
            if rc == 0 && !out.is_null() {
                unsafe { std::ffi::CStr::from_ptr(grp.gr_name) }.to_string_lossy().into_owned()
            } else {
                gid.to_string()
            }
        })
        .clone()
}

#[cfg(test)]
mod tests {

    #[test]
    fn a_frame_rate_reads_as_players_write_it() {
        assert_eq!(super::frame_rate(60.0), "60");
        assert_eq!(super::frame_rate(24000.0 / 1001.0), "23.976");
        assert_eq!(super::frame_rate(30000.0 / 1001.0), "29.97");
        assert_eq!(super::frame_rate(12.5), "12.5");
    }

    use super::*;

    #[test]
    fn permissions_read_as_ls_writes_them() {
        assert_eq!(permissions(0o100644), "rw-r--r--");
        assert_eq!(permissions(0o40755), "rwxr-xr-x");
        assert_eq!(permissions(0o104755), "rwsr-xr-x");
        assert_eq!(permissions(0o41777), "rwxrwxrwt");
        assert_eq!(permissions(0o102644), "rw-r-Sr--");
    }

    #[test]
    fn columns_keep_the_order_they_were_dragged_to_and_new_ones_find_a_place() {
        use Column::*;
        let base = [Size, Modified, Type, Owner];
        assert_eq!(arrange(&base, &[]), base.to_vec());
        assert_eq!(arrange(&base, &[Owner, Size, Modified, Type]), vec![Owner, Size, Modified, Type]);
        // Type was not there when they were dragged: it goes after Modified, its neighbor.
        assert_eq!(arrange(&base, &[Modified, Size, Owner]), vec![Modified, Type, Size, Owner]);
        // A column no longer set is left out.
        assert_eq!(arrange(&[Size, Modified], &[Git, Modified, Size]), vec![Modified, Size]);
    }

    #[test]
    fn every_setting_name_is_a_column() {
        for id in ["type", "extension", "created", "accessed", "permissions", "owner", "group", "target", "items", "dimensions", "duration", "color", "pages", "git", "usage"] {
            assert!(Column::parse(id).is_some(), "{id}");
        }
        assert_eq!(Column::parse("Size"), None);
    }

    #[test]
    fn the_color_column_names_transfer_primaries_and_peak() {
        use vanta_hdr::decode::ColorInfo;
        use vanta_hdr::{Primaries, Tf};
        let pq = ColorInfo { tf: Tf::Pq, primaries: Some(Primaries::Bt2020), gain_map: false, max_nits: Some(1000.0) };
        assert_eq!(color_text(&pq), "PQ · BT.2020 · 1000 nits");
        let photo = ColorInfo { tf: Tf::Srgb, primaries: Some(Primaries::DisplayP3), gain_map: true, max_nits: None };
        assert_eq!(color_text(&photo), "Gain map · P3");
        let adobe = ColorInfo { tf: Tf::Srgb, primaries: None, gain_map: false, max_nits: None };
        assert_eq!(color_text(&adobe), "SDR");
    }

    #[test]
    fn a_png_is_named_as_the_desktop_names_it() {
        let e = Entry {
            name: "a.png".into(),
            path: "/tmp/a.png".into(),
            is_dir: false,
            is_symlink: false,
            size: 0,
            modified: None,
            hidden: false,
            meta: Default::default(),
        };
        // shared-mime-info is on any desktop this runs on; without it the type is "PNG file".
        assert!(["PNG image", "PNG file"].contains(&type_name(&e).as_str()), "{}", type_name(&e));
    }
}
