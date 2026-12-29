//! The sidebar: mounted disks, remote/cloud, XDG special folders (with Recent Files and the
//! trash among them), the tags files carry (`tags`), searches that were saved, and the user's
//! own Places sections. Tags and Saved Searches are there once there are any.
//!
//! Config lives in ~/.config/vanta/explorer-sidebar.jsonc, a real file that no theme links to.
//! Section content is user data and must survive theme switches; only colors come from the
//! theme. Order, collapsed state and hidden built-ins are all persisted there too, because
//! reordering is part of the feature rather than a preference hidden in a dialog.

use crate::drives::Drives;
use crate::mounting::{self, Volume};
use crate::glyph::{self, Glyph};
use crate::icons::IconCache;
use crate::model::human_size;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

const ROW_H: f32 = 22.0;
const ICON_SZ: f32 = 16.0;
/// A drive's icon in Mounted Disks: it stands beside both lines of its row, the name and the
/// capacity under it, where the 16 of a place left a lot of room around a small drive.
const DRIVE_ICON_SZ: f32 = 28.0;
const INDENT: f32 = 12.0;

pub const DEFAULT_SIDEBAR: &str = r##"// Vanta Explorer, sidebar contents.
// A real file, NOT a theme symlink: this is your data and survives theme switches.
//
// Built-in sections are referenced by "id" and can be reordered, collapsed or hidden, but
// not deleted. Add your own by giving a section a "name" and a list of "paths". Tags ("tags")
// and Saved Searches ("searches") are added by the app when there are any.
// "New section", and right-clicking a heading, an entry or a folder, edit this file for you.
{
  "sections": [
    { "id": "mounted" },
    { "id": "remote" },
    { "id": "special" }

    // Example of your own section:
    // { "name": "Dotfiles", "paths": ["~/.config", "~/.config/hypr"] }
  ]
}
"##;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Section {
    /// Built-in identifier: "mounted" | "remote" | "special" | "tags" | "searches". None for custom. ("recent", a
    /// section of its own once, is moved among the special folders: `migrate_recent`.)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// Custom section heading. Ignored for built-ins (they have fixed titles).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub paths: Vec<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub collapsed: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub hidden: bool,
    /// Special folders taken out of the list. Those come from xdg-user-dirs, which would put
    /// them back on the next read, so they are remembered here until "Add to sidebar" brings
    /// one back.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub removed: Vec<String>,
    /// Saved Searches: each one kept.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub searches: Vec<SavedSearch>,
}

/// A search of a folder and its subfolders, kept to be run again.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SavedSearch {
    /// As the sidebar shows it; empty: what is searched for.
    pub name: String,
    pub folder: String,
    /// As it was typed, filters such as `size:>1gb` included.
    pub query: String,
    /// Inside the files, not their names.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub contents: bool,
    /// Narrowed to one kind of file (`filter::Kind::title`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
}

impl SavedSearch {
    /// The search the tab shows.
    pub fn of(tab: &crate::panes::Tab) -> Self {
        let query = tab.typeahead.trim().to_string();
        let folder = tab.path().file_name().map_or_else(|| "/".into(), |n| n.to_string_lossy().into_owned());
        SavedSearch {
            name: format!("{query} in {folder}"),
            folder: contract(tab.path()),
            query,
            contents: tab.contents,
            kind: tab.kind.map(|k| k.title().to_string()),
        }
    }

    /// Goes to its folder and searches.
    pub fn run(&self, tab: &mut crate::panes::Tab) {
        tab.navigate(expand(&self.folder));
        tab.typeahead = self.query.clone();
        tab.recursive = true;
        tab.contents = self.contents;
        tab.kind = self.kind.as_deref().and_then(|t| crate::filter::Kind::ALL.into_iter().find(|k| k.title().eq_ignore_ascii_case(t)));
        tab.search_open = true;
        tab.reload();
    }
}

impl Section {
    pub fn title(&self) -> String {
        match self.id.as_deref() {
            Some("mounted") => "Mounted Disks".into(),
            Some("remote") => "Remote".into(),
            Some("special") => "Special Folders".into(),
            Some("tags") => "Tags".into(),
            Some("searches") => "Saved Searches".into(),
            _ => self.name.clone().unwrap_or_else(|| "Places".into()),
        }
    }

    pub fn is_builtin(&self) -> bool {
        self.id.is_some()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SidebarConfig {
    pub sections: Vec<Section>,
}

impl Default for SidebarConfig {
    fn default() -> Self {
        Self {
            sections: ["mounted", "remote", "special"]
                .iter()
                .map(|id| Section { id: Some((*id).into()), ..Default::default() })
                .collect(),
        }
    }
}

impl SidebarConfig {
    pub fn path() -> PathBuf {
        vanta_config::layers::dir().join("explorer-sidebar.jsonc")
    }

    pub fn load() -> Self {
        let path = Self::path();
        if !path.exists() {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).ok();
            }
            std::fs::write(&path, DEFAULT_SIDEBAR).ok();
        }
        std::fs::read_to_string(&path)
            .ok()
            .and_then(|t| json5::from_str::<Self>(&t).ok())
            .unwrap_or_default()
    }

    /// Rewrites the file after an in-UI edit. The header comment is re-emitted so the file
    /// stays self-documenting even though serde_json cannot round-trip comments.
    pub fn save(&self) {
        let path = Self::path();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).ok();
        }
        let Ok(body) = serde_json::to_string_pretty(self) else { return };
        let text = format!(
            "// Vanta Explorer, sidebar contents. Rewritten by the app when you add, move, rename or\n\
             // remove something in the sidebar. A real file, NOT a theme symlink: it survives theme\n\
             // switches.\n{body}\n"
        );
        let _ = std::fs::write(path, text);
    }
}

/// One clickable entry under a section heading.
#[derive(Clone)]
struct Row {
    label: String,
    path: PathBuf,
    icons: Vec<String>,
    /// Fill fraction plus the "187 GiB / 971 GiB - 19%" line under the bar.
    usage: Option<(f32, String)>,
    indent: f32,
    /// Block device to eject, when this row is a removable drive. None = no button.
    eject: Option<String>,
    /// A drive's row in Mounted Disks, mounted or not: what its menu offers.
    drive: Option<DriveRow>,
    /// Drawn in place of an icon, for what the icon themes have no name in common for.
    glyph: Option<Glyph>,
    /// A saved search: what a click runs.
    search: Option<SavedSearch>,
}

/// What a drive's row knows beyond the place it opens.
#[derive(Clone)]
struct DriveRow {
    /// Not mounted: what a click mounts (or unlocks, when it is locked). Drawn dimmed.
    volume: Option<Volume>,
    /// Mounted: its device, mountpoint and name, for Unmount and Safely remove.
    mounted: Option<(String, PathBuf, String)>,
    /// Its menu offers Unmount: not in /etc/fstab, not a system path, and udisks manages it.
    unmountable: bool,
    /// What "Hide" remembers it by; empty: it cannot be hidden (a system mount, or no UUID).
    keys: Vec<String>,
    /// Hidden, and shown only because "Show hidden drives" is on. Drawn faded.
    hidden: bool,
    /// A mount, unlock or unmount of it is running: a spinner, and clicks wait.
    busy: bool,
    /// A disk image: its button unmounts it, and there is nothing to pull out.
    image: bool,
}

impl Row {
    /// Only text (Today, Yesterday), not an entry.
    fn is_label(&self) -> bool {
        self.icons.is_empty() && self.glyph.is_none()
    }

    fn volume(&self) -> Option<&Volume> {
        self.drive.as_ref()?.volume.as_ref()
    }
}

