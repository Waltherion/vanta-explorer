//! Show in Groups: the list and the grid in sections by the column they are sorted by, as in
//! Dolphin and Finder. Sorted by Modified the groups are Today, Yesterday and so on; by Size,
//! sizes; by Name, first letters; by Type, the types. Within a group the order is the sort's,
//! folders first when `foldersFirst` is on. A group folds away with a click on its title.
//!
//! The rows shown are the entries' indices with the titles among them as stand-ins
//! (`header`), and in the grid each title on a row of its own and each group's last row filled
//! out (`BLANK`), so a group starts on a new row and the grid's places stay `row * cols + col`.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::SystemTime;

use chrono::{Datelike, Local, NaiveDate};

use crate::columns::Column;
use crate::model::{Entry, SortKey, SortSpec};

/// An empty place filling out a group's last row in the grid.
pub const BLANK: usize = usize::MAX;
/// Group `g`'s title stands in the rows as `HEADER + g`.
const HEADER: usize = usize::MAX - (1 << 24);

/// The group whose title stands at this place in the rows, if a title does.
pub fn header(i: usize) -> Option<usize> {
    (HEADER..BLANK).contains(&i).then(|| i - HEADER)
}

/// A title or an empty place: not an entry.
pub fn is_slot(i: usize) -> bool {
    i >= HEADER
}

pub struct Group {
    pub label: String,
    pub count: usize,
    pub folded: bool,
}

/// The rows with the titles among them, and the groups they name.
pub struct Grouped {
    pub rows: Vec<usize>,
    pub groups: Vec<Group>,
}

/// Whether the list can be grouped by what it is sorted by. Not by what is read in the
/// background (Items, Dimensions ...): nearly every value is a group of its own.
pub fn groups_by(key: SortKey) -> bool {
    match key {
        SortKey::Name | SortKey::Size | SortKey::Modified => true,
        SortKey::Extra(c) => !c.probed() && c != Column::Color,
    }
}

/// The title of the group `e` is in, sorted by `key`; None where `key` does not group.
pub fn label(key: SortKey, e: &Entry, today: NaiveDate) -> Option<String> {
    let date = |t: Option<SystemTime>| date_group(t, today);
    Some(match key {
        SortKey::Name => letter(&e.name),
        SortKey::Size | SortKey::Extra(Column::Size | Column::Usage) if e.is_dir => FOLDERS.into(),
        SortKey::Size | SortKey::Extra(Column::Size | Column::Usage) => size_group(e.size).into(),
        SortKey::Modified | SortKey::Extra(Column::Modified) => date(e.modified),
        SortKey::Extra(Column::Created) => date(e.meta.created),
        SortKey::Extra(Column::Accessed) => date(e.meta.accessed),
        SortKey::Extra(Column::Used) => date(e.meta.used),
        SortKey::Extra(Column::DeletedOn) => date(e.meta.trashed.as_ref().map(|t| t.1)),
        SortKey::Extra(c) if groups_by(key) => {
            let text = c.text(e, "").unwrap_or_default();
            if text.trim().is_empty() {
                UNKNOWN.into()
            } else {
                text
            }
        }
        SortKey::Extra(_) => return None,
    })
}

/// Sorted by size, the folders are a group of their own.
const FOLDERS: &str = "Folders";
const UNKNOWN: &str = "Unknown";

/// A name's first letter, as a capital; digits together, and the rest together.
fn letter(name: &str) -> String {
    match name.chars().next() {
        Some(c) if c.is_ascii_digit() => "0-9".into(),
        Some(c) if c.is_alphabetic() => c.to_uppercase().collect(),
        _ => "#".into(),
    }
}

fn size_group(bytes: u64) -> &'static str {
    match bytes {
        0 => "Empty",
        b if b < 16 << 10 => "Tiny (under 16 KB)",
        b if b < 1 << 20 => "Small (under 1 MB)",
        b if b < 128 << 20 => "Medium (under 128 MB)",
        b if b < 1 << 30 => "Large (under 1 GB)",
        _ => "Huge (1 GB and over)",
    }
}

/// Today, Yesterday, Earlier this week, Last week, Earlier this month, then the months of this
/// year by name and the years before by number.
fn date_group(t: Option<SystemTime>, today: NaiveDate) -> String {
    let Some(t) = t else { return UNKNOWN.into() };
    let day = chrono::DateTime::<Local>::from(t).date_naive();
    let days = (today - day).num_days();
    let week_start = today - chrono::Days::new(today.weekday().num_days_from_monday() as u64);
    if days < 0 {
        "Later".into()
    } else if days == 0 {
        "Today".into()
    } else if days == 1 {
        "Yesterday".into()
    } else if day >= week_start {
        "Earlier this week".into()
    } else if day >= week_start - chrono::Days::new(7) {
        "Last week".into()
    } else if day.year() == today.year() && day.month() == today.month() {
        "Earlier this month".into()
    } else if day.year() == today.year() {
        day.format("%B").to_string()
    } else {
        day.year().to_string()
    }
}

