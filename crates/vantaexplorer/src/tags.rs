//! Tags: which files carry which (`xdg::Attr::Tags`), each tag a place in the sidebar that
//! lists its files wherever they are, and the window that puts tags on files and takes them off.
//!
//! The tags themselves are on the files, where Dolphin reads and writes them too. Nothing on
//! the system says where they all are unless KDE's Baloo runs, so Explorer keeps an index of
//! its own, `tags.json` in its state folder: every file it has put a tag on, or has seen one on
//! in a folder it showed. It is only ever a list of where to look: a tag's place reads the
//! files again and shows the ones that still have it.
//!
//! Several windows share the file: what one learns is put into the file as it is by then
//! (`flush`), and another window reads it when it has changed.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime};

use serde::{Deserialize, Serialize};

use crate::xdg::{Attr, Change};

/// What a tag's place has for a path: this, and the tag (`place`).
const PLACE: &str = "vantaexplorer://tag/";
/// How often the file is looked at for another window's changes.
const CHECK: Duration = Duration::from_secs(2);
/// How long what is learned is gathered before it is written.
const GATHER: Duration = Duration::from_millis(400);

/// The path of the place listing the files with `tag`. A `/` in the name would be a folder.
pub fn place(tag: &str) -> PathBuf {
    PathBuf::from(format!("{PLACE}{}", tag.replace('%', "%25").replace('/', "%2F")))
}

/// The tag whose place `path` is.
pub fn of_place(path: &Path) -> Option<String> {
    let name = path.to_str()?.strip_prefix(PLACE)?;
    (!name.is_empty()).then(|| name.replace("%2F", "/").replace("%25", "%"))
}

/// A place listing files from many folders, which is not a folder itself: a tag's, or Recent
/// Files.
pub fn is_gathered(path: &Path) -> bool {
    crate::recent::is_recent(path) || of_place(path).is_some()
}

/// `tags.json`, and what it holds.
#[derive(Clone, Default, Debug, PartialEq, Serialize, Deserialize)]
struct Index {
    /// The tags of each file that has some.
    #[serde(default)]
    files: BTreeMap<PathBuf, Vec<String>>,
}

/// Something learned about where tags are.
#[derive(Clone, Debug)]
enum Learned {
    /// The file has these tags now, or none.
    Has(PathBuf, Vec<String>),
    /// It, and everything in it, is called this now.
    Moved(PathBuf, PathBuf),
}

impl Index {
    /// Returns whether it changed anything.
    fn learn(&mut self, l: &Learned) -> bool {
        match l {
            Learned::Has(path, tags) if tags.is_empty() => self.files.remove(path).is_some(),
            Learned::Has(path, tags) => {
                if self.files.get(path) == Some(tags) {
                    return false;
                }
                self.files.insert(path.clone(), tags.clone());
                true
            }
            Learned::Moved(from, to) => {
                let moved: Vec<PathBuf> = self.under(from).map(Path::to_path_buf).collect();
                for old in &moved {
                    let Some(tags) = self.files.remove(old) else { continue };
                    let new = match old.strip_prefix(from) {
                        Ok(rest) if !rest.as_os_str().is_empty() => to.join(rest),
                        _ => to.clone(),
                    };
                    self.files.insert(new, tags);
                }
                !moved.is_empty()
            }
        }
    }

    /// `top` and what is in it, of the files known.
    fn under<'a>(&'a self, top: &'a Path) -> impl Iterator<Item = &'a Path> {
        self.files.keys().map(PathBuf::as_path).filter(move |p| p.starts_with(top))
    }

    /// Every tag there is, in the order names are listed.
    fn tags(&self) -> Vec<String> {
        let all: BTreeSet<&String> = self.files.values().flatten().collect();
        let mut all: Vec<String> = all.into_iter().cloned().collect();
        all.sort_by(|a, b| crate::model::natural_cmp(a, b));
        all
    }
}

struct Known {
    index: Index,
    /// Its tags, for the sidebar, which asks every frame.
    tags: Arc<Vec<String>>,
    /// Learned here and not in the file yet.
    pending: Vec<Learned>,
    /// When the file was last read or written, and last looked at.
    seen: Option<SystemTime>,
    checked: Option<Instant>,
}