pub struct Sidebar {
    pub config: SidebarConfig,
    /// Set by a click on a drive (mount, unmount, safely remove) during show(); main.rs takes it
    /// after, because show() only has a shared borrow of Drives and the action needs a mutable
    /// one, and unmounting first moves the tabs that are on the drive.
    pending_drive: Option<mounting::Request>,
    /// Drives taken out of the list with "Hide" (`mounting::hidden`).
    hidden_drives: mounting::hidden::Hidden,
    /// "Show hidden drives" in the section's menu: the hidden ones are listed, faded, so one can
    /// be brought back. Not kept: it is for the moment of bringing one back.
    show_hidden_drives: bool,
    /// "Empty Trash" was chosen on the Trash entry this frame.
    pending_empty_trash: bool,
    /// A folder "Disk map" was chosen on this frame.
    pending_disk_map: Option<PathBuf>,
    /// A saved search clicked this frame.
    pending_search: Option<SavedSearch>,
    /// A tag "Take off every file" was chosen on this frame.
    pending_untag: Option<String>,
    /// Index of the custom section whose title is being renamed, plus the edit buffer.
    renaming: Option<(usize, String)>,
    /// The remote and special-folder rows, read from /proc/self/mountinfo, user-dirs.dirs and
    /// a stat per folder: every few seconds, not on every frame the sidebar is drawn.
    rows_cache: Option<(Instant, Vec<Row>, Vec<Row>)>,
    /// mtime as of our own last read/write, so editing the file by hand reloads but our own
    /// saves do not bounce back at us.
    file_mtime: Option<SystemTime>,
    last_check: Instant,
    /// Whether edits made here are written to the file. Not in the chooser, which borrows the
    /// file manager's places and must not rearrange them behind its back.
    pub persist: bool,
    /// F6 or Ctrl+Left: the keys move through the sidebar rather than the pane.
    pub focused: bool,
    /// The entry the keys are on, counted down the sidebar (headings too). None: not yet
    /// placed; the next frame puts it on the folder shown, or the top.
    cursor: Option<usize>,
    /// How many entries the keys could reach last frame.
    reachable: usize,
    /// The keys' ring glides between entries (`Settings::animations`), set before each frame.
    pub animations: bool,
}

/// What the keys do in the sidebar this frame.
#[derive(Default)]
struct Keys {
    on: bool,
    moved: bool,
    enter: bool,
    menu: bool,
}

impl Sidebar {
    /// F6 and Ctrl+arrows take the keys in and out.
    pub fn focus(&mut self, on: bool) {
        if on && !self.focused {
            self.cursor = None;
        }
        self.focused = on;
    }

    pub fn new() -> Self {
        Self {
            pending_drive: None,
            hidden_drives: mounting::hidden::Hidden::load(),
            show_hidden_drives: false,
            pending_empty_trash: false,
            pending_disk_map: None,
            pending_search: None,
            pending_untag: None,
            config: SidebarConfig::load(),
            renaming: None,
            rows_cache: None,
            file_mtime: file_mtime(),
            last_check: Instant::now(),
            persist: true,
            focused: false,
            cursor: None,
            reachable: 0,
            animations: true,
        }
    }

    /// Picks up hand edits to explorer-sidebar.jsonc, and drives hidden or shown again in
    /// another window. Returns true when something changed.
    pub fn poll(&mut self) -> bool {
        if self.hidden_drives.poll() {
            return true;
        }
        if self.last_check.elapsed() < Duration::from_millis(500) {
            return false;
        }
        self.last_check = Instant::now();
        let now = file_mtime();
        if now == self.file_mtime {
            return false;
        }
        self.file_mtime = now;
        self.config = SidebarConfig::load();
        log::info!("sidebar reloaded");
        true
    }

    /// Whether a drive known by these keys is hidden (the palette leaves those out too).
    pub fn is_hidden(&self, keys: &[String]) -> bool {
        self.hidden_drives.contains(keys)
    }

    /// What was asked of a drive this frame, if anything: mount one, unmount or safely remove
    /// one.
    pub fn take_drive_request(&mut self) -> Option<mounting::Request> {
        self.pending_drive.take()
    }

    /// The folder "Disk map" was chosen on this frame, if any.
    pub fn take_disk_map_request(&mut self) -> Option<PathBuf> {
        self.pending_disk_map.take()
    }

    /// The saved search clicked this frame, if any.
    pub fn take_search_request(&mut self) -> Option<SavedSearch> {
        self.pending_search.take()
    }

    /// The tag to take off every file, chosen this frame.
    pub fn take_untag_request(&mut self) -> Option<String> {
        self.pending_untag.take()
    }

    /// Keeps a search. The same one again is not kept twice; returns whether it was new.
    pub fn save_search(&mut self, search: SavedSearch) -> bool {
        let i = self.builtin("searches");
        let sec = &mut self.config.sections[i];
        sec.hidden = false;
        let same = |s: &SavedSearch| SavedSearch { name: search.name.clone(), ..s.clone() } == search;
        if sec.searches.iter().any(same) {
            return false;
        }
        sec.searches.push(search);
        self.commit();
        true
    }

    /// The built-in section `id`, put after Special Folders the first time it has something.
    fn builtin(&mut self, id: &str) -> usize {
        let at = |cfg: &SidebarConfig, id: &str| cfg.sections.iter().position(|s| s.id.as_deref() == Some(id));
        if let Some(i) = at(&self.config, id) {
            return i;
        }
        let after = if id == "searches" { at(&self.config, "tags").or_else(|| at(&self.config, "special")) } else { at(&self.config, "special") };
        let i = after.map_or(self.config.sections.len(), |i| i + 1);
        self.config.sections.insert(i, Section { id: Some(id.into()), ..Default::default() });
        i
    }

    /// Whether "Empty Trash" was chosen on the Trash entry this frame.
    pub fn take_empty_trash_request(&mut self) -> bool {
        std::mem::take(&mut self.pending_empty_trash)
    }

    /// The sections a folder can be added to from the file view's menu: Special Folders and the
    /// user's own, with what each holds now so the menu can gray out where it already is.
    pub fn targets(&self) -> Vec<Target> {
        self.config
            .sections
            .iter()
            .enumerate()
            .filter(|(_, s)| !s.hidden && (s.id.as_deref() == Some("special") || !s.is_builtin()))
            .map(|(index, s)| Target {
                index,
                title: s.title(),
                paths: if s.is_builtin() {
                    self.special_list(s).into_iter().map(|r| r.path).collect()
                } else {
                    s.paths.iter().map(|p| expand(p)).collect()
                },
            })
            .collect()
    }

    /// Puts `path` in section `index`, at the end, or back where it was if it is a special
    /// folder that was removed.
    pub fn add(&mut self, index: usize, path: &Path) {
        let Some(sec) = self.config.sections.get_mut(index) else { return };
        let p = contract(path);
        let was_removed = sec.removed.len();
        sec.removed.retain(|r| expand(r) != path);
        let changed = sec.removed.len() != was_removed || !sec.paths.iter().any(|q| expand(q) == path);
        if !sec.paths.iter().any(|q| expand(q) == path) {
            sec.paths.push(p);
        }
        if changed {
            self.commit();
        }
    }

    fn commit(&mut self) {
        if self.persist {
            self.config.save();
            // Adopt our own write so poll() does not treat it as an external edit.
            self.file_mtime = file_mtime();
        }
    }