/// How two groups are ordered: as their first entries are by the sort, which keeps the groups
/// in the sort's order since each holds one stretch of it. Unknown goes last, and sorted by size
/// the folders first or last as `foldersFirst` puts them.
fn order(spec: SortSpec, folders_first: bool, a: (&str, &Entry), b: (&str, &Entry)) -> Ordering {
    let last = |l: &str| (l == UNKNOWN) as u8;
    if let Some(o) = Some(last(a.0).cmp(&last(b.0))).filter(|o| o.is_ne()) {
        return o;
    }
    let folders = |l: &str| l == FOLDERS && matches!(spec.key, SortKey::Size | SortKey::Extra(Column::Size | Column::Usage));
    match (folders(a.0), folders(b.0)) {
        (true, false) => return if folders_first { Ordering::Less } else { Ordering::Greater },
        (false, true) => return if folders_first { Ordering::Greater } else { Ordering::Less },
        _ => {}
    }
    let (x, y) = (a.1, b.1);
    let ord = match spec.key {
        SortKey::Name => crate::model::natural_cmp(&x.name, &y.name),
        SortKey::Size => x.size.cmp(&y.size),
        SortKey::Modified => x.modified.cmp(&y.modified),
        SortKey::Extra(c) => c.compare(x, y),
    };
    if spec.ascending {
        ord
    } else {
        ord.reverse()
    }
}

/// `visible` (entries in the order shown) as groups, with their titles among them; the groups
/// in `folded` with their titles only. `cols` is the grid's width (1 for the list): each title
/// takes a row and each group's last row is filled out. None when the sort does not group.
pub fn arrange(entries: &[Entry], visible: &[usize], spec: SortSpec, folders_first: bool, folded: &HashSet<String>, cols: usize) -> Option<Grouped> {
    if !groups_by(spec.key) {
        return None;
    }
    let today = Local::now().date_naive();
    let mut at: HashMap<String, usize> = HashMap::new();
    let mut found: Vec<(String, Vec<usize>)> = Vec::new();
    for &ei in visible {
        let Some(e) = entries.get(ei) else { continue };
        let l = label(spec.key, e, today)?;
        let g = *at.entry(l.clone()).or_insert_with(|| {
            found.push((l, Vec::new()));
            found.len() - 1
        });
        found[g].1.push(ei);
    }
    found.sort_by(|(la, a), (lb, b)| order(spec, folders_first, (la, &entries[a[0]]), (lb, &entries[b[0]])));
    let cols = cols.max(1);
    let mut rows = Vec::with_capacity(visible.len() + found.len() * cols);
    let mut groups = Vec::with_capacity(found.len());
    for (g, (label, members)) in found.into_iter().enumerate() {
        let shut = folded.contains(&label);
        rows.push(HEADER + g);
        rows.extend(std::iter::repeat_n(BLANK, cols - 1));
        if !shut {
            rows.extend(&members);
            rows.extend(std::iter::repeat_n(BLANK, (cols - members.len() % cols) % cols));
        }
        groups.push(Group { label, count: members.len(), folded: shut });
    }
    Some(Grouped { rows, groups })
}

/// Where an arrow lands among the rows, from `from` toward `to`, past titles and empty places:
/// up or down a row (a step of `cols` or more), the entry in the nearest column on the next row
/// that has any, else along to the next entry. A title is a place too when `titles` (the list).
pub fn land(rows: &[usize], cols: usize, from: Option<usize>, to: usize, titles: bool) -> Option<usize> {
    let ok = |i: usize| rows.get(i).is_some_and(|&r| !is_slot(r) || (titles && header(r).is_some()));
    if ok(to) {
        return Some(to);
    }
    let cols = cols.max(1);
    let from_at = from.unwrap_or(0);
    let down = to >= from_at;
    if cols > 1 && to.abs_diff(from_at) >= cols {
        let col = to % cols;
        let mut row = to / cols;
        loop {
            let start = row * cols;
            if start >= rows.len() {
                return None;
            }
            let cells: Vec<usize> = (start..(start + cols).min(rows.len())).filter(|&i| !is_slot(rows[i])).collect();
            if let Some(&best) = cells.iter().rev().find(|&&i| i % cols <= col).or(cells.first()) {
                return Some(best);
            }
            if down {
                row += 1;
            } else if row == 0 {
                return None;
            } else {
                row -= 1;
            }
        }
    }
    let mut i = to as isize;
    while i >= 0 && (i as usize) < rows.len() {
        if ok(i as usize) {
            return Some(i as usize);
        }
        i += if down { 1 } else { -1 };
    }
    None
}

/// The groups folded in each folder while Explorer runs.
fn folded_id(folder: &Path) -> egui::Id {
    egui::Id::new(("vx-groups-folded", folder))
}

pub fn folded(ctx: &egui::Context, folder: &Path) -> HashSet<String> {
    ctx.data(|d| d.get_temp::<HashSet<String>>(folded_id(folder))).unwrap_or_default()
}

