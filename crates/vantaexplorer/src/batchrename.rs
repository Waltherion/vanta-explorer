//! Renaming many files at once (F2 with more than one selected): one rule for all of them,
//! with every new name shown before anything changes.
//!
//! The rules: replace text in the names, a new name with a running number, text added before
//! or after the name, or the letters made lower or upper case. The extension is left as it is
//! unless asked. Nothing is renamed while any new name is a problem (empty, taken by a file
//! that is not being renamed, or the same as another new name), and a rename that fails part
//! way is undone. The whole batch is one undo step.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Replace,
    Number,
    Add,
    Case,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Case {
    Lower,
    Upper,
    Title,
}

/// The rule, as the dialog has it filled in.
#[derive(Clone, Debug)]
pub struct Rule {
    pub mode: Mode,
    pub find: String,
    pub replace: String,
    pub match_case: bool,
    /// The extension is changed too (Replace and Case); otherwise only the name before it.
    pub extensions: bool,
    /// Number: the new name, `#` where the number goes (`##` for at least two digits).
    pub pattern: String,
    pub start: u32,
    pub before: String,
    pub after: String,
    pub case: Case,
}

impl Default for Rule {
    fn default() -> Self {
        Rule {
            mode: Mode::Replace,
            find: String::new(),
            replace: String::new(),
            match_case: false,
            extensions: false,
            pattern: String::new(),
            start: 1,
            before: String::new(),
            after: String::new(),
            case: Case::Lower,
        }
    }
}

/// A name and its extension, the dot with the extension: `photo` and `.jpg`, `backup` and
/// `.tar.gz`. A name with nothing before its dot (`.bashrc`) has no extension; nor has a folder.
pub fn split_ext(name: &str, is_dir: bool) -> (&str, &str) {
    if is_dir {
        return (name, "");
    }
    let lower = name.to_lowercase();
    for double in [".tar.gz", ".tar.xz", ".tar.zst", ".tar.bz2", ".tar.lz4"] {
        if lower.ends_with(double) && name.len() > double.len() {
            let at = name.len() - double.len();
            return (&name[..at], &name[at..]);
        }
    }
    match name.rfind('.') {
        Some(at) if at > 0 => (&name[..at], &name[at..]),
        _ => (name, ""),
    }
}

/// `find` replaced by `with` in `text`, every time, with or without minding case.
fn replace(text: &str, find: &str, with: &str, match_case: bool) -> String {
    if find.is_empty() {
        return text.to_string();
    }
    if match_case {
        return text.replace(find, with);
    }
    let lower = text.to_lowercase();
    let needle = find.to_lowercase();
    // Lower-casing can change a string's length (rare letters); then case is minded after all.
    if lower.len() != text.len() {
        return text.replace(find, with);
    }
    let mut out = String::new();
    let mut at = 0;
    while let Some(i) = lower[at..].find(&needle) {
        out.push_str(&text[at..at + i]);
        out.push_str(with);
        at += i + needle.len();
    }
    out.push_str(&text[at..]);
    out
}

/// Each word with a capital first letter, the rest lower: `my holiday_photos` gives
/// `My Holiday_Photos`.
fn title(text: &str) -> String {
    let mut out = String::new();
    let mut start = true;
    for ch in text.chars() {
        if start {
            out.extend(ch.to_uppercase());
        } else {
            out.extend(ch.to_lowercase());
        }
        start = matches!(ch, ' ' | '_' | '-' | '.' | '(' | '[');
    }
    out
}