    /// Returns a path when the user clicked an entry.
    /// `current_dir` is the active pane's folder, "Add current folder" uses it, which keeps
    /// Places editable without needing a file dialog.
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        drives: &Drives,
        icons: &mut IconCache,
        theme: &crate::browser::Theme,
        current_dir: &Path,
        keys: bool,
    ) -> Option<PathBuf> {
        let animations = self.animations;
        // The keys: up and down through the entries, Home and End, Enter to open (staying
        // here, to look through several places), F10 or the Menu key for the entry's menu,
        // Escape back to the pane.
        let mut k = Keys::default();
        if keys {
            let menu_key = ui.ctx().data_mut(|d| d.remove_temp::<bool>(egui::Id::new(crate::browser::MENU_KEY))).unwrap_or(false);
            let (up, down, home, end, enter, f10, escape) = ui.input(|i| {
                let plain = i.modifiers.is_none();
                (
                    plain && i.key_pressed(egui::Key::ArrowUp),
                    plain && i.key_pressed(egui::Key::ArrowDown),
                    plain && i.key_pressed(egui::Key::Home),
                    plain && i.key_pressed(egui::Key::End),
                    plain && i.key_pressed(egui::Key::Enter),
                    i.key_pressed(egui::Key::F10),
                    i.key_pressed(egui::Key::Escape),
                )
            });
            if escape {
                self.focused = false;
            } else {
                let last = self.reachable.saturating_sub(1);
                if let Some(c) = self.cursor {
                    let to = if up {
                        c.saturating_sub(1)
                    } else if down {
                        (c + 1).min(last)
                    } else if home {
                        0
                    } else if end {
                        last
                    } else {
                        c
                    };
                    k.moved = to != c;
                    self.cursor = Some(to.min(last));
                }
                k = Keys { on: true, enter, menu: f10 || menu_key, ..k };
            }
        }
        let cursor = self.cursor.filter(|_| k.on);
        // Counted as they are drawn; the first entry showing the folder in view, for a cursor
        // not yet placed.
        let mut seen = 0usize;
        let mut shown_here: Option<usize> = None;
        // Marks the entry the keys are on. Returns whether it is that one.
        // Where the keys' ring belongs, found as the entries are drawn and painted after them,
        // gliding there from where it was.
        let ring_at = std::cell::Cell::new(None);
        let reach = |ui: &egui::Ui, rect: egui::Rect, n: &mut usize| -> bool {
            let here = cursor == Some(*n);
            *n += 1;
            if here {
                ring_at.set(Some(rect.expand(1.0)));
                if k.moved {
                    ui.scroll_to_rect(rect, None);
                }
            }
            here
        };
        let ring_id = egui::Id::new("sidebar-ring");
        if self.rows_cache.as_ref().is_none_or(|(t, _, _)| t.elapsed() >= Duration::from_secs(5)) {
            self.rows_cache = Some((Instant::now(), remote_rows(), special_rows()));
        }

        let mut clicked = None;
        let mut dirty = false;

        // Initialize special paths if empty, so the user can reorder them
        for section in &mut self.config.sections {
            if section.id.as_deref() == Some("special") && section.paths.is_empty() {
                section.paths = special_rows().into_iter().map(|r| contract(&r.path)).collect();
                dirty = true;
            }
        }
        dirty |= migrate_recent(&mut self.config);
        let tags = crate::tags::all();
        if !tags.is_empty() && !self.config.sections.iter().any(|s| s.id.as_deref() == Some("tags")) {
            self.builtin("tags");
            dirty = true;
        }
        // Edits are collected and applied after the loop so we never mutate the vector we
        // are iterating.
        // Two sections to change places: past one that is not shown too.
        let mut move_section: Option<(usize, usize)> = None;
        let mut toggle: Option<usize> = None;
        let mut remove: Option<usize> = None;
        // Special folders that were removed, chosen to come back: the section and the folders.
        let mut restore: Option<(usize, Vec<PathBuf>)> = None;
        let mut add_section = false;
        let mut add_path: Option<usize> = None;
        // (section, the entries as shown, which one, -1 up / +1 down)
        let mut path_move: Option<(usize, Vec<PathBuf>, usize, isize)> = None;
        let mut path_remove: Option<(usize, PathBuf)> = None;
        // (section, which saved search, the one to change places with; None: removed)
        let mut search_edit: Option<(usize, usize, Option<usize>)> = None;
        let mut commit_rename = false;
        let mut cancel_rename = false;

        let visible: Vec<usize> = (0..self.config.sections.len())
            .filter(|&i| {
                let s = &self.config.sections[i];
                // Nothing under them, no heading either.
                let empty = match s.id.as_deref() {
                    Some("tags") => tags.is_empty(),
                    Some("searches") => s.searches.is_empty(),
                    _ => false,
                };
                !s.hidden && !empty
            })
            .collect();
        let ppp = ui.ctx().pixels_per_point();

        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                // What the entries scroll with: the ring is placed relative to it.
                let origin = ui.min_rect().min.to_vec2();
                for (pos, &i) in visible.iter().enumerate() {
                    let section = self.config.sections[i].clone();

                    // --- heading ---
                    // A heading the keys are on: Enter folds it, F10 opens its menu.
                    let heading_here = cursor == Some(seen);

                    ui.horizontal(|ui| {
                        let renaming_this =
                            matches!(&self.renaming, Some((idx, _)) if *idx == i);
                        if renaming_this {
                            if let Some((_, buf)) = &mut self.renaming {
                                let resp = ui.add(
                                    egui::TextEdit::singleline(buf).desired_width(140.0),
                                );
                                if ui.input(|inp| inp.key_pressed(egui::Key::Escape)) {
                                    cancel_rename = true;
                                } else if resp.lost_focus()
                                    && ui.input(|inp| inp.key_pressed(egui::Key::Enter))
                                {
                                    commit_rename = true;
                                } else {
                                    resp.request_focus();
                                }
                            }
                        } else {
                            let chevron = if section.collapsed {
                                Glyph::ChevronRight
                            } else {
                                Glyph::ChevronDown
                            };
                            if glyph::button(
                                ui,
                                chevron,
                                true,
                                "",
                                theme.text.gamma_multiply(0.75),
                                theme.accent_text,
                            ) {
                                toggle = Some(i);
                            }
                            let resp = ui.add(
                                egui::Button::new(
                                    egui::RichText::new(section.title())
                                        .color(theme.accent_text)
                                        .strong(),
                                )
                                .frame(false),
                            );
                            if resp.clicked() || (heading_here && k.enter) {
                                toggle = Some(i);
                            }
                            // Custom sections rename on double-click; built-in titles are fixed.
                            if !section.is_builtin() && resp.double_clicked() {
                                self.renaming = Some((i, section.title()));
                            }
                            // Moving, renaming and removing a section live in its right-click
                            // menu rather than as buttons on every heading.
                            let key_at = (heading_here && k.menu).then(|| resp.rect.left_bottom());
                            crate::browser::context_popup(&resp, crate::browser::right_click_opens(&resp), key_at, |ui| {
                                if ui.add_enabled(pos > 0, egui::Button::new("Move up")).clicked() {
                                    move_section = Some((i, visible[pos - 1]));
                                    ui.close();
                                }
                                if ui.add_enabled(pos + 1 < visible.len(), egui::Button::new("Move down")).clicked() {
                                    move_section = Some((i, visible[pos + 1]));
                                    ui.close();
                                }
                                // A special folder removed comes back from here: one, or all of them.
                                if section.id.as_deref() == Some("special") && !section.removed.is_empty() {
                                    ui.separator();
                                    let gone: Vec<PathBuf> = section.removed.iter().map(|r| expand(r)).collect();
                                    ui.menu_button("Restore removed", |ui| {
                                        for p in &gone {
                                            let label = if crate::fileops::in_trash(p) {
                                                "Trash".to_string()
                                            } else if crate::recent::is_recent(p) {
                                                "Recent Files".to_string()
                                            } else {
                                                p.file_name().map_or_else(|| p.to_string_lossy().into_owned(), |n| n.to_string_lossy().into_owned())
                                            };
                                            if ui.button(label).on_hover_text(p.to_string_lossy()).clicked() {
                                                restore = Some((i, vec![p.clone()]));
                                                ui.close();
                                            }
                                        }
                                        if gone.len() > 1 {
                                            ui.separator();
                                            if ui.button("All").clicked() {
                                                restore = Some((i, gone.clone()));
                                                ui.close();
                                            }
                                        }
                                    });
                                }
                                // Hidden drives listed again, faded, so one can be shown again.
                                if section.id.as_deref() == Some("mounted") {
                                    ui.separator();
                                    let any = !self.hidden_drives.is_empty() || self.show_hidden_drives;
                                    let mut on = self.show_hidden_drives;
                                    if ui
                                        .add_enabled(any, egui::Checkbox::new(&mut on, "Show hidden drives"))
                                        .on_disabled_hover_text("No drive is hidden; right-click one and choose Hide")
                                        .changed()
                                    {
                                        self.show_hidden_drives = on;
                                        ui.close();
                                    }
                                }
                                if !section.is_builtin() {
                                    ui.separator();
                                    if ui.button("Rename").clicked() {
                                        self.renaming = Some((i, section.title()));
                                        ui.close();
                                    }
                                    if ui.button("Remove section").clicked() {
                                        remove = Some(i);
                                        ui.close();
                                    }
                                }
                            });
                        }
                    });
                    let line = egui::Rect::from_min_size(egui::pos2(ui.min_rect().left(), ui.min_rect().bottom() - 20.0), egui::vec2(ui.available_width(), 20.0));
                    reach(ui, line, &mut seen);

                    if section.collapsed {
                        continue;
                    }

                    let rows = self.rows_for(&section, drives);
                    let n = rows.len();
                    let custom = !section.is_builtin();
                    let editable = custom || section.id.as_deref() == Some("special");
                    for (ri, row) in rows.iter().enumerate() {
                        let (action, resp) = draw_row(ui, row, icons, theme, ppp);
                        let mut open = |clicked: &mut Option<PathBuf>, pending: &mut Option<mounting::Request>| match row.volume() {
                            None if row.search.is_some() => self.pending_search = row.search.clone(),
                            // A drive not mounted: mounted, then opened (main.rs), unless an action
                            // on it is already running.
                            Some(v) => {
                                if !row.drive.as_ref().is_some_and(|d| d.busy) {
                                    *pending = Some(mounting::Request::Mount(v.clone()));
                                }
                            }
                            None => *clicked = Some(row.path.clone()),
                        };
                        match action {
                            RowAction::Open => open(&mut clicked, &mut self.pending_drive),
                            RowAction::Eject => self.pending_drive = unmount_request(row, true),
                            RowAction::None => {}
                        }
                        // Plain labels (Today, Yesterday) are not entries.
                        let entry = !row.is_label() && (!row.path.as_os_str().is_empty() || row.volume().is_some());
                        let here = entry && {
                            if shown_here.is_none() && row.path == current_dir && row.search.is_none() {
                                shown_here = Some(seen);
                            }
                            reach(ui, resp.rect, &mut seen)
                        };
                        if here && k.enter {
                            // Opened, and back to the pane to look at it.
                            open(&mut clicked, &mut self.pending_drive);
                            self.focused = false;
                        }
                        let key_at = (here && k.menu).then(|| resp.rect.left_bottom() + egui::vec2(24.0, 0.0));
                        if row.search.is_some() {
                            if self.persist {
                                crate::browser::context_popup(&resp, crate::browser::right_click_opens(&resp), key_at, |ui| {
                                    for (on, label, to) in [(ri > 0, "Move up", ri.wrapping_sub(1)), (ri + 1 < n, "Move down", ri + 1)] {
                                        if ui.add_enabled(on, egui::Button::new(label)).clicked() {
                                            search_edit = Some((i, ri, Some(to)));
                                            ui.close();
                                        }
                                    }
                                    ui.separator();
                                    if ui.button("Remove").clicked() {
                                        search_edit = Some((i, ri, None));
                                        ui.close();
                                    }
                                });
                            }
                            continue;
                        }
                        if section.id.as_deref() == Some("tags") {
                            if self.persist {
                                crate::browser::context_popup(&resp, crate::browser::right_click_opens(&resp), key_at, |ui| {
                                    if ui.button("Take off every file").on_hover_text("The files stay; Ctrl+Z puts it back on them").clicked() {
                                        self.pending_untag = Some(row.label.clone());
                                        ui.close();
                                    }
                                });
                            }
                            continue;
                        }
                        if !editable {
                            // A drive's menu: mount it, what takes its room, unmount it, a
                            // removable one's eject button for the keys, and hide it.
                            if entry {
                                let menu = drive_menu(row, self.persist, ri, n);
                                if menu.any() {
                                    let mut picked = None;
                                    crate::browser::context_popup(&resp, crate::browser::right_click_opens(&resp), key_at, |ui| {
                                        picked = menu.show(ui);
                                    });
                                    match picked {
                                        Some(DriveAction::Mount) => open(&mut clicked, &mut self.pending_drive),
                                        Some(DriveAction::DiskMap) => self.pending_disk_map = Some(row.path.clone()),
                                        Some(DriveAction::Unmount) => self.pending_drive = unmount_request(row, false),
                                        Some(DriveAction::Eject) => self.pending_drive = unmount_request(row, true),
                                        Some(DriveAction::Hide) => {
                                            if let Some(d) = &row.drive {
                                                self.hidden_drives.hide(&d.keys);
                                            }
                                        }
                                        Some(DriveAction::Unhide) => {
                                            if let Some(d) = &row.drive {
                                                self.hidden_drives.unhide(&d.keys);
                                            }
                                        }
                                        Some(DriveAction::MoveUp) | Some(DriveAction::MoveDown) => {
                                            let to = if picked == Some(DriveAction::MoveUp) { ri.wrapping_sub(1) } else { ri + 1 };
                                            let shown: Vec<Vec<String>> = rows.iter().map(order_keys).collect();
                                            self.hidden_drives.swap(&shown, ri, to);
                                        }
                                        None => {}
                                    }
                                }
                            }
                            continue;
                        }
                        let shown = || rows.iter().map(|r| r.path.clone()).collect::<Vec<_>>();
                        let trash = self.persist && crate::fileops::in_trash(&row.path);
                        let mut empty_trash = false;
                        let mut map = false;
                        crate::browser::context_popup(&resp, crate::browser::right_click_opens(&resp), key_at, |ui| {
                            // What the Trash entry is for, above the arranging every entry has;
                            // for a folder, what takes its room.
                            if trash {
                                if ui.button(egui::RichText::new("Empty Trash").color(theme.error)).clicked() {
                                    empty_trash = true;
                                    ui.close();
                                }
                                ui.separator();
                            } else if self.persist && row.path.is_dir() {
                                if ui.button("Disk map").on_hover_text("What takes the room in it").clicked() {
                                    map = true;
                                    ui.close();
                                }
                                ui.separator();
                            }
                            if ui.add_enabled(ri > 0, egui::Button::new("Move up")).clicked() {
                                path_move = Some((i, shown(), ri, -1));
                                ui.close();
                            }
                            if ui.add_enabled(ri + 1 < n, egui::Button::new("Move down")).clicked() {
                                path_move = Some((i, shown(), ri, 1));
                                ui.close();
                            }
                            ui.separator();
                            if ui
                                .button("Remove")
                                .on_hover_text("Right-click a folder and choose \"Add to sidebar\" to bring it back")
                                .clicked()
                            {
                                path_remove = Some((i, row.path.clone()));
                                ui.close();
                            }
                        });
                        self.pending_empty_trash |= empty_trash;
                        if map {
                            self.pending_disk_map = Some(row.path.clone());
                        }
                    }
                    if custom {
                        ui.horizontal(|ui| {
                            ui.add_space(INDENT);
                            if glyph::button(ui, Glyph::Plus, true, "", theme.text.gamma_multiply(0.75), theme.accent_text) {
                                add_path = Some(i);
                            }
                            if ui
                                .add(
                                    egui::Button::new(
                                        egui::RichText::new("Add current folder").size(11.0).weak(),
                                    )
                                    .frame(false),
                                )
                                .on_hover_text(current_dir.to_string_lossy().to_string())
                                .clicked()
                            {
                                add_path = Some(i);
                            }
                        });
                    }
                    ui.add_space(6.0);
                }

                ui.separator();
                ui.horizontal(|ui| {
                    if glyph::button(ui, Glyph::Plus, true, "", theme.text.gamma_multiply(0.75), theme.accent_text) {
                        add_section = true;
                    }
                    if ui
                        .add(egui::Button::new(egui::RichText::new("New section")).frame(false))
                        .clicked()
                    {
                        add_section = true;
                    }
                });
                // The keys' ring, over the entries, gliding from the one it was on.
                match ring_at.get() {
                    Some(r) => {
                        let at = crate::browser::glide_rect(ui.ctx(), ring_id, r.translate(-origin), animations).translate(origin);
                        ui.painter().rect_stroke(at, 3.0, egui::Stroke::new(1.5, theme.accent), egui::StrokeKind::Inside);
                    }
                    None => crate::browser::glide_forget(ui.ctx(), ring_id),
                }
            });

        self.reachable = seen;
        if self.focused && self.cursor.is_none() && seen > 0 {
            self.cursor = Some(shown_here.unwrap_or(0));
        }
        if let Some(i) = toggle {
            self.config.sections[i].collapsed = !self.config.sections[i].collapsed;
            dirty = true;
        }
        if let Some((i, with)) = move_section {
            self.config.sections.swap(i, with);
            dirty = true;
        }
        if let Some((i, at, to)) = search_edit {
            let list = &mut self.config.sections[i].searches;
            match to {
                Some(to) => list.swap(at, to),
                None => {
                    list.remove(at);
                }
            }
            dirty = true;
        }
        if let Some(i) = remove {
            self.config.sections.remove(i);
            dirty = true;
        }
        // Back where each was (`add`), which writes the sidebar file itself.
        if let Some((i, paths)) = restore {
            for p in paths {
                self.add(i, &p);
            }
        }
        if cancel_rename {
            self.renaming = None;
        }
        if commit_rename {
            if let Some((i, buf)) = self.renaming.take() {
                let name = buf.trim();
                if !name.is_empty() {
                    if let Some(sec) = self.config.sections.get_mut(i) {
                        sec.name = Some(name.to_string());
                        dirty = true;
                    }
                }
            }
        }
        if let Some(i) = add_path {
            if let Some(sec) = self.config.sections.get_mut(i) {
                let p = contract(current_dir);
                if !sec.paths.contains(&p) {
                    sec.paths.push(p);
                    dirty = true;
                }
            }
        }
        if let Some((i, shown, ri, delta)) = path_move {
            if let Some(sec) = self.config.sections.get_mut(i) {
                dirty |= move_entry(sec, shown, ri, delta);
            }
        }
        if let Some((i, path)) = path_remove {
            let defaults = self.rows_cache.as_ref().map(|c| c.2.clone()).unwrap_or_default();
            if let Some(sec) = self.config.sections.get_mut(i) {
                dirty |= remove_entry(sec, &path, defaults.iter().any(|r| r.path == path));
            }
        }
        if add_section {
            let n = self.config.sections.iter().filter(|s| !s.is_builtin()).count() + 1;
            self.config.sections.push(Section {
                name: Some(format!("Places {n}")),
                ..Default::default()
            });
            dirty = true;
        }
        if dirty {
            self.commit();
        }
        clicked
    }

    fn rows_for(&self, section: &Section, drives: &Drives) -> Vec<Row> {
        match section.id.as_deref() {
            Some("mounted") => self.drive_rows(drives),
            Some("remote") => self.rows_cache.as_ref().map(|c| c.1.clone()).unwrap_or_default(),
            Some("special") => self.special_list(section),
            Some("tags") => crate::tags::all().iter().map(|t| glyph_row(t.clone(), crate::tags::place(t), Glyph::Tag)).collect(),
            Some("searches") => section
                .searches
                .iter()
                .map(|s| Row { search: Some(s.clone()), ..glyph_row(if s.name.is_empty() { s.query.clone() } else { s.name.clone() }, expand(&s.folder), Glyph::Search) })
                .collect(),
            _ => section.paths.iter().map(|p| folder_row(expand(p), INDENT)).collect(),
        }
    }

    /// Mounted Disks: the mounted drives, then the ones that are not mounted, dimmed. Hidden
    /// ones only while "Show hidden drives" is on.
    fn drive_rows(&self, drives: &Drives) -> Vec<Row> {
        let busy = drives.busy();
        let mut rows = Vec::new();
        for m in drives.mounts() {
            let keys = if m.system { Vec::new() } else { m.keys() };
            let hidden = !keys.is_empty() && self.hidden_drives.contains(&keys);
            if hidden && !self.show_hidden_drives {
                continue;
            }
            let name = m.display_name();
            let image = m.kind == crate::drives::DriveKind::Image;
            let unmountable = m.unmountable && drives.known(&m.device).is_some();
            rows.push(Row {
                label: name.clone(),
                path: m.mountpoint.clone(),
                icons: m.kind.icon_names().iter().map(|s| (*s).to_string()).collect(),
                // An image is as full as it will ever be: only its size says something.
                usage: Some((
                    if image { 0.0 } else { m.percent_used() / 100.0 },
                    if image {
                        format!("{}  ·  disk image", human_size(m.total))
                    } else {
                        format!("{} / {}  ·  {:.0}%", human_size(m.used), human_size(m.total), m.percent_used())
                    },
                )),
                indent: INDENT,
                eject: (m.ejectable || (image && unmountable)).then(|| m.device.clone()),
                drive: Some(DriveRow {
                    volume: None,
                    mounted: Some((m.device.clone(), m.mountpoint.clone(), name)),
                    unmountable,
                    keys,
                    hidden,
                    busy: busy == Some(m.device.as_str()),
                    image,
                }),
                glyph: None,
                search: None,
            });
        }
        for v in drives.volumes() {
            let hidden = self.hidden_drives.contains(&v.keys);
            if hidden && !self.show_hidden_drives {
                continue;
            }
            rows.push(Row {
                label: v.name.clone(),
                path: PathBuf::new(),
                icons: v.kind.icon_names().iter().map(|s| (*s).to_string()).collect(),
                usage: None,
                indent: INDENT,
                eject: None,
                drive: Some(DriveRow {
                    volume: Some(v.clone()),
                    mounted: None,
                    unmountable: false,
                    keys: v.keys.clone(),
                    hidden,
                    busy: busy == Some(v.object.as_str()),
                    image: false,
                }),
                glyph: None,
                search: None,
            });
        }
        // In the order the user put them in ("Move up", "Move down").
        let shown: Vec<Vec<String>> = rows.iter().map(order_keys).collect();
        let mut slots: Vec<Option<Row>> = rows.into_iter().map(Some).collect();
        self.hidden_drives.arrange(&shown).into_iter().filter_map(|i| slots[i].take()).collect()
    }

    /// Special Folders as shown: in the order the file keeps, the folders xdg-user-dirs names
    /// that the file does not mention yet at the end, folders the user added among them, and
    /// none that were removed.
    fn special_list(&self, section: &Section) -> Vec<Row> {
        let defaults = self.rows_cache.as_ref().map(|c| c.2.clone()).unwrap_or_default();
        let removed: Vec<PathBuf> = section.removed.iter().map(|p| expand(p)).collect();
        let mut out: Vec<Row> = Vec::new();
        for p in &section.paths {
            let path = expand(p);
            if removed.contains(&path) || out.iter().any(|r| r.path == path) {
                continue;
            }
            match defaults.iter().find(|r| r.path == path) {
                Some(row) => out.push(row.clone()),
                None => out.push(folder_row(path, INDENT * 2.0)),
            }
        }
        for row in defaults {
            if !removed.contains(&row.path) && !out.iter().any(|r| r.path == row.path) {
                out.push(row);
            }
        }
        out
    }

}