static KNOWN: Mutex<Option<Known>> = Mutex::new(None);
/// A write is on its way.
static WRITING: AtomicBool = AtomicBool::new(false);

fn file() -> Option<PathBuf> {
    // The tests share one process, and none of them may touch the real one.
    if cfg!(test) {
        return None;
    }
    crate::model::state_dir().map(|d| d.join("tags.json"))
}

fn modified(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

fn read(path: &Path) -> Index {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str(&t).map_err(|e| log::warn!("tags.json: {e}")).ok())
        .unwrap_or_default()
}

/// The index, read (again) when it is time to.
fn known() -> MutexGuard<'static, Option<Known>> {
    let mut g = KNOWN.lock().unwrap_or_else(|e| e.into_inner());
    let k = g.get_or_insert_with(|| Known { index: Index::default(), tags: Default::default(), pending: Vec::new(), seen: None, checked: None });
    if k.checked.is_none_or(|t| t.elapsed() >= CHECK) {
        k.checked = Some(Instant::now());
        if let Some(path) = file() {
            let now = modified(&path);
            if now != k.seen {
                k.seen = now;
                k.index = read(&path);
                for l in &k.pending {
                    k.index.learn(l);
                }
                k.tags = Arc::new(k.index.tags());
            }
        }
    }
    g
}

fn learn(all: Vec<Learned>) {
    let mut g = known();
    let Some(k) = g.as_mut() else { return };
    let before = k.pending.len();
    for l in all {
        if k.index.learn(&l) {
            k.pending.push(l);
        }
    }
    if k.pending.len() == before {
        return;
    }
    k.tags = Arc::new(k.index.tags());
    drop(g);
    if file().is_some() && !WRITING.swap(true, Ordering::AcqRel) {
        let _ = std::thread::Builder::new().name("vx-tags".into()).spawn(|| {
            std::thread::sleep(GATHER);
            WRITING.store(false, Ordering::Release);
            flush();
        });
    }
}

/// Writes what has been learned, into the file as another window may have left it. Called when
/// the window closes too.
pub fn flush() {
    let Some(path) = file() else { return };
    let mut g = known();
    let Some(k) = g.as_mut().filter(|k| !k.pending.is_empty()) else { return };
    let mut index = read(&path);
    for l in &k.pending {
        index.learn(l);
    }
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let Ok(text) = serde_json::to_string_pretty(&index) else { return };
    let tmp = path.with_extension(format!("json.{}.tmp", std::process::id()));
    if let Err(e) = std::fs::write(&tmp, text).and_then(|_| std::fs::rename(&tmp, &path)) {
        log::warn!("could not write {}: {e}", path.display());
        return;
    }
    k.pending.clear();
    k.seen = modified(&path);
    k.tags = Arc::new(index.tags());
    k.index = index;
}

/// Every tag known, for the sidebar and the window.
pub fn all() -> Arc<Vec<String>> {
    known().as_ref().map(|k| k.tags.clone()).unwrap_or_default()
}

/// `path` was found with these tags (or none).
pub fn saw(path: &Path, tags: &[String]) {
    // A path that is not text cannot be kept in the file.
    if path.to_str().is_some() {
        learn(vec![Learned::Has(path.into(), tags.to_vec())]);
    }
}

/// `from` was renamed or moved to `to`, with everything in it.
pub fn moved(from: &Path, to: &Path) {
    if to.to_str().is_some() {
        learn(vec![Learned::Moved(from.into(), to.into())]);
    }
}

/// Something was done to `paths` (trashed, deleted, put back, copied there): what is known of
/// them, and what is in them, is looked at again.
pub fn settle(paths: &[PathBuf]) {
    let known_there: Vec<PathBuf> = {
        let g = known();
        let Some(k) = g.as_ref() else { return };
        paths.iter().flat_map(|p| k.index.under(p)).map(Path::to_path_buf).collect()
    };
    let look = |p: &PathBuf| Learned::Has(p.clone(), crate::xdg::read(p).tags);
    learn(known_there.iter().chain(paths).filter(|p| p.to_str().is_some()).map(look).collect());
}

