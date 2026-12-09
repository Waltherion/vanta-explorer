//! The disk map (Ctrl+4): a pane's folder drawn as rings of what takes its space, the folder in
//! the middle and each ring outward a level deeper, every piece as wide as its share. The idea
//! is Filelight's. It is another way of showing the pane's folder, so clicking a piece goes into
//! it, and Back, Alt+Up and the path bar move the map the way they move the list.

mod draw;
mod scan;

pub use draw::Paint;

use crate::browser::{Action, View};
use crate::panes::Pane;
use draw::Piece;
use scan::lock;
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// A pane's map: the walk it is drawn from, and how much the trash holds.
pub struct Map {
    scan: Option<scan::Scan>,
    /// The trash's bytes, every drive's together, counted in the background: `None` until
    /// they are.
    trash: Arc<Mutex<Option<u64>>>,
    /// The folder last shown, and whether it is on btrfs.
    btrfs: Option<(PathBuf, bool)>,
}

impl Default for Map {
    fn default() -> Self {
        let map = Self { scan: None, trash: Arc::default(), btrfs: None };
        map.count_trash();
        map
    }
}

impl Map {
    pub fn new() -> Self {
        Self::default()
    }

    /// Something changed directly in `folder` (a file operation finished, or the folder was
    /// seen to change): it is read again, and the trash counted again.
    pub fn refresh(&self, folder: &Path) {
        if let Some(s) = &self.scan {
            if folder.starts_with(&s.root) {
                s.refresh(folder.to_path_buf());
            }
        }
        self.count_trash();
    }

    /// Stops the walk of a folder on the drive at `mountpoint`, and the walks put away there,
    /// before that drive is unmounted: a walk holds the folders it is reading open.
    pub fn forget_under(&mut self, mountpoint: &Path) {
        if self.scan.as_ref().is_some_and(|s| s.root.starts_with(mountpoint)) {
            // Dropped rather than put away (`Drop for Map` keeps it): dropping it stops it.
            self.scan = None;
        }
        forget_kept(mountpoint);
    }

    fn count_trash(&self) {
        let trash = self.trash.clone();
        let _ = std::thread::Builder::new().name("vx-diskmap-trash".into()).spawn(move || {
            let bytes = scan::trash_bytes();
            *trash.lock().unwrap_or_else(|e| e.into_inner()) = Some(bytes);
        });
    }
}

/// A map put away keeps its walk for a while, so showing it again, or going up to a folder
/// above it, does not read everything again.
impl Drop for Map {
    fn drop(&mut self) {
        if let Some(s) = self.scan.take() {
            keep(s);
        }
    }
}

thread_local! {
    /// Walks put away, newest last.
    static KEPT: RefCell<Vec<(scan::Scan, Instant)>> = const { RefCell::new(Vec::new()) };
}

/// How long a walk put away is kept, and how many are.
const KEEP_FOR: Duration = Duration::from_secs(600);
const KEEP_MAX: usize = 3;

fn keep(s: scan::Scan) {
    KEPT.with_borrow_mut(|k| {
        k.retain(|(o, at)| o.root != s.root && at.elapsed() < KEEP_FOR);
        k.push((s, Instant::now()));
        while k.len() > KEEP_MAX {
            k.remove(0);
        }
    });
}

/// Stops and forgets the walks put away on the drive at `mountpoint`.
pub fn forget_kept(mountpoint: &Path) {
    KEPT.with_borrow_mut(|k| k.retain(|(s, _)| !s.root.starts_with(mountpoint)));
}

/// A walk for `path`: one kept that holds it, or a new one taking over the kept walks of
/// folders under it.
fn walk_for(path: &Path) -> scan::Scan {
    KEPT.with_borrow_mut(|k| {
        k.retain(|(_, at)| at.elapsed() < KEEP_FOR);
        if let Some(i) = k.iter().rposition(|(s, _)| path.starts_with(&s.root)) {
            return k.remove(i).0;
        }
        let under = k.iter().filter(|(s, _)| s.root.starts_with(path)).map(|(s, _)| s.tree.clone()).collect();
        scan::Scan::start(path.to_path_buf(), under)
    })
}