/// A section the file view's "Add to sidebar" menu offers, as `Sidebar::targets` lists them.
pub struct Target {
    pub index: usize,
    pub title: String,
    /// What the section shows now, to gray out the sections a folder is already in.
    pub paths: Vec<PathBuf>,
}

/// A place that is not a folder, with a mark of its own.
fn glyph_row(label: String, path: PathBuf, glyph: Glyph) -> Row {
    Row { label, path, icons: Vec::new(), usage: None, indent: INDENT, eject: None, drive: None, glyph: Some(glyph), search: None }
}

/// A folder the user put in a section: its name, and the plain folder icon.
fn folder_row(path: PathBuf, indent: f32) -> Row {
    Row {
        label: path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.to_string_lossy().into_owned()),
        icons: vec!["inode-directory".into()],
        path,
        usage: None,
        indent,
        eject: None,
        drive: None,
        glyph: None,
        search: None,
    }
}

/// Moves entry `ri` of `shown` (the section's entries as drawn) one place up or down, and
/// keeps that order. Removed special folders stay remembered after the shown ones, so one
/// that is added back can find its place again.
fn move_entry(sec: &mut Section, mut shown: Vec<PathBuf>, ri: usize, delta: isize) -> bool {
    let Some(to) = ri.checked_add_signed(delta).filter(|&t| t < shown.len()) else { return false };
    shown.swap(ri, to);
    let mut paths: Vec<String> = shown.iter().map(|p| contract(p)).collect();
    for p in &sec.paths {
        if sec.removed.iter().any(|r| expand(r) == expand(p)) && !paths.iter().any(|q| expand(q) == expand(p)) {
            paths.push(p.clone());
        }
    }
    sec.paths = paths;
    true
}