/// Folds the group, or unfolds it: `fold` None turns it over.
pub fn set_folded(ctx: &egui::Context, folder: &Path, label: &str, fold: Option<bool>) {
    let mut set = folded(ctx, folder);
    let now = set.contains(label);
    if fold.unwrap_or(!now) {
        set.insert(label.to_string());
    } else {
        set.remove(label);
    }
    ctx.data_mut(|d| d.insert_temp(folded_id(folder), set));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::time::Duration;

    fn entry(name: &str, dir: bool, size: u64, days_ago: u64) -> Entry {
        Entry {
            name: name.into(),
            path: PathBuf::from(name),
            is_dir: dir,
            is_symlink: false,
            size,
            modified: Some(SystemTime::now() - Duration::from_secs(days_ago * 86_400)),
            hidden: false,
            meta: Default::default(),
        }
    }

    /// By date, newest first: Today before Yesterday, a folder first within its own group, and
    /// a folded group with its title alone.
    #[test]
    fn the_rows_go_by_group_with_folders_first_in_each() {
        let entries = vec![entry("old dir", true, 0, 1), entry("new.txt", false, 5, 0), entry("old.txt", false, 5, 1), entry("new dir", true, 0, 0)];
        // As the sort leaves them: folders first, then newest first.
        let visible = vec![3, 0, 1, 2];
        let spec = SortSpec { key: SortKey::Modified, ascending: false };
        let g = arrange(&entries, &visible, spec, true, &HashSet::new(), 1).unwrap();
        let labels: Vec<&str> = g.groups.iter().map(|g| g.label.as_str()).collect();
        assert_eq!(labels, ["Today", "Yesterday"]);
        assert_eq!(g.rows, vec![HEADER, 3, 1, HEADER + 1, 0, 2]);
        let folded = HashSet::from(["Today".to_string()]);
        let g = arrange(&entries, &visible, spec, true, &folded, 1).unwrap();
        assert_eq!(g.rows, vec![HEADER, HEADER + 1, 0, 2]);
        assert!(g.groups[0].folded && g.groups[0].count == 2);
        // Oldest first turns the groups round too.
        let g = arrange(&entries, &[0, 3, 2, 1], SortSpec { ascending: true, ..spec }, true, &HashSet::new(), 1).unwrap();
        assert_eq!(g.groups[0].label, "Yesterday");
    }

    /// In the grid a title has a row of its own and a group's last row is filled out.
    #[test]
    fn in_the_grid_each_group_starts_a_row() {
        let entries = vec![entry("a1", false, 0, 0), entry("a2", false, 0, 0), entry("b1", false, 0, 0)];
        let spec = SortSpec { key: SortKey::Name, ascending: true };
        let g = arrange(&entries, &[0, 1, 2], spec, true, &HashSet::new(), 3).unwrap();
        assert_eq!(g.rows, vec![HEADER, BLANK, BLANK, 0, 1, BLANK, HEADER + 1, BLANK, BLANK, 2, BLANK, BLANK]);
        // Down from a2 (place 4) lands on b1 (place 9), the next row with an entry.
        assert_eq!(land(&g.rows, 3, Some(4), 7, false), Some(9));
        // Up from b1 to the nearest column of the row above.
        assert_eq!(land(&g.rows, 3, Some(9), 6, false), Some(3));
        // The list stops at a title.
        let g = arrange(&entries, &[0, 1, 2], spec, true, &HashSet::new(), 1).unwrap();
        assert_eq!(land(&g.rows, 1, Some(2), 3, true), Some(3));
        assert_eq!(land(&g.rows, 1, Some(2), 3, false), Some(4));
    }

    #[test]
    fn sizes_and_letters_and_dates_have_their_groups() {
        assert_eq!(size_group(0), "Empty");
        assert_eq!(size_group(2 << 20), "Medium (under 128 MB)");
        assert_eq!(letter("ærø"), "Æ");
        assert_eq!(letter("2026 trip"), "0-9");
        assert_eq!(letter("_x"), "#");
        let today = NaiveDate::from_ymd_opt(2026, 12, 13).unwrap(); // a Sunday
        let at = |y, m, d| Some(SystemTime::from(NaiveDate::from_ymd_opt(y, m, d).unwrap().and_hms_opt(12, 0, 0).unwrap().and_local_timezone(Local).unwrap()));
        assert_eq!(date_group(at(2026, 12, 13), today), "Today");
        assert_eq!(date_group(at(2026, 12, 12), today), "Yesterday");
        assert_eq!(date_group(at(2026, 12, 8), today), "Earlier this week");
        assert_eq!(date_group(at(2026, 12, 2), today), "Last week");
        assert_eq!(date_group(at(2026, 11, 20), today), "November");
        assert_eq!(date_group(at(2025, 3, 1), today), "2025");
        assert_eq!(date_group(None, today), "Unknown");
        assert!(!groups_by(SortKey::Extra(Column::Duration)));
    }
}