/// The new name for `name` (a folder when `is_dir`), the `index`th of `count` being renamed.
pub fn new_name(rule: &Rule, name: &str, is_dir: bool, index: usize, count: usize) -> String {
    let (stem, ext) = split_ext(name, is_dir);
    match rule.mode {
        Mode::Replace if rule.extensions => replace(name, &rule.find, &rule.replace, rule.match_case),
        Mode::Replace => format!("{}{ext}", replace(stem, &rule.find, &rule.replace, rule.match_case)),
        Mode::Number => {
            let n = rule.start as usize + index;
            // As many digits as the last number has, or as many as the #s ask for.
            let last = rule.start as usize + count.saturating_sub(1);
            let digits = last.to_string().len();
            let pattern = if rule.pattern.contains('#') { rule.pattern.clone() } else { format!("{} #", rule.pattern.trim_end()) };
            let run_start = pattern.find('#').unwrap_or(0);
            let run_len = pattern[run_start..].chars().take_while(|&c| c == '#').count();
            let number = format!("{n:0width$}", width = run_len.max(digits));
            format!("{}{number}{}{ext}", &pattern[..run_start], &pattern[run_start + run_len..])
        }
        Mode::Add => format!("{}{stem}{}{ext}", rule.before, rule.after),
        Mode::Case => {
            let change = |t: &str| match rule.case {
                Case::Lower => t.to_lowercase(),
                Case::Upper => t.to_uppercase(),
                Case::Title => title(t),
            };
            if rule.extensions { change(name) } else { format!("{}{ext}", change(stem)) }
        }
    }
}

/// One entry of the batch: where it is, its new name, and what is wrong with that.
#[derive(Clone, Debug)]
pub struct Planned {
    pub from: PathBuf,
    pub name: String,
    pub problem: Option<&'static str>,
}

impl Planned {
    pub fn changes(&self) -> bool {
        self.from.file_name().is_some_and(|n| n.to_string_lossy() != self.name)
    }
}

/// Every entry's new name under `rule`, in the order given (the order they are listed in), and
/// what would be wrong: an empty name or one with a slash, two the same, or a name taken by a
/// file that is not being renamed.
pub fn plan(entries: &[(PathBuf, bool)], rule: &Rule) -> Vec<Planned> {
    let sources: HashSet<&Path> = entries.iter().map(|e| e.0.as_path()).collect();
    let count = entries.len();
    let mut planned: Vec<Planned> = entries
        .iter()
        .enumerate()
        .map(|(i, (from, is_dir))| {
            let old = from.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            Planned { from: from.clone(), name: new_name(rule, &old, *is_dir, i, count), problem: None }
        })
        .collect();
    let mut seen: std::collections::HashMap<PathBuf, usize> = std::collections::HashMap::new();
    for i in 0..planned.len() {
        let p = &planned[i];
        let to = p.from.with_file_name(&p.name);
        let problem = if p.name.trim().is_empty() {
            Some("empty name")
        } else if p.name.contains('/') || p.name == "." || p.name == ".." {
            Some("not a name a file can have")
        } else if let Some(&j) = seen.get(&to) {
            planned[j].problem.get_or_insert("the same as another new name");
            Some("the same as another new name")
        } else if p.changes() && to.symlink_metadata().is_ok() && !sources.contains(to.as_path()) && !same_file(&p.from, &to) {
            Some("a file with that name is there already")
        } else {
            None
        };
        seen.insert(to, i);
        planned[i].problem = problem;
    }
    planned
}

/// Whether two paths are one file (a name that differs only in case on exFAT or NTFS).
fn same_file(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    match (std::fs::symlink_metadata(a), std::fs::symlink_metadata(b)) {
        (Ok(a), Ok(b)) => a.dev() == b.dev() && a.ino() == b.ino(),
        _ => false,
    }
}