/// Takes `path` out of the section. A special folder from xdg-user-dirs (`from_desktop`) would
/// come straight back, so it is remembered as removed instead; anything the user added is
/// simply dropped.
fn remove_entry(sec: &mut Section, path: &Path, from_desktop: bool) -> bool {
    if sec.id.as_deref() == Some("special") && from_desktop {
        if sec.removed.iter().any(|r| expand(r) == path) {
            return false;
        }
        sec.removed.push(contract(path));
        return true;
    }
    let before = sec.paths.len();
    sec.paths.retain(|p| expand(p) != path);
    sec.paths.len() != before
}

/// What a drive is known by in the order of Mounted Disks: its UUIDs, or for a system mount,
/// which has none, where it is mounted.
fn order_keys(row: &Row) -> Vec<String> {
    match row.drive.as_ref() {
        Some(d) if !d.keys.is_empty() => d.keys.clone(),
        _ => vec![format!("mount:{}", row.path.display())],
    }
}

/// What a drive's right-click menu can do.
#[derive(Clone, Copy, PartialEq)]
enum DriveAction {
    Mount,
    DiskMap,
    Unmount,
    Eject,
    Hide,
    Unhide,
    MoveUp,
    MoveDown,
}

/// The items a drive's menu has, worked out from its row before the menu is drawn.
struct DriveMenu {
    /// Not mounted: "Mount and open", or "Unlock..." for a locked one.
    mount: Option<&'static str>,
    disk_map: bool,
    unmount: bool,
    eject: bool,
    hide: bool,
    unhide: bool,
    /// "Move up" and "Move down" are offered (not in the chooser, not for a lone drive)...
    moves: bool,
    /// ...and there is a drive above it, below it.
    up: bool,
    down: bool,
    /// An action on it is running: the rest wait.
    busy: bool,
}