/// The files that have `tag` now, in the order of their names. What is gone for good, or has
/// lost the tag, is taken out of the index; what is on a drive that is away stays in it.
pub fn list(tag: &str) -> Vec<PathBuf> {
    let candidates: Vec<PathBuf> = {
        let g = known();
        let Some(k) = g.as_ref() else { return Vec::new() };
        k.index.files.iter().filter(|(_, tags)| tags.iter().any(|t| t == tag)).map(|(p, _)| p.clone()).collect()
    };
    let (mut out, mut lost) = (Vec::new(), Vec::new());
    for path in candidates {
        let tags = crate::xdg::read(&path).tags;
        if tags.iter().any(|t| t == tag) {
            out.push(path);
        } else if path.symlink_metadata().is_ok() || path.parent().is_some_and(Path::is_dir) {
            lost.push(Learned::Has(path, tags));
        }
    }
    learn(lost);
    out
}

/// What takes `tag` off every file it is on.
pub fn without(tag: &str) -> Vec<Change> {
    list(tag)
        .into_iter()
        .map(|path| {
            let left: Vec<String> = crate::xdg::read(&path).tags.into_iter().filter(|t| t != tag).collect();
            Change { path, attr: Attr::Tags, value: joined(&left) }
        })
        .collect()
}

fn joined(tags: &[String]) -> Option<String> {
    (!tags.is_empty()).then(|| tags.join(","))
}

/// How many of the files have a tag.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mark {
    None,
    Some,
    All,
}

/// The window: the tags there are, ticked for the ones the files have, and a field that finds
/// one or makes a new one.
pub struct Window {
    files: Vec<(PathBuf, Vec<String>)>,
    /// Each tag, how the files had it, and how they are to.
    tags: Vec<(String, Mark, Mark)>,
    text: String,
    /// The tag the arrows are on, among the ones shown.
    cursor: Option<usize>,
}

pub enum Outcome {
    Open,
    Cancel,
    /// The changes to make; none when nothing was changed.
    Save(Vec<Change>),
}

impl Window {
    pub fn new(paths: Vec<PathBuf>) -> Self {
        let files: Vec<(PathBuf, Vec<String>)> = paths
            .into_iter()
            .map(|p| {
                let tags = crate::xdg::read(&p).tags;
                (p, tags)
            })
            .collect();
        let mut names: Vec<String> = all().iter().chain(files.iter().flat_map(|f| &f.1)).cloned().collect();
        names.sort_by(|a, b| crate::model::natural_cmp(a, b).then_with(|| a.cmp(b)));
        names.dedup();
        let tags = names
            .into_iter()
            .map(|t| {
                let mark = match files.iter().filter(|f| f.1.contains(&t)).count() {
                    0 => Mark::None,
                    n if n == files.len() => Mark::All,
                    _ => Mark::Some,
                };
                (t, mark, mark)
            })
            .collect();
        Window { files, tags, text: String::new(), cursor: None }
    }

    /// The tags the field lets through, all of them while it is empty.
    fn shown(&self) -> Vec<usize> {
        let want = self.text.trim().to_lowercase();
        (0..self.tags.len()).filter(|&i| self.tags[i].0.to_lowercase().contains(&want)).collect()
    }

    fn toggle(&mut self, i: usize) {
        let t = &mut self.tags[i].2;
        *t = if *t == Mark::All { Mark::None } else { Mark::All };
    }

    /// Enter with something typed: the tags it names are ticked, made if they are new.
    fn add_typed(&mut self) {
        for name in crate::xdg::split_tags(&self.text) {
            match self.tags.iter_mut().find(|t| t.0 == name) {
                Some(t) => t.2 = Mark::All,
                None => self.tags.push((name, Mark::None, Mark::All)),
            }
        }
        self.text.clear();
        self.cursor = None;
    }

    /// What is to be written on each file whose tags changed.
    fn changes(&self) -> Vec<Change> {
        self.files
            .iter()
            .filter_map(|(path, had)| {
                let mut now = had.clone();
                for (tag, before, after) in &self.tags {
                    if before == after {
                        continue;
                    }
                    if *after == Mark::None {
                        now.retain(|t| t != tag);
                    } else if !now.contains(tag) {
                        now.push(tag.clone());
                    }
                }
                (now != *had).then(|| Change { path: path.clone(), attr: Attr::Tags, value: joined(&now) })
            })
            .collect()
    }