/// Renames what `planned` changes. When a new name is another entry's old one (numbering a
/// folder over again, swapping two names), everything goes by way of a name of its own first,
/// so nothing is in another's way. A failure part way puts back what was done. Returns each
/// rename done, as (where it is now, where it was), in the order done: an undo record.
pub fn apply(planned: &[Planned]) -> Result<Vec<(PathBuf, PathBuf)>, String> {
    if let Some(p) = planned.iter().find(|p| p.problem.is_some()) {
        return Err(format!("{}: {}", p.name, p.problem.unwrap_or_default()));
    }
    let moves: Vec<(PathBuf, PathBuf)> = planned.iter().filter(|p| p.changes()).map(|p| (p.from.clone(), p.from.with_file_name(&p.name))).collect();
    let sources: HashSet<&Path> = moves.iter().map(|m| m.0.as_path()).collect();
    let in_the_way = moves.iter().any(|(_, to)| sources.contains(to.as_path()));
    let steps: Vec<(PathBuf, PathBuf)> = if in_the_way {
        let aside: Vec<PathBuf> =
            moves.iter().enumerate().map(|(i, (from, _))| from.with_file_name(format!(".vx-rename-{}-{i}", std::process::id()))).collect();
        moves.iter().zip(&aside).map(|((from, _), a)| (from.clone(), a.clone())).chain(aside.iter().zip(&moves).map(|(a, (_, to))| (a.clone(), to.clone()))).collect()
    } else {
        moves
    };
    let mut done: Vec<(PathBuf, PathBuf)> = Vec::new();
    for (from, to) in &steps {
        if let Err(e) = crate::fileops::rename_no_replace(from, to) {
            // Back as it was, the last first.
            for (now, was) in done.iter().rev() {
                let _ = crate::fileops::rename_no_replace(now, was);
            }
            let name = from.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            return Err(format!("{name}: {e}"));
        }
        done.push((to.clone(), from.clone()));
    }
    Ok(done)
}

/// The dialog's state: the entries (in the order listed) and the rule.
pub struct State {
    pub entries: Vec<(PathBuf, bool)>,
    pub rule: Rule,
    /// The first field takes the keys when the dialog opens or the rule kind changes.
    focus: bool,
    error: Option<String>,
}

pub enum Outcome {
    Open,
    Cancelled,
    /// Renamed: the undo record, and the new names to select.
    Done(Vec<(PathBuf, PathBuf)>, Vec<String>),
}

impl State {
    pub fn new(entries: Vec<(PathBuf, bool)>) -> Self {
        // Numbering starts from the name the first one has, without its digits and extension,
        // as a guess at what the batch is called.
        let mut rule = Rule::default();
        if let Some((first, is_dir)) = entries.first() {
            let name = first.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let stem = split_ext(&name, *is_dir).0;
            rule.pattern = format!("{} #", stem.trim_end_matches(|c: char| c.is_ascii_digit() || c == ' ' || c == '_' || c == '-').trim());
        }
        State { entries, rule, focus: true, error: None }
    }