/// What `row`'s menu offers. `persist`: this is the file manager, not the chooser, which shows
/// the places but changes nothing about them.
/// `ri` of `n`: where it is in the section.
fn drive_menu(row: &Row, persist: bool, ri: usize, n: usize) -> DriveMenu {
    let d = row.drive.as_ref();
    let volume = row.volume();
    DriveMenu {
        mount: volume.map(|v| if v.locked { "Unlock..." } else { "Mount and open" }),
        disk_map: persist && volume.is_none(),
        unmount: d.is_some_and(|d| d.unmountable),
        eject: row.eject.is_some() && !d.is_some_and(|d| d.image),
        hide: persist && d.is_some_and(|d| !d.keys.is_empty() && !d.hidden),
        unhide: persist && d.is_some_and(|d| d.hidden),
        moves: persist && n > 1,
        up: ri > 0,
        down: ri + 1 < n,
        busy: d.is_some_and(|d| d.busy),
    }
}

impl DriveMenu {
    fn any(&self) -> bool {
        self.mount.is_some() || self.disk_map || self.unmount || self.eject || self.hide || self.unhide || self.moves
    }

    /// Draws the items, in groups with a line between them. Returns the one picked.
    fn show(&self, ui: &mut egui::Ui) -> Option<DriveAction> {
        let mut picked = None;
        let mut first = true;
        let mut group = |ui: &mut egui::Ui, items: &[(bool, &str, &str, DriveAction)]| {
            if !items.iter().any(|i| i.0) {
                return;
            }
            if !first {
                ui.separator();
            }
            first = false;
            for &(shown, label, hover, action) in items {
                if !shown {
                    continue;
                }
                let waits = self.busy && matches!(action, DriveAction::Mount | DriveAction::Unmount | DriveAction::Eject);
                // At the top or the bottom there is nowhere to move it.
                let stuck = (action == DriveAction::MoveUp && !self.up) || (action == DriveAction::MoveDown && !self.down);
                let mut r = ui.add_enabled(!waits && !stuck, egui::Button::new(label));
                if !hover.is_empty() {
                    r = r.on_hover_text(hover);
                }
                if r.clicked() {
                    picked = Some(action);
                    ui.close();
                }
            }
        };
        group(ui, &[(self.mount.is_some(), self.mount.unwrap_or(""), "", DriveAction::Mount)]);
        group(ui, &[(self.disk_map, "Disk map", "What takes the room on it", DriveAction::DiskMap)]);
        group(
            ui,
            &[
                (self.unmount, "Unmount", "Tabs open on it go to the home folder first", DriveAction::Unmount),
                (self.eject, "Safely remove", "Unmount it and power it off, so it can be pulled out", DriveAction::Eject),
            ],
        );
        group(ui, &[(self.moves, "Move up", "", DriveAction::MoveUp), (self.moves, "Move down", "", DriveAction::MoveDown)]);
        group(
            ui,
            &[
                (self.hide, "Hide", "\"Show hidden drives\" in the section's menu brings it back", DriveAction::Hide),
                (self.unhide, "Show again", "", DriveAction::Unhide),
            ],
        );
        picked
    }
}

/// Unmounting (`eject`: and powering off) the drive on `row`; nothing while an action on it runs.
fn unmount_request(row: &Row, eject: bool) -> Option<mounting::Request> {
    let d = row.drive.as_ref().filter(|d| !d.busy)?;
    let (device, mountpoint, name) = d.mounted.clone()?;
    Some(mounting::Request::Unmount { device, mountpoint, name, eject: eject && !d.image })
}

/// What the user did on an entry row with the left button; the right button's menu is the
/// caller's, on the response this hands back.
#[derive(PartialEq)]
enum RowAction {
    None,
    Open,
    Eject,
}