/// What a click on the map does to the pane.
enum Choice {
    /// Go into this folder.
    Into(PathBuf),
    /// Up to the folder above.
    Up,
    /// Back to the list in this folder, with this entry selected.
    List(PathBuf, Option<String>),
}

/// Whether `path` is on btrfs, where snapshots can keep what is deleted on the disk.
fn on_btrfs(path: &Path) -> bool {
    const BTRFS_SUPER_MAGIC: u64 = 0x9123_683e;
    rustix::fs::statfs(path).is_ok_and(|s| s.f_type as u64 == BTRFS_SUPER_MAGIC)
}

/// Draws the map of `pane`'s folder in the room left in `ui`. Whether it was clicked, which
/// makes the pane the active one.
pub fn show(ui: &mut egui::Ui, pane: &mut Pane, pane_idx: usize, view: &View) -> bool {
    let rect = ui.available_rect_before_wrap();
    let resp = ui.allocate_rect(rect, egui::Sense::click());
    let path = pane.tab_ref().path().to_path_buf();
    let Some(map) = pane.map.as_mut() else { return false };

    // F5 reads it all again, nothing kept. A folder outside the one walked takes a walk that
    // holds it (one kept, or a new one), and so does one the walk has finished without
    // finding, made since.
    if ui.input(|i| i.key_pressed(egui::Key::F5)) && !view.modal_open {
        map.scan = Some(scan::Scan::start(path.clone(), Vec::new()));
        map.count_trash();
    }
    let stale = match &map.scan {
        None => true,
        Some(s) => !path.starts_with(&s.root) || {
            let t = lock(&s.tree);
            t.done && t.find(&path).is_none()
        },
    };
    if stale {
        if let Some(old) = map.scan.take() {
            if !path.starts_with(&old.root) {
                keep(old);
            }
        }
        map.scan = Some(walk_for(&path));
    }
    let Some(scan) = map.scan.as_ref() else { return false };

    let tree = lock(&scan.tree);
    // The walk, and a folder read again, change the tree in the background.
    ui.ctx().request_repaint_after(Duration::from_millis(if tree.done { 500 } else { 100 }));

    let geo = draw::Geometry::fit(rect);
    let center = tree.find(&path);
    let segs = center.map(|c| draw::layout(&tree, c, &geo.min_angles())).unwrap_or_default();
    let hover = resp.hover_pos().and_then(|p| geo.hit(&segs, p));
    let theme = view.theme;
    let painter = ui.painter_at(rect);

    // The pieces, and the names of those wide enough to hold them.
    let colors: Vec<egui::Color32> =
        segs.iter().enumerate().map(|(i, s)| draw::color(s, &theme.map, theme.accent, theme.text, theme.is_dark(), hover == Some(Some(i)))).collect();
    for (s, c) in segs.iter().zip(&colors) {
        geo.paint(&painter, s, *c);
    }
    let name = |s: &draw::Seg| -> Option<String> {
        match s.piece {
            Piece::Dir(d) => Some(tree.dirs[d as usize].name.to_string_lossy().into_owned()),
            Piece::File(d, i) => Some(tree.dirs[d as usize].big[i].0.to_string_lossy().into_owned()),
            Piece::Rest(_) | Piece::Small => None,
        }
    };
    for (s, c) in segs.iter().zip(&colors) {
        let (at, width) = geo.label_at(s);
        let Some(text) = name(s).filter(|_| width >= 30.0) else { continue };
        // Dark letters on a light piece and light on a dark one; files are see-through gray,
        // and take the theme's text.
        let color = match s.piece {
            Piece::Dir(_) if vanta_ui::theme::is_light(*c) => egui::Color32::from_white_alpha(235),
            Piece::Dir(_) => egui::Color32::from_black_alpha(215),
            _ => theme.text,
        };
        let mut job = egui::text::LayoutJob::single_section(text, egui::TextFormat::simple(egui::FontId::proportional(12.0), color));
        job.wrap = egui::text::TextWrapping::truncate_at_width(width);
        let galley = painter.layout_job(job);
        painter.galley(at - galley.size() * 0.5, galley, color);
    }

    // The middle: the folder's size, and the way up.
    let up_hovered = hover == Some(None);
    if up_hovered {
        painter.circle_filled(geo.center, geo.hole - 2.0, theme.text.gamma_multiply(0.08));
    }
    let (size, files) = center.map_or((0, 0), |c| (tree.dirs[c as usize].size, tree.dirs[c as usize].files));
    let big = if center.is_some() { crate::model::human_size(size) } else { "…".into() };
    painter.text(geo.center - egui::vec2(0.0, 7.0), egui::Align2::CENTER_CENTER, big, egui::FontId::proportional(17.0), theme.text);
    let below = if tree.done { format!("{files} files") } else { format!("Reading… {}", tree.dirs[0].files) };
    painter.text(geo.center + egui::vec2(0.0, 12.0), egui::Align2::CENTER_CENTER, below, egui::FontId::proportional(11.0), theme.text.gamma_multiply(0.6));

    // In the corner: what the trash holds, which takes room as much as anything here does,
    // and on btrfs, that deleting may not give room back.
    let dim = theme.text.gamma_multiply(0.55);
    let mut line = rect.left_bottom() + egui::vec2(10.0, -10.0);
    if map.btrfs.as_ref().is_none_or(|(p, _)| *p != path) {
        map.btrfs = Some((path.clone(), on_btrfs(&path)));
    }
    if map.btrfs.as_ref().is_some_and(|(_, b)| *b) {
        let r = painter.text(line, egui::Align2::LEFT_BOTTOM, "On btrfs, snapshots can keep deleted files on the disk", egui::FontId::proportional(11.0), dim);
        line.y = r.top() - 4.0;
    }
    let trash = *map.trash.lock().unwrap_or_else(|e| e.into_inner());
    let mut empty_trash = None;
    if let Some(bytes) = trash.filter(|b| *b > 0) {
        let r = painter.text(line, egui::Align2::LEFT_BOTTOM, format!("Trash {}", crate::model::human_size(bytes)), egui::FontId::proportional(12.0), theme.text.gamma_multiply(0.8));
        if view.chooser.is_none() {
            let at = egui::Rect::from_min_size(egui::pos2(r.right() + 10.0, r.top() - 2.0), egui::vec2(60.0, r.height() + 4.0));
            empty_trash = Some(at);
        }
    }

    // What the pointer is on, as a path, and what its piece holds.
    let target = |i: usize| -> Option<(PathBuf, bool)> {
        match segs[i].piece {
            Piece::Dir(d) => Some((tree.path(d), true)),
            Piece::File(d, f) => Some((tree.path(d).join(&*tree.dirs[d as usize].big[f].0), false)),
            Piece::Rest(_) | Piece::Small => None,
        }
    };
    let resp = match hover {
        Some(Some(i)) => {
            let s = segs[i];
            let title = match s.piece {
                Piece::Rest(d) => format!("{} other files in {}", s.files, tree.dirs[d as usize].name.to_string_lossy()),
                Piece::Small => format!("{} small items", s.files.max(1)),
                _ => target(i).map(|(p, _)| p.display().to_string()).unwrap_or_default(),
            };
            let files = if matches!(s.piece, Piece::Dir(_)) { format!(" · {} files", s.files) } else { String::new() };
            resp.on_hover_ui_at_pointer(|ui| {
                ui.label(title);
                ui.label(format!("{}{files}", crate::model::human_size(s.size)));
            })
        }
        Some(None) if path.parent().is_some() => resp.on_hover_text_at_pointer("Up one folder · F5 reads it again"),
        _ => resp,
    };

    if let Some(at) = empty_trash {
        let button = ui.put(at, egui::Button::new(egui::RichText::new("Empty").size(12.0).color(theme.error)).small());
        if button.clicked() {
            view.actions.borrow_mut().push(Action::EmptyTrash);
        }
    }

    let mut choice = None;
    if resp.clicked() {
        match hover {
            Some(None) => choice = Some(Choice::Up),
            Some(Some(i)) => {
                if let Some((p, true)) = target(i) {
                    choice = Some(Choice::Into(p));
                }
            }
            None => {}
        }
    }
    if resp.double_clicked() {
        if let Some(Some((p, false))) = hover.flatten().map(target) {
            view.actions.borrow_mut().push(Action::Activate(vec![p]));
        }
    }

    // The menu on a folder or a file.
    let menu = egui::Id::new(("diskmap-menu", pane_idx));
    if resp.secondary_clicked() {
        let on = hover.flatten().and_then(target);
        ui.ctx().data_mut(|d| match on {
            Some(t) => {
                d.insert_temp(menu, t);
            }
            None => {
                d.remove_temp::<(PathBuf, bool)>(menu);
            }
        });
    }
    drop(tree);
    if let Some((p, is_dir)) = ui.ctx().data(|d| d.get_temp::<(PathBuf, bool)>(menu)) {
        let removable = view.chooser.is_none() && !crate::fileops::in_trash(&p);
        crate::browser::context_popup(&resp, crate::browser::right_click_opens(&resp), None, |ui| {
            let push = |a: Action| view.actions.borrow_mut().push(a);
            if ui.button("Open").clicked() {
                if is_dir {
                    choice = Some(Choice::Into(p.clone()));
                } else {
                    push(Action::Activate(vec![p.clone()]));
                }
                ui.close();
            }
            if ui.button("Show in the list").clicked() {
                choice = Some(match (is_dir, p.parent()) {
                    (false, Some(folder)) => Choice::List(folder.to_path_buf(), p.file_name().map(|n| n.to_string_lossy().into_owned())),
                    _ => Choice::List(p.clone(), None),
                });
                ui.close();
            }
            if !is_dir && view.chooser.is_none() && ui.button("Open with...").clicked() {
                push(Action::OpenWith(vec![p.clone()]));
                ui.close();
            }
            ui.separator();
            if is_dir {
                crate::browser::add_to_sidebar_menu(ui, &p, view);
            }
            if ui.button("Copy path").clicked() {
                ui.ctx().copy_text(p.to_string_lossy().into_owned());
                ui.close();
            }
            if is_dir && ui.button("Open Terminal Here").clicked() {
                push(Action::OpenTerminal(p.clone()));
                ui.close();
            }
            if removable {
                ui.separator();
                if ui.button("Move to Trash").clicked() {
                    push(Action::Submit(crate::fileops::Request::new(crate::fileops::OpKind::Trash, vec![p.clone()], None)));
                    ui.close();
                }
                if ui.button(egui::RichText::new("Delete permanently").color(theme.error)).clicked() {
                    push(Action::ConfirmDelete(vec![p.clone()]));
                    ui.close();
                }
            }
            ui.separator();
            if ui.button("Properties").clicked() {
                push(Action::Properties(vec![p.clone()]));
                ui.close();
            }
        });
    }

    let tab = pane.tab();
    match choice {
        Some(Choice::Into(p)) => tab.navigate(p),
        Some(Choice::Up) => tab.up(),
        Some(Choice::List(p, select)) => {
            tab.navigate(p);
            if let Some(name) = select {
                tab.selection = [name].into_iter().collect();
            }
            pane.map = None;
        }
        None => {}
    }
    resp.clicked() || resp.secondary_clicked()
}