    pub fn show(&mut self, ctx: &egui::Context, accent: egui::Color32, error: egui::Color32) -> Outcome {
        let mut outcome = Outcome::Open;
        let planned = plan(&self.entries, &self.rule);
        let changing = planned.iter().filter(|p| p.changes()).count();
        let problems = planned.iter().filter(|p| p.problem.is_some()).count();
        let can = changing > 0 && problems == 0;
        egui::Window::new(format!("Rename {} items", self.entries.len()))
            .id(egui::Id::new("batch-rename"))
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .show(ctx, |ui| {
                ui.set_width(560.0);
                // The kind of rule, as tabs.
                ui.horizontal(|ui| {
                    for (mode, label, tip) in [
                        (Mode::Replace, "Replace text", "Change a piece of text in every name"),
                        (Mode::Number, "Name and number", "One name for all, with a running number"),
                        (Mode::Add, "Add text", "Put text before or after every name"),
                        (Mode::Case, "Change case", "lower case, UPPER CASE or Title Case"),
                    ] {
                        if crate::browser::selectable(ui, self.rule.mode == mode, label).on_hover_text(tip).clicked() && self.rule.mode != mode {
                            self.rule.mode = mode;
                            self.focus = true;
                        }
                    }
                });
                ui.add_space(8.0);
                let focus = std::mem::take(&mut self.focus);
                let field = |ui: &mut egui::Ui, text: &mut String, hint: &str, first: bool| {
                    let r = ui.add(egui::TextEdit::singleline(text).hint_text(hint).desired_width(f32::INFINITY));
                    if first && focus {
                        r.request_focus();
                    }
                };
                egui::Grid::new("batch-rename-rule").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| match self.rule.mode {
                    Mode::Replace => {
                        ui.label("Find");
                        field(ui, &mut self.rule.find, "the text to change, e.g. IMG_", true);
                        ui.end_row();
                        ui.label("Replace with");
                        field(ui, &mut self.rule.replace, "the new text (empty: just remove it)", false);
                        ui.end_row();
                        ui.label("");
                        ui.horizontal(|ui| {
                            ui.checkbox(&mut self.rule.match_case, "Match case");
                            ui.checkbox(&mut self.rule.extensions, "In extensions too");
                        });
                        ui.end_row();
                    }
                    Mode::Number => {
                        ui.label("New name");
                        field(ui, &mut self.rule.pattern, "e.g. Holiday #", true);
                        ui.end_row();
                        ui.label("Start at");
                        ui.add(egui::DragValue::new(&mut self.rule.start).range(0..=999_999));
                        ui.end_row();
                        ui.label("");
                        ui.weak("# is where the number goes; ## gives at least two digits (01, 02).\nIn the order the files are listed. Extensions stay.");
                        ui.end_row();
                    }
                    Mode::Add => {
                        ui.label("Before the name");
                        field(ui, &mut self.rule.before, "e.g. 2026-11 ", true);
                        ui.end_row();
                        ui.label("After the name");
                        field(ui, &mut self.rule.after, "e.g. \" (copy)\", put before the extension", false);
                        ui.end_row();
                    }
                    Mode::Case => {
                        ui.label("Make it");
                        ui.horizontal(|ui| {
                            ui.radio_value(&mut self.rule.case, Case::Lower, "lower case");
                            ui.radio_value(&mut self.rule.case, Case::Upper, "UPPER CASE");
                            ui.radio_value(&mut self.rule.case, Case::Title, "Title Case");
                        });
                        ui.end_row();
                        ui.label("");
                        ui.checkbox(&mut self.rule.extensions, "In extensions too");
                        ui.end_row();
                    }
                });
                ui.add_space(8.0);
                ui.separator();
                // Every name as it is and as it will be.
                egui::ScrollArea::vertical().max_height(320.0).auto_shrink([false, true]).show(ui, |ui| {
                    egui::Grid::new("batch-rename-preview").num_columns(3).spacing([10.0, 3.0]).striped(true).show(ui, |ui| {
                        for p in &planned {
                            let old = p.from.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                            ui.label(egui::RichText::new(&old).weak());
                            ui.label(egui::RichText::new("→").weak());
                            let new = match (p.problem, p.changes()) {
                                (Some(why), _) => ui.label(egui::RichText::new(&p.name).color(error)).on_hover_text(why),
                                (None, true) => ui.label(egui::RichText::new(&p.name).color(accent).strong()),
                                (None, false) => ui.label(egui::RichText::new(&p.name).weak()),
                            };
                            let _ = new;
                            ui.end_row();
                        }
                    });
                });
                ui.separator();
                let summary = if problems > 0 {
                    let why = planned.iter().find_map(|p| p.problem).unwrap_or_default();
                    egui::RichText::new(format!("{problems} cannot be renamed: {why}")).color(error)
                } else if changing == 0 {
                    egui::RichText::new("Nothing changes yet").weak()
                } else {
                    egui::RichText::new(format!("{changing} of {} will be renamed", planned.len()))
                };
                ui.label(summary);
                if let Some(e) = &self.error {
                    ui.label(egui::RichText::new(format!("Nothing was renamed: {e}")).color(error));
                }
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    let go = ui.add_enabled(can, egui::Button::new("Rename")).clicked() || (can && ui.input(|i| i.key_pressed(egui::Key::Enter)));
                    if ui.button("Cancel").clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                        outcome = Outcome::Cancelled;
                    }
                    if go {
                        match apply(&planned) {
                            Ok(done) => outcome = Outcome::Done(done, planned.iter().map(|p| p.name.clone()).collect()),
                            Err(e) => self.error = Some(e),
                        }
                    }
                });
            });
        outcome
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(mode: Mode) -> Rule {
        Rule { mode, ..Default::default() }
    }

    #[test]
    fn each_rule_names_as_shown() {
        let mut r = rule(Mode::Replace);
        r.find = "img_".into();
        r.replace = "Ferie ".into();
        assert_eq!(new_name(&r, "IMG_0012.JPG", false, 0, 1), "Ferie 0012.JPG");
        r.match_case = true;
        assert_eq!(new_name(&r, "IMG_0012.JPG", false, 0, 1), "IMG_0012.JPG");

        let mut r = rule(Mode::Number);
        r.pattern = "Ferie #".into();
        assert_eq!(new_name(&r, "a.jpg", false, 0, 12), "Ferie 01.jpg", "as many digits as the last number");
        assert_eq!(new_name(&r, "b.png", false, 11, 12), "Ferie 12.png");
        r.pattern = "Ferie ###".into();
        assert_eq!(new_name(&r, "a.jpg", false, 0, 3), "Ferie 001.jpg");
        r.pattern = "Ferie".into();
        assert_eq!(new_name(&r, "a.jpg", false, 0, 3), "Ferie 1.jpg", "no # puts the number at the end");

        let mut r = rule(Mode::Add);
        r.before = "2026 ".into();
        r.after = " (kopi)".into();
        assert_eq!(new_name(&r, "notes.tar.gz", false, 0, 1), "2026 notes (kopi).tar.gz");
        assert_eq!(new_name(&r, "Mappe.v2", true, 0, 1), "2026 Mappe.v2 (kopi)", "a folder has no extension");

        let mut r = rule(Mode::Case);
        r.case = Case::Title;
        assert_eq!(new_name(&r, "my holiday_photos.JPG", false, 0, 1), "My Holiday_Photos.JPG");
        r.case = Case::Lower;
        r.extensions = true;
        assert_eq!(new_name(&r, "NOTES.TXT", false, 0, 1), "notes.txt");
    }

    #[test]
    fn a_batch_is_checked_renamed_and_put_back_in_one_step() {
        let tmp = std::env::temp_dir().join(format!("vx-batch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        for n in ["b.txt", "a.txt", "keep.txt"] {
            std::fs::write(tmp.join(n), n).unwrap();
        }
        let entries = vec![(tmp.join("b.txt"), false), (tmp.join("a.txt"), false)];
        // b would become a.txt, which a.txt stays: both are flagged.
        let mut r = rule(Mode::Replace);
        r.find = "b".into();
        r.replace = "a".into();
        let p = plan(&entries, &r);
        assert_eq!((p[0].problem, p[1].problem), (Some("the same as another new name"), Some("the same as another new name")));
        // Taken by a file outside the batch.
        r.find = "a".into();
        r.replace = "keep".into();
        let p = plan(&entries, &r);
        assert_eq!(p[1].problem, Some("a file with that name is there already"));
        // Numbered in the order listed: b first, then a.
        let mut r = rule(Mode::Number);
        r.pattern = "a".into();
        let p = plan(&entries, &r);
        assert_eq!((p[0].name.as_str(), p[1].name.as_str()), ("a 1.txt", "a 2.txt"));
        let done = apply(&p).unwrap();
        assert_eq!(std::fs::read_to_string(tmp.join("a 1.txt")).unwrap(), "b.txt");
        assert_eq!(std::fs::read_to_string(tmp.join("a 2.txt")).unwrap(), "a.txt");
        assert_eq!(done.len(), 2);
        // A real swap goes by way of names of their own and leaves none behind.
        let swap = vec![
            Planned { from: tmp.join("a 1.txt"), name: "a 2.txt".into(), problem: None },
            Planned { from: tmp.join("a 2.txt"), name: "a 1.txt".into(), problem: None },
        ];
        apply(&swap).unwrap();
        assert_eq!(std::fs::read_to_string(tmp.join("a 1.txt")).unwrap(), "a.txt");
        assert_eq!(std::fs::read_dir(&tmp).unwrap().count(), 3, "nothing left aside");
        std::fs::remove_dir_all(&tmp).unwrap();
    }
}