fn draw_row(
    ui: &mut egui::Ui,
    row: &Row,
    icons: &mut IconCache,
    theme: &crate::browser::Theme,
    ppp: f32,
) -> (RowAction, egui::Response) {
    // Headings inside a section (Today/Yesterday) render as plain labels.
    if row.is_label() {
        let resp = ui
            .horizontal(|ui| {
                ui.add_space(row.indent);
                ui.label(egui::RichText::new(&row.label).weak().size(11.0));
            })
            .response;
        return (RowAction::None, resp);
    }

    // A drive has a second line, mounted or not, so its icon can stand beside both.
    let is_drive = row.drive.is_some();
    let usage_h = if row.usage.is_some() || is_drive { 16.0 } else { 0.0 };
    let height = ROW_H + usage_h;
    let (rect, mut resp) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), height), egui::Sense::click());
    // A drive not mounted is dimmed, and a hidden one shown for the moment fainter still.
    let drive = row.drive.as_ref();
    let busy = drive.is_some_and(|d| d.busy);
    let hidden = drive.is_some_and(|d| d.hidden);
    let volume = row.volume();
    let fade = if hidden {
        0.35
    } else if volume.is_some() {
        0.55
    } else {
        1.0
    };
    if let Some(v) = volume {
        let what = if v.locked { "Encrypted: click to unlock and open it" } else { "Not mounted: click to mount and open it" };
        resp = resp.on_hover_text(format!("{what}\n{}, {}", crate::mounting::volumes::size_text(v.size), v.fstype));
    }
    if hidden {
        resp = resp.on_hover_text("Hidden: right-click it and choose Show again");
    }
    if resp.hovered() {
        ui.painter().rect_filled(rect, 2.0, theme.accent.gamma_multiply(0.18));
    }

    // The middle of the first line, the name's.
    let line_y = rect.min.y + 3.0 + ICON_SZ / 2.0;
    let icon_sz = if is_drive { DRIVE_ICON_SZ } else { ICON_SZ };
    let icon_rect = if is_drive {
        // Moved left by the room a standing drive leaves at its sides, so the drive itself
        // lines up with the icons of the places above.
        egui::Rect::from_center_size(egui::pos2(rect.min.x + row.indent - 4.0 + icon_sz / 2.0, rect.center().y), egui::vec2(icon_sz, icon_sz))
    } else {
        egui::Rect::from_min_size(egui::pos2(rect.min.x + row.indent, rect.min.y + 3.0), egui::vec2(icon_sz, icon_sz))
    };
    // The fallback chain, from the first theme that has any of it: a drive-harddisk-nvme.svg in
    // a theme lights up by itself, and one further down never wins over the first theme's.
    if let Some(g) = row.glyph {
        glyph::paint(ui.painter(), icon_rect, g, theme.accent_text);
    }
    let tex = if row.glyph.is_some() {
        None
    } else if row.icons.first().is_some_and(|n| n == "inode-directory") {
        // A folder of the user's own: a git repository, games and so on, as in the list.
        let names = icons.folder_names(&row.path);
        icons.get_first(ui.ctx(), &names, icon_sz, ppp, theme.icon_tint)
    } else {
        icons.get_first(ui.ctx(), &row.icons, icon_sz, ppp, theme.icon_tint)
    };
    if let Some(tex) = tex {
        ui.painter().image(
            tex,
            icon_rect,
            egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
            egui::Color32::WHITE.gamma_multiply(fade),
        );
    }

    // Inline controls, right-aligned on the same row, stacking them underneath tripled the
    // vertical space each entry took.
    let mut action = RowAction::None;
    let mut text_right = rect.max.x - 16.0;

    // An action running on the drive: a spinner where its button would be.
    let slot = egui::Rect::from_min_size(egui::pos2(text_right - 16.0, rect.min.y + 3.0), egui::vec2(16.0, 16.0));
    if busy {
        egui::Spinner::new().size(12.0).color(theme.accent).paint_at(ui, slot.shrink(2.0));
        text_right -= 18.0;
    } else if volume.is_some_and(|v| v.locked) {
        glyph::paint(ui.painter(), slot, Glyph::Lock, theme.text.gamma_multiply(0.6 * fade));
        text_right -= 18.0;
    }
    // Eject, for removable drives. Same right-aligned slot the reorder controls use, and it
    // shrinks text_right the same way, forgetting that is how the label paints over it.
    if row.eject.is_some() && !busy {
        let btn = egui::Rect::from_min_size(
            egui::pos2(text_right - 16.0, rect.min.y + 3.0),
            egui::vec2(16.0, 16.0),
        );
        let r = ui.interact(btn, ui.id().with((&row.label, "eject")), egui::Sense::click());
        let col = if r.hovered() { theme.accent_text } else { theme.text.gamma_multiply(0.7) };
        if r.hovered() {
            ui.painter().rect_filled(btn, 2.0, glyph::hover_wash(ui));
        }
        glyph::paint(ui.painter(), btn, Glyph::Eject, col);
        let _ = r.clone().on_hover_text(if drive.is_some_and(|d| d.image) { "Unmount" } else { "Safely remove" });
        if r.clicked() {
            action = RowAction::Eject;
        }
        text_right -= 18.0;
    }

    // (1) Elide instead of painting past the sidebar edge.
    let text_left = icon_rect.max.x + if is_drive { 2.0 } else { 6.0 };
    let label = crate::text::elide_end(ui, &row.label, (text_right - text_left).max(16.0));
    ui.painter().text(
        egui::pos2(text_left, line_y),
        egui::Align2::LEFT_CENTER,
        label,
        egui::TextStyle::Body.resolve(ui.style()),
        theme.text.gamma_multiply(fade),
    );

    // Capacity bar plus used/total/percent, as in the Dolphin reference.
    if let Some((frac, text)) = &row.usage {
        let bar = egui::Rect::from_min_max(
            egui::pos2(text_left, rect.min.y + ROW_H - 2.0),
            egui::pos2(rect.max.x - 6.0, rect.min.y + ROW_H + 2.0),
        );
        ui.painter().rect_filled(bar, 2.0, theme.text.gamma_multiply(0.15));
        let filled = egui::Rect::from_min_max(
            bar.min,
            egui::pos2(bar.min.x + bar.width() * frac.clamp(0.0, 1.0), bar.max.y),
        );
        // Nearly-full drives turn red; that is worth noticing at a glance.
        let colour = if *frac > 0.9 {
            egui::Color32::from_rgb(0xe0, 0x50, 0x50)
        } else {
            theme.accent
        };
        ui.painter().rect_filled(filled, 2.0, colour);

        let small = egui::FontId::proportional(10.0);
        let fitted = crate::text::elide_start(ui, text, bar.width());
        ui.painter().text(
            egui::pos2(bar.min.x, bar.max.y + 6.0),
            egui::Align2::LEFT_CENTER,
            fitted,
            small,
            theme.text.gamma_multiply(0.6),
        );
    } else if let Some(v) = volume {
        // A drive not mounted: what it is, where a mounted one has its capacity.
        let what = if v.locked { "Encrypted" } else { "Not mounted" };
        let text = format!("{what}  ·  {}  ·  {}", crate::mounting::volumes::size_text(v.size), v.fstype);
        let fitted = crate::text::elide_end(ui, &text, (rect.max.x - 6.0 - text_left).max(16.0));
        ui.painter().text(
            egui::pos2(text_left, rect.min.y + ROW_H + 8.0),
            egui::Align2::LEFT_CENTER,
            fitted,
            egui::FontId::proportional(10.0),
            theme.text.gamma_multiply(0.6 * fade),
        );
    }

    if action != RowAction::None {
        return (action, resp);
    }
    if resp.clicked() && (!row.path.as_os_str().is_empty() || volume.is_some()) {
        (RowAction::Open, resp)
    } else {
        (RowAction::None, resp)
    }
}

/// Network and FUSE mounts a user would open: cloud drives, sshfs, rclone, NFS and SMB shares,
/// wherever such things are mounted (home, /media, /mnt, /run/media). The FUSE mounts that are
/// plumbing rather than places (the document portal, gvfs's container, fusectl) are left out.
fn remote_rows() -> Vec<Row> {
    let mut out = Vec::new();
    let home = crate::panes::home_dir();
    let places = [home.clone(), PathBuf::from("/media"), PathBuf::from("/mnt"), PathBuf::from("/run/media")];
    if let Ok(info) = std::fs::read_to_string("/proc/self/mountinfo") {
        for line in info.lines() {
            let Some((left, right)) = line.split_once(" - ") else { continue };
            let Some(mp) = left.split(' ').nth(4) else { continue };
            let fstype = right.split(' ').next().unwrap_or("");
            let network = ["nfs", "nfs4", "cifs", "smb3", "sshfs", "fuse.sshfs", "9p"].contains(&fstype);
            let fuse = fstype.starts_with("fuse") && !["fusectl", "fuse.portal", "fuse.gvfsd-fuse"].contains(&fstype);
            if !network && !fuse {
                continue;
            }
            let path = PathBuf::from(mp.replace("\\040", " "));
            if !places.iter().any(|p| path.starts_with(p)) {
                continue;
            }
            out.push(Row {
                label: path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| path.to_string_lossy().into_owned()),
                icons: vec!["folder-cloud".into(), "inode-directory".into()],
                path,
                usage: None,
                indent: INDENT,
                eject: None,
                drive: None,
                glyph: None,
                search: None,
            });
        }
    }
    out.sort_by(|a, b| a.label.cmp(&b.label));
    out
}

/// Home plus the XDG user dirs, read from xdg-user-dirs rather than hardcoded.
fn special_rows() -> Vec<Row> {
    let home = crate::panes::home_dir();
    let mut out = vec![Row {
        label: "Home".into(),
        path: home.clone(),
        icons: vec!["user-home".into()],
        usage: None,
        indent: INDENT,
        eject: None,
        drive: None,
        glyph: None,
        search: None,
    }];

    for (key, fallback_name, icon) in crate::panes::USER_DIRS {
        let path = crate::panes::xdg_user_dir(key).unwrap_or_else(|| home.join(fallback_name));
        // xdg-user-dirs points a folder that does not exist at $HOME itself (Omarchy, for one,
        // has no Desktop, Public or Templates), and two keys may share a folder: neither is a
        // row of its own, or Home shows up several times.
        if !path.is_dir() || out.iter().any(|r| r.path == path) {
            continue;
        }
        out.push(Row {
            label: path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| fallback_name.into()),
            path,
            icons: vec![icon.into(), "inode-directory".into()],
            usage: None,
            indent: INDENT * 2.0,
            eject: None,
            drive: None,
            glyph: None,
            search: None,
        });
    }

    // Places of their own, not folders in Home: as far in as Home.
    out.push(Row {
        label: "Recent Files".into(),
        path: PathBuf::from(crate::recent::PATH),
        icons: vec!["folder-recent".into(), "document-open-recent".into()],
        usage: None,
        indent: INDENT,
        eject: None,
        drive: None,
        glyph: None,
        search: None,
    });
    // The trash view is the home trash's files/ folder; browser.rs recognizes it and swaps
    // in Restore / Empty Trash for the usual menu.
    let trash = crate::fileops::trash_files_dir();
    if trash.is_dir() {
        out.push(Row {
            label: "Trash".into(),
            path: trash,
            icons: vec!["user-trash".into()],
            usage: None,
            indent: INDENT,
            eject: None,
            drive: None,
            glyph: None,
            search: None,
        });
    }
    out
}