    pub fn show(&mut self, ctx: &egui::Context, theme: &crate::browser::Theme) -> Outcome {
        use egui::Key;
        let mut outcome = Outcome::Open;
        let shown = self.shown();
        // The field keeps the focus throughout, so its keys are taken before it sees them.
        let (up, down, space, enter, save, escape) = ctx.input_mut(|i| {
            let mut key = |m, k| i.consume_key(m, k);
            let none = egui::Modifiers::NONE;
            let save = key(egui::Modifiers::CTRL, Key::Enter);
            (key(none, Key::ArrowUp), key(none, Key::ArrowDown), self.cursor.is_some() && key(none, Key::Space), key(none, Key::Enter), save, key(none, Key::Escape))
        });
        if space {
            // The key's letter comes as an event of its own, which would land in the field.
            ctx.input_mut(|i| i.events.retain(|e| !matches!(e, egui::Event::Text(t) if t == " ")));
        }
        let last = shown.len().saturating_sub(1);
        if down && !shown.is_empty() {
            self.cursor = Some(self.cursor.map_or(0, |c| (c + 1).min(last)));
        } else if up {
            self.cursor = self.cursor.and_then(|c| c.checked_sub(1));
        }
        self.cursor = self.cursor.filter(|_| !shown.is_empty()).map(|c| c.min(last));
        if space {
            if let Some(&i) = self.cursor.and_then(|c| shown.get(c)) {
                self.toggle(i);
            }
        }
        if escape {
            return Outcome::Cancel;
        }
        if enter && !self.text.trim().is_empty() {
            match self.cursor.and_then(|c| shown.get(c)) {
                // One found by typing and gone down to: that one, not a new one by the letters.
                Some(&i) => {
                    self.toggle(i);
                    self.text.clear();
                    self.cursor = None;
                }
                None => self.add_typed(),
            }
        } else if enter || save {
            if save {
                self.add_typed();
            }
            return Outcome::Save(self.changes());
        }

        let title = match self.files.as_slice() {
            [(one, _)] => format!("Tags for {}", one.file_name().unwrap_or_default().to_string_lossy()),
            many => format!("Tags for {} items", many.len()),
        };
        egui::Window::new(title)
            .id(egui::Id::new("tags"))
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .show(ctx, |ui| {
                ui.set_width(340.0);
                let r = ui.add(egui::TextEdit::singleline(&mut self.text).id(egui::Id::new("tags-field")).hint_text("Find a tag, or write a new one").desired_width(f32::INFINITY));
                r.request_focus();
                if r.changed() {
                    self.cursor = None;
                }
                ui.add_space(6.0);
                let shown = self.shown();
                if shown.is_empty() {
                    ui.weak(if self.text.trim().is_empty() { "No tags yet: write one and press Enter" } else { "Enter makes it a new tag" });
                }
                egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    for (row, &i) in shown.iter().enumerate() {
                        let mark = self.tags[i].2;
                        let mut on = mark == Mark::All;
                        let r = ui.add(egui::Checkbox::new(&mut on, &self.tags[i].0).indeterminate(mark == Mark::Some));
                        if r.changed() {
                            self.toggle(i);
                        }
                        if self.cursor == Some(row) {
                            let line = egui::Rect::from_x_y_ranges(ui.max_rect().x_range(), r.rect.y_range()).shrink(1.0);
                            ui.painter().rect_stroke(line, 3.0, egui::Stroke::new(1.5, theme.accent), egui::StrokeKind::Inside);
                            if up || down {
                                ui.scroll_to_rect(r.rect, None);
                            }
                        }
                    }
                });
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.button(egui::RichText::new("Save").color(theme.accent_text)).on_hover_text("Enter, or Ctrl+Enter with something written").clicked() {
                        self.add_typed();
                        outcome = Outcome::Save(self.changes());
                    }
                    if ui.button("Cancel").on_hover_text("Escape").clicked() {
                        outcome = Outcome::Cancel;
                    }
                    ui.weak("Up and Down, Space ticks");
                });
            });
        outcome
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn has(p: &str, tags: &[&str]) -> Learned {
        Learned::Has(p.into(), tags.iter().map(|t| t.to_string()).collect())
    }

    #[test]
    fn a_tag_has_a_place() {
        for tag in ["work", "to do", "a/b", "100%", "%2F", "æble"] {
            assert_eq!(of_place(&place(tag)).as_deref(), Some(tag));
            assert_eq!(place(tag).components().count(), place("x").components().count(), "{tag} is not a folder in a folder");
        }
        assert_eq!(of_place(Path::new("/home/x")), None);
        assert_eq!(of_place(Path::new(crate::recent::PATH)), None);
        assert!(is_gathered(Path::new(crate::recent::PATH)) && is_gathered(&place("x")) && !is_gathered(Path::new("/")));
    }

    #[test]
    fn the_index_follows_the_files() {
        let mut i = Index::default();
        assert!(i.learn(&has("/a/one", &["work", "b10"])));
        assert!(!i.learn(&has("/a/one", &["work", "b10"])), "nothing new");
        assert!(i.learn(&has("/a/sub/two", &["b9"])));
        assert!(i.learn(&has("/ab", &["other"])));
        assert_eq!(i.tags(), ["b9", "b10", "other", "work"]);
        // A folder moved takes what is in it along, and not one that only starts the same.
        assert!(i.learn(&Learned::Moved("/a".into(), "/c/a".into())));
        assert_eq!(i.files.keys().map(|p| p.to_str().unwrap()).collect::<Vec<_>>(), ["/ab", "/c/a/one", "/c/a/sub/two"]);
        assert!(!i.learn(&Learned::Moved("/nowhere".into(), "/x".into())));
        assert!(i.learn(&has("/ab", &[])));
        assert_eq!(i.tags(), ["b9", "b10", "work"]);
        let back: Index = serde_json::from_str(&serde_json::to_string(&i).unwrap()).unwrap();
        assert_eq!(back, i);
    }

    fn window() -> Window {
        let had = |t: &[&str]| t.iter().map(|t| t.to_string()).collect::<Vec<_>>();
        Window {
            files: vec![("/x/a".into(), had(&["both", "one"])), ("/x/b".into(), had(&["both"]))],
            tags: vec![("both".into(), Mark::All, Mark::All), ("none".into(), Mark::None, Mark::None), ("one".into(), Mark::Some, Mark::Some)],
            text: String::new(),
            cursor: None,
        }
    }

    #[test]
    fn only_what_was_changed_is_written() {
        assert!(window().changes().is_empty());
        let values = |w: &Window| w.changes().into_iter().map(|c| (c.path.to_string_lossy().into_owned(), c.value)).collect::<Vec<_>>();
        // A tag some had is given to all; the file that has it is left alone.
        let mut w = window();
        w.toggle(2);
        assert_eq!(values(&w), [("/x/b".to_string(), Some("both,one".to_string()))]);
        // Taken off: the last tag of a file goes with the attribute.
        let mut w = window();
        w.toggle(0);
        assert_eq!(values(&w), [("/x/a".to_string(), Some("one".to_string())), ("/x/b".to_string(), None)]);
    }

    /// The keys alone: write a new tag, go down to one that is there, tick it, save.
    #[test]
    fn the_window_works_with_the_keys() {
        use egui::{Event, Key, Modifiers};
        let ctx = egui::Context::default();
        let theme = crate::browser::Theme::from_config(&crate::config::Config::default());
        let mut w = window();
        let step = |w: &mut Window, events: Vec<Event>| {
            let mut out = Outcome::Open;
            let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 700.0))), events, ..Default::default() };
            let _ = ctx.run_ui(input, |ui| out = w.show(ui.ctx(), &theme));
            out
        };
        let key = |key: Key| vec![Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE }];
        step(&mut w, vec![]);
        step(&mut w, vec![Event::Text("to do".into())]);
        assert!(matches!(step(&mut w, key(Key::Enter)), Outcome::Open));
        assert_eq!(w.text, "");
        // Down twice from the field: "none".
        step(&mut w, key(Key::ArrowDown));
        step(&mut w, key(Key::ArrowDown));
        let mut space = key(Key::Space);
        space.push(Event::Text(" ".into()));
        step(&mut w, space);
        assert_eq!(w.text, "", "the space ticks and is not written");
        let Outcome::Save(changes) = step(&mut w, key(Key::Enter)) else { panic!("not saved") };
        let values: Vec<_> = changes.into_iter().map(|c| c.value.unwrap()).collect();
        assert_eq!(values, ["both,one,none,to do", "both,none,to do"]);
        assert!(matches!(step(&mut window(), key(Key::Escape)), Outcome::Cancel));
    }
}