/// Recent Files was a section of its own, a heading without entries; now it is a place among
/// the special folders, before the trash. A hidden one stays out, remembered as removed (it
/// comes back from the section's menu). Once: the old section is gone after it.
fn migrate_recent(cfg: &mut SidebarConfig) -> bool {
    let Some(at) = cfg.sections.iter().position(|s| s.id.as_deref() == Some("recent")) else { return false };
    let old = cfg.sections.remove(at);
    let recent = crate::recent::PATH.to_string();
    if let Some(special) = cfg.sections.iter_mut().find(|s| s.id.as_deref() == Some("special")) {
        if old.hidden {
            if !special.removed.contains(&recent) {
                special.removed.push(recent);
            }
        } else if !special.paths.is_empty() && !special.paths.contains(&recent) {
            let trash = special.paths.iter().position(|p| crate::fileops::in_trash(&expand(p)));
            special.paths.insert(trash.unwrap_or(special.paths.len()), recent);
        }
    }
    true
}

/// Store paths under $HOME as "~/..." so the file stays portable and readable.
fn contract(p: &Path) -> String {
    let home = crate::panes::home_dir();
    match p.strip_prefix(&home) {
        Ok(rest) if !rest.as_os_str().is_empty() => format!("~/{}", rest.to_string_lossy()),
        _ => p.to_string_lossy().into_owned(),
    }
}

fn file_mtime() -> Option<SystemTime> {
    std::fs::metadata(SidebarConfig::path()).ok()?.modified().ok()
}

fn expand(s: &str) -> PathBuf {
    if let Some(rest) = s.strip_prefix("~/") {
        return crate::panes::home_dir().join(rest);
    }
    PathBuf::from(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_old_recent_section_moves_before_the_trash_once() {
        let trash = contract(&crate::fileops::trash_files_dir());
        let recent = Section { id: Some("recent".into()), ..Default::default() };
        let mut cfg = SidebarConfig { sections: vec![recent.clone(), special(&["/h", "/h/Music", &trash])] };
        assert!(migrate_recent(&mut cfg));
        assert_eq!(cfg.sections.len(), 1);
        assert_eq!(cfg.sections[0].paths, ["/h", "/h/Music", crate::recent::PATH, trash.as_str()]);
        assert!(!migrate_recent(&mut cfg), "once");

        // Hidden, it stays out, and the section's menu can bring it back.
        let hidden = Section { hidden: true, ..recent };
        let mut cfg = SidebarConfig { sections: vec![hidden, special(&["/h"])] };
        assert!(migrate_recent(&mut cfg));
        assert_eq!(cfg.sections[0].paths, ["/h"]);
        assert_eq!(cfg.sections[0].removed, [crate::recent::PATH]);
    }

    fn sidebar(sections: Vec<Section>) -> Sidebar {
        Sidebar {
            config: SidebarConfig { sections },
            pending_drive: None,
            hidden_drives: mounting::hidden::Hidden::at(None),
            show_hidden_drives: false,
            pending_empty_trash: false,
            pending_disk_map: None,
            pending_search: None,
            pending_untag: None,
            renaming: None,
            rows_cache: None,
            file_mtime: None,
            last_check: Instant::now(),
            persist: false,
            focused: false,
            cursor: None,
            reachable: 0,
            animations: true,
        }
    }

    fn special(paths: &[&str]) -> Section {
        Section { id: Some("special".into()), paths: paths.iter().map(|p| p.to_string()).collect(), ..Default::default() }
    }

    #[test]
    fn a_removed_special_folder_is_remembered_and_keeps_its_place_through_a_move() {
        let mut sec = special(&["/h", "/h/Documents", "/h/Music", "/h/Videos"]);
        assert!(remove_entry(&mut sec, Path::new("/h/Music"), true));
        assert_eq!(sec.removed, ["/h/Music"], "xdg-user-dirs would bring it back, so it is remembered");
        assert!(!remove_entry(&mut sec, Path::new("/h/Music"), true), "removing it twice changes nothing");

        // As drawn now: Music is gone. Moving Videos up past Documents keeps Music on file.
        let shown = ["/h", "/h/Documents", "/h/Videos"].map(PathBuf::from).to_vec();
        assert!(move_entry(&mut sec, shown, 2, -1));
        assert_eq!(sec.paths, ["/h", "/h/Videos", "/h/Documents", "/h/Music"]);
        assert!(sec.removed.contains(&"/h/Music".to_string()));
    }

    #[test]
    fn a_folder_the_user_added_is_dropped_when_removed() {
        let mut sec = special(&["/h", "/srv/projects"]);
        assert!(remove_entry(&mut sec, Path::new("/srv/projects"), false));
        assert_eq!(sec.paths, ["/h"]);
        assert!(sec.removed.is_empty());

        let mut own = Section { name: Some("Work".into()), paths: vec!["/a".into(), "/b".into()], ..Default::default() };
        assert!(remove_entry(&mut own, Path::new("/a"), false));
        assert_eq!(own.paths, ["/b"]);
    }

    #[test]
    fn a_search_is_kept_once_and_runs_again() {
        let mut sb = sidebar(vec![special(&["/h"]), Section { name: Some("Mine".into()), ..Default::default() }]);
        let search = SavedSearch { name: "a in usr".into(), folder: "/usr".into(), query: "a".into(), contents: false, kind: Some("Images".into()) };
        assert!(sb.save_search(search.clone()));
        assert!(!sb.save_search(SavedSearch { name: "another name".into(), ..search.clone() }), "the same search");
        assert!(sb.save_search(SavedSearch { contents: true, ..search.clone() }), "in the files is another one");
        let ids: Vec<_> = sb.config.sections.iter().map(|s| s.id.as_deref().unwrap_or("-")).collect();
        assert_eq!(ids, ["special", "searches", "-"]);
        let text = serde_json::to_string(&sb.config).unwrap();
        let back: SidebarConfig = json5::from_str(&text).unwrap();
        assert_eq!(back.sections[1].searches, sb.config.sections[1].searches);

        let mut tab = crate::panes::Tab::new("/".into());
        search.run(&mut tab);
        assert_eq!((tab.path(), tab.typeahead.as_str(), tab.recursive, tab.contents), (Path::new("/usr"), "a", true, false));
        assert_eq!(tab.kind, Some(crate::filter::Kind::Images));
        assert!(crate::browser::can_save_search(&tab));
        assert_eq!(SavedSearch::of(&tab), search);
    }

    #[test]
    fn moving_past_either_end_does_nothing() {
        let mut sec = special(&["/a", "/b"]);
        let shown = vec![PathBuf::from("/a"), PathBuf::from("/b")];
        assert!(!move_entry(&mut sec, shown.clone(), 0, -1));
        assert!(!move_entry(&mut sec, shown, 1, 1));
        assert_eq!(sec.paths, ["/a", "/b"]);
    }

    #[test]
    fn adding_a_removed_special_folder_back_puts_it_where_it_was() {
        let mut sb = sidebar(vec![special(&["/h", "/h/Music", "/h/Videos"])]);
        sb.config.sections[0].removed.push("/h/Music".into());
        sb.add(0, Path::new("/h/Music"));
        assert!(sb.config.sections[0].removed.is_empty());
        assert_eq!(sb.config.sections[0].paths, ["/h", "/h/Music", "/h/Videos"], "back in its old place, not at the end");
        sb.add(0, Path::new("/srv/new"));
        assert_eq!(sb.config.sections[0].paths.last().map(String::as_str), Some("/srv/new"));
    }
}
