//! Per-pane chrome and file list: tab strip, nav toolbar with clickable breadcrumb,
//! virtualized entry list with sortable columns, collapsible per-pane preview.

use crate::config::Config;
use crate::icons::IconCache;
use crate::model::{format_mtime, human_size, ListingState, SortKey};
use crate::settings::Settings;
use crate::glyph::{self, Glyph};
use crate::panes::{Pane, SplitDir, Workspace};
use std::path::PathBuf;

/// Header row height; independent of zoom so the column controls stay a stable target.
const HEADER_H: f32 = 24.0;

/// Requests the UI cannot execute itself (they mutate the filesystem or app state).
pub enum Action {
    Submit(crate::fileops::Request),
    /// Opens this folder in a new tab acting as administrator (`admin`).
    OpenAdmin(PathBuf),
    SetClipboard { paths: Vec<std::path::PathBuf>, cut: bool },
    OpenDropMenu { sources: Vec<std::path::PathBuf>, dest: std::path::PathBuf },
    Paste { dest: std::path::PathBuf },
    /// Ctrl+Shift+V: symbolic links in `dest` to the files on the clipboard.
    PasteLink { dest: std::path::PathBuf },
    Drop { sources: Vec<std::path::PathBuf>, dest: std::path::PathBuf, copy: bool },
    OpenWith(Vec<PathBuf>),
    /// The Properties window for these (Alt+Enter).
    Properties(Vec<PathBuf>),
    /// Measure these directories as one total; replaces any walk in flight.
    CalculateDirSize(Vec<PathBuf>),
    /// A synchronous rename already happened; record it so Ctrl+Z can reverse it.
    RecordRename { from: PathBuf, to: PathBuf },
    /// Rename these together (`batchrename`): each with whether it is a folder, in the order
    /// they are listed.
    BatchRename(Vec<(PathBuf, bool)>),
    /// A file or folder was just created in place (New File / New Folder); undo trashes it.
    RecordCreated(PathBuf),
    /// Start the configured terminal in this folder.
    OpenTerminal(PathBuf),
    /// Run an action of one's own (`actions`): its name and the commands made for the items.
    Custom(String, Vec<(Vec<String>, PathBuf)>),
    /// The window putting tags on these files (`tags::Window`).
    Tags(Vec<PathBuf>),
    /// Keep the search of the active pane in the sidebar.
    SaveSearch,
    /// The dialog for writing these pictures in another format.
    Convert(Vec<PathBuf>),
    /// Mount this disk image as a drive, and open it.
    MountImage(PathBuf),
    /// These pictures in Vanta Viewer.
    View(Vec<PathBuf>),
    /// This picture or video on every screen, through Vanta Paper.
    Wallpaper(PathBuf),
    /// Ask before deleting permanently. Routed through the action queue rather than
    /// submitted straight to the worker because permanent deletion is the ONE operation
    /// undo cannot reverse (see `OpKind::undoable`).
    ConfirmDelete(Vec<PathBuf>),
    /// Say something to the user in the status bar.
    Toast(String),
    /// Show or hide the preview panel (Space).
    TogglePreview,
    /// Put these trash-view entries back where they came from.
    Restore(Vec<PathBuf>),
    EmptyTrash,
    /// These files were opened (double-click, Enter, the menu's Open): handed to the program
    /// that opens their kind, or, in the chooser, taken as the choice.
    Activate(Vec<PathBuf>),
    /// Put this folder in sidebar section `index` (see `sidebar::Sidebar::targets`).
    AddToSidebar { index: usize, path: PathBuf },
    /// A tab dragged out of the window: its folder in a window of its own.
    NewWindow(PathBuf),
    /// This window's last tab went to another window: the window closes.
    CloseWindow,
    /// Open this folder in a new tab of the active pane (Ctrl+Enter, menu, palette).
    OpenInNewTab(PathBuf),
    /// This folder as the disk map, in the active pane.
    DiskMap(PathBuf),
    /// Show in Groups on or off in the active pane.
    ToggleGroups,
}
#[derive(Clone, Default)]
pub struct DragPayload { 
    pub source_paths: Vec<std::path::PathBuf>,
    pub secondary: bool,
}

/// Whether a drag (between panes, or from another window) is in progress.
fn dragging(ui: &egui::Ui) -> bool {
    ui.ctx().memory(|m| m.data.get_temp::<DragPayload>(egui::Id::new("dnd")).is_some())
}

/// The folder a drop would land in right now, for the note that follows the pointer. Set by
/// whatever is under the pointer this frame; read and cleared by the overlay.
/// Set by main.rs for one Ctrl+Alt+C (copy path), read by the shortcuts below.
pub const COPY_PATH_KEY: &str = "vx-copy-path-key";
/// Ctrl+Shift+V seen by main.rs: paste the clipboard's files as links.
pub const PASTE_LINK_KEY: &str = "vx-paste-link-key";
/// Set by main.rs for one press of the Menu key, which egui has no key for.
pub const MENU_KEY: &str = "vx-menu-key";
/// A menu opened from the keyboard: which, where, and where in it the keys are.
const KEY_MENU: &str = "vx-key-menu";
/// The menu items that open a submenu (`submenu`), so Right knows which ones do.
const SUBMENUS: &str = "vx-submenus";

#[derive(Clone)]
struct KeyMenu {
    popup: egui::Id,
    at: egui::Pos2,
    /// The menu's own layer, known once it has been drawn.
    layer: Option<egui::LayerId>,
    /// The item the keys are on in each open level: the menu, then its open submenus.
    path: Vec<usize>,
    /// A submenu was just opened from the keys: step into it once it shows.
    opening: bool,
    /// The keys have taken it over. One opened by a right-click is the pointer's until an
    /// arrow, Home or End is pressed; that press marks its first item.
    woke: bool,
}

/// The places held under each level of a menu the keys are steering, for the marking that
/// glides there (`menu_level`).
const MENU_SLOTS: &str = "vx-menu-slots";

/// The menu state behind each menu level's layer (`menu_level`).
const MENU_ROOTS: &str = "vx-menu-roots";

/// Closes the submenu open from the menu level on `layer`.
fn close_submenu_of(ctx: &egui::Context, layer: egui::LayerId) {
    let root = ctx.data(|d| d.get_temp::<Vec<(egui::LayerId, egui::Id)>>(egui::Id::new(MENU_ROOTS))).and_then(|r| r.iter().find(|(l, _)| *l == layer).map(|(_, id)| *id));
    if let Some(root) = root {
        egui::containers::menu::MenuState::from_id(ctx, root, |s| s.open_item = None);
    }
}

/// A level's layer, the place held in it, and whether this frame is egui's sizing pass for
/// it: laid out unseen at full width, its items as wide as the screen.
type MenuSlot = (egui::LayerId, egui::layers::ShapeIdx, bool);

/// A level of a menu, before its items: while the keys steer it, egui's own fill on the item
/// with the focus is turned off and a place held under the items for the marking that glides
/// from item to item instead (`context_popup`).
fn menu_level(ui: &mut egui::Ui) {
    let ctx = ui.ctx().clone();
    // Which menu state this level is, for the keys to close the submenu open from it.
    let root = egui::containers::menu::find_menu_root(ui).id;
    let layer = ui.layer_id();
    ctx.data_mut(|d| {
        let roots = d.get_temp_mut_or_default::<Vec<(egui::LayerId, egui::Id)>>(egui::Id::new(MENU_ROOTS));
        roots.retain(|(l, _)| *l != layer);
        roots.push((layer, root));
        if roots.len() > 32 {
            roots.remove(0);
        }
    });
    let Some(slots) = ctx.data(|d| d.get_temp::<Vec<MenuSlot>>(egui::Id::new(MENU_SLOTS))) else { return };
    let active = &mut ui.visuals_mut().widgets.active;
    active.weak_bg_fill = egui::Color32::TRANSPARENT;
    active.bg_fill = egui::Color32::TRANSPARENT;
    let slot = ui.painter().add(egui::Shape::Noop);
    let mut slots = slots;
    slots.push((ui.layer_id(), slot, ui.is_sizing_pass()));
    ctx.data_mut(|d| d.insert_temp(egui::Id::new(MENU_SLOTS), slots));
}

/// `ui.menu_button` in a menu, noted as a submenu for the keys.
fn submenu<R>(ui: &mut egui::Ui, label: &str, add: impl FnOnce(&mut egui::Ui) -> R) -> egui::InnerResponse<Option<R>> {
    let r = ui.menu_button(label, |ui| {
        menu_level(ui);
        add(ui)
    });
    let id = r.response.id;
    ui.ctx().data_mut(|d| {
        let ids = d.get_temp_mut_or_default::<Vec<egui::Id>>(egui::Id::new(SUBMENUS));
        if !ids.contains(&id) {
            ids.push(id);
            if ids.len() > 256 {
                ids.remove(0);
            }
        }
    });
    r
}

/// The items of a menu layer that can be clicked, top to bottom, as drawn last frame.
fn menu_items(ctx: &egui::Context, layer: egui::LayerId) -> Vec<(egui::Id, egui::Rect)> {
    let mut items: Vec<(egui::Id, egui::Rect)> = ctx.viewport(|v| {
        v.prev_pass.widgets.get_layer(layer).filter(|w| w.enabled && w.sense.senses_click()).map(|w| (w.id, w.rect)).collect()
    });
    // The menu's own area senses clicks too, over all of it; it is no item, and as the topmost
    // it took the first press of Down.
    // So does a widget over the whole of it, the only one there in the frame it first shows.
    let all = items.clone();
    let area = ctx.memory(|m| m.area_rect(layer.id));
    items.retain(|(id, r)| {
        *id != layer.id && !all.iter().any(|(o, q)| o != id && r.contains_rect(*q)) && area.map(|a| a.shrink(2.0)).filter(|a| a.is_positive()).is_none_or(|a| !r.contains_rect(a))
    });
    items.sort_by(|a, b| a.1.min.y.total_cmp(&b.1.min.y));
    items.dedup_by_key(|i| i.0);
    items
}

/// The layer of the submenu `item` opens, while it is open.
fn submenu_layer(ctx: &egui::Context, item: egui::Id) -> Option<egui::LayerId> {
    let id = item.with("submenu");
    // A closed one keeps its layer, with nothing on it.
    ctx.viewport(|v| v.prev_pass.widgets.layer_ids().find(|l| l.id == id && v.prev_pass.widgets.get_layer(*l).next().is_some()))
}

/// Presses Enter for the widget with the focus: how a submenu opens or closes from the keys.
fn press_enter(ctx: &egui::Context) {
    ctx.input_mut(|i| i.events.push(egui::Event::Key { key: egui::Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE }));
}

/// The keys in a menu opened from the keyboard, before it is drawn: Up and Down (Home, End)
/// through its items and never out of it, Right into a submenu, Left out of one. The item
/// they are on has the focus, so Enter picks it the way egui clicks a focused widget, and a
/// ring. egui's own arrow focus is turned off here: it goes to whatever lies nearest that
/// way, outside the menu as readily as in it.
fn steer_menu(ctx: &egui::Context, root: egui::LayerId, k: &mut KeyMenu) {
    let (mut up, mut down, mut home, mut end, mut right, left, enter) = ctx.input(|i| {
        let plain = i.modifiers.is_none();
        (
            plain && i.key_pressed(egui::Key::ArrowUp),
            plain && i.key_pressed(egui::Key::ArrowDown),
            plain && i.key_pressed(egui::Key::Home),
            plain && i.key_pressed(egui::Key::End),
            plain && i.key_pressed(egui::Key::ArrowRight),
            plain && i.key_pressed(egui::Key::ArrowLeft),
            i.key_pressed(egui::Key::Enter) || i.key_pressed(egui::Key::Space),
        )
    });
    ctx.memory_mut(|m| m.move_focus(egui::FocusDirection::None));
    if up || down || home || end || right || left {
        // The keys have the menu: the pointer resting on it is forgotten until it moves.
        // Where it rests, egui closes a submenu the keys opened, the pointer being over
        // another item, and opens the one under it.
        ctx.input_mut(|i| i.pointer = Default::default());
    }
    if !k.woke {
        if !(up || down || home || end || right) {
            return;
        }
        // Taken over: the first item marked, and this press spent on that.
        k.woke = true;
        k.path = vec![0];
        (up, down, home, end, right) = (false, false, false, false, false);
    }
    // The open levels, as far as the path goes and they are still open.
    let mut levels = vec![(root, menu_items(ctx, root))];
    for depth in 0..k.path.len().saturating_sub(1) {
        let Some(&(item, _)) = levels[depth].1.get(k.path[depth]) else { break };
        match submenu_layer(ctx, item) {
            Some(l) => levels.push((l, menu_items(ctx, l))),
            None => break,
        }
    }
    k.path.truncate(levels.len());
    if k.path.is_empty() {
        k.path.push(0);
    }
    let submenus = ctx.data(|d| d.get_temp::<Vec<egui::Id>>(egui::Id::new(SUBMENUS))).unwrap_or_default();
    let current = |levels: &[(egui::LayerId, Vec<(egui::Id, egui::Rect)>)], path: &[usize]| {
        let d = path.len() - 1;
        levels.get(d).and_then(|(l, items)| items.get(path[d]).map(|&(id, r)| (*l, id, r)))
    };
    // A submenu opened from the keys: into it, once it is there.
    if k.opening {
        if let Some((_, item, _)) = current(&levels, &k.path) {
            if let Some(l) = submenu_layer(ctx, item) {
                let items = menu_items(ctx, l);
                if !items.is_empty() {
                    levels.push((l, items));
                    k.path.push(0);
                    k.opening = false;
                }
            } else if !submenus.contains(&item) {
                k.opening = false;
            }
        }
    }
    let d = k.path.len() - 1;
    let n = levels.get(d).map_or(0, |l| l.1.len());
    if n == 0 {
        return;
    }
    let c = k.path[d].min(n - 1);
    k.path[d] = if down {
        (c + 1).min(n - 1)
    } else if up {
        c.saturating_sub(1)
    } else if home {
        0
    } else if end {
        n - 1
    } else {
        c
    };
    let Some((_, item, _)) = current(&levels, &k.path) else { return };
    if left && d > 0 {
        // Out: the submenu closed, back on its own item. Closed directly: pressing Enter on
        // the item, as opening does, came before the focus had moved there, and went to the
        // submenu's item instead.
        k.path.pop();
        if let Some((parent_layer, parent, _)) = current(&levels, &k.path) {
            close_submenu_of(ctx, parent_layer);
            ctx.memory_mut(|m| m.request_focus(parent));
        }
        return;
    }
    if submenus.contains(&item) && (right || enter) {
        match submenu_layer(ctx, item) {
            // Already open (the pointer opened it): just step in.
            Some(l) if right => {
                levels.push((l, menu_items(ctx, l)));
                k.path.push(0);
            }
            Some(_) => {}
            None => {
                if right {
                    press_enter(ctx);
                }
                k.opening = true;
            }
        }
    }
    if let Some((_, id, _)) = current(&levels, &k.path) {
        ctx.memory_mut(|m| m.request_focus(id));
    }
}

/// F10 or the Menu key: the menu a right-click would open, where the keyboard is. With
/// something marked, that entry's (its row opens it as it is drawn, `menu_for`); with nothing
/// marked, the folder's. Returns whether the folder's is to open.
fn menu_key(ui: &egui::Ui, tab: &mut crate::panes::Tab, visible: &[usize], view: &View) -> bool {
    let menu = ui.ctx().data_mut(|d| d.remove_temp::<bool>(egui::Id::new(MENU_KEY))).unwrap_or(false);
    let f10 = ui.input(|i| i.key_pressed(egui::Key::F10));
    if !(menu || f10) || ui.ctx().text_edit_focused() || view.modal_open {
        return false;
    }
    match keyboard_position(tab, visible).filter(|_| !tab.selection.is_empty()) {
        Some(vi) => {
            tab.menu_for = visible.get(vi).and_then(|&ei| tab.entry(ei)).map(|e| e.name.clone());
            tab.scroll_to = Some(vi);
            false
        }
        None => true,
    }
}

/// What a right-click does to a context menu, as `Popup::context_menu` decides it.
pub(crate) fn right_click_opens(resp: &egui::Response) -> Option<egui::SetOpenCommand> {
    if resp.secondary_clicked() {
        Some(egui::SetOpenCommand::Bool(true))
    } else if resp.clicked() {
        Some(egui::SetOpenCommand::Bool(false))
    } else {
        None
    }
}

/// A context menu on `resp`: opened by `open` at the pointer, or from the keyboard at `key_at`.
/// One opened from the keyboard stays where it opened and is steered by the keys
/// (`steer_menu`).
pub(crate) fn context_popup(resp: &egui::Response, open: Option<egui::SetOpenCommand>, key_at: Option<egui::Pos2>, content: impl FnOnce(&mut egui::Ui)) {
    let ctx = resp.ctx.clone();
    let key = egui::Id::new(KEY_MENU);
    let id = egui::Popup::default_response_id(resp);
    let mut open = open;
    if let Some(at) = key_at {
        ctx.data_mut(|d| d.insert_temp(key, KeyMenu { popup: id, at, layer: None, path: vec![0], opening: false, woke: true }));
        open = Some(egui::SetOpenCommand::Bool(true));
    } else if resp.secondary_clicked() {
        // Opened at the pointer, for the pointer, until the keys take it over.
        if let Some(at) = resp.interact_pointer_pos() {
            ctx.data_mut(|d| d.insert_temp(key, KeyMenu { popup: id, at, layer: None, path: vec![0], opening: false, woke: false }));
        }
    }
    let mut from_key = ctx.data(|d| d.get_temp::<KeyMenu>(key)).filter(|k| k.popup == id);
    if let Some(k) = from_key.as_mut() {
        if let Some(root) = k.layer {
            steer_menu(&ctx, root, k);
        }
    }
    let mut popup = egui::Popup::context_menu(resp).open_memory(open);
    if let Some(k) = &from_key {
        popup = popup.at_position(k.at);
    }
    // Steered by the keys: each level holds a place for the marking (`menu_level`).
    let slots_id = egui::Id::new(MENU_SLOTS);
    let steered = from_key.as_ref().is_some_and(|k| k.woke);
    if steered {
        ctx.data_mut(|d| d.insert_temp(slots_id, Vec::<(egui::LayerId, egui::layers::ShapeIdx)>::new()));
    }
    // egui's fill for the item with the focus, before `menu_level` turns it off.
    let mark = ctx.global_style().visuals.widgets.active;
    let shown = popup.show(|ui| {
        menu_level(ui);
        content(ui)
    });
    let slots = ctx.data_mut(|d| d.remove_temp::<Vec<MenuSlot>>(slots_id)).unwrap_or_default();
    match (from_key, shown) {
        (Some(mut k), Some(inner)) => {
            k.layer = Some(inner.response.layer_id);
            // The marking on the item the keys are on: filled under it, ringed over it, gliding
            // from the item it was on. Into or out of a submenu it appears in place, each level
            // being its own layer.
            let focused = ctx.memory(|m| m.focused()).filter(|_| k.woke);
            // Where the item stands this frame. Not while its level is being sized: drawn then,
            // the marking was as wide as the screen for a frame and glided in to the menu's width.
            let ring = focused.and_then(|f| ctx.viewport(|v| v.this_pass.widgets.get(f).map(|w| (w.layer_id, w.rect))));
            let level = ring.and_then(|(layer, _)| slots.iter().find(|s| s.0 == layer).copied());
            let ring = ring.filter(|_| level.is_none_or(|s| !s.2));
            // Only on an item: until the items are known the focus can be on the menu's own
            // area, and the marking covered all of it for a frame before gliding in to the item.
            let ring = ring.filter(|(layer, _)| focused.is_some_and(|f| menu_items(&ctx, *layer).iter().any(|(id, _)| *id == f)));
            if let Some((layer, rect)) = ring {
                let at = glide_rect(&ctx, egui::Id::new(("menu-glide", layer.id)), rect, animations(&ctx));
                let painter = ctx.layer_painter(layer);
                if let Some((_, slot, _)) = level {
                    painter.set(slot, egui::Shape::rect_filled(at.expand(mark.expansion), mark.corner_radius, mark.weak_bg_fill));
                }
                let color = ctx.global_style().visuals.selection.stroke.color;
                painter.rect_stroke(at, 3.0, egui::Stroke::new(1.5, color), egui::StrokeKind::Inside);
            }
            ctx.data_mut(|d| d.insert_temp(key, k));
        }
        (Some(_), None) => ctx.data_mut(|d| d.remove::<KeyMenu>(key)),
        _ => {}
    }
}
/// How far the keys scroll the preview this frame, taken by whichever scroll area shows it
/// (`take_preview_scroll`).
const PREVIEW_SCROLL: &str = "vx-preview-scroll";

#[derive(Clone, Copy)]
enum PreviewScroll {
    Lines(f32),
    Pages(f32),
    Top,
    Bottom,
}

/// Called inside each of the preview's scroll areas: scrolls it as the keys asked.
pub fn take_preview_scroll(ui: &egui::Ui) {
    let key = egui::Id::new(PREVIEW_SCROLL);
    let Some(s) = ui.ctx().data(|d| d.get_temp::<PreviewScroll>(key)) else { return };
    ui.ctx().data_mut(|d| d.remove::<PreviewScroll>(key));
    let page = ui.clip_rect().height() * 0.9;
    let down = match s {
        PreviewScroll::Lines(n) => n * 40.0,
        PreviewScroll::Pages(n) => n * page,
        PreviewScroll::Top => -1.0e7,
        PreviewScroll::Bottom => 1.0e7,
    };
    // A positive delta moves the content down, which is scrolling up.
    ui.scroll_with_delta(egui::vec2(0.0, -down));
}

/// The keys while the preview has them: the arrows, Page Up and Down, Home and End scroll it;
/// with the pages of a PDF shown one at a time, Page Up and Down turn them, as Ctrl+Page Up
/// and Down do for every document with pages or sheets. Returns the page step, if any.
fn preview_keys(ui: &egui::Ui, one_at_a_time: bool) -> i64 {
    let (up, down, pg_up, pg_down, home, end, ctrl) = ui.input(|i| {
        let plain = !i.modifiers.alt && !i.modifiers.shift;
        (
            plain && !i.modifiers.ctrl && i.key_pressed(egui::Key::ArrowUp),
            plain && !i.modifiers.ctrl && i.key_pressed(egui::Key::ArrowDown),
            plain && i.key_pressed(egui::Key::PageUp),
            plain && i.key_pressed(egui::Key::PageDown),
            plain && !i.modifiers.ctrl && i.key_pressed(egui::Key::Home),
            plain && !i.modifiers.ctrl && i.key_pressed(egui::Key::End),
            i.modifiers.ctrl,
        )
    });
    let scroll = if up {
        Some(PreviewScroll::Lines(-1.0))
    } else if down {
        Some(PreviewScroll::Lines(1.0))
    } else if pg_up && !ctrl && !one_at_a_time {
        Some(PreviewScroll::Pages(-1.0))
    } else if pg_down && !ctrl && !one_at_a_time {
        Some(PreviewScroll::Pages(1.0))
    } else if home {
        Some(PreviewScroll::Top)
    } else if end {
        Some(PreviewScroll::Bottom)
    } else {
        None
    };
    if let Some(s) = scroll {
        ui.ctx().data_mut(|d| d.insert_temp(egui::Id::new(PREVIEW_SCROLL), s));
    }
    let turn = ctrl || one_at_a_time;
    if turn && pg_up {
        -1
    } else if turn && pg_down {
        1
    } else {
        0
    }
}

/// The Tab pressed this frame while a question is up, taken out before egui saw it (main.rs),
/// with whether Shift came with it. egui would move its own focus with it, out of the dialog
/// and onto whatever is next on screen, and then Enter or Space would click that.
pub const DIALOG_TAB: &str = "vx-dialog-tab";

/// The Tab a question gets this frame: `Some(shift)`.
pub fn dialog_tab(ctx: &egui::Context) -> Option<bool> {
    ctx.data(|d| d.get_temp::<bool>(egui::Id::new(DIALOG_TAB)))
}

/// A question's keys are its own: nothing else keeps egui's focus, which Enter and Space would
/// click as well as the button chosen.
pub fn dialog_owns_keys(ctx: &egui::Context) {
    if let Some(f) = ctx.memory(|m| m.focused()) {
        ctx.memory_mut(|m| m.surrender_focus(f));
    }
}

/// egui's `selectable_label`, the same size whatever its state. egui takes a button's resting
/// border off its padding even where it draws no border (one not chosen, at rest), so such a
/// label was a pixel smaller each side until the pointer came, and grew under it, pushing
/// everything after it along: the path, the tabs, Hidden. Without a resting border, every state
/// has the same padding.
pub fn selectable(ui: &mut egui::Ui, selected: bool, text: impl Into<egui::WidgetText>) -> egui::Response {
    let rest = ui.visuals().widgets.inactive.bg_stroke;
    ui.visuals_mut().widgets.inactive.bg_stroke.width = 0.0;
    let r = ui.selectable_label(selected, text);
    ui.visuals_mut().widgets.inactive.bg_stroke = rest;
    r
}

/// A button in a question's row. Every one is the same size and drawn the same; the marking
/// on the chosen one is the glider's (`choice_marking`), so it glides from button to button. A
/// thicker border on the chosen one made it grow and the row shift each time the choice moved.
pub fn choice_button(ui: &mut egui::Ui, glider: &mut Glider, theme: &Theme, text: egui::RichText, chosen: bool) -> egui::Response {
    let btn = egui::Button::new(text).fill(egui::Color32::TRANSPARENT).stroke(egui::Stroke::new(1.0, theme.text.gamma_multiply(0.3)));
    let r = ui.add(btn);
    glider.button(ui, &r);
    if chosen {
        glider.chosen(r.rect);
    }
    r
}

/// Paints a question's marking where it has got to: filled under the chosen button, its border
/// and a ring around it over it, the ring outside the layout.
pub fn choice_marking(ui: &egui::Ui, glider: Glider, id: &str, theme: &Theme, enabled: bool) {
    let radius = ui.visuals().widgets.inactive.corner_radius.nw as f32;
    if let Some(r) = glider.finish(ui, egui::Id::new(("choice-glide", id)), enabled, false, radius, theme.accent.gamma_multiply(0.35)) {
        let accent = egui::Stroke::new(1.0, theme.accent);
        ui.painter().rect_stroke(r, radius, accent, egui::StrokeKind::Inside);
        ui.painter().rect_stroke(r.expand(1.0), 4.0, accent, egui::StrokeKind::Outside);
    }
}

/// The toolbar's buttons for the views, in the order of Ctrl+1 to Ctrl+4.
const VIEW_BUTTONS: [(crate::panes::ViewKind, Glyph, &str); 4] = [
    (crate::panes::ViewKind::List, Glyph::ListView, "List (Ctrl+1)"),
    (crate::panes::ViewKind::Grid, Glyph::GridView, "Grid (Ctrl+2)"),
    (crate::panes::ViewKind::Tree, Glyph::TreeView, "Tree (Ctrl+3)"),
    (crate::panes::ViewKind::Map, Glyph::MapView, "Disk map (Ctrl+4)"),
];
/// The room the path and the buttons need between them for the buttons to be shown.
const VIEW_BUTTONS_FROM: f32 = 260.0;

pub const DROP_TARGET: &str = "dnd-target";

fn mark_drop_target(ui: &egui::Ui, dest: &std::path::Path) {
    ui.ctx().data_mut(|d| d.insert_temp(egui::Id::new(DROP_TARGET), dest.to_path_buf()));
}

/// The drag ends here: into `dest`, or, from the right button, a menu asking Copy or Move.
fn drop_into(ui: &egui::Ui, view: &View, dest: &std::path::Path) {
    if let Some(payload) = ui.ctx().memory_mut(|m| m.data.remove_temp::<DragPayload>(egui::Id::new("dnd"))) {
        if payload.secondary {
            view.actions.borrow_mut().push(Action::OpenDropMenu { sources: payload.source_paths, dest: dest.to_path_buf() });
        } else {
            let copy = ui.input(|i| i.modifiers.ctrl);
            view.actions.borrow_mut().push(Action::Drop { sources: payload.source_paths, dest: dest.to_path_buf(), copy });
        }
    }
}

/// Most folders the breadcrumb's arrow lists; the rest are a scroll or a typed path away.
const SUBFOLDER_MENU_MAX: usize = 200;

/// The folders directly in `dir`, by name as the list sorts them, hidden ones only when they
/// are shown, at most `SUBFOLDER_MENU_MAX`. A link to a folder counts as one.
fn subfolders(dir: &std::path::Path, show_hidden: bool) -> Vec<(String, PathBuf)> {
    let mut found: Vec<(String, PathBuf)> = std::fs::read_dir(dir)
        .map(|rd| {
            rd.flatten()
                .filter(|e| e.file_type().is_ok_and(|t| t.is_dir() || (t.is_symlink() && e.path().is_dir())))
                .map(|e| (e.file_name().to_string_lossy().into_owned(), e.path()))
                .filter(|(n, _)| show_hidden || !n.starts_with('.'))
                .collect()
        })
        .unwrap_or_default();
    found.sort_by(|a, b| crate::model::natural_cmp(&a.0, &b.0));
    found.truncate(SUBFOLDER_MENU_MAX);
    found
}

/// A folder and the folders in it, by name, as a breadcrumb arrow's menu lists them.
type Listed = std::sync::Arc<(PathBuf, Vec<(String, PathBuf)>)>;

/// The menu a breadcrumb arrow opens: the folders in `dir`. Read once as it opens, not every
/// frame it stays open. Returns the folder clicked.
fn subfolder_menu(sep: &egui::Response, dir: &std::path::Path, show_hidden: bool) -> Option<PathBuf> {
    let key = egui::Id::new("vx-crumb-subfolders");
    if sep.clicked() {
        let found = subfolders(dir, show_hidden);
        sep.ctx.data_mut(|d| d.insert_temp::<Listed>(key, std::sync::Arc::new((dir.to_path_buf(), found))));
    }
    let mut picked = None;
    // Clicks inside are for the scroll bar too; a folder picked closes it itself.
    egui::Popup::menu(sep).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
        let listed: Option<Listed> = ui.ctx().data(|d| d.get_temp(key));
        let Some(listed) = listed.filter(|l| l.0 == dir) else { return };
        if listed.1.is_empty() {
            ui.weak("No folders in here");
            return;
        }
        egui::ScrollArea::vertical().max_height(420.0).show(ui, |ui| {
            for (name, path) in &listed.1 {
                if ui.button(name).clicked() {
                    picked = Some(path.clone());
                    ui.close();
                }
            }
        });
    });
    picked
}

/// Read-only presentation context handed down the pane tree.
pub struct View<'a> {
    /// The window and the list had the keys before this frame's input (main.rs). A click that
    /// only brings them here does not start a rename.
    pub keys_settled: bool,
    /// Ctrl+Right from the rightmost pane put the keys in the preview (`preview_keys`).
    pub preview_focused: bool,
    pub theme: &'a Theme,
    pub settings: &'a Settings,
    pub preview: &'a crate::preview::Preview,
    /// Where the HDR layer should draw the preview images, in POINTS. Written by the pane that
    /// owns the preview; the caller scales them to physical pixels and hands them to the renderer.
    pub hdr_rect: &'a std::cell::Cell<HdrPlaces>,
    /// Path the active pane wants previewed this frame.
    pub want_preview: &'a std::cell::Cell<Option<(std::path::PathBuf, u32)>>,
    pub thumbs: &'a std::cell::RefCell<crate::thumbs::Thumbs>,
    pub actions: &'a std::cell::RefCell<Vec<Action>>,
    pub clipboard_filled: bool,
    /// A picture or text, and no files, is on the clipboard: Paste makes a new file of it.
    pub clipboard_pastable: bool,
    /// Files cut to the clipboard, drawn faded until they are pasted.
    pub cut: &'a std::collections::HashSet<std::path::PathBuf>,
    pub dir_size: &'a crate::dir_size::DirSize,
    /// Ctrl+V was pressed, detected on the raw winit event.
    ///
    /// egui-winit only emits `Event::Paste` when it can READ the system clipboard, so a
    /// failed read means the event never arrives. Pasting FILES uses our own clipboard and
    /// must not depend on that round trip at all.
    pub paste_key: bool,
    /// A modal dialog owns the keyboard this frame.
    ///
    /// egui's Modal backdrop blocks the POINTER, but the pane shortcuts read raw key state,
    /// so without this an Enter meant for a dialog button would also fire the pane's "open
    /// selection", confirming a delete and opening a file in one keystroke.
    pub modal_open: bool,
    /// Set when the window is choosing a file for another program (see `chooser.rs`): one pane,
    /// no tabs, nothing that moves or deletes, and only the entries the filter lets through.
    pub chooser: Option<&'a crate::chooser::State>,
    /// The sidebar sections a folder can be added to, for "Add to sidebar".
    pub sidebar_targets: &'a [crate::sidebar::Target],
    /// The file open for editing in the preview pane, if any.
    pub editor: &'a std::cell::RefCell<Option<crate::editor::Editor>>,
    /// What the editor asked for this frame.
    pub editor_event: &'a std::cell::Cell<Option<crate::editor::Event>>,
    /// Ctrl+E was pressed: edit the selected file.
    pub edit_key: bool,
    /// The folders' views, when they are kept per folder and may be changed here (not in the
    /// chooser): for the Folder view menu.
    pub views: Option<&'a std::cell::RefCell<crate::views::Views>>,
}

/// "Folder view" in a folder's context menu: its view for its subfolders too, for every folder,
/// or forgotten.
fn folder_view_menu(ui: &mut egui::Ui, folder: &std::path::Path, view: &View) {
    let Some(views) = view.views else { return };
    if crate::fileops::in_trash(folder) {
        return;
    }
    submenu(ui, "Folder view", |ui| {
        let mut views = views.borrow_mut();
        let own = views.own(folder);
        let mut subfolders = own.is_some_and(|v| v.subfolders);
        if ui.checkbox(&mut subfolders, "Use this view in subfolders").on_hover_text("Subfolders without a view of their own show this one").changed() {
            views.set_subfolders(folder, subfolders);
            ui.close();
        }
        if ui.button("Use this view as the default").on_hover_text("For every folder without a view of its own").clicked() {
            let look = views.effective(folder);
            views.set_default(look);
            ui.close();
        }
        if own.is_some() && ui.button("Forget this folder's view").on_hover_text("Show it as its parent or the default says").clicked() {
            views.forget(folder);
            ui.close();
        }
    });
}

/// Whether an entry is listed: not hidden (unless asked for), matching what is typed, and let
/// through by the chooser's filter when there is one. `typed` is already lower case.
/// Whether `e` is listed: hidden ones only when shown, names matching what is typed (as it is,
/// or by the letters beginning its words, `filter::rank`), of the kind picked, and what the
/// chooser lets through.
pub fn entry_visible(e: &crate::model::Entry, show_hidden: bool, typed: &str, kind: Option<crate::filter::Kind>, chooser: Option<&crate::chooser::State>) -> bool {
    (show_hidden || !e.hidden) && entry_matches(e, &e.name, typed, kind, chooser)
}

/// Whether the filter lets `e` through, judged by `name`: what is typed, the kind picked, and
/// the chooser's filter. In the tree `name` is the entry's own, without the folders it is in.
fn entry_matches(e: &crate::model::Entry, name: &str, typed: &str, kind: Option<crate::filter::Kind>, chooser: Option<&crate::chooser::State>) -> bool {
    let q = crate::filter::query(typed);
    // Found inside the file: the words were in its text, not its name.
    let named = e.meta.hit.is_some() || crate::filter::rank(name, &q.text).is_some();
    kind.is_none_or(|k| k.holds(e)) && named && q.passes(e) && chooser.is_none_or(|c| c.passes(name, e.is_dir))
}

/// What a tab shows, in order, as indices into its index space (`Tab::entry`), with how many
/// steps in each is in the tree (empty in the list): the entries the filter lets through and,
/// in the tree, the rows of the open folders, a folder kept for what matches under it
/// (`tree::flatten`).
fn shown_rows(tab: &crate::panes::Tab, show_hidden: bool, typed: &str, kind: Option<crate::filter::Kind>, chooser: Option<&crate::chooser::State>) -> (Vec<usize>, Vec<usize>) {
    if tab.tree.is_on() {
        let listed = |e: &crate::model::Entry| show_hidden || !e.hidden;
        let matches = |e: &crate::model::Entry| entry_matches(e, crate::tree::own_name(&e.name, true), typed, kind, chooser);
        return crate::tree::flatten(&tab.listing.entries, &tab.tree, listed, matches);
    }
    let visible = tab.listing.entries.iter().enumerate().filter(|(_, e)| entry_visible(e, show_hidden, typed, kind, chooser)).map(|(i, _)| i).collect();
    (visible, Vec::new())
}

/// How many entries the status bar counts in a tab: what it shows with no filter typed, the
/// rows of the folders open in the tree included.
pub fn shown_count(tab: &crate::panes::Tab, show_hidden: bool, chooser: Option<&crate::chooser::State>) -> usize {
    shown_rows(tab, show_hidden, "", None, chooser).0.len()
}

/// How far in each level of the tree is, which is also the width of the place for a folder's
/// triangle: an icon's width and a little, so a folder's rows have their triangles under its
/// icon.
fn tree_step(icon_sz: f32) -> f32 {
    icon_sz.max(14.0) + 4.0
}

/// Where `drawer` keeps how far open a folder of the tree is.
fn fold_id(pane_idx: usize, folder: &std::path::Path) -> egui::Id {
    egui::Id::new(("tree-fold", pane_idx, folder))
}

/// The tree's folders turning this frame (`Tree::moving`), and how far open each is, 0 to 1,
/// eased by `drawer` as the sidebar and the preview are, and turned round from where it is when
/// it is clicked again halfway. A folder still being read stays closed until it is in, so its
/// rows unfold rather than pop in; one that has come to rest is let go (`Tree::settle`), and the
/// rows of one folding away with it. With the animations off each is at rest at once.
fn tree_motion(ctx: &egui::Context, pane_idx: usize, tab: &mut crate::panes::Tab, enabled: bool) -> std::collections::HashMap<PathBuf, f32> {
    let mut out = std::collections::HashMap::new();
    let moving: Vec<PathBuf> = tab.tree.moving.iter().cloned().collect();
    for folder in moving {
        let open = tab.tree.is_open(&folder);
        let state = tab.tree.state(&folder);
        let target = open && state == Some(ListingState::Ready);
        let shown = drawer(ctx, fold_id(pane_idx, &folder), target, enabled);
        let rest = (shown - if target { 1.0 } else { 0.0 }).abs() < 1e-3;
        if rest && (target || !open || state == Some(ListingState::Error)) {
            tab.tree.settle(&folder);
        }
        out.insert(folder, shown);
    }
    out
}

/// Opens or closes `folder` in the tree (`all`: every level under it as well, up to the caps in
/// `tree`), its triangle turning from where it stands.
#[allow(clippy::too_many_arguments)]
fn tree_turn(ctx: &egui::Context, pane_idx: usize, tab: &mut crate::panes::Tab, folder: &std::path::Path, open: bool, all: bool, show_hidden: bool, enabled: bool) {
    // `drawer` sets out from where it was last asked to be; one never asked about is put at rest
    // where the folder stands now, so it does not jump to the end.
    let was = tab.tree.is_open(folder) && tab.tree.state(folder) == Some(ListingState::Ready);
    drawer(ctx, fold_id(pane_idx, folder), was, enabled);
    if open && all {
        tab.tree.expand_all(folder, show_hidden);
    } else if open {
        tab.tree.open(folder);
    } else {
        tab.tree_close(folder);
    }
}

pub struct Theme {
    pub accent: egui::Color32,
    pub text: egui::Color32,
    pub icon_tint: [u8; 3],
    /// The folders in Explorer's own icons.
    pub folder: [u8; 3],
    /// The accent where it is drawn as text or as a thin glyph. On a dark palette the accent
    /// itself; on a light one it is darkened until it reads on the window, because a light
    /// theme's accent (Breeze's blue) is made for fills and frames and is too pale for letters.
    pub accent_text: egui::Color32,
    /// Failures, and what cannot be undone. On a dark palette the light red it has always been;
    /// on a light one the palette's error color, darkened until it reads when it does not.
    pub error: egui::Color32,
    /// The disk map's folder colors (`diskmap::Paint`).
    pub map: crate::diskmap::Paint,
}

impl Theme {
    pub fn from_config(cfg: &Config) -> Self {
        let text = parse32(&cfg.text).unwrap_or(egui::Color32::WHITE);
        let accent = parse32(&cfg.accent).unwrap_or(text);
        let folder = parse32(&cfg.folder).unwrap_or(accent);
        let light = vanta_ui::theme::is_light(text);
        let (accent_text, error) = if light {
            (vanta_ui::theme::legible(accent, true), vanta_ui::theme::legible(vanta_ui::theme::color32(cfg.colors.error), true))
        } else {
            (accent, egui::Color32::LIGHT_RED)
        };
        let stops: Vec<egui::Color32> = cfg.map_stops.iter().map(|c| vanta_ui::theme::color32(*c)).collect();
        let map = crate::diskmap::Paint::new(&stops, vanta_ui::theme::color32(cfg.colors.background), !light);
        Self { accent, text, icon_tint: [text.r(), text.g(), text.b()], folder: [folder.r(), folder.g(), folder.b()], accent_text, error, map }
    }

    /// A dark theme: light text on the window.
    pub fn is_dark(&self) -> bool {
        !vanta_ui::theme::is_light(self.text)
    }
}

/// Subtle tint for odd list rows when `alternatingRows` is on, derived from the text color so it
/// adapts to both dark and light themes without a separate palette key.
fn alternating_row_fill(theme: &Theme) -> egui::Color32 {
    theme.text.gamma_multiply(if theme.is_dark() { 0.13 } else { 0.10 })
}

fn parse32(hex: &str) -> Option<egui::Color32> {
    let h = hex.trim().strip_prefix('#')?;
    let (r, g, b) = match h.len() {
        6 => (0..3)
            .map(|i| u8::from_str_radix(&h[i * 2..i * 2 + 2], 16).unwrap_or(0))
            .collect::<Vec<_>>()
            .into_iter()
            .collect_tuple()?,
        8 => (1..4)
            .map(|i| u8::from_str_radix(&h[i * 2..i * 2 + 2], 16).unwrap_or(0))
            .collect::<Vec<_>>()
            .into_iter()
            .collect_tuple()?,
        _ => return None,
    };
    Some(egui::Color32::from_rgb(r, g, b))
}

trait CollectTuple<T> {
    fn collect_tuple(self) -> Option<(T, T, T)>;
}

impl<I: Iterator<Item = u8>> CollectTuple<u8> for I {
    fn collect_tuple(mut self) -> Option<(u8, u8, u8)> {
        Some((self.next()?, self.next()?, self.next()?))
    }
}

/// Render the whole split tree into `rect`. Returns true when app state changed in a way
/// that should persist (navigation, split, close).
pub fn show_workspace(
    ui: &mut egui::Ui,
    ws: &mut Workspace,
    icons: &mut IconCache,
    view: &View,
    rect: egui::Rect,
) {
    // A pane split off grows out of the divider, one closed folds into it, and goes from the
    // layout once it has. With the animations off both happen at once.
    let enabled = view.settings.animations;
    if let Some((gone, t0)) = ws.closing {
        if !enabled || t0.elapsed() >= PANE_MOTION {
            ws.closing = None;
            ws.close_now(gone);
        }
    }
    if ws.opening.is_some_and(|(_, t0)| !enabled || t0.elapsed() >= PANE_MOTION) {
        ws.opening = None;
    }
    let eased = |t0: std::time::Instant| {
        let p = (t0.elapsed().as_secs_f32() / PANE_MOTION.as_secs_f32()).min(1.0);
        1.0 - (1.0 - p).powi(3)
    };
    let opening = ws.opening.map(|(i, t0)| (i, eased(t0)));
    let closing = ws.closing.map(|(i, t0)| (i, eased(t0)));
    if opening.is_some() || closing.is_some() {
        ui.ctx().request_repaint();
    }

    // Recursive rendering wants disjoint borrows; use indices and a worklist instead.
    let mut jobs = vec![(clone_layout(&ws.tree), rect)];
    let mut ratio_updates: Vec<(Vec<bool>, f32)> = Vec::new();
    let mut pane_rects: Vec<(usize, egui::Rect)> = Vec::new();

    while let Some((node, r)) = jobs.pop() {
        match node {
            LayoutNode::Leaf(idx) => pane_rects.push((idx, r)),
            LayoutNode::Split { dir, ratio: set_ratio_here, path, a, b } => {
                const GAP: f32 = 4.0;
                // Where the divider is drawn: where it is set, or on its way while a pane next
                // to it opens or closes. The new pane is always the second of its split.
                let leaf = |n: &LayoutNode, want: Option<(usize, f32)>| match (n, want) {
                    (LayoutNode::Leaf(i), Some((w, e))) if *i == w => Some(e),
                    _ => None,
                };
                let moving = leaf(&b, opening).map(|e| 1.0 + (set_ratio_here - 1.0) * e)
                    .or_else(|| leaf(&a, closing).map(|e| set_ratio_here * (1.0 - e)))
                    .or_else(|| leaf(&b, closing).map(|e| set_ratio_here + (1.0 - set_ratio_here) * e));
                let ratio = moving.unwrap_or(set_ratio_here);
                let (ra, rb, splitter) = match dir {
                    SplitDir::Horizontal => {
                        let w = r.width() * ratio;
                        let ra = egui::Rect::from_min_size(r.min, egui::vec2(w - GAP / 2.0, r.height()));
                        let rb = egui::Rect::from_min_max(
                            egui::pos2(r.min.x + w + GAP / 2.0, r.min.y),
                            r.max,
                        );
                        let sp = egui::Rect::from_min_max(
                            egui::pos2(r.min.x + w - GAP / 2.0, r.min.y),
                            egui::pos2(r.min.x + w + GAP / 2.0, r.max.y),
                        );
                        (ra, rb, sp)
                    }
                    SplitDir::Vertical => {
                        let h = r.height() * ratio;
                        let ra = egui::Rect::from_min_size(r.min, egui::vec2(r.width(), h - GAP / 2.0));
                        let rb = egui::Rect::from_min_max(
                            egui::pos2(r.min.x, r.min.y + h + GAP / 2.0),
                            r.max,
                        );
                        let sp = egui::Rect::from_min_max(
                            egui::pos2(r.min.x, r.min.y + h - GAP / 2.0),
                            egui::pos2(r.max.x, r.min.y + h + GAP / 2.0),
                        );
                        (ra, rb, sp)
                    }
                };
                // A pane cannot end up less than nothing wide while the divider is at an edge.
                let ra = egui::Rect::from_min_max(ra.min, ra.max.max(ra.min));
                let rb = egui::Rect::from_min_max(rb.min.min(rb.max), rb.max);
                let id = ui.id().with(("splitter", &path));
                let resp = ui.interact(splitter, id, if moving.is_some() { egui::Sense::hover() } else { egui::Sense::drag() });
                if resp.hovered() || resp.dragged() {
                    ui.ctx().set_cursor_icon(match dir {
                        SplitDir::Horizontal => egui::CursorIcon::ResizeHorizontal,
                        SplitDir::Vertical => egui::CursorIcon::ResizeVertical,
                    });
                }
                if resp.dragged() {
                    let delta = resp.drag_delta();
                    let new_ratio = match dir {
                        SplitDir::Horizontal => ratio + delta.x / r.width(),
                        SplitDir::Vertical => ratio + delta.y / r.height(),
                    };
                    ratio_updates.push((path.clone(), new_ratio.clamp(0.15, 0.85)));
                }
                let mut pa = path.clone();
                pa.push(false);
                let mut pb = path;
                pb.push(true);
                jobs.push((relabel(*a, pa), ra));
                jobs.push((relabel(*b, pb), rb));
            }
        }
    }

    for (path, ratio) in ratio_updates {
        set_ratio(&mut ws.tree, &path, ratio);
    }

    // Draw panes; collect actions to apply after (split/close mutate the tree).
    let mut actions: Vec<PaneAction> = Vec::new();
    let pane_count = ws.panes.len();
    let active = ws.active;
    // Record the geometry for visual-order pane cycling (Ctrl+Tab). The handler runs at
    // the top of the next frame, so last frame's layout is exactly what the user sees.
    ws.visual_rects = pane_rects
        .iter()
        .map(|(i, r)| (*i, r.min.x, r.min.y))
        .collect();
    ws.pane_boxes = pane_rects.clone();

    // The sidebar's button is in the pane that stands against it, the top left one. The chooser
    // has no sidebar toggle (F9 does nothing there either).
    let beside_sidebar = ws.visual_order().first().copied().filter(|_| view.chooser.is_none());

    let sidebar_hidden = ws.sidebar_hidden;

    for (idx, r) in pane_rects {
        if r.width() < 1.0 || r.height() < 1.0 {
            continue;
        }
        let folding = closing.is_some_and(|(i, _)| i == idx);
        let is_active = idx == active;
        let sidebar = (beside_sidebar == Some(idx)).then_some(sidebar_hidden);
        let pane = &mut ws.panes[idx];
        // Its own id per pane: without it both panes' widgets got the same ids, and a click on
        // one pane's button (the path pencil, back, forward) counted in the other as well.
        let mut child = ui.new_child(egui::UiBuilder::new().id_salt(("pane", idx)).max_rect(r).layout(egui::Layout::top_down(egui::Align::Min)));
        // `max_rect` bounds LAYOUT only, painting still inherits the parent's clip rect, so
        // anything drawn with an explicit painter position (headers, row columns, breadcrumbs)
        // escapes the pane. Clip so a pane can never smear over its neighbor or under the
        // preview panel, whatever the split tree hands us.
        child.shrink_clip_rect(r);
        let act = show_pane(&mut child, pane, idx, is_active, pane_count, sidebar, icons, view);
        // One on its way out only shows.
        if let Some(a) = act.filter(|_| !folding) {
            actions.push(a);
        }
        // Click anywhere in the pane focuses it. Passive pointer check, an interact()
        // overlay here would sit on top of every widget in the pane and eat their clicks.
        let clicked_inside = !folding && ui.input(|i| i.pointer.primary_pressed())
            && ui.rect_contains_pointer(r);
        if clicked_inside {
            ws.active = idx;
        }
    }

    for act in actions {
        match act {
            PaneAction::Focus(i) => ws.active = i,
            PaneAction::ToggleSidebar => ws.sidebar_hidden = !ws.sidebar_hidden,
            PaneAction::Split(i, dir) => ws.split(i, dir),
            PaneAction::Close(i) => ws.close(i),
        }
    }
    tab_drag(ui, ws, view);
}

/// A tab being dragged: which, from which pane, and what it says.
#[derive(Clone, Default)]
struct TabDrag {
    pane: usize,
    tab: usize,
    title: String,
}
const TAB_DRAG: &str = "vx-tab-drag";
/// Each pane's tab strip and its tabs' places, as drawn last (`None` while one grows or shrinks).
const TAB_STRIP: &str = "vx-tab-strip";

/// How far into a pane, as a share of its width or height, a tab dropped splits it there
/// instead of joining its tabs.
const TAB_EDGE: f32 = 0.25;

/// Where a tab dropped at `p` goes, and the rectangle that shows it. Outside the window: a
/// window of its own. On a strip: among its tabs. In a pane: near an edge, a new pane there;
/// otherwise the last of its tabs. Elsewhere (the sidebar, the status bar): nowhere.
pub(crate) fn tab_target(ctx: &egui::Context, ws: &Workspace, p: egui::Pos2) -> Option<(crate::panes::TabDrop, egui::Rect)> {
    use crate::panes::TabDrop;
    if !ctx.content_rect().contains(p) {
        return Some((TabDrop::Window, egui::Rect::NOTHING));
    }
    for &(idx, r) in &ws.pane_boxes {
        if idx >= ws.panes.len() || !r.contains(p) {
            continue;
        }
        let strip: Option<(egui::Rect, Option<Vec<egui::Rect>>)> = ctx.data(|d| d.get_temp(egui::Id::new((TAB_STRIP, idx))));
        if let Some((strip, rects)) = strip.filter(|(s, _)| s.contains(p)) {
            let rects = rects?;
            let at = rects.iter().filter(|t| t.center().x < p.x).count();
            let x = match rects.get(at) {
                Some(t) => t.left() - 2.0,
                None => rects.last().map_or(strip.left(), |t| t.right() + 2.0),
            };
            let mark = egui::Rect::from_x_y_ranges(x - 1.5..=x + 1.5, strip.y_range());
            return Some((TabDrop::Strip(idx, at), mark));
        }
        let fx = (p.x - r.min.x) / r.width().max(1.0);
        let fy = (p.y - r.min.y) / r.height().max(1.0);
        let edges = [(fx, SplitDir::Horizontal, true), (1.0 - fx, SplitDir::Horizontal, false), (fy, SplitDir::Vertical, true), (1.0 - fy, SplitDir::Vertical, false)];
        let (near, dir, before) = edges.into_iter().min_by(|a, b| a.0.total_cmp(&b.0))?;
        if near < TAB_EDGE {
            let half = match (dir, before) {
                (SplitDir::Horizontal, true) => egui::Rect::from_min_max(r.min, egui::pos2(r.center().x, r.max.y)),
                (SplitDir::Horizontal, false) => egui::Rect::from_min_max(egui::pos2(r.center().x, r.min.y), r.max),
                (SplitDir::Vertical, true) => egui::Rect::from_min_max(r.min, egui::pos2(r.max.x, r.center().y)),
                (SplitDir::Vertical, false) => egui::Rect::from_min_max(egui::pos2(r.min.x, r.center().y), r.max),
            };
            return Some((TabDrop::Split(idx, dir, before), half));
        }
        let last = ws.panes[idx].tabs.len();
        return Some((TabDrop::Strip(idx, last), r));
    }
    None
}

/// The other Explorer window under the pointer while a tab is dragged outside this one, asked of
/// Hyprland now and then rather than every frame.
fn window_under(ctx: &egui::Context) -> crate::windows::Under {
    let id = egui::Id::new("vx-tab-drag-window");
    let seen: Option<(std::time::Instant, crate::windows::Under)> = ctx.data(|d| d.get_temp(id));
    match seen {
        Some((at, found)) if at.elapsed() < std::time::Duration::from_millis(120) => found,
        _ => {
            let found = crate::windows::under_cursor();
            ctx.data_mut(|d| d.insert_temp(id, (std::time::Instant::now(), found)));
            found
        }
    }
}

/// Follows a dragged tab: shows where it would go, and moves it there when it is let go (a
/// copy with Ctrl held). Out of the window it goes to the Explorer window it is let go over, or
/// opens in a window of its own.
fn tab_drag(ui: &egui::Ui, ws: &mut Workspace, view: &View) {
    let ctx = ui.ctx();
    let id = egui::Id::new(TAB_DRAG);
    let Some(drag) = ctx.data(|d| d.get_temp::<TabDrag>(id)) else { return };
    let (pos, down, ctrl) = ctx.input(|i| (i.pointer.latest_pos(), i.pointer.primary_down(), i.modifiers.ctrl));
    let target = pos.and_then(|p| tab_target(ctx, ws, p));
    let outside = matches!(target, Some((crate::panes::TabDrop::Window, _)));
    let other = if outside { window_under(ctx) } else { None };
    if !down {
        ctx.data_mut(|d| d.remove_temp::<TabDrag>(id));
        ctx.data_mut(|d| d.remove::<(std::time::Instant, crate::windows::Under)>(egui::Id::new("vx-tab-drag-window")));
        // Asked again as it is let go: the pointer may have moved since.
        let other = if outside { crate::windows::under_cursor() } else { None };
        if let Some((pid, at)) = other {
            let path = ws.panes.get(drag.pane).and_then(|p| p.tabs.get(drag.tab)).map(|t| t.path().to_path_buf());
            if path.is_some_and(|p| crate::windows::send_tab(pid, Some(at), &p)) {
                if !ctrl {
                    let last = ws.panes.len() == 1 && ws.panes[drag.pane].tabs.len() == 1;
                    if last {
                        view.actions.borrow_mut().push(Action::CloseWindow);
                    } else {
                        let _ = ws.drop_tab(drag.pane, drag.tab, crate::panes::TabDrop::Window, false);
                    }
                }
                return;
            }
        }
        if let Some((to, _)) = target {
            if let Some(folder) = ws.drop_tab(drag.pane, drag.tab, to, ctrl) {
                view.actions.borrow_mut().push(Action::NewWindow(folder));
            }
        }
        return;
    }
    ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
    let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::new("tab-drag-layer")));
    let accent = view.theme.accent;
    match &target {
        Some((crate::panes::TabDrop::Strip(..), mark)) if mark.width() < 10.0 => {
            painter.rect_filled(*mark, 1.5, accent);
        }
        Some((crate::panes::TabDrop::Window, _)) | None => {}
        Some((_, area)) => {
            painter.rect_filled(*area, 6.0, accent.gamma_multiply(0.14));
            painter.rect_stroke(*area, 6.0, egui::Stroke::new(1.5, accent.gamma_multiply(0.6)), egui::StrokeKind::Inside);
        }
    }
    // The tab itself follows the pointer; past the window's edge it stays at the edge and
    // says where it is going.
    if let Some(p) = pos {
        let screen = ctx.content_rect();
        let label = match (outside, other.is_some()) {
            (true, true) => format!("{}  \u{2192} that window", drag.title),
            (true, false) => format!("{}  \u{2192} new window", drag.title),
            _ => drag.title.clone(),
        };
        let label = if ctrl && (!outside || other.is_some()) { format!("{label}  (copy)") } else { label };
        let font = egui::TextStyle::Button.resolve(ui.style());
        let galley = painter.layout_no_wrap(label, font, view.theme.text);
        let size = galley.size() + egui::vec2(16.0, 8.0);
        let at = (p + egui::vec2(12.0, 10.0)).clamp(screen.min, (screen.max - size).max(screen.min));
        let rect = egui::Rect::from_min_size(at, size);
        painter.rect_filled(rect, 5.0, ui.visuals().window_fill.gamma_multiply(0.95));
        painter.rect_stroke(rect, 5.0, egui::Stroke::new(1.0, accent), egui::StrokeKind::Inside);
        painter.galley(rect.min + egui::vec2(8.0, 4.0), galley, view.theme.text);
    }
    ctx.request_repaint();
}

enum PaneAction {
    Focus(usize),
    ToggleSidebar,
    Split(usize, SplitDir),
    Close(usize),
}

// Lightweight copy of the tree for layout traversal (borrows must stay disjoint).
/// How long a pane takes to grow out of the divider when split off, or to fold into it when
/// closed.
const PANE_MOTION: std::time::Duration = std::time::Duration::from_millis(200);

enum LayoutNode {
    Leaf(usize),
    Split { dir: SplitDir, ratio: f32, path: Vec<bool>, a: Box<LayoutNode>, b: Box<LayoutNode> },
}

fn clone_layout(n: &crate::panes::Node) -> LayoutNode {
    match n {
        crate::panes::Node::Leaf(i) => LayoutNode::Leaf(*i),
        crate::panes::Node::Split { dir, ratio, a, b } => LayoutNode::Split {
            dir: *dir,
            ratio: *ratio,
            path: Vec::new(),
            a: Box::new(clone_layout(a)),
            b: Box::new(clone_layout(b)),
        },
    }
}

fn relabel(n: LayoutNode, path: Vec<bool>) -> LayoutNode {
    match n {
        LayoutNode::Leaf(i) => LayoutNode::Leaf(i),
        LayoutNode::Split { dir, ratio, a, b, .. } => LayoutNode::Split { dir, ratio, path, a, b },
    }
}

fn set_ratio(node: &mut crate::panes::Node, path: &[bool], ratio: f32) {
    match node {
        crate::panes::Node::Leaf(_) => {}
        crate::panes::Node::Split { ratio: r, a, b, .. } => {
            if path.is_empty() {
                *r = ratio;
            } else if path[0] {
                set_ratio(b, &path[1..], ratio);
            } else {
                set_ratio(a, &path[1..], ratio);
            }
        }
    }
}

/// How long a tab takes to grow into the tab strip when opened, or to shrink out when closed.
const TAB_MOTION: std::time::Duration = std::time::Duration::from_millis(180);

/// A tab in the strip, `shown` of the way in (1 all of it): that much of its width, fading.
/// Its own width is what the label needs; the part not yet shown is cut off at its right.
/// A folder that holds only hidden files looks empty; it says so, and how to see them.
fn only_hidden_hint(ui: &mut egui::Ui, tab: &crate::panes::Tab, show_hidden: bool) {
    let entries = &tab.listing.entries;
    if !show_hidden && tab.listing.state == ListingState::Ready && !entries.is_empty() && entries.iter().all(|e| e.hidden) && tab.typeahead.is_empty() {
        ui.weak(format!("Only hidden files here ({}): Ctrl+H shows them", entries.len()));
    }
}

/// Why the folder could not be read, and, when it is a matter of rights, the way to read it as
/// administrator.
fn listing_error(ui: &mut egui::Ui, tab: &crate::panes::Tab, view: &View) {
    let error = tab.listing.error.clone().unwrap_or_else(|| "Error".into());
    if tab.admin && crate::admin::starting() {
        ui.weak(error);
        return;
    }
    ui.colored_label(view.theme.error, &error);
    if !tab.admin && view.chooser.is_none() && crate::admin::denied(&error) {
        ui.add_space(6.0);
        if ui.button("Open as administrator").on_hover_text("In a new tab acting as root, after the password").clicked() {
            view.actions.borrow_mut().push(Action::OpenAdmin(tab.path().to_path_buf()));
        }
    }
}

fn partial_tab(ui: &mut egui::Ui, selected: bool, title: &str, shown: f32) -> egui::Response {
    partial_tab_marked(ui, selected, title, shown, None)
}

/// A tab, red and marked when it acts as administrator (`red`).
fn partial_tab_marked(ui: &mut egui::Ui, selected: bool, title: &str, shown: f32, red: Option<egui::Color32>) -> egui::Response {
    if let Some(red) = red {
        let text = egui::RichText::new(format!("Admin: {title}")).color(red).strong();
        if shown >= 1.0 {
            return crate::browser::selectable(ui, selected, text);
        }
        let (rect, _) = ui.allocate_exact_size(egui::vec2(0.0, ui.spacing().interact_size.y), egui::Sense::hover());
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(egui::Rect::from_min_size(rect.min, egui::vec2(400.0, rect.height()))));
        child.multiply_opacity(shown);
        return crate::browser::selectable(&mut child, selected, text);
    }
    if shown >= 1.0 {
        return crate::browser::selectable(ui, selected, title);
    }
    let font = egui::TextStyle::Button.resolve(ui.style());
    let text_w = ui.fonts_mut(|f| f.layout_no_wrap(title.to_string(), font, egui::Color32::WHITE).size().x);
    let full = egui::vec2(text_w + 2.0 * ui.spacing().button_padding.x, ui.spacing().interact_size.y);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(full.x * shown.max(0.0), full.y), egui::Sense::hover());
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(egui::Rect::from_min_size(rect.min, full)));
    child.shrink_clip_rect(rect);
    child.multiply_opacity(shown);
    crate::browser::selectable(&mut child, selected, title)
}

#[allow(clippy::too_many_arguments)] // a context struct here would just move the noise
fn show_pane(
    ui: &mut egui::Ui,
    pane: &mut Pane,
    idx: usize,
    is_active: bool,
    pane_count: usize,
    // Whether the sidebar is hidden, when this pane carries the button that shows and hides it.
    sidebar: Option<bool>,
    icons: &mut IconCache,
    view: &View,
) -> Option<PaneAction> {
    let theme = view.theme;
    let mut action = None;

    // Whether this press comes while the pane already has the keys. Read before the press
    // makes it the active pane, which happens after the panes are drawn (show_panes).
    if ui.input(|i| i.pointer.primary_pressed()) && ui.rect_contains_pointer(ui.max_rect()) {
        pane.tab().press_settled = is_active && view.keys_settled;
    }

    // Mouse back/forward buttons navigate the hovered pane's history, browser-style.
    if ui.rect_contains_pointer(ui.max_rect()) {
        let (back, fwd) = ui.input(|i| {
            (
                i.pointer.button_released(egui::PointerButton::Extra1),
                i.pointer.button_released(egui::PointerButton::Extra2),
            )
        });
        if back {
            pane.tab().back();
            action = Some(PaneAction::Focus(idx));
        } else if fwd {
            pane.tab().forward();
            action = Some(PaneAction::Focus(idx));
        }
    }

    // --- tab strip ---
    // Not in the chooser: one folder is being looked for, in one pane.
    if view.chooser.is_none() {
    ui.horizontal(|ui| {
        let mut close_tab: Option<usize> = None;
        let mut select_tab: Option<usize> = None;
        // A new tab grows into the strip, a closed one shrinks out of it where it stood; the
        // tabs beside them move along as they do.
        let enabled = view.settings.animations;
        let grown = |t0: std::time::Instant| {
            let p = if enabled { (t0.elapsed().as_secs_f32() / TAB_MOTION.as_secs_f32()).min(1.0) } else { 1.0 };
            1.0 - (1.0 - p).powi(3)
        };
        if pane.closing_tab.as_ref().is_some_and(|c| grown(c.3) >= 1.0) {
            pane.closing_tab = None;
        }
        let ghost = pane.closing_tab.as_ref().map(|(at, title, open, t0)| (*at, title.clone(), *open, 1.0 - grown(*t0)));
        let draw_ghost = |ui: &mut egui::Ui| {
            if let Some((_, title, open, shown)) = &ghost {
                partial_tab(ui, *open, title, *shown);
            }
        };
        let mut moving = ghost.is_some();
        let tab_count = pane.tabs.len();
        let mut tab_rects: Vec<egui::Rect> = Vec::new();
        for (i, tab) in pane.tabs.iter_mut().enumerate() {
            if ghost.as_ref().is_some_and(|g| g.0 == i) {
                draw_ghost(ui);
            }
            let selected = i == pane.active_tab;
            let shown = tab.opened_at.map_or(1.0, grown);
            if shown >= 1.0 {
                tab.opened_at = None;
            } else {
                moving = true;
            }
            // A tab is dragged to move it: along the strip, to another pane, to a pane's edge
            // to split it, or out of the window (`tab_drag`).
            let resp = partial_tab_marked(ui, selected, &tab.title(), shown, tab.admin.then_some(theme.error)).interact(egui::Sense::drag());
            if resp.drag_started_by(egui::PointerButton::Primary) {
                ui.ctx().data_mut(|d| d.insert_temp(egui::Id::new(TAB_DRAG), TabDrag { pane: idx, tab: i, title: tab.title() }));
            }
            if shown >= 1.0 {
                tab_rects.push(resp.rect);
            }
            if resp.clicked() {
                select_tab = Some(i);
            }
            // As Ctrl+W: the last tab closes the pane (when there is another).
            if resp.middle_clicked() {
                if tab_count > 1 {
                    close_tab = Some(i);
                } else {
                    action = Some(PaneAction::Close(idx));
                }
            }
        }
        if ghost.as_ref().is_some_and(|g| g.0 >= pane.tabs.len()) {
            draw_ghost(ui);
        }
        if moving {
            ui.ctx().request_repaint();
        }
        // Where the tabs are, for a dragged one to be dropped among them. Only while they
        // stand still: one growing or shrinking has no place yet.
        let strip = egui::Rect::from_x_y_ranges(ui.max_rect().x_range(), ui.min_rect().y_range());
        let rects = if moving { None } else { Some(tab_rects) };
        ui.ctx().data_mut(|d| d.insert_temp(egui::Id::new((TAB_STRIP, idx)), (strip, rects)));
        let plus = ui.button("+").on_hover_text("New tab (right-click: as administrator)");
        if plus.clicked() {
            let path = pane.tab_ref().path().to_path_buf();
            pane.open_tab(path);
            action = Some(PaneAction::Focus(idx));
        }
        if view.chooser.is_none() {
            plus.context_menu(|ui| {
                if ui.button("New administrator tab").on_hover_text("Ctrl+Alt+T: acting as root, after the password").clicked() {
                    view.actions.borrow_mut().push(Action::OpenAdmin(pane.tab_ref().path().to_path_buf()));
                    ui.close();
                }
            });
        }
        if let Some(i) = close_tab {
            pane.close_tab(i);
        }
        if let Some(i) = select_tab {
            pane.active_tab = i;
            action = Some(PaneAction::Focus(idx));
        }

        if is_active && !ui.ctx().text_edit_focused() && !view.modal_open {
            let admin_tab = ui.input(|i| i.modifiers.ctrl && i.modifiers.alt && !i.modifiers.shift && i.key_pressed(egui::Key::T));
            if admin_tab && view.chooser.is_none() {
                view.actions.borrow_mut().push(Action::OpenAdmin(pane.tab_ref().path().to_path_buf()));
            }
            let (new_tab, close_tab, next_tab, prev_tab, move_tab_left, move_tab_right, reopen_tab) = ui.input(|i| (
                i.modifiers.ctrl && !i.modifiers.shift && !i.modifiers.alt && i.key_pressed(egui::Key::T),
                i.modifiers.ctrl && !i.modifiers.shift && i.key_pressed(egui::Key::W),
                (i.modifiers.ctrl && !i.modifiers.shift && i.key_pressed(egui::Key::PageDown)) || (i.modifiers.ctrl && !i.modifiers.shift && i.key_pressed(egui::Key::Tab)),
                (i.modifiers.ctrl && !i.modifiers.shift && i.key_pressed(egui::Key::PageUp)) || (i.modifiers.ctrl && i.modifiers.shift && i.key_pressed(egui::Key::Tab)),
                i.modifiers.ctrl && i.modifiers.shift && i.key_pressed(egui::Key::PageUp),
                i.modifiers.ctrl && i.modifiers.shift && i.key_pressed(egui::Key::PageDown),
                i.modifiers.ctrl && i.modifiers.shift && i.key_pressed(egui::Key::T),
            ));
            if new_tab {
                let path = pane.tab_ref().path().to_path_buf();
                pane.open_tab(path);
            } else if reopen_tab {
                // The last folder closed here, if it still exists.
                while let Some(path) = pane.closed_tabs.pop() {
                    if path.is_dir() {
                        pane.open_tab(path);
                        break;
                    }
                }
            } else if close_tab {
                if pane.tabs.len() > 1 {
                    let i = pane.active_tab;
                    pane.close_tab(i);
                } else {
                    action = Some(PaneAction::Close(idx));
                }
            } else if move_tab_left {
                pane.move_tab(-1);
            } else if move_tab_right {
                pane.move_tab(1);
            } else if next_tab {
                pane.active_tab = (pane.active_tab + 1) % pane.tabs.len();
            } else if prev_tab {
                pane.active_tab = (pane.active_tab + pane.tabs.len() - 1) % pane.tabs.len();
            }
        }

        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let (n, h) = (theme.text.gamma_multiply(0.75), theme.accent_text);
            if pane_count > 1
                && glyph::button(ui, Glyph::Cross, true, "Close pane", n, h)
            {
                action = Some(PaneAction::Close(idx));
            }
            if glyph::button(ui, Glyph::SplitV, true, "Split top/bottom", n, h) {
                action = Some(PaneAction::Split(idx, SplitDir::Vertical));
            }
            if glyph::button(ui, Glyph::SplitH, true, "Split left/right", n, h) {
                action = Some(PaneAction::Split(idx, SplitDir::Horizontal));
            }
        });
    });
    }

    // --- nav toolbar ---
    let mut navigate: Option<PathBuf> = None;
    ui.horizontal(|ui| {
        let (n, h) = (theme.text.gamma_multiply(0.75), theme.accent_text);
        let tab = pane.tab();
        let (can_back, can_fwd, has_parent) =
            (tab.can_back(), tab.can_forward(), tab.path().parent().is_some() && !crate::fileops::in_trash(tab.path()));
        if let Some(hidden) = sidebar {
            let tip = if hidden { "Show the sidebar (F9)" } else { "Hide the sidebar (F9)" };
            if glyph::button(ui, Glyph::Sidebar(!hidden), true, tip, n, h) {
                action = Some(PaneAction::ToggleSidebar);
            }
        }
        if glyph::button(ui, Glyph::ChevronLeft, can_back, "Back", n, h) {
            tab.back();
        }
        if glyph::button(ui, Glyph::ChevronRight, can_fwd, "Forward", n, h) {
            tab.forward();
        }
        if glyph::button(ui, Glyph::Up, has_parent, "Up", n, h) {
            tab.up();
        }
        if glyph::button(ui, Glyph::Reload, true, "Reload", n, h) {
            tab.reload();
        }
        // The path as editable text, always reachable: a long path can fill the whole row and
        // leave no empty space to click. A second click closes it again.
        if glyph::button(ui, Glyph::Edit, true, "Edit path (Ctrl+L)", n, h) {
            let tab = pane.tab();
            tab.path_edit = match tab.path_edit {
                Some(_) => None,
                None => Some(tab.path().to_string_lossy().into_owned()),
            };
        }

        // Right-side toggles first (right_to_left), breadcrumb takes the rest.
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if crate::browser::selectable(ui, pane.show_hidden, "Hidden")
                .on_hover_text("Show hidden files")
                .clicked()
            {
                pane.show_hidden = !pane.show_hidden;
            }
            // The views as buttons, right to left as the row is. Not in the chooser, and not in
            // a pane so narrow that the path would be left without room.
            if view.chooser.is_none() && ui.available_width() > VIEW_BUTTONS_FROM {
                let now = pane.view_kind();
                ui.scope(|ui| {
                    ui.spacing_mut().item_spacing.x = 1.0;
                    for (kind, glyph, tip) in VIEW_BUTTONS.into_iter().rev() {
                        if glyph::choice(ui, glyph, now == kind, tip, n, h) && !(now == kind && kind != crate::panes::ViewKind::Map) {
                            pane.show_as(kind);
                            action = Some(PaneAction::Focus(idx));
                        }
                    }
                });
            }

            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                // Whatever does not fit is cut off here rather than drawn under the Hidden
                // button.
                ui.set_clip_rect(ui.clip_rect().intersect(ui.max_rect()));
                let show_hidden = pane.show_hidden;
                let tab = pane.tab();
                if let Some(edit) = &mut tab.path_edit {
                    // Exactly the room there is: wider, the end of a long path hid under the
                    // Hidden button, where the field could not be scrolled to it.
                    let resp = ui.add(
                        egui::TextEdit::singleline(edit).desired_width(ui.available_width()),
                    );
                    // Focus is requested exactly ONCE, when the field opens.
                    //
                    // It used to be re-requested every frame to keep the field open, which
                    // looked harmless and was not: Memory::request_focus replaces the focused
                    // widget wholesale, resetting its event filter to the default, where
                    // arrows, Tab and Escape are all excluded. set_focus_lock_filter only
                    // re-arms the filter for a widget that ALSO had focus last frame, so the
                    // field never got its arrow keys back, the caret could not be moved and
                    // the path could not be selected with the keyboard at all.
                    if !tab.path_edit_focused {
                        tab.path_edit_focused = true;
                        resp.request_focus();
                        // Open with everything selected, the way a browser's address bar
                        // does: ctrl+L then ctrl+C copies the path, and typing replaces it.
                        if let Some(mut st) = egui::TextEdit::load_state(ui.ctx(), resp.id) {
                            let end = egui::text::CCursor::new(edit.chars().count());
                            st.cursor.set_char_range(Some(egui::text::CCursorRange::two(
                                egui::text::CCursor::new(0),
                                end,
                            )));
                            st.store(ui.ctx(), resp.id);
                        }
                    }
                    let confirmed = resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    let cancelled = ui.input(|i| i.key_pressed(egui::Key::Escape));
                    if confirmed {
                        let p = crate::panes::expand_path(edit);
                        if p.is_dir() {
                            navigate = Some(p);
                        }
                        tab.path_edit = None;
                    } else if cancelled || resp.lost_focus() {
                        // Clicking away closes it, as every address bar does.
                        tab.path_edit = None;
                    }
                } else {
                    tab.path_edit_focused = false;
                    // Clickable breadcrumb segments.
                    // The trash is one place, on every drive at once: "Trash", not the home
                    // trash's files/ folder it happens to start from. Recent Files and the tags likewise.
                    let in_trash = crate::fileops::in_trash(tab.path()) || crate::tags::is_gathered(tab.path());
                    let comps: Vec<PathBuf> = if in_trash {
                        vec![tab.path().to_path_buf()]
                    } else {
                        let mut acc = PathBuf::new();
                        tab.path()
                            .components()
                            .map(|c| {
                                acc.push(c);
                                acc.clone()
                            })
                            .collect()
                    };
                    let labels: Vec<String> = comps
                        .iter()
                        .map(|c| if in_trash { tab.title() } else {
                            c.file_name()
                                .map(|n| n.to_string_lossy().into_owned())
                                .unwrap_or_else(|| "/".into())
                        })
                        .collect();

                    // Drop LEADING components when the path will not fit, instead of letting
                    // it run on under the Hidden button (nothing clips this row). The tail is
                    // what tells you where you are; "/home/you" does not. Widths are
                    // measured from real glyphs, theme fonts vary too much to guess.
                    let font = egui::TextStyle::Button.resolve(ui.style());
                    let text_w = |t: &str| {
                        ui.ctx()
                            .fonts_mut(|f| {
                                f.layout_no_wrap(t.to_string(), font.clone(), egui::Color32::WHITE)
                            })
                            .size()
                            .x
                    };
                    let pad = ui.spacing().button_padding.x * 2.0;
                    // Every segment but the first also carries a chevron and its spacing.
                    let chevron = 10.0 + ui.spacing().item_spacing.x * 2.0;
                    let avail = ui.available_width();
                    let full: f32 = labels
                        .iter()
                        .enumerate()
                        .map(|(i, l)| text_w(l) + pad + if i > 0 { chevron } else { 0.0 })
                        .sum();

                    let mut first = 0usize;
                    let mut last_label = labels.last().cloned().unwrap_or_default();
                    if full > avail && !labels.is_empty() {
                        // Everything shown now follows the "..." marker, so every kept
                        // segment carries a chevron.
                        let budget = avail - (text_w("…") + pad + chevron);
                        let mut used = 0.0;
                        // The last component is always kept, even if it alone overflows:
                        // a breadcrumb showing nothing would be worse than one that spills.
                        first = labels.len() - 1;
                        for i in (0..labels.len()).rev() {
                            let w = text_w(&labels[i]) + pad + chevron;
                            if used + w > budget {
                                break;
                            }
                            used += w;
                            first = i;
                        }
                        // The last component alone is too long for the room (a narrow pane,
                        // a wide font): shortened to fit, so it never reaches under Hidden.
                        let n = labels.len();
                        let room = if n > 1 { budget - chevron } else { avail } - pad;
                        if first == n - 1 && text_w(&last_label) > room {
                            last_label = crate::text::elide_end(ui, &last_label, room.max(0.0));
                        }
                    }

                    if first > 0 {
                        // Clicking the marker opens the editable field, so the full path is
                        // always one click away.
                        let full_path = tab.path().to_string_lossy().into_owned();
                        if crate::browser::selectable(ui, false, "…")
                            .on_hover_text(&full_path)
                            .clicked()
                        {
                            tab.path_edit = Some(full_path);
                        }
                    }

                    for (i, comp) in comps.iter().enumerate().skip(first) {
                        let label = if i + 1 == labels.len() { last_label.clone() } else { labels[i].clone() };
                        if i > 0 {
                            // The arrow lists the folders in the one before it, to go
                            // sideways in one step.
                            let (r, _) = ui.allocate_exact_size(egui::vec2(10.0, 14.0), egui::Sense::hover());
                            let sep = ui.interact(r.expand2(egui::vec2(2.0, 4.0)), ui.id().with(("crumb-sep", &comps[i - 1])), egui::Sense::click());
                            let lit = sep.hovered() || egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(&sep));
                            if lit {
                                ui.painter().rect_filled(sep.rect, 3.0, ui.visuals().widgets.hovered.weak_bg_fill);
                            }
                            glyph::paint(ui.painter(), r, Glyph::ChevronRight, if lit { theme.accent_text } else { theme.text.gamma_multiply(0.45) });
                            if let Some(p) = subfolder_menu(&sep, &comps[i - 1], show_hidden) {
                                navigate = Some(p);
                            }
                        }
                        let seg = crate::browser::selectable(ui, false, label);
                        if seg.clicked() {
                            navigate = Some(comp.clone());
                        }
                        // Each folder in the path is a drop target too: the one shown here, or
                        // any above it, also when the pane is full of subfolders.
                        if dragging(ui) && seg.contains_pointer() {
                            ui.painter().rect_filled(seg.rect, 3.0, theme.accent.gamma_multiply(0.5));
                            mark_drop_target(ui, comp);
                            if ui.input(|i| i.pointer.any_released()) {
                                drop_into(ui, view, comp);
                            }
                        }
                    }
                    // Click in the empty rest of the row -> editable path field.
                    let rest = ui.available_rect_before_wrap();
                    if ui
                        .interact(rest, ui.id().with("path-edit-zone"), egui::Sense::click())
                        .clicked()
                    {
                        tab.path_edit = Some(tab.path().to_string_lossy().into_owned());
                    }
                }
            });
        });
    });

    if let Some(p) = navigate {
        pane.tab().navigate(p);
        action = Some(PaneAction::Focus(idx));
    }

    // Active-pane accent line under the toolbar. Under the others a quiet line: the dark gray
    // it has always been on a dark theme, the text color faded on a light one, where that gray
    // would stand out as much as the accent.
    let line = ui.available_rect_before_wrap();
    let line = egui::Rect::from_min_size(line.min, egui::vec2(line.width(), 2.0));
    let quiet = if theme.is_dark() { egui::Color32::from_gray(60) } else { theme.text.gamma_multiply(0.25) };
    ui.painter().rect_filled(line, 0.0, if is_active { theme.accent } else { quiet });
    ui.add_space(4.0);

    // --- content: the list fills the pane; the preview lives at window level ---
    let typeahead_before = pane.tab_ref().typeahead.clone();
    if is_active && !ui.ctx().text_edit_focused() && !view.modal_open {
        // Navigation keys. None of these are intercepted by egui-winit (only Ctrl+C/X/V
        // are), so plain key tests are fine. Alt+arrows are history/parent here and must
        // NOT also move the selection: keyboard_nav ignores arrows while alt is held.
        let (back, fwd, up, reload, edit_path, hidden) = ui.input(|i| {
            let alt = i.modifiers.alt && !i.modifiers.ctrl;
            (
                alt && i.key_pressed(egui::Key::ArrowLeft),
                alt && i.key_pressed(egui::Key::ArrowRight),
                alt && i.key_pressed(egui::Key::ArrowUp),
                i.key_pressed(egui::Key::F5),
                i.modifiers.ctrl && !i.modifiers.alt && i.key_pressed(egui::Key::L),
                i.modifiers.ctrl && !i.modifiers.alt && i.key_pressed(egui::Key::H),
            )
        });
        if hidden {
            pane.show_hidden = !pane.show_hidden;
        }
        let (home, find, zoom_in, zoom_out, zoom_reset, list_view, grid_view, tree_view, map_view) = ui.input(|i| {
            let ctrl = i.modifiers.ctrl && !i.modifiers.alt;
            (
                i.modifiers.alt && !i.modifiers.ctrl && i.key_pressed(egui::Key::Home),
                ctrl && i.key_pressed(egui::Key::F),
                ctrl && (i.key_pressed(egui::Key::Plus) || i.key_pressed(egui::Key::Equals)),
                ctrl && i.key_pressed(egui::Key::Minus),
                ctrl && i.key_pressed(egui::Key::Num0),
                ctrl && i.key_pressed(egui::Key::Num1),
                ctrl && i.key_pressed(egui::Key::Num2),
                ctrl && i.key_pressed(egui::Key::Num3),
                ctrl && i.key_pressed(egui::Key::Num4),
            )
        });
        use crate::panes::ViewKind;
        if map_view && view.chooser.is_none() {
            pane.show_as(ViewKind::Map);
        } else if list_view {
            pane.show_as(ViewKind::List);
        } else if grid_view {
            pane.show_as(ViewKind::Grid);
        } else if tree_view {
            pane.show_as(ViewKind::Tree);
        }
        if home {
            pane.tab().navigate(crate::panes::home_dir());
        }
        if find {
            // Opens the filter bar searching subfolders, ready for typing.
            let tab = pane.tab();
            tab.search_open = true;
            if !tab.recursive {
                tab.recursive = true;
                if !tab.typeahead.is_empty() {
                    tab.reload();
                }
            }
        }
        {
            use crate::panes::{DEFAULT_ZOOM, GRID_DEFAULT, MAX_ZOOM, MIN_ZOOM};
            // Keyboard steps of a quarter, the same zoom Ctrl+scroll drives (and, like it,
            // crossing into the grid past the threshold); Ctrl+0 goes back to the default size
            // of whichever view is showing.
            if zoom_in {
                pane.zoom = (pane.zoom * 1.25).clamp(MIN_ZOOM, MAX_ZOOM);
            } else if zoom_out {
                pane.zoom = (pane.zoom / 1.25).clamp(MIN_ZOOM, MAX_ZOOM);
            } else if zoom_reset {
                pane.zoom = if pane.is_grid() { GRID_DEFAULT } else { DEFAULT_ZOOM };
            }
        }
        {
            let tab = pane.tab();
            if back {
                tab.back();
            } else if fwd {
                tab.forward();
            } else if up {
                tab.up();
            } else if reload {
                view.thumbs.borrow_mut().folders_changed();
                tab.reload_all();
            } else if edit_path {
                tab.path_edit = Some(tab.path().to_string_lossy().into_owned());
            }
        }

        let (events, ctrl_held) = ui.input(|i| (i.events.clone(), i.modifiers.ctrl));
        let tree_on = pane.is_tree() && pane.map.is_none();
        let tab = pane.tab();
        for event in events {
            match event {
                // In the tree, `*` with nothing typed opens every level under the marked folder,
                // as in Windows Explorer and Dolphin; typed after other letters it is one of them.
                egui::Event::Text(s) if !ctrl_held && s == "*" && tree_on && tab.typeahead.is_empty() && !tab.search_open => {
                    tab.tree.star = true;
                }
                // Space with nothing typed shows or hides the preview; once a filter has begun,
                // it is part of the name being looked for. Ignored with Ctrl (Ctrl+Space marks).
                egui::Event::Text(s) if !ctrl_held && s == " " && tab.typeahead.is_empty() && !tab.search_open => {
                    view.actions.borrow_mut().push(Action::TogglePreview);
                }
                egui::Event::Text(s) if !ctrl_held => {
                    if s.chars().all(|c| !c.is_control()) {
                        tab.typeahead.push_str(&s);
                    }
                }
                egui::Event::Key { key: egui::Key::Escape, pressed: true, .. } => {
                    tab.typeahead.clear();
                    tab.search_open = false;
                    tab.kind = None;
                    tab.contents = false;
                    if tab.recursive {
                        tab.recursive = false;
                        tab.reload();
                    }
                }
                // Backspace does double duty: erase from the filter while there is one, and
                // go back a step when there is not, as in Dolphin and Windows Explorer (the
                // parent folder is Left in the list, and Alt+Up). Two arms with a pure guard, so
                // the side effect is never hidden inside a match condition.
                egui::Event::Key { key: egui::Key::Backspace, pressed: true, .. }
                    if tab.typeahead.is_empty() =>
                {
                    tab.back();
                }
                egui::Event::Key { key: egui::Key::Backspace, pressed: true, .. } => {
                    tab.typeahead.pop();
                }
                _ => {}
            }
        }
    }

    // Typing re-runs the walk. The listing worker is cancelled by a failed send when the
    // receiver is dropped, so an abandoned keystroke's search stops instead of running on.
    if pane.tab_ref().recursive && pane.tab_ref().typeahead != typeahead_before {
        pane.tab().reload();
    }

    if !pane.tab_ref().typeahead.is_empty() || pane.tab_ref().search_open || pane.tab_ref().kind.is_some() {
        let mut toggled: Option<bool> = None;
        let mut contents_picked: Option<bool> = None;
        let mut kind_picked: Option<Option<crate::filter::Kind>> = None;
        ui.horizontal_wrapped(|ui| {
            let what = match (pane.tab_ref().recursive, pane.tab_ref().contents) {
                (true, true) => "Search in files:",
                (true, false) => "Search:",
                _ => "Filter:",
            };
            ui.label(egui::RichText::new(what).color(theme.text.gamma_multiply(0.6)));
            if pane.tab_ref().typeahead.is_empty() {
                ui.label(egui::RichText::new("type to narrow, Esc to close").color(theme.text.gamma_multiply(0.4)));
            } else {
                // An empty label in horizontal_wrapped resets the cursor to x = 0 without advancing y.
                ui.label(egui::RichText::new(&pane.tab_ref().typeahead).strong());
            }
            let mut recursive = pane.tab_ref().recursive;
            if ui
                .checkbox(&mut recursive, "Search subfolders")
                .on_hover_text("Results show their path relative to this folder")
                .changed()
            {
                toggled = Some(recursive);
            }
            // What the search looks at: the names, or the text inside the files.
            if recursive {
                let contents = pane.tab_ref().contents;
                if crate::browser::selectable(ui, !contents, "Names").on_hover_text("Files and folders whose name holds it").clicked() && contents {
                    contents_picked = Some(false);
                }
                if crate::browser::selectable(ui, contents, "Contents").on_hover_text("Text files that hold it, with the line it is on").clicked() && !contents {
                    contents_picked = Some(true);
                }
            }
            if view.chooser.is_none() && can_save_search(pane.tab_ref()) && ui.small_button("Save search").on_hover_text("Keep it in the sidebar, to run again with a click").clicked() {
                view.actions.borrow_mut().push(Action::SaveSearch);
            }
            ui.separator();
            // Narrowed to one kind of file; the one picked again lets everything through.
            let now = pane.tab_ref().kind;
            if crate::browser::selectable(ui, now.is_none(), "All").clicked() {
                kind_picked = Some(None);
            }
            for k in crate::filter::Kind::ALL {
                if crate::browser::selectable(ui, now == Some(k), k.title()).clicked() {
                    kind_picked = Some(if now == Some(k) { None } else { Some(k) });
                }
            }
            // HDR is known file by file as the headers are read; say how many are still to come,
            // so a short list is not taken for the whole answer.
            if now == Some(crate::filter::Kind::Hdr) {
                let shown = |e: &&crate::model::Entry| pane.show_hidden || !e.hidden;
                let pending = pane.tab_ref().entries().filter(shown).filter(|e| crate::columns::hdr_state(e, false).is_none()).count();
                if pending > 0 {
                    ui.label(egui::RichText::new(format!("reading {pending} more…")).color(theme.text.gamma_multiply(0.4)));
                }
            }
        });
        if let Some(k) = kind_picked {
            pane.tab().kind = k;
        }
        if let Some(contents) = contents_picked {
            let tab = pane.tab();
            tab.contents = contents;
            tab.reload();
        }
        if let Some(recursive) = toggled {
            let tab = pane.tab();
            tab.recursive = recursive;
            // Switching modes changes what the listing IS, so it has to be refetched either
            // way: on, to walk the tree; off, to get the plain folder back.
            tab.reload();
        }
        ui.add_space(4.0);
    }

    // Acting as administrator: a red band that says so, with the way out, and a red frame round
    // the pane, so it is not forgotten.
    let admin = pane.tab_ref().admin;
    if admin {
        let red = theme.error;
        egui::Frame::new()
            .fill(red.gamma_multiply(0.16))
            .stroke(egui::Stroke::new(1.0, red))
            .corner_radius(4.0)
            .inner_margin(egui::Margin::symmetric(8, 4))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    let what = if crate::admin::starting() { "Waiting for the administrator password" } else { "Acting as administrator: everything in this tab is done as root" };
                    ui.label(egui::RichText::new(what).color(red).strong());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button("Leave").on_hover_text("Back to an ordinary tab").clicked() {
                            let tab = pane.tab();
                            tab.admin = false;
                            tab.reload();
                        }
                    });
                });
            });
        ui.add_space(4.0);
    }
    let pane_rect = ui.max_rect();

    let list_rect = ui.available_rect_before_wrap();

    let mut list_ui = ui.new_child(egui::UiBuilder::new().max_rect(list_rect).layout(egui::Layout::top_down(egui::Align::Min)));
    let focus = show_list(&mut list_ui, pane, idx, is_active, icons, view);
    if focus {
        action = Some(PaneAction::Focus(idx));
    }
    if admin {
        ui.painter().rect_stroke(pane_rect.shrink(1.0), 4.0, egui::Stroke::new(2.0, theme.error), egui::StrokeKind::Inside);
    }

    action
}

/// Whether the tab shows a search that can be kept: subfolders searched for something, in a
/// folder that is there to come back to.
pub fn can_save_search(tab: &crate::panes::Tab) -> bool {
    tab.recursive && !tab.typeahead.trim().is_empty() && !tab.admin && tab.path().is_dir()
}

/// The titles' right-click menu: a tick for each column that can be shown. What is ticked is
/// kept (`colstate::set_shown`) until the `columns` setting is changed.
/// "Show in groups" in a menu: `(on, can)` as the pane has it.
fn groups_toggle(ui: &mut egui::Ui, (on, can): (bool, bool), view: &View) {
    let mut checked = on;
    let r = ui
        .add_enabled(can, egui::Checkbox::new(&mut checked, "Show in groups"))
        .on_hover_text("In sections by the column the list is sorted by")
        .on_disabled_hover_text("Not in the tree");
    if r.changed() {
        view.actions.borrow_mut().push(Action::ToggleGroups);
        ui.close();
    }
}

fn column_menu(ui: &mut egui::Ui, settings: &crate::settings::Settings) {
    let setting = &settings.columns;
    let mut shown = crate::colstate::shown(setting);
    let mut changed = false;
    for c in crate::columns::Column::OPTIONAL {
        let mut on = shown.contains(&c);
        if ui.checkbox(&mut on, c.title()).changed() {
            if on {
                shown.push(c);
            } else {
                shown.retain(|x| *x != c);
            }
            changed = true;
        }
    }
    if changed {
        crate::colstate::set_shown(setting, Some(&shown));
        crate::columns::update_fill(settings.folder_sizes, setting);
    }
    if crate::colstate::ticked(setting) {
        ui.separator();
        if ui.button("As in the settings").on_hover_text("The columns set in explorer.local.jsonc").clicked() {
            crate::colstate::set_shown(setting, None);
            crate::columns::update_fill(settings.folder_sizes, setting);
            ui.close();
        }
    }
}

/// One source of truth for column x-positions, used by header and rows alike so they can
/// never drift apart. Name first, then every other column in the order they are arranged
/// (`columns::for_folder`), each where it starts and how wide; they flow left to right, so a
/// column dragged wider moves the ones after it along. When they are wider than the pane the
/// list scrolls sideways.
struct Cols {
    name_left: f32,
    name_w: f32,
    cells: Vec<(crate::columns::Column, f32, f32)>,
}

impl Cols {
    /// Starting at `left` (the row's or the titles' left edge).
    fn layout(left: f32, name_w: f32, widths: &[(crate::columns::Column, f32)]) -> Self {
        let name_left = left + 4.0;
        let mut x = name_left + name_w;
        let cells = widths
            .iter()
            .map(|&(c, w)| {
                let at = x;
                x += w;
                (c, at, w)
            })
            .collect();
        Cols { name_left, name_w, cells }
    }

    fn name_end(&self) -> f32 {
        self.name_left + self.name_w
    }

    /// Name moved `dx` to the right and the rest where they were: the list scrolled sideways by
    /// `dx` with Name staying put (`freezeName`).
    fn frozen(mut self, dx: f32) -> Self {
        self.name_left += dx;
        self
    }

    fn end(&self) -> f32 {
        self.cells.last().map_or(self.name_end(), |&(_, left, w)| left + w)
    }
}

const MIN_NAME_W: f32 = 60.0;
/// The widest a column can be dragged.
const MAX_COL_W: f32 = 2000.0;
/// With automatic widths, how wide long text may make a column, in letters of the font in use
/// (`letter_width`), so it means the same at any font size and screen scale. Name: at most
/// this many letters and at most this share of the pane, so in a narrow pane (two side by side
/// on a 1080p screen) the other columns stay in view; never fewer than its least. The others:
/// at most this many letters. Name is wider only when the pane has room to spare (`nameFills`).
const AUTO_NAME_LETTERS: f32 = 60.0;
const AUTO_NAME_SHARE: f32 = 0.6;
const AUTO_NAME_LEAST_LETTERS: f32 = 20.0;
const AUTO_COL_LETTERS: f32 = 30.0;

/// How wide a letter is on average in the list's font: the alphabet's width over its length.
fn letter_width(ui: &egui::Ui) -> f32 {
    let font = egui::TextStyle::Body.resolve(ui.style());
    let alphabet = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ";
    ui.ctx().fonts_mut(|f| f.layout_no_wrap(alphabet.into(), font, egui::Color32::WHITE)).size().x / alphabet.len() as f32
}
/// How much of a cut file is drawn until it is pasted.
const CUT_ALPHA: f32 = 0.4;

/// How wide a column's title is, with room for the sort mark: the least it can be.
fn title_width(ui: &egui::Ui, c: crate::columns::Column) -> f32 {
    let font = egui::TextStyle::Body.resolve(ui.style());
    ui.ctx().fonts_mut(|f| f.layout_no_wrap(c.title().into(), font, egui::Color32::WHITE)).size().x + 24.0
}

/// What a column wants with nothing measured in a folder: its usual widest text (`sample`).
fn sample_width(ui: &egui::Ui, c: crate::columns::Column, date_format: &str) -> f32 {
    let font = egui::TextStyle::Body.resolve(ui.style());
    let content = c.sample(date_format).map_or(c.fixed_width(), |t| ui.ctx().fonts_mut(|f| f.layout_no_wrap(t, font, egui::Color32::WHITE)).size().x + 14.0);
    content.max(title_width(ui, c))
}

/// What the columns need for what a folder shows: the widest of each one's texts, measured,
/// with the margins the rows draw them with. Kept per tab (`Fitted`).
#[derive(Clone)]
struct Fitted {
    path: PathBuf,
    generation: u64,
    /// How many entries there were, and whether all had arrived: a folder still being read is
    /// measured again as more of it comes in.
    entries: usize,
    complete: bool,
    columns: Vec<crate::columns::Column>,
    icon: u32,
    /// The tree's step (`tree_step`), when it is the tree that is measured.
    tree: Option<u32>,
    probes: u64,
    at: std::time::Instant,
    name: f32,
    cells: Vec<(crate::columns::Column, f32)>,
}

/// The fitted widths for `tab` (`Fitted`), measured again when the folder, its listing, the
/// columns or the icon size changed, or when more was read in the background (at most a few
/// times a second). In the same folder they only grow, so a column does not jump narrower
/// under the pointer as things arrive or a filter is typed.
#[allow(clippy::too_many_arguments)]
fn fitted(ui: &egui::Ui, key: egui::Id, tab: &crate::panes::Tab, columns: &[crate::columns::Column], icon_sz: f32, tree_step: Option<f32>, show_hidden: bool, settings: &Settings) -> Fitted {
    let probes = crate::probe::revision();
    let old = ui.ctx().data(|d| d.get_temp::<Fitted>(key));
    let complete = tab.listing.state == ListingState::Ready && !tab.listing.stale;
    let fresh = |f: &Fitted| {
        f.path == tab.listing.path
            && f.generation == tab.generation
            && f.entries == tab.entry_count()
            && f.complete == complete
            && f.columns == columns
            && f.icon == icon_sz.to_bits()
            && f.tree == tree_step.map(f32::to_bits)
            && (f.probes == probes || f.at.elapsed() < std::time::Duration::from_millis(300))
    };
    if let Some(f) = old.as_ref().filter(|f| fresh(f)) {
        return f.clone();
    }
    let font = egui::TextStyle::Body.resolve(ui.style());
    let widest = |texts: &mut dyn Iterator<Item = String>| -> f32 {
        texts.map(|t| ui.ctx().fonts_mut(|f| f.layout_no_wrap(t, font.clone(), egui::Color32::WHITE)).size().x).fold(0.0, f32::max)
    };
    // In the tree the rows of the open folders too, each name as far in as its level, with its
    // own name only.
    let shown = || tab.entries().filter(|e| show_hidden || !e.hidden).take(3000);
    let name = match tree_step {
        Some(step) => {
            let font = &font;
            let indented = shown().map(|e| {
                let own = crate::tree::own_name(&e.name, true).to_string();
                let text = ui.ctx().fonts_mut(|f| f.layout_no_wrap(own, font.clone(), egui::Color32::WHITE)).size().x;
                (e.name.matches('/').count() + 1) as f32 * step + text
            });
            icon_sz + 6.0 + indented.fold(0.0, f32::max) + 12.0
        }
        None => icon_sz + 6.0 + widest(&mut shown().map(|e| e.name.clone())) + 12.0,
    }
    .max(MIN_NAME_W);
    let cells: Vec<(crate::columns::Column, f32)> = columns
        .iter()
        .map(|&c| {
            let w = if c == crate::columns::Column::Usage {
                c.fixed_width()
            } else {
                widest(&mut shown().map(|e| crate::columns::cell_text(c, e, &settings.date_format, &tab.listing.path, tab.generation, false))) + 14.0
            };
            (c, w.max(title_width(ui, c)))
        })
        .collect();
    let mut f = Fitted {
        path: tab.listing.path.clone(),
        generation: tab.generation,
        entries: tab.entry_count(),
        complete,
        columns: columns.to_vec(),
        icon: icon_sz.to_bits(),
        tree: tree_step.map(f32::to_bits),
        probes,
        at: std::time::Instant::now(),
        name,
        cells,
    };
    // Grown only, in the same folder with the same columns, and in the list or the tree alike.
    if let Some(o) = old.filter(|o| o.path == f.path && o.columns == f.columns && o.icon == f.icon && o.tree == f.tree) {
        f.name = f.name.max(o.name);
        for (cell, prev) in f.cells.iter_mut().zip(o.cells.iter()) {
            cell.1 = cell.1.max(prev.1);
        }
    }
    ui.ctx().data_mut(|d| d.insert_temp(key, f.clone()));
    f
}

/// The widths the list is drawn with: Name, and each other column in order.
struct Widths {
    name: f32,
    cells: Vec<(crate::columns::Column, f32)>,
}

/// With automatic widths: each column as fitted to the folder (`fitted`, up to a limit) unless
/// it was dragged in this folder (`colstate`), and Name, unless dragged, taking all the room
/// left in the pane, so the others stand at its right edge. Where the pane is too narrow, Name
/// keeps what its names need, up to its limit (a longer name is cut short), and the list
/// scrolls sideways.
/// `letter` is a letter's width (`letter_width`), what the limits are counted in.
fn auto_widths(fit: &Fitted, dragged: &std::collections::BTreeMap<String, f32>, pane_w: f32, name_fills: bool, letter: f32) -> Widths {
    let col_max = AUTO_COL_LETTERS * letter;
    let name_max = (AUTO_NAME_LETTERS * letter).min(AUTO_NAME_SHARE * pane_w).max(AUTO_NAME_LEAST_LETTERS * letter);
    let cells: Vec<(crate::columns::Column, f32)> =
        fit.cells.iter().map(|&(c, w)| (c, dragged.get(c.id()).copied().unwrap_or(w.min(col_max)))).collect();
    let name = match dragged.get(crate::colstate::NAME) {
        Some(&w) => w,
        None => {
            let others: f32 = cells.iter().map(|c| c.1).sum();
            let least = fit.name.min(name_max);
            // `nameFills` off: as narrow as its names, the other columns right after it.
            if name_fills { (pane_w - 12.0 - others).max(least) } else { least }
        }
    };
    Widths { name, cells }
}

/// An entry's share of everything in its folder, as a bar and a percentage.
fn usage_bar(ui: &egui::Ui, cell: egui::Rect, bytes: u64, total: u64, theme: &Theme, text_col: egui::Color32) {
    if total == 0 {
        return;
    }
    let share = bytes as f32 / total as f32;
    let font = egui::TextStyle::Body.resolve(ui.style());
    let label = if share >= 0.995 { "100%".to_string() } else if share >= 0.1 { format!("{:.0}%", share * 100.0) } else { format!("{:.1}%", share * 100.0) };
    let text_w = ui.ctx().fonts_mut(|f| f.layout_no_wrap("100%".into(), font.clone(), egui::Color32::WHITE)).size().x;
    let track = egui::Rect::from_min_max(
        egui::pos2(cell.min.x + 2.0, cell.center().y - 3.0),
        egui::pos2((cell.max.x - text_w - 12.0).max(cell.min.x + 8.0), cell.center().y + 3.0),
    );
    ui.painter().rect_filled(track, 3.0, theme.text.gamma_multiply(0.12));
    let fill = track.with_max_x(track.min.x + track.width() * share.clamp(0.0, 1.0));
    ui.painter().rect_filled(fill, 3.0, theme.accent.gamma_multiply(0.8));
    ui.painter().text(egui::pos2(cell.max.x - 6.0, cell.center().y), egui::Align2::RIGHT_CENTER, label, font, text_col.gamma_multiply(0.6));
}

/// ctrl+scroll zooms the icon size and, past the threshold, flips list <-> grid.
///
/// Read via `zoom_delta()`, NOT the scroll delta: when the zoom modifier is held, egui moves
/// the wheel into `zoom_factor_delta` and leaves `smooth_scroll_delta` at zero
/// (input_state/mod.rs:461), so reading scroll gave a constant zero and the gesture did
/// nothing. `zoom_delta()` is the blessed accessor and also picks up trackpad pinch for free.
fn handle_zoom(ui: &egui::Ui, pane: &mut Pane, rect: egui::Rect) -> bool {
    use crate::panes::{MAX_ZOOM, MIN_ZOOM};
    if !ui.rect_contains_pointer(rect) {
        return false;
    }
    let factor = ui.input(|i| i.zoom_delta());
    if (factor - 1.0).abs() < 1e-4 {
        return false;
    }
    // egui's own step is tuned for scaling a whole UI, where small increments are wanted.
    // Measured with a synthetic wheel: six notches moved the raw factor only ~1.26x total, so
    // climbing from list size to the grid threshold would have taken roughly sixty notches,
    // which reads as "nothing happens". Calibrated against the same rig: gain 6 turns six
    // notches into about 4x (16px -> ~67px), so a few notches cross into grid without
    // slamming into the 256px ceiling.
    const ZOOM_GAIN: f32 = 2.0;
    let old = pane.zoom;
    // Multiplicative, so a notch feels the same at every size.
    pane.zoom = (pane.zoom * factor.powf(ZOOM_GAIN)).clamp(MIN_ZOOM, MAX_ZOOM);
    if std::env::var_os("VANTAEXPLORER_ZOOM_DEBUG").is_some() && pane.zoom != old {
        log::info!("zoom {old:.1} -> {:.1} (grid={})", pane.zoom, pane.is_grid());
    }
    pane.zoom != old
}

fn show_list(
    ui: &mut egui::Ui,
    pane: &mut Pane,
    pane_idx: usize,
    is_active: bool,
    icons: &mut IconCache,
    view: &View,
) -> bool {
    // The tree is the list's: on when the pane is a tree and nothing else takes the list's place
    // (the disk map, a search of the subfolders, whose results are a list of their own).
    let tree = pane.is_tree() && pane.map.is_none() && pane.tab_ref().search_query().is_none();
    pane.tab().tree.set_on(tree);
    slide_list(ui, pane, pane_idx, view.settings.animations, |ui, pane| {
        if pane.map.is_some() {
            return crate::diskmap::show(ui, pane, pane_idx, view);
        }
        let zoomed = handle_zoom(ui, pane, ui.available_rect_before_wrap());
        if pane.is_grid() {
            return show_grid(ui, pane, pane_idx, is_active, icons, view) || zoomed;
        }
        show_rows_view(ui, pane, pane_idx, is_active, icons, view) || zoomed
    })
}

/// How long a folder takes to slide in. Short and fast to start, slowing into place: the
/// motion is there to show which way you went, not to be watched.
const SLIDE: std::time::Duration = std::time::Duration::from_millis(170);
/// How long a jump elsewhere takes to fade over.
const JUMP: std::time::Duration = std::time::Duration::from_millis(140);

/// How the list changes when its folder does.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Motion {
    /// Along the path: 1 the new folder comes in from the right (into a folder), -1 from the
    /// left (out to a parent).
    Slide(f32),
    /// Somewhere else altogether: the old list fades out shrinking a little, the new one fades
    /// in from a little larger. Neither sideways, which means along the path, nor up or down,
    /// which looks like scrolling.
    Jump,
}

/// A pane's list as it was last drawn, and the motion under way.
#[derive(Clone, Default)]
struct Slide {
    /// The tab and folder drawn last frame.
    at: Option<(usize, PathBuf)>,
    /// What the list painted last frame, to move out when the folder changes.
    last: std::sync::Arc<Vec<egui::epaint::ClippedShape>>,
    /// The old list when the motion began, when it began, and which motion.
    running: Option<(std::sync::Arc<Vec<egui::epaint::ClippedShape>>, std::time::Instant, Motion)>,
}

/// One step down the path slides in from the right, one step up it from the left, and
/// anything else, several steps along it too, is a jump. Back and Forward follow from that:
/// back out of a folder you went into slides left again, back from a jump jumps.
fn motion(from: &std::path::Path, to: &std::path::Path) -> Motion {
    if to.parent() == Some(from) {
        Motion::Slide(1.0)
    } else if from.parent() == Some(to) {
        Motion::Slide(-1.0)
    } else {
        Motion::Jump
    }
}

/// Fades a shape to `a` of its opacity.
fn fade(shape: &mut egui::Shape, a: f32) {
    use egui::epaint::ColorMode;
    match shape {
        egui::Shape::Vec(v) => v.iter_mut().for_each(|s| fade(s, a)),
        egui::Shape::Circle(c) => {
            c.fill = c.fill.gamma_multiply(a);
            c.stroke.color = c.stroke.color.gamma_multiply(a);
        }
        egui::Shape::Ellipse(e) => {
            e.fill = e.fill.gamma_multiply(a);
            e.stroke.color = e.stroke.color.gamma_multiply(a);
        }
        egui::Shape::LineSegment { stroke, .. } => stroke.color = stroke.color.gamma_multiply(a),
        egui::Shape::Path(p) => {
            p.fill = p.fill.gamma_multiply(a);
            if let ColorMode::Solid(c) = &mut p.stroke.color {
                *c = c.gamma_multiply(a);
            }
        }
        egui::Shape::Rect(r) => {
            r.fill = r.fill.gamma_multiply(a);
            r.stroke.color = r.stroke.color.gamma_multiply(a);
        }
        egui::Shape::Text(t) => t.opacity_factor *= a,
        egui::Shape::Mesh(m) => std::sync::Arc::make_mut(m).vertices.iter_mut().for_each(|v| v.color = v.color.gamma_multiply(a)),
        _ => {}
    }
}

/// Draws a pane's list with `draw`, moving it in when the tab's folder has changed: along the
/// path the new list comes in from one side and pushes a picture of the old one out of the
/// other; a jump elsewhere fades from the one to the other (`Motion`). Only the picture moves:
/// the new list takes clicks and keys where it will stand from the first frame, so nothing
/// waits for the motion. The old picture is what the list painted the frame before, kept every
/// frame, so it is exactly what was on screen.
fn slide_list<R>(ui: &mut egui::Ui, pane: &mut Pane, pane_idx: usize, enabled: bool, draw: impl FnOnce(&mut egui::Ui, &mut Pane) -> R) -> R {
    let ctx = ui.ctx().clone();
    let id = egui::Id::new(("list-slide", pane_idx));
    let mut st: Slide = ctx.data(|d| d.get_temp(id)).unwrap_or_default();
    let here = (pane.active_tab, pane.tab_ref().path().to_path_buf());
    if let Some((t, from)) = &st.at {
        if enabled && *t == here.0 && *from != here.1 && !st.last.is_empty() {
            st.running = Some((st.last.clone(), std::time::Instant::now(), motion(from, &here.1)));
        }
    }
    st.at = Some(here);
    if !enabled {
        st.running = None;
    }

    let area = ui.available_rect_before_wrap().intersect(ui.clip_rect());
    let layer = ui.layer_id();
    let start = ctx.graphics_mut(|g| g.entry(layer).next_idx());
    let out = draw(ui, pane);
    let end = ctx.graphics_mut(|g| g.entry(layer).next_idx());
    // Kept only while it can be needed: the picture costs a copy of the frame's shapes.
    if enabled {
        st.last = std::sync::Arc::new(ctx.graphics_mut(|g| g.entry(layer).all_entries().skip(start.0).take(end.0 - start.0).cloned().collect()));
    }

    if let Some((old, t0, how)) = st.running.clone() {
        let length = if how == Motion::Jump { JUMP } else { SLIDE };
        let p = (t0.elapsed().as_secs_f32() / length.as_secs_f32()).min(1.0);
        if p >= 1.0 {
            st.running = None;
        } else {
            // Ease out: most of the way at once, then settling.
            let e = 1.0 - (1.0 - p).powi(3);
            // Where each list is drawn and how strongly: (transform, opacity) for new and old.
            let (new, was) = match how {
                Motion::Slide(way) => {
                    let new_dx = way * area.width() * (1.0 - e);
                    let at = |dx: f32| egui::emath::TSTransform::from_translation(egui::vec2(dx, 0.0));
                    ((at(new_dx), 1.0), (at(new_dx - way * area.width()), 1.0))
                }
                Motion::Jump => {
                    let c = area.center().to_vec2();
                    let scaled = |k: f32| egui::emath::TSTransform::new(c * (1.0 - k), k);
                    ((scaled(1.04 - 0.04 * e), e), (scaled(1.0 - 0.04 * e), 1.0 - e))
                }
            };
            let place = |c: &mut egui::epaint::ClippedShape, (t, a): (egui::emath::TSTransform, f32)| {
                c.shape.transform(t);
                if a < 1.0 {
                    fade(&mut c.shape, a);
                }
                c.clip_rect = t.mul_rect(c.clip_rect).intersect(area);
            };
            ctx.graphics_mut(|g| {
                let list = g.entry(layer);
                for i in start.0..end.0 {
                    list.mutate_shape(egui::layers::ShapeIdx(i), |c| place(c, new));
                }
                for c in old.iter() {
                    let mut c = c.clone();
                    place(&mut c, was);
                    list.add(c.clip_rect, c.shape);
                }
            });
            ctx.request_repaint();
        }
    }
    ctx.data_mut(|d| d.insert_temp(id, st));
    out
}

#[cfg(test)]
mod motion_tests {
    use super::{motion, Motion};
    use std::path::Path;

    #[test]
    fn one_step_along_the_path_slides_and_elsewhere_jumps() {
        assert_eq!(motion(Path::new("/home/w"), Path::new("/home/w/Documents")), Motion::Slide(1.0));
        assert_eq!(motion(Path::new("/home/w/Documents"), Path::new("/home/w")), Motion::Slide(-1.0));
        // Several steps at once are a jump, as anywhere else is.
        assert_eq!(motion(Path::new("/home/w"), Path::new("/home/w/Documents/Arkiv")), Motion::Jump);
        assert_eq!(motion(Path::new("/home/w/Documents/Arkiv"), Path::new("/home/w")), Motion::Jump);
        assert_eq!(motion(Path::new("/home/w/Documents"), Path::new("/home/w/Pictures")), Motion::Jump);
        assert_eq!(motion(Path::new("/home/w"), Path::new("/etc")), Motion::Jump);
    }
}

/// How long a marking takes to glide to its new place: quick enough that a held arrow key
/// never leaves it trailing far behind.
const GLIDE: std::time::Duration = std::time::Duration::from_millis(90);

/// How far along a glide begun at `t0` is, eased out like the folder slide; 1 once arrived.
fn glide_progress(t0: std::time::Instant) -> f32 {
    let p = (t0.elapsed().as_secs_f32() / GLIDE.as_secs_f32()).min(1.0);
    1.0 - (1.0 - p).powi(3)
}

/// The marking in a pane on its way between entries.
#[derive(Clone)]
struct Glide {
    /// The tab, folder and entry it was last on, and that entry's place (column, row).
    on: (usize, PathBuf, String, egui::Vec2),
    /// The place it set out from, and when; `None` once it has arrived.
    moving: Option<(egui::Vec2, std::time::Instant)>,
}

impl Glide {
    /// Where its fill stands now.
    fn shown(&self) -> egui::Vec2 {
        match self.moving {
            Some((from, t0)) => from + (self.on.3 - from) * glide_progress(t0),
            None => self.on.3,
        }
    }
}

/// Where a pane's marking stands this frame, in cells (column, row) of a layout `cols` wide,
/// and the entry it is heading for: `None` when it is standing still and the entries paint it
/// themselves. Only a single marked entry glides, and only when the marking moved to another
/// entry in the same folder; a new sort, filter or width moves the entry under it, which is not
/// the marking moving.
fn glide_entry(ctx: &egui::Context, pane_idx: usize, tab_idx: usize, tab: &crate::panes::Tab, visible: &[usize], cols: usize, enabled: bool) -> Option<(egui::Vec2, usize)> {
    let id = egui::Id::new(("entry-glide", pane_idx));
    let prev: Option<Glide> = ctx.data(|d| d.get_temp(id));
    let one = (tab.selection.len() == 1).then(|| tab.selection.iter().next()).flatten();
    let vi = one.and_then(|name| visible.iter().position(|&ei| tab.entry(ei).is_some_and(|e| &e.name == name)));
    let (Some(name), Some(vi), true) = (one, vi, enabled) else {
        ctx.data_mut(|d| d.remove::<Glide>(id));
        return None;
    };
    let cols = cols.max(1);
    let place = egui::vec2((vi % cols) as f32, (vi / cols) as f32);
    let on = (tab_idx, tab.path().to_path_buf(), name.clone(), place);
    let mut g = match prev {
        // From wherever it stood last frame, so a new target halfway never jumps.
        Some(g) if g.on.0 == on.0 && g.on.1 == on.1 && g.on.2 != on.2 => Glide { moving: Some((g.shown(), std::time::Instant::now())), on },
        Some(g) if g.on == on => g,
        _ => Glide { on, moving: None },
    };
    let mut out = None;
    if let Some((_, t0)) = g.moving {
        if t0.elapsed() >= GLIDE {
            g.moving = None;
        } else {
            out = Some((g.shown(), vi));
            ctx.request_repaint();
        }
    }
    ctx.data_mut(|d| d.insert_temp(id, g));
    out
}

/// Whether there is motion this frame (`Settings::animations`), for the parts drawn far from
/// the settings: put there by `app_ui` every frame.
pub const ANIMATIONS: &str = "vx-animations";

/// Whether there is motion (`ANIMATIONS`).
pub fn animations(ctx: &egui::Context) -> bool {
    ctx.data(|d| d.get_temp::<bool>(egui::Id::new(ANIMATIONS))).unwrap_or(true)
}

/// What `glide_rect` keeps: the target, where it set out from and when, and the pass it was
/// last drawn in.
type GlideState = (egui::Rect, Option<(egui::Rect, std::time::Instant)>, u64);

/// A marking that is not tied to a list's cells (the sidebar's, the palette's, a question's
/// buttons), gliding to `to`. `to` is relative to what it scrolls with, so scrolling never
/// sets it moving. Returns where to draw it this frame. One not drawn the pass before (a
/// dialog or palette just opened) appears in place.
pub(crate) fn glide_rect(ctx: &egui::Context, id: egui::Id, to: egui::Rect, enabled: bool) -> egui::Rect {
    let pass = ctx.cumulative_pass_nr();
    let shown = |g: &GlideState| match g.1 {
        Some((from, t0)) => from.lerp_towards(&g.0, glide_progress(t0)),
        None => g.0,
    };
    let mut g: GlideState = match ctx.data(|d| d.get_temp::<GlideState>(id)) {
        Some(g) if enabled && g.2 + 1 >= pass && g.0 != to => (to, Some((shown(&g), std::time::Instant::now())), pass),
        Some(g) if enabled && g.2 + 1 >= pass => (g.0, g.1, pass),
        _ => (to, None, pass),
    };
    if g.1.is_some_and(|(_, t0)| t0.elapsed() >= GLIDE) {
        g.1 = None;
    }
    let at = shown(&g);
    if g.1.is_some() {
        ctx.request_repaint();
    }
    ctx.data_mut(|d| d.insert_temp(id, g));
    at
}

/// How long the sidebar (F9) and the preview take to slide out or back in.
const DRAWER: std::time::Duration = std::time::Duration::from_millis(180);

/// What `drawer` keeps: whether it is headed open, where it set out from, and when.
type DrawerState = (bool, f32, std::time::Instant);

/// How far out a panel that slides in from the window's edge is: 1 all the way out, 0 put away.
/// Eased out like the folder slide; turned round halfway, it heads back from where it is. The
/// first time it is asked, and with `enabled` off, it is simply where `open` says.
pub(crate) fn drawer(ctx: &egui::Context, id: egui::Id, open: bool, enabled: bool) -> f32 {
    let target = if open { 1.0 } else { 0.0 };
    let now = std::time::Instant::now();
    let at = |(to, from, t0): DrawerState| {
        let p = (t0.elapsed().as_secs_f32() / DRAWER.as_secs_f32()).min(1.0);
        let end = if to { 1.0 } else { 0.0 };
        (from + (end - from) * (1.0 - (1.0 - p).powi(3)), p >= 1.0)
    };
    let st = match ctx.data(|d| d.get_temp::<DrawerState>(id)) {
        Some(_) if !enabled => (open, target, now - DRAWER),
        Some(st) if st.0 != open => (open, at(st).0, now),
        Some(st) => st,
        None => (open, target, now - DRAWER),
    };
    ctx.data_mut(|d| d.insert_temp(id, st));
    let (v, done) = at(st);
    if !done {
        ctx.request_repaint();
    }
    v
}

/// How long a menu, the palette or a question takes to grow to its size as it opens.
const POPUP_GROW: f32 = 0.16;
/// How big it starts, against its size.
const POPUP_FROM: f32 = 0.92;

/// How long a menu takes to fade out once it closes.
const POPUP_FADE: f32 = 0.11;

/// What a popup layer drew last: kept each frame, so that it can be drawn fading once it is gone.
#[derive(Clone)]
struct PopupPicture {
    layer: egui::LayerId,
    shapes: Vec<egui::epaint::ClippedShape>,
}

/// Popups gone, fading out: what they drew, and since when.
#[derive(Clone, Default)]
struct PopupFades {
    open: Vec<PopupPicture>,
    fading: Vec<(PopupPicture, f64)>,
}

/// Menus, the palette and the questions grow in from where they open (the corner a menu hangs
/// from, the palette's middle), as egui fades them in, and fade out as they close. With the
/// animations off neither: egui's own fades go too. Called once a frame after everything has
/// been shown.
pub fn grow_popups(ctx: &egui::Context, enabled: bool) {
    fade_popups(ctx, enabled);
    let want_time = if enabled { egui::Style::default().animation_time } else { 0.0 };
    if ctx.global_style().animation_time != want_time {
        ctx.all_styles_mut(|s| s.animation_time = want_time);
    }
    let now = ctx.input(|i| i.time);
    let mut moving = false;
    let layers: Vec<egui::LayerId> = ctx.memory(|m| {
        m.areas().visible_layer_ids().into_iter().filter(|l| l.order == egui::Order::Foreground).collect()
    });
    for (layer, st) in layers.into_iter().filter_map(|l| Some((l, egui::AreaState::load(ctx, l.id)?))) {
        let (Some(since), Some(pivot)) = (st.last_became_visible_at, st.pivot_pos) else { continue };
        let p = if enabled { ((now - since) as f32 / POPUP_GROW).clamp(0.0, 1.0) } else { 1.0 };
        let scale = POPUP_FROM + (1.0 - POPUP_FROM) * (1.0 - (1.0 - p).powi(3));
        // The point it grows from: where it is anchored (the pivot is that point of its rect).
        let origin = pivot;
        let t = if p >= 1.0 {
            egui::emath::TSTransform::IDENTITY
        } else {
            moving = true;
            egui::emath::TSTransform::new(origin.to_vec2() * (1.0 - scale), scale)
        };
        let now_t = ctx.layer_transform_to_global(layer).unwrap_or(egui::emath::TSTransform::IDENTITY);
        if now_t != t {
            ctx.set_transform_layer(layer, t);
        }
    }
    if moving {
        ctx.request_repaint();
    }
}

/// The popups that closed since the last frame, drawn as they last were, fading out. They are
/// pictures only: nothing in them can be clicked.
fn fade_popups(ctx: &egui::Context, enabled: bool) {
    let id = egui::Id::new("vx-popup-fades");
    let mut st: PopupFades = ctx.data(|d| d.get_temp(id)).unwrap_or_default();
    let now = ctx.input(|i| i.time);
    if !enabled {
        if !st.open.is_empty() || !st.fading.is_empty() {
            ctx.data_mut(|d| d.remove::<PopupFades>(id));
        }
        return;
    }
    let layers: Vec<egui::LayerId> = ctx.memory(|m| {
        m.areas().visible_layer_ids().into_iter().filter(|l| l.order == egui::Order::Foreground).collect()
    });
    let open: Vec<PopupPicture> = ctx.graphics(|g| {
        layers
            .iter()
            .filter_map(|&layer| {
                let list = g.get(layer).filter(|l| !l.is_empty())?;
                Some(PopupPicture { layer, shapes: list.all_entries().cloned().collect() })
            })
            .collect()
    });
    for was in std::mem::take(&mut st.open) {
        if !open.iter().any(|o| o.layer == was.layer) {
            st.fading.push((was, now));
        }
    }
    st.fading.retain(|(_, since)| ((now - since) as f32) < POPUP_FADE);
    for (pic, since) in &st.fading {
        let p = ((now - since) as f32 / POPUP_FADE).clamp(0.0, 1.0);
        let mut painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::new(("vx-popup-fade", pic.layer.id))));
        painter.set_opacity(1.0 - p * p);
        for c in &pic.shapes {
            painter.with_clip_rect(c.clip_rect).add(c.shape.clone());
        }
    }
    if !st.fading.is_empty() {
        ctx.request_repaint();
    }
    st.open = open;
    ctx.data_mut(|d| d.insert_temp(id, st));
}

/// How long the list takes to scroll a page or more (Page Down, Home, End).
const PAGE_GLIDE: std::time::Duration = std::time::Duration::from_millis(180);

/// What `smooth_scroll` keeps for a list: where it set out from, where it is going, and when.
type PageGlide = (f32, f32, std::time::Instant);

/// The keys moved the list's scroll to `target`: a jump of half a page or more (Page Down, Home,
/// End, a letter far away) glides there instead of jumping. Shorter moves, an arrow key's, stay
/// as they are, so a held arrow keeps up. `salt` is the scroll area's.
fn start_smooth_scroll(ui: &egui::Ui, salt: (&'static str, usize, usize), target: f32, viewport_h: f32, enabled: bool) {
    // The id egui gives the scroll area with this salt (`ScrollArea::id_salt`).
    let area_id = ui.make_persistent_id(egui::IdSalt::new(salt));
    let key = egui::Id::new(("page-glide", area_id));
    let current = egui::containers::scroll_area::State::load(ui.ctx(), area_id).map_or(target, |s| s.offset.y);
    // A glide under way counts from where it is now.
    let from = smooth_scroll(ui, salt).unwrap_or(current);
    if enabled && (target - from).abs() >= viewport_h * 0.5 {
        ui.ctx().data_mut(|d| d.insert_temp(key, (from, target, std::time::Instant::now())));
    } else {
        ui.ctx().data_mut(|d| d.remove::<PageGlide>(key));
    }
}

/// Where a list gliding a page (`start_smooth_scroll`) is this frame; None when it is not.
fn smooth_scroll(ui: &egui::Ui, salt: (&'static str, usize, usize)) -> Option<f32> {
    let key = egui::Id::new(("page-glide", ui.make_persistent_id(egui::IdSalt::new(salt))));
    let (from, to, t0) = ui.ctx().data(|d| d.get_temp::<PageGlide>(key))?;
    let p = (t0.elapsed().as_secs_f32() / PAGE_GLIDE.as_secs_f32()).min(1.0);
    if p >= 1.0 {
        ui.ctx().data_mut(|d| d.remove::<PageGlide>(key));
        return Some(to);
    }
    ui.ctx().request_repaint();
    Some(from + (to - from) * (1.0 - (1.0 - p).powi(3)))
}

/// How long the entries take to move to their new places when a folder changes, and the ones
/// gone to fade where they stood.
const CHANGE_MOVE: std::time::Duration = std::time::Duration::from_millis(220);
/// How long a new entry stays lit.
const CHANGE_FLASH: std::time::Duration = std::time::Duration::from_millis(900);

/// A folder's change shown in its list or grid (`Tab::change`): new entries light up, gone ones
/// fade where they stood, and the rest move from where they were to where they are. The list
/// is laid out where everything is now; each entry's shapes are then moved back toward where
/// it was, which keeps the virtualized list's arithmetic as it is.
///
/// The tree's folders opening and closing (`Fold`) are shown the same way: the rows are laid
/// out as they are once the folder is open, and moved back up toward where they stood while it
/// was closed, the folder's own rows coming out from under its row as they fade in.
struct ListMotion {
    /// How much of the way back an entry still is, 1 at the start, eased.
    left: f32,
    /// How lit a new entry is, 0 to 1.
    lit: f32,
    /// Where each entry stood in the visible order before.
    old_at: std::collections::HashMap<String, usize>,
    added: std::collections::HashSet<String>,
    /// What went, and where it stood.
    gone: Vec<(usize, crate::model::Entry)>,
    stride: egui::Vec2,
    cols: usize,
    /// The tree's folders opening or closing, in the visible order.
    folds: Vec<Fold>,
    /// Each entry drawn: where its shapes begin, its place in the visible order, its rect, how
    /// far it is to be moved, whether it is new, and how far it is faded in and from where down
    /// it shows (a row coming out from under its folder's).
    marks: Vec<(egui::layers::ShapeIdx, usize, egui::Rect, egui::Vec2, bool, f32, f32)>,
}

/// A folder of the tree opening or closing: where its row is in the visible order, how many
/// rows under it are its own (every level), how far open it is (0 to 1), and how many rows of
/// it move at most: a folder longer than the view moves only a view's worth, so its rows do not
/// race past.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Fold {
    at: usize,
    rows: usize,
    shown: f32,
    most: usize,
}

impl Fold {
    /// How many rows up from their places the rows under it and after it are.
    fn lift(&self) -> f32 {
        self.rows.min(self.most) as f32 * (1.0 - self.shown)
    }

    /// Whether the row at `vi` is one of its own.
    fn holds(&self, vi: usize) -> bool {
        vi > self.at && vi <= self.at + self.rows
    }
}

/// The folds of the tree around row `vi`: how many rows up it is drawn, how far it is faded in,
/// and from which row (in the visible order, fractional while that row moves) down it shows,
/// the row of the folder it comes out from under.
fn folded(folds: &[Fold], vi: usize) -> (f32, f32, Option<f32>) {
    let lift = |v: usize| folds.iter().filter(|f| v > f.at).map(Fold::lift).sum::<f32>();
    let (mut alpha, mut below) = (1.0, None::<f32>);
    for f in folds.iter().filter(|f| f.holds(vi)) {
        alpha *= f.shown;
        let edge = (f.at + 1) as f32 - lift(f.at);
        below = Some(below.map_or(edge, |b| b.max(edge)));
    }
    (lift(vi), alpha, below)
}

impl ListMotion {
    /// The change to show in `tab` now, and the folds of the tree, if any. Drops the change
    /// from the tab once it is over.
    fn new(ctx: &egui::Context, tab: &mut crate::panes::Tab, visible: impl Fn(&crate::model::Entry) -> bool, stride: egui::Vec2, cols: usize, enabled: bool, folds: Vec<Fold>) -> Option<Self> {
        let mut m = ListMotion {
            left: 0.0,
            lit: 0.0,
            old_at: Default::default(),
            added: Default::default(),
            gone: Vec::new(),
            stride,
            cols: cols.max(1),
            folds,
            marks: Vec::new(),
        };
        let changed = match tab.change.as_ref() {
            Some(ch) if enabled && ch.at.elapsed() < CHANGE_MOVE.max(CHANGE_FLASH) => {
                let age = ch.at.elapsed();
                ctx.request_repaint();
                let p = (age.as_secs_f32() / CHANGE_MOVE.as_secs_f32()).min(1.0);
                m.left = (1.0 - p).powi(3);
                let f = (age.as_secs_f32() / CHANGE_FLASH.as_secs_f32()).min(1.0);
                m.lit = (1.0 - f).powi(2);
                let has: std::collections::HashSet<&str> = tab.entries().map(|e| e.name.as_str()).collect();
                for (i, e) in ch.old.iter().filter(|e| visible(e)).enumerate() {
                    if has.contains(e.name.as_str()) {
                        m.old_at.insert(e.name.clone(), i);
                    } else if m.left > 0.0 {
                        m.gone.push((i, e.clone()));
                    }
                }
                m.added = ch.added.clone();
                true
            }
            Some(_) => {
                tab.change = None;
                false
            }
            None => false,
        };
        (changed || !m.folds.is_empty()).then_some(m)
    }

    /// Where place `i` in the visible order stands, from the first's.
    fn at(&self, i: usize) -> egui::Vec2 {
        egui::vec2((i % self.cols) as f32 * self.stride.x, (i / self.cols) as f32 * self.stride.y)
    }

    /// How many rows past the last one in view are to be drawn too: the folds move rows up
    /// into view from below it.
    fn extra_rows(&self) -> usize {
        self.folds.iter().map(Fold::lift).sum::<f32>().ceil() as usize
    }

    /// Called before an entry is drawn, at place `vi` in `rect`.
    fn mark(&mut self, ui: &egui::Ui, vi: usize, name: &str, rect: egui::Rect) {
        let idx = ui.painter().add(egui::Shape::Noop);
        let new = self.added.contains(name);
        let mut by = match self.old_at.get(name) {
            Some(&old) if old != vi => (self.at(old) - self.at(vi)) * self.left,
            _ => egui::Vec2::ZERO,
        };
        let (lift, alpha, below) = folded(&self.folds, vi);
        by.y -= lift * self.stride.y;
        // The row it comes out from under, as a y on screen: the first row's place is known
        // from this one's.
        let top = below.map_or(f32::NEG_INFINITY, |b| rect.min.y + (b - vi as f32) * self.stride.y - (self.stride.y - rect.height()));
        self.marks.push((idx, vi, rect, by, new, alpha, top));
    }

    /// Called once every entry is drawn: lights the new ones, moves each entry's shapes, and
    /// draws what went with `ghost` (the entry, where it stood, how visible).
    fn finish(&self, ui: &egui::Ui, light: egui::Color32, mut ghost: impl FnMut(&egui::Ui, &crate::model::Entry, egui::Rect, f32)) {
        let end = ui.painter().add(egui::Shape::Noop);
        let clip = ui.clip_rect();
        let layer = ui.layer_id();
        for (k, &(start, _, rect, by, new, alpha, top)) in self.marks.iter().enumerate() {
            if new && self.lit > 0.0 {
                ui.painter().set(start, egui::Shape::rect_filled(rect, 3.0, light.gamma_multiply(0.45 * self.lit)));
            }
            if by != egui::Vec2::ZERO || alpha < 1.0 || top.is_finite() {
                let stop = self.marks.get(k + 1).map_or(end, |m| m.0);
                let t = egui::emath::TSTransform::from_translation(by);
                let mut keep = clip;
                keep.min.y = keep.min.y.max(top);
                ui.ctx().graphics_mut(|g| {
                    let list = g.entry(layer);
                    for i in start.0..stop.0 {
                        list.mutate_shape(egui::layers::ShapeIdx(i), |cs| {
                            cs.shape.transform(t);
                            if alpha < 1.0 {
                                fade(&mut cs.shape, alpha);
                            }
                            cs.clip_rect = t.mul_rect(cs.clip_rect).intersect(keep);
                        });
                    }
                });
            }
        }
        let Some(&(_, vi0, rect0, ..)) = self.marks.first() else { return };
        let origin = rect0.min - self.at(vi0);
        for (old, e) in &self.gone {
            let r = egui::Rect::from_min_size(origin + self.at(*old), rect0.size());
            if r.intersects(clip) {
                ghost(ui, e, r, self.left);
            }
        }
    }
}

#[cfg(test)]
mod fold_tests {
    use super::{folded, outermost, Fold};
    use std::path::PathBuf;

    #[test]
    fn a_folder_and_what_is_in_it_are_acted_on_once() {
        let p = |s: &str| PathBuf::from(s);
        let marked = vec![p("/r/Docs"), p("/r/Docs/Old/c.txt"), p("/r/a.txt"), p("/r/Docsx")];
        assert_eq!(outermost(marked), [p("/r/Docs"), p("/r/a.txt"), p("/r/Docsx")]);
    }

    #[test]
    fn rows_under_an_opening_folder_come_out_from_under_it_and_the_rest_follow() {
        // Row 2 is a folder of three rows (3, 4, 5), halfway open.
        let f = Fold { at: 2, rows: 3, shown: 0.5, most: 100 };
        assert_eq!(folded(&[f], 1), (0.0, 1.0, None), "rows before it stay");
        assert_eq!(folded(&[f], 2), (0.0, 1.0, None), "and so does its own row");
        assert_eq!(folded(&[f], 3), (1.5, 0.5, Some(3.0)), "its rows are lifted, half faded, shown below its row");
        assert_eq!(folded(&[f], 6), (1.5, 1.0, None), "the rows after it are lifted as far");
        // A long folder moves no more than a view's worth.
        let long = Fold { at: 0, rows: 500, shown: 0.0, most: 20 };
        assert_eq!(folded(&[long], 501).0, 20.0);
        // One inside another: the inner one's rows are lifted by both, faded by both, and show
        // below the lower of the two folder rows as they are drawn (the outer's, here, as the
        // inner one's is still lifted up under it).
        let outer = Fold { at: 0, rows: 4, shown: 0.5, most: 100 };
        let inner = Fold { at: 1, rows: 2, shown: 0.5, most: 100 };
        assert_eq!(folded(&[outer, inner], 2), (3.0, 0.25, Some(1.0)));
    }
}

/// How long a thumbnail takes to fade in over the icon once it is made.
const THUMB_FADE: std::time::Duration = std::time::Duration::from_millis(200);

/// How far a thumbnail that arrived at `born` has faded in, 0 to 1.
fn thumb_fade(ctx: &egui::Context, born: std::time::Instant, enabled: bool) -> f32 {
    if !enabled {
        return 1.0;
    }
    let p = (born.elapsed().as_secs_f32() / THUMB_FADE.as_secs_f32()).min(1.0);
    if p < 1.0 {
        ctx.request_repaint();
    }
    1.0 - (1.0 - p).powi(2)
}

/// How long a file's preview takes to fade in once it is decoded.
const PREVIEW_FADE: std::time::Duration = std::time::Duration::from_millis(160);

/// Whether the file shown has faded in all the way, so what was shown before it (`Held`) can
/// go: put there by `show_preview` every frame it draws.
pub const PREVIEW_SETTLED: &str = "vx-preview-settled";

/// One preview image the GPU draws beneath the UI: where, how far faded in, its primaries, and
/// whether it is HDR and to be shown as SDR instead (`Preview::show_sdr`).
#[derive(Clone, Copy)]
pub struct HdrPlace {
    pub rect: egui::Rect,
    pub opacity: f32,
    pub primaries: vanta_hdr::Primaries,
    pub hdr: bool,
    pub as_sdr: bool,
}

/// Whether the window is drawn in HDR this frame (an HDR swapchain on an HDR screen), put in the
/// context's data by main.rs: an HDR picture on an SDR screen is always tone mapped, and the
/// preview's mark says so.
pub const HDR_SCREEN: &str = "vx-hdr-screen";

/// The GPU's two preview images: the one there now, and the one before it while that fades in.
#[derive(Clone, Copy, Default)]
pub struct HdrPlaces {
    pub current: Option<HdrPlace>,
    pub prev: Option<HdrPlace>,
}

/// How far the preview of `ready` (the file shown, once it is decoded) has faded in: from 0
/// the first frame a new file is ready, to 1. `None` while nothing is ready is 1, and keeps
/// the file last faded, so the same file decoded again does not fade twice.
fn preview_fade(ctx: &egui::Context, ready: Option<&std::path::Path>, enabled: bool) -> f32 {
    let id = egui::Id::new("preview-fade");
    let v = match ready {
        Some(path) if enabled => {
            let st = match ctx.data(|d| d.get_temp::<(PathBuf, std::time::Instant)>(id)) {
                Some(st) if st.0 == path => st,
                _ => (path.to_path_buf(), std::time::Instant::now()),
            };
            let p = (st.1.elapsed().as_secs_f32() / PREVIEW_FADE.as_secs_f32()).min(1.0);
            ctx.data_mut(|d| d.insert_temp(id, st));
            if p < 1.0 {
                ctx.request_repaint();
            }
            1.0 - (1.0 - p).powi(2)
        }
        Some(path) => {
            ctx.data_mut(|d| d.insert_temp(id, (path.to_path_buf(), std::time::Instant::now() - PREVIEW_FADE)));
            1.0
        }
        None => 1.0,
    };
    ctx.data_mut(|d| d.insert_temp(egui::Id::new(PREVIEW_SETTLED), ready.is_some() && v >= 1.0));
    v
}

/// Forgets a `glide_rect` marking, so it appears where it next is instead of gliding there.
pub(crate) fn glide_forget(ctx: &egui::Context, id: egui::Id) {
    ctx.data_mut(|d| d.remove::<GlideState>(id));
}

/// A row or column of choices whose marking glides between them (`glide_rect`). Begun before
/// the choices are added, it holds a place under them for the marking; the choices are framed
/// buttons with no fill of their own, their usual one painted in that place too, as the marking
/// must lie over it and under their text.
pub(crate) struct Glider {
    slot: egui::layers::ShapeIdx,
    origin: egui::Vec2,
    under: Vec<egui::Shape>,
    chosen: Option<egui::Rect>,
}

impl Glider {
    pub(crate) fn begin(ui: &egui::Ui) -> Self {
        Glider { slot: ui.painter().add(egui::Shape::Noop), origin: ui.min_rect().min.to_vec2(), under: Vec::new(), chosen: None }
    }

    /// A button added with `.fill(TRANSPARENT)`: its usual fill, hovered or not, goes under it.
    pub(crate) fn button(&mut self, ui: &egui::Ui, r: &egui::Response) {
        let v = ui.style().interact(r);
        self.under.push(egui::Shape::rect_filled(r.rect, v.corner_radius, v.weak_bg_fill));
    }

    /// Where the marking belongs.
    pub(crate) fn chosen(&mut self, rect: egui::Rect) {
        self.chosen = Some(rect);
    }

    /// Paints the marking where it has got to: `fill` under the choices, `ring` (if any) over
    /// them. `snap` puts it in place at once, for a marking moved by the mouse or by new
    /// contents rather than by the keys. Returns where it was drawn.
    pub(crate) fn finish(mut self, ui: &egui::Ui, id: egui::Id, enabled: bool, snap: bool, radius: f32, fill: egui::Color32) -> Option<egui::Rect> {
        if snap {
            glide_forget(ui.ctx(), id);
        }
        let at = match self.chosen {
            Some(r) => Some(glide_rect(ui.ctx(), id, r.translate(-self.origin), enabled).translate(self.origin)),
            None => {
                glide_forget(ui.ctx(), id);
                None
            }
        };
        if let Some(r) = at {
            self.under.push(egui::Shape::rect_filled(r, radius, fill));
        }
        ui.painter().set(self.slot, egui::Shape::Vec(self.under));
        at
    }
}

/// What an arrow or page key does to the selection.
#[derive(Clone, Copy, PartialEq)]
enum NavMode {
    /// The selection moves to the entry.
    Select,
    /// Shift: the range from the anchor grows or shrinks to it.
    Range,
    /// Ctrl+Shift: a range added on top of what is already marked.
    ExtendRange,
    /// Ctrl: only the focus frame moves.
    Focus,
}

/// Arrow-key browsing on the active pane. `columns` is 1 for the list, the cell count per row
/// for the grid. Returns the visible-index to move to, if any, and what to do there.
///
/// Gated on wants_keyboard_input so typing in the path field or a rename box never moves the
/// selection underneath the cursor.
fn keyboard_nav(
    ui: &egui::Ui,
    is_active: bool,
    visible_len: usize,
    current: Option<usize>,
    columns: usize,
    page: usize,
) -> Option<(usize, NavMode)> {
    if !is_active || visible_len == 0 || ui.ctx().text_edit_focused() {
        return None;
    }
    let (up, down, left, right, page_up, page_down, shift, ctrl) = ui.input(|i| {
        let no_alt = !i.modifiers.alt;
        (
            no_alt && i.key_pressed(egui::Key::ArrowUp),
            no_alt && i.key_pressed(egui::Key::ArrowDown),
            no_alt && i.key_pressed(egui::Key::ArrowLeft),
            no_alt && i.key_pressed(egui::Key::ArrowRight),
            !i.modifiers.ctrl && i.key_pressed(egui::Key::PageUp),
            !i.modifiers.ctrl && i.key_pressed(egui::Key::PageDown),
            i.modifiers.shift,
            i.modifiers.ctrl,
        )
    });
    // A page is what the view shows, and stops at the first or last entry rather than not
    // moving at all.
    if page_up || page_down {
        let from = current.unwrap_or(0) as isize;
        let step = (page.max(1) * columns) as isize;
        let to = if page_down { from + step } else { from - step };
        let mode = if shift && current.is_some() { NavMode::Range } else { NavMode::Select };
        return Some((to.clamp(0, visible_len as isize - 1) as usize, mode));
    }
    let step: isize = if down {
        columns as isize
    } else if up {
        -(columns as isize)
    } else if right && columns > 1 {
        1
    } else if left && columns > 1 {
        -1
    } else {
        return None;
    };
    let next = match current {
        Some(c) => {
            let n = c as isize + step;
            if n < 0 || n >= visible_len as isize {
                return None;
            }
            n as usize
        }
        // Nothing selected yet: the first press lands on the first entry.
        None => 0,
    };
    let mode = match (ctrl, shift) {
        (true, true) => NavMode::ExtendRange,
        (true, false) => NavMode::Focus,
        (false, true) if current.is_some() => NavMode::Range,
        _ => NavMode::Select,
    };
    Some((next, mode))
}

/// Where the group title the keyboard is on stands in `rows`: only while nothing is marked, so
/// a click on an entry or a marking from anywhere leaves the title.
fn group_title_at(tab: &crate::panes::Tab, rows: &[usize], groups: &[crate::groups::Group]) -> Option<usize> {
    let label = tab.group_cursor.as_ref().filter(|_| tab.selection.is_empty() && tab.focus_cursor.is_none())?;
    rows.iter().position(|&r| crate::groups::header(r).is_some_and(|g| groups.get(g).is_some_and(|g| g.label == *label)))
}

/// A group's title across the list or the grid: a triangle, the title and how many are in it,
/// and a line to the end. A click folds or unfolds it.
fn group_title(ui: &mut egui::Ui, size: egui::Vec2, g: &crate::groups::Group, focused: bool, theme: &Theme) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(size, egui::Sense::click());
    let p = ui.painter();
    // In the grid the row is a cell high: the title sits at its foot, over the group. In a list
    // scrolled sideways it stays in view, from the list's left edge.
    let line_h = ui.text_style_height(&egui::TextStyle::Body) + 6.0;
    let left = rect.left().max(ui.clip_rect().left());
    let band = egui::Rect::from_min_max(egui::pos2(left, rect.bottom() - line_h.min(rect.height())), egui::pos2(rect.right().min(ui.clip_rect().right()).max(left), rect.bottom()));
    if resp.hovered() {
        p.rect_filled(band, 2.0, theme.accent.gamma_multiply(0.12));
    }
    if focused {
        p.rect_stroke(band.shrink(0.5), 2.0, egui::Stroke::new(1.5, theme.accent), egui::StrokeKind::Inside);
    }
    let tri = egui::Rect::from_center_size(egui::pos2(band.left() + 12.0, band.center().y), egui::vec2(14.0, 14.0));
    crate::glyph::paint(p, tri, if g.folded { crate::glyph::Glyph::ChevronRight } else { crate::glyph::Glyph::ChevronDown }, theme.accent_text);
    let font = egui::TextStyle::Body.resolve(ui.style());
    let title = p.text(egui::pos2(tri.right() + 6.0, band.center().y), egui::Align2::LEFT_CENTER, &g.label, font.clone(), theme.accent_text);
    let count = p.text(egui::pos2(title.right() + 8.0, band.center().y), egui::Align2::LEFT_CENTER, g.count.to_string(), font, theme.text.gamma_multiply(0.5));
    let y = band.center().y;
    if count.right() + 12.0 < band.right() - 6.0 {
        p.line_segment([egui::pos2(count.right() + 12.0, y), egui::pos2(band.right() - 6.0, y)], egui::Stroke::new(1.0, theme.accent.gamma_multiply(0.3)));
    }
    resp.on_hover_text(if g.folded { "Click to unfold" } else { "Click to fold" })
}

/// Where the keyboard is in the visible order: the independent focus frame when active, else
/// the moving end of a Shift range for the current anchor, else the anchor.
fn keyboard_position(tab: &crate::panes::Tab, visible: &[usize]) -> Option<usize> {
    let at = if let Some(f) = &tab.focus_cursor {
        f
    } else {
        match (&tab.select_cursor, &tab.select_anchor) {
            (Some((anchor, cursor)), Some(a)) if anchor == a => cursor,
            (_, Some(a)) => a,
            _ => return None,
        }
    };
    visible.iter().position(|&i| tab.entry(i).is_some_and(|e| e.name == *at))
}

/// Selects everything from the anchor to `vi` in the visible order, the anchor staying where
/// it is, as Shift+arrow and Shift+click do.
fn select_range_to(tab: &mut crate::panes::Tab, visible: &[usize], vi: usize) {
    let Some(name) = visible.get(vi).and_then(|&ei| tab.entry(ei)).map(|e| e.name.clone()) else { return };
    let anchor_vi = tab
        .select_anchor
        .as_ref()
        .and_then(|a| visible.iter().position(|&i| tab.entry(i).is_some_and(|e| e.name == *a)))
        .unwrap_or(vi);
    let (lo, hi) = if anchor_vi <= vi { (anchor_vi, vi) } else { (vi, anchor_vi) };
    tab.selection.clear();
    for &i in &visible[lo..=hi] {
        if let Some(name) = tab.entry(i).map(|e| e.name.clone()) {
            tab.selection.insert(name);
        }
    }
    let anchor = tab.select_anchor.clone().unwrap_or_else(|| name.clone());
    tab.select_anchor = Some(anchor.clone());
    tab.select_cursor = Some((anchor, name));
    tab.focus_cursor = None;
    tab.scroll_to = Some(vi);
}

/// Adds the range from the anchor to `vi` onto the existing selection (Ctrl+Shift+arrows,
/// Ctrl+Shift+Home/End). Starting from an independent focus frame re-anchors the new range there.
fn extend_range_to(tab: &mut crate::panes::Tab, visible: &[usize], vi: usize) {
    let Some(name) = visible.get(vi).and_then(|&ei| tab.entry(ei)).map(|e| e.name.clone()) else { return };
    let anchor_name = if let Some(f) = tab.focus_cursor.take() {
        tab.select_cursor = None;
        f
    } else {
        tab.select_anchor.clone().unwrap_or_else(|| name.clone())
    };
    let anchor_vi = visible.iter().position(|&i| tab.entry(i).is_some_and(|e| e.name == anchor_name)).unwrap_or(vi);
    let prev_vi = match &tab.select_cursor {
        Some((a, c)) if *a == anchor_name => visible.iter().position(|&i| tab.entry(i).is_some_and(|e| e.name == *c)),
        _ => None,
    };
    let (lo, hi) = if anchor_vi <= vi { (anchor_vi, vi) } else { (vi, anchor_vi) };
    // Unmark entries dropped when shrinking the active range back toward its anchor.
    if let Some(pvi) = prev_vi {
        let (plo, phi) = if anchor_vi <= pvi { (anchor_vi, pvi) } else { (pvi, anchor_vi) };
        for idx in plo..=phi {
            if idx < lo || idx > hi {
                if let Some(name) = visible.get(idx).and_then(|&ei| tab.entry(ei)).map(|e| e.name.clone()) {
                    tab.selection.remove(&name);
                }
            }
        }
    }
    for &i in &visible[lo..=hi] {
        if let Some(name) = tab.entry(i).map(|e| e.name.clone()) {
            tab.selection.insert(name);
        }
    }
    tab.select_anchor = Some(anchor_name.clone());
    tab.select_cursor = Some((anchor_name, name));
    tab.scroll_to = Some(vi);
}

/// The entries a tab shows, as indices into its listing in the order shown: what the list and
/// grid draw, so a command that marks "what is shown" marks what is on screen.
pub fn visible_indices(tab: &crate::panes::Tab, show_hidden: bool, chooser: Option<&crate::chooser::State>) -> Vec<usize> {
    shown_rows(tab, show_hidden, &tab.typeahead.to_lowercase(), tab.kind, chooser).0
}

/// Whether `name` matches `pattern`, upper and lower case alike: `*` stands for any run of
/// characters and `?` for any one. A pattern with neither matches the names containing it,
/// since a whole name typed out is seldom what is meant.
pub fn glob_match(pattern: &str, name: &str) -> bool {
    let lower = pattern.to_lowercase();
    let wild = if lower.contains(['*', '?']) { lower } else { format!("*{lower}*") };
    let p: Vec<char> = wild.chars().collect();
    let n: Vec<char> = name.to_lowercase().chars().collect();
    // The usual two-pointer match: on a mismatch, go back to the last star and let it take
    // one more character.
    let (mut pi, mut ni) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while ni < n.len() {
        if pi < p.len() && p[pi] == '*' {
            star = Some((pi, ni));
            pi += 1;
        } else if pi < p.len() && (p[pi] == '?' || p[pi] == n[ni]) {
            pi += 1;
            ni += 1;
        } else if let Some((sp, sn)) = star {
            pi = sp + 1;
            ni = sn + 1;
            star = Some((sp, sn + 1));
        } else {
            return false;
        }
    }
    p[pi..].iter().all(|&c| c == '*')
}

/// Marks exactly the shown entries `keep` takes, anchored on the first of them so Shift+arrows
/// go on from there. Returns how many were marked.
pub fn select_where(tab: &mut crate::panes::Tab, visible: &[usize], keep: impl Fn(&crate::model::Entry) -> bool) -> usize {
    tab.selection.clear();
    let mut first = None;
    for (vi, &ei) in visible.iter().enumerate() {
        if let Some(name) = tab.entry(ei).filter(|e| keep(e)).map(|e| e.name.clone()) {
            tab.selection.insert(name.clone());
            first.get_or_insert((vi, name));
        }
    }
    tab.select_anchor = first.as_ref().map(|(_, n)| n.clone());
    tab.select_cursor = None;
    tab.focus_cursor = None;
    tab.scroll_to = first.map(|(vi, _)| vi);
    tab.selection.len()
}

/// Marks what is shown and not marked, and unmarks the rest; marked entries the filter hides
/// are let go too, so nothing out of sight is acted on.
pub fn invert_selection(tab: &mut crate::panes::Tab, visible: &[usize]) -> usize {
    let was = std::mem::take(&mut tab.selection);
    select_where(tab, visible, |e| !was.contains(&e.name))
}

/// What "the same type" means for an entry: folders are one type, and a file's type is its
/// extension, without regard to case (none is a type too).
fn type_of(e: &crate::model::Entry) -> Option<Option<String>> {
    if e.is_dir {
        None
    } else {
        Some(std::path::Path::new(crate::tree::own_name(&e.name, true)).extension().map(|x| x.to_string_lossy().to_lowercase()))
    }
}

/// Marks everything shown of the same type as the entry at the cursor, or the first marked
/// one. Returns how many were marked; none when nothing is at the cursor.
pub fn select_same_type(tab: &mut crate::panes::Tab, visible: &[usize]) -> usize {
    let at = tab
        .focus_cursor
        .clone()
        .or_else(|| tab.select_anchor.clone().filter(|a| tab.selection.contains(a)))
        .or_else(|| tab.entries().find(|e| tab.selection.contains(&e.name)).map(|e| e.name.clone()));
    let Some(wanted) = at.and_then(|n| tab.find(&n)).map(type_of) else { return 0 };
    select_where(tab, visible, |e| type_of(e) == wanted)
}

/// Selected entries as absolute paths, in listing order.
/// The selected entries in the order listed, each with whether it is a folder, for renaming
/// them together.
pub fn selected_entries(tab: &crate::panes::Tab) -> Vec<(std::path::PathBuf, bool)> {
    tab.entries().filter(|e| tab.selection.contains(&e.name)).map(|e| (e.path.clone(), e.is_dir)).collect()
}

/// What is marked, as absolute paths, wherever it is: in the folder, or in a folder open in
/// the tree. What is inside another marked folder is left out (`outermost`): the copy, the move
/// or the trash takes it along with its folder.
pub fn selected_paths(tab: &crate::panes::Tab) -> Vec<std::path::PathBuf> {
    outermost(tab.entries().filter(|e| tab.selection.contains(&e.name)).map(|e| e.path.clone()).collect())
}

/// `paths` without those inside another of them. In the tree a folder and something in it can
/// both be marked; acting on both would copy that twice, or trash the folder and then fail to
/// find what was in it. Dolphin does the same.
fn outermost(paths: Vec<PathBuf>) -> Vec<PathBuf> {
    if paths.len() < 2 {
        return paths;
    }
    let all: std::collections::HashSet<PathBuf> = paths.iter().cloned().collect();
    paths.into_iter().filter(|p| !p.ancestors().skip(1).any(|a| all.contains(a))).collect()
}

/// A new folder (or empty file) in the tab's folder, selected and straight into rename, recorded
/// so Ctrl+Z trashes it again.
fn create_in_place(tab: &mut crate::panes::Tab, view: &View, folder: bool) {
    view.actions.borrow_mut().push(create_here(tab, folder));
}

/// Makes a new folder or file in the tab's folder and starts renaming it (the menu's New
/// Folder and New File, the palette's New file). Returns what records it, or says why not.
pub fn create_here(tab: &mut crate::panes::Tab, folder: bool) -> Action {
    let here = tab.path().to_path_buf();
    let result = if tab.admin {
        crate::admin::create(&here, folder).map_err(|e| format!("new {}: {e}", if folder { "folder" } else { "file" }))
    } else if folder {
        crate::fileops::new_folder(&here).map_err(|e| format!("new folder: {e}"))
    } else {
        crate::fileops::new_file(&here).map_err(|e| format!("new file: {e}"))
    };
    rename_created(tab, result)
}

/// Copies `template` into the tab's folder under its own name and starts renaming it, as New
/// File does (the menu's New File submenu, the palette's second list). Undo trashes the copy.
pub fn create_from_template(tab: &mut crate::panes::Tab, template: &std::path::Path) -> Action {
    let here = tab.path().to_path_buf();
    let result = if tab.admin {
        crate::admin::transfer(&[template.to_path_buf()], &here, false).and_then(|p| p.into_iter().next().ok_or_else(|| "nothing made".into()))
    } else {
        crate::fileops::new_from_template(&here, template)
    }
    .map_err(|e| format!("new file from {}: {e}", template.display()));
    rename_created(tab, result)
}

/// What was just made, marked and put into rename, with the record that lets Ctrl+Z trash it;
/// or why it could not be made.
pub fn rename_created(tab: &mut crate::panes::Tab, result: Result<PathBuf, String>) -> Action {
    match result {
        Ok(path) => {
            let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
            tab.reload();
            tab.selection.clear();
            tab.selection.insert(name.clone());
            tab.select_anchor = Some(name.clone());
            tab.select_cursor = None;
            tab.focus_cursor = None;
            tab.start_rename(&name);
            Action::RecordCreated(path)
        }
        Err(e) => {
            log::error!("{e}");
            Action::Toast(e)
        }
    }
}

/// Reads the tags of an entry drawn, so the ones put on files by other programs are known
/// where they are seen (`tags`). Not where the path is not a file of its own to come back to.
fn index_tags(view: &View, tab: &crate::panes::Tab, e: &crate::model::Entry) {
    if view.chooser.is_none() && !tab.admin && e.meta.changed != 0 && e.meta.trashed.is_none() {
        crate::probe::get(&e.path, crate::probe::Kind::Attrs, e.meta.changed);
    }
}

/// Right-click convention: a click on an unselected item re-selects just it, so the menu
/// always applies to what is under the cursor.
fn fix_selection_for_context(tab: &mut crate::panes::Tab, name: &str) {
    if !tab.selection.contains(name) {
        tab.selection.clear();
        tab.selection.insert(name.to_string());
        tab.select_anchor = Some(name.to_string());
        tab.select_cursor = None;
        tab.focus_cursor = None;
    }
}

/// The per-entry context menu, shared by list and grid.
/// Extensions of files made to be run: scripts and AppImages.
const RUNNABLE_EXTS: [&str; 9] = ["sh", "bash", "zsh", "fish", "py", "pl", "rb", "appimage", "run"];

/// The run permission the menu offers for `marked`: None unless every one is a plain file
/// (not a folder or a link) and one of them is made to be run or already may be. Then turned
/// on when any of them may not run yet, else off, with each file's new mode.
fn run_toggle(marked: &[&crate::model::Entry]) -> Option<(bool, Vec<(PathBuf, u32)>)> {
    if marked.is_empty() || marked.iter().any(|e| e.is_dir || e.is_symlink) {
        return None;
    }
    let runs = |e: &crate::model::Entry| e.meta.mode & 0o111 != 0;
    let script = |e: &crate::model::Entry| {
        e.path.extension().and_then(|x| x.to_str()).is_some_and(|x| RUNNABLE_EXTS.contains(&x.to_ascii_lowercase().as_str()))
    };
    if !marked.iter().any(|e| script(e) || runs(e)) {
        return None;
    }
    let on = !marked.iter().all(|e| runs(e));
    Some((on, marked.iter().map(|e| (e.path.clone(), crate::props::runnable(e.meta.mode & 0o7777, on))).collect()))
}

fn entry_context_menu(
    ui: &mut egui::Ui,
    tab: &mut crate::panes::Tab,
    entry_name: &str,
    entry_is_dir: bool,
    view: &View,
) {
    let single = tab.selection.len() == 1;
    let paths = selected_paths(tab);
    let push = |a: Action| view.actions.borrow_mut().push(a);

    if crate::fileops::in_trash(tab.path()) {
        if view.chooser.is_none() {
            trash_context_menu(ui, paths, view);
        }
        return;
    }

    if ui.button("Open").clicked() {
        if single && !entry_is_dir && mounts_as_drive(&paths[0], tab, view) {
            push(Action::MountImage(paths[0].clone()));
        } else if single && (entry_is_dir || (view.chooser.is_none() && crate::archive::opens_as_folder(&paths[0]))) {
            let p = paths[0].clone();
            tab.navigate(p);
        } else {
            push(Action::Activate(paths.clone()));
        }
        ui.close();
    }
    // The chooser's menu ends here, with the one thing a save now and then needs.
    if view.chooser.is_some() {
        if single && ui.button("Rename").clicked() {
            tab.start_rename(entry_name);
            ui.close();
        }
        return;
    }
    if single && !entry_is_dir && mounts_as_drive(&paths[0], tab, view) && ui.button("Mount").on_hover_text("As a drive, read-only; the sidebar has it until it is unmounted").clicked() {
        push(Action::MountImage(paths[0].clone()));
        ui.close();
    }
    if single && (entry_is_dir || crate::archive::opens_as_folder(&paths[0]))
        && ui.button("Open in new tab").on_hover_text("Ctrl+Enter").clicked()
    {
        push(Action::OpenInNewTab(paths[0].clone()));
        ui.close();
    }
    // Files only: a folder is opened here. One file or many, of one type or several; for
    // several, only the applications that take all of them are offered.
    let files_only = if single { !entry_is_dir } else { paths.iter().all(|p| tab.entries().find(|e| e.path == *p).is_some_and(|e| !e.is_dir)) };
    if !paths.is_empty() && files_only {
        let targets = paths.clone();
        submenu(ui, "Open with", |ui| {
            // Looked up once for the files the menu is open on, not on every frame it stays
            // open: it runs xdg-mime and reads the desktop files.
            thread_local! {
                static OPEN_WITH: std::cell::RefCell<Option<OfferedApps>> = const { std::cell::RefCell::new(None) };
            }
            let candidates = OPEN_WITH.with(|c| {
                let mut c = c.borrow_mut();
                // Looked up again once a default has been set, since the default goes first.
                let set = crate::apps::defaults_set();
                if c.as_ref().is_none_or(|(p, n, _)| *p != targets || *n != set) {
                    *c = Some((targets.clone(), set, crate::apps::candidates_for(&targets)));
                }
                c.as_ref().map(|(_, _, v)| v.clone()).unwrap_or_default()
            });
            if candidates.is_empty() {
                ui.weak(if targets.len() > 1 { "No application takes all of them" } else { "No applications found" });
            }
            for app in &candidates {
                if ui.button(&app.name).clicked() {
                    for t in &targets {
                        crate::recent::log(t);
                    }
                    crate::apps::launch_many(app, &targets);
                    ui.close();
                }
            }
            ui.separator();
            // Every installed application, and the place to make one the default for the type.
            if ui.button("Other application...").clicked() {
                push(Action::OpenWith(targets.clone()));
                ui.close();
            }
        });
    }
    if view.chooser.is_none() && crate::archive::split(tab.path()).is_none() {
        if files_only && crate::paper::viewable(paths.iter().map(PathBuf::as_path)) && ui.button("Open in Vanta Viewer").clicked() {
            push(Action::View(paths.clone()));
            ui.close();
        }
        if single && !entry_is_dir && crate::paper::can_be_wallpaper(&paths[0]) {
            let up = crate::paper::is_up(&paths[0]);
            if ui.add_enabled(!up, egui::Button::new("Set as wallpaper")).on_hover_text("On every screen, through Vanta Paper").on_disabled_hover_text("It is the wallpaper now").clicked() {
                push(Action::Wallpaper(paths[0].clone()));
                ui.close();
            }
        }
    }
    // Actions of one's own: the ones made for everything marked.
    if view.chooser.is_none() && !tab.admin && !paths.is_empty() {
        let items: Vec<(PathBuf, bool)> = paths
            .iter()
            .map(|p| (p.clone(), tab.entries().find(|e| e.path == *p).map_or(entry_is_dir && single, |e| e.is_dir)))
            .collect();
        let offered: Vec<&crate::actions::CustomAction> = view.settings.actions.iter().filter(|a| crate::actions::applies(a, &items)).collect();
        if !offered.is_empty() {
            submenu(ui, "Actions", |ui| {
                for a in offered {
                    if ui.button(&a.name).clicked() {
                        push(Action::Custom(a.name.clone(), crate::actions::commands(a, &paths)));
                        ui.close();
                    }
                }
            });
        }
    }
    ui.separator();
    if ui.button("Copy").clicked() {
        publish_paths(ui.ctx(), &paths);
        push(Action::SetClipboard { paths: paths.clone(), cut: false });
        ui.close();
    }
    // Compressing works on whatever is selected, files or folders, one or many.
    if !paths.is_empty() {
        let parent = paths[0]
            .parent()
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|| tab.path().to_path_buf());
        submenu(ui, "Compress to", |ui| {
            // zstd first: it is the one worth reaching for by default. zip and 7z are here
            // because other people's machines expect them.
            for (label, suffix) in [
                ("tar.zst", "tar.zst"),
                ("tar.gz", "tar.gz"),
                ("zip", "zip"),
                ("7z", "7z"),
            ] {
                if ui.button(label).clicked() {
                    let mut req = crate::fileops::Request::new(
                        crate::fileops::OpKind::Compress,
                        paths.clone(),
                        Some(parent.clone()),
                    );
                    req.format = Some(suffix.to_string());
                    push(Action::Submit(req));
                    ui.close();
                }
            }
        });
    }

    if files_only && !tab.admin && crate::archive::split(tab.path()).is_none() && crate::convert::convertible(paths.iter().map(PathBuf::as_path)) && ui.button("Convert to...").on_hover_text("Another format or size, beside the original").clicked() {
        push(Action::Convert(paths.clone()));
        ui.close();
    }

    // Archives: offered on a single archive file, since extracting several at once into the
    // same place is a good way to make a mess you cannot untangle.
    if single && !entry_is_dir && crate::fileops::is_archive(&paths[0]) {
        let archive = paths[0].clone();
        let parent = archive
            .parent()
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|| tab.path().to_path_buf());
        let folder = crate::fileops::extract_dir_name(&archive);

        if ui
            .button(format!("Extract to \"{folder}\""))
            .on_hover_text("Unpack into a new folder beside the archive")
            .clicked()
        {
            push(Action::Submit(crate::fileops::Request::new(
                crate::fileops::OpKind::Extract,
                vec![archive.clone()],
                Some(parent.join(&folder)),
            )));
            ui.close();
        }
        if ui
            .button("Extract here")
            .on_hover_text("Unpack into this folder; existing files are never overwritten")
            .clicked()
        {
            push(Action::Submit(crate::fileops::Request::new(
                crate::fileops::OpKind::Extract,
                vec![archive],
                Some(parent),
            )));
            ui.close();
        }
        ui.separator();
    }

    // Scripts and AppImages: run permission on or off without opening Properties. Undone
    // with Ctrl+Z like any other change of permissions.
    if crate::archive::split(tab.path()).is_none() {
        let marked: Vec<&crate::model::Entry> = paths.iter().filter_map(|p| tab.entries().find(|e| e.path == *p)).collect();
        if let Some((on, modes)) = run_toggle(&marked) {
            if ui
                .button(if on { "Make executable" } else { "Make not executable" })
                .on_hover_text(if on { "Allow running it as a program" } else { "Stop it running as a program" })
                .clicked()
            {
                push(Action::Submit(crate::fileops::Request { kind: crate::fileops::OpKind::SetMode, modes, ..Default::default() }));
                ui.close();
            }
        }
    }

    {
        let dir = if single && entry_is_dir {
            paths[0].clone()
        } else {
            tab.path().to_path_buf()
        };
        if ui
            .button("Open Terminal Here")
            .on_hover_text(format!("{} (F4)", view.settings.terminal_command().map_or_else(|| "no terminal".to_string(), |(t, _)| t)))
            .clicked()
        {
            push(Action::OpenTerminal(dir.clone()));
            ui.close();
        }
        if !tab.admin && view.chooser.is_none() && ui.button("Open as Administrator").on_hover_text("In a new tab acting as root, after the password").clicked() {
            push(Action::OpenAdmin(dir));
            ui.close();
        }
    }

    if entry_is_dir && single {
        folder_view_menu(ui, &paths[0], view);
        add_to_sidebar_menu(ui, &paths[0], view);
        if view.chooser.is_none() && ui.button("Disk map").on_hover_text("What takes the room in it").clicked() {
            push(Action::DiskMap(paths[0].clone()));
            ui.close();
        }
    }
    if ui
        .button("Copy path")
        .on_hover_text("Absolute path as text (Ctrl+Alt+C)")
        .clicked()
    {
        publish_paths(ui.ctx(), &paths);
        ui.close();
    }
    copy_path_as_menu(ui, &paths);
    if ui.button("Cut").clicked() {
        publish_paths(ui.ctx(), &paths);
        push(Action::SetClipboard { paths: paths.clone(), cut: true });
        ui.close();
    }
    if entry_is_dir
        && single
        && ui
            .add_enabled(view.clipboard_filled, egui::Button::new("Paste into folder"))
            .clicked()
    {
        push(Action::Paste { dest: paths[0].clone() });
        ui.close();
    }
    if single && ui.button("Rename").on_hover_text("F2").clicked() {
        tab.start_rename(entry_name);
        ui.close();
    }
    if !single && ui.button(format!("Rename {} items...", tab.selection.len())).on_hover_text("F2").clicked() {
        push(Action::BatchRename(selected_entries(tab)));
        ui.close();
    }
    ui.separator();
    if ui.button("Move to Trash").clicked() {
        push(Action::Submit(crate::fileops::Request::new(crate::fileops::OpKind::Trash, paths.clone(), None)));
        ui.close();
    }
    if ui
        .button(egui::RichText::new("Delete permanently").color(view.theme.error))
        .clicked()
    {
        push(Action::ConfirmDelete(paths.clone()));
        ui.close();
    }
    ui.separator();
    if view.chooser.is_none() && !tab.admin && crate::archive::split(tab.path()).is_none() && ui.button("Tags...").on_hover_text("Files with a tag are listed under it in the sidebar").clicked() {
        push(Action::Tags(paths.clone()));
        ui.close();
    }
    if ui.button("Properties").on_hover_text("Alt+Enter").clicked() {
        push(Action::Properties(paths));
        ui.close();
    }
}

/// Whether opening `path` mounts it: a disk image, where the file manager may do that.
pub fn mounts_as_drive(path: &std::path::Path, tab: &crate::panes::Tab, view: &View) -> bool {
    view.chooser.is_none() && image_here(path, tab)
}

/// A disk image on the disk itself, not in an archive, the trash or an administrator's tab.
pub fn image_here(path: &std::path::Path, tab: &crate::panes::Tab) -> bool {
    crate::mounting::images::is_image(path) && !tab.admin && !crate::fileops::in_trash(tab.path()) && crate::archive::split(tab.path()).is_none()
}

/// The trash view's menu: nothing that would leave a payload without its .trashinfo (no
/// cut, rename or move), only what the trash is for.
fn trash_context_menu(ui: &mut egui::Ui, paths: Vec<PathBuf>, view: &View) {
    let push = |a: Action| view.actions.borrow_mut().push(a);
    if ui.button("Restore").on_hover_text("Put back where it was").clicked() {
        push(Action::Restore(paths.clone()));
        ui.close();
    }
    if ui
        .button(egui::RichText::new("Delete permanently").color(view.theme.error))
        .clicked()
    {
        push(Action::ConfirmDelete(paths));
        ui.close();
    }
    ui.separator();
    if ui
        .button(egui::RichText::new("Empty Trash").color(view.theme.error))
        .clicked()
    {
        push(Action::EmptyTrash);
        ui.close();
    }
}

/// "Add to sidebar", a submenu of Special Folders and the user's own sections. A section the
/// folder is already in is grayed out. This is also how a special folder that was removed from
/// the sidebar comes back.
pub(crate) fn add_to_sidebar_menu(ui: &mut egui::Ui, folder: &std::path::Path, view: &View) {
    if view.sidebar_targets.is_empty() {
        return;
    }
    submenu(ui, "Add to sidebar", |ui| {
        for t in view.sidebar_targets {
            let there = t.paths.iter().any(|p| p == folder);
            let resp = ui.add_enabled(!there, egui::Button::new(&t.title));
            if there {
                resp.on_disabled_hover_text("Already there");
            } else if resp.clicked() {
                view.actions.borrow_mut().push(Action::AddToSidebar { index: t.index, path: folder.to_path_buf() });
                ui.close();
            }
        }
    });
}

/// The applications "Open with" offered, for which files, as of which default being set.
type OfferedApps = (Vec<PathBuf>, u64, Vec<crate::apps::AppEntry>);

/// Background (empty area) context menu: acts on the folder itself.
fn folder_context_menu(ui: &mut egui::Ui, tab: &mut crate::panes::Tab, view: &View) {
    let here = tab.path().to_path_buf();
    if crate::fileops::in_trash(&here) {
        if view.chooser.is_some() {
            return;
        }
        let empty = tab.listing.entries.is_empty();
        if ui
            .add_enabled(
                !empty,
                egui::Button::new(egui::RichText::new("Empty Trash").color(view.theme.error)),
            )
            .clicked()
        {
            view.actions.borrow_mut().push(Action::EmptyTrash);
            ui.close();
        }
        return;
    }
    // Both create in place and drop straight into rename: nobody wants something actually
    // called "New File". Both are recorded so Ctrl+Z trashes what was just made.
    if ui.button("New Folder").on_hover_text("Ctrl+Shift+N").clicked() {
        create_in_place(tab, view, true);
        ui.close();
    }
    // A new folder is the one thing worth making while choosing where something goes.
    if view.chooser.is_some() {
        return;
    }
    // With templates there is a choice to make: an empty file, or a copy of one of them.
    let templates = crate::fileops::templates();
    if templates.is_empty() {
        if ui.button("New File").clicked() {
            create_in_place(tab, view, false);
            ui.close();
        }
    } else {
        submenu(ui, "New File", |ui| {
            if ui.button("Empty File").clicked() {
                create_in_place(tab, view, false);
                ui.close();
            }
            ui.separator();
            for t in &templates {
                let name = t.file_name().unwrap_or_default().to_string_lossy();
                if ui.button(name.as_ref()).on_hover_text(t.display().to_string()).clicked() {
                    view.actions.borrow_mut().push(create_from_template(tab, t));
                    ui.close();
                }
            }
        });
    }
    if ui.add_enabled(view.clipboard_filled || view.clipboard_pastable, egui::Button::new("Paste")).clicked() {
        view.actions.borrow_mut().push(Action::Paste { dest: here.clone() });
        ui.close();
    }
    if ui.add_enabled(view.clipboard_filled, egui::Button::new("Paste as Link")).on_hover_text("Ctrl+Shift+V").clicked() {
        view.actions.borrow_mut().push(Action::PasteLink { dest: here.clone() });
        ui.close();
    }
    let offered: Vec<&crate::actions::CustomAction> = view.settings.actions.iter().filter(|a| crate::actions::applies_here(a)).collect();
    if !offered.is_empty() && view.chooser.is_none() && !tab.admin {
        ui.separator();
        submenu(ui, "Actions", |ui| {
            for a in offered {
                if ui.button(&a.name).clicked() {
                    view.actions.borrow_mut().push(Action::Custom(a.name.clone(), crate::actions::commands_here(a, &here)));
                    ui.close();
                }
            }
        });
    }
    ui.separator();
    if view.chooser.is_none() {
        groups_toggle(ui, tab.groups_menu, view);
    }
    folder_view_menu(ui, &here, view);
    add_to_sidebar_menu(ui, &here, view);
    if ui.button("Disk map").on_hover_text("What takes the room here (Ctrl+4)").clicked() {
        view.actions.borrow_mut().push(Action::DiskMap(here.clone()));
        ui.close();
    }
    if ui
        .button("Copy path")
        .on_hover_text("Copy this folder's path to the clipboard")
        .clicked()
    {
        publish_paths(ui.ctx(), std::slice::from_ref(&here));
        ui.close();
    }
    copy_path_as_menu(ui, std::slice::from_ref(&here));
    if ui
        .button("Open Terminal Here")
        .on_hover_text(format!("{} (F4)", view.settings.terminal_command().map_or_else(|| "no terminal".to_string(), |(t, _)| t)))
        .clicked()
    {
        view.actions.borrow_mut().push(Action::OpenTerminal(here.clone()));
        ui.close();
    }
    if !tab.admin && view.chooser.is_none() && ui.button("Open as Administrator").on_hover_text("This folder in a new tab acting as root, after the password").clicked() {
        view.actions.borrow_mut().push(Action::OpenAdmin(here.clone()));
        ui.close();
    }
    ui.separator();
    if ui.button("Properties").on_hover_text("Of this folder (Alt+Enter with nothing marked)").clicked() {
        view.actions.borrow_mut().push(Action::Properties(vec![here]));
        ui.close();
    }
}

/// Clipboard/trash/rename keyboard shortcuts for the active pane.
/// The selection's absolute paths, one per line, what "Copy path" puts on the clipboard.
fn paths_as_text(paths: &[std::path::PathBuf]) -> String {
    paths
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("\n")
}

/// Put the paths on the system clipboard as text.
///
/// Not a convenience: egui-winit only emits `Event::Paste` when the system clipboard actually
/// holds text, so without this a file copy would leave the clipboard empty and the following
/// Ctrl+V would produce no event at all. Pasting the paths into a terminal is a useful
/// side effect rather than the point.
/// An entry's name, in italics for a symbolic link as Dolphin writes one. Returns where it went.
#[allow(clippy::too_many_arguments)]
fn name_text(p: &egui::Painter, at: egui::Pos2, align: egui::Align2, text: String, font: egui::FontId, color: egui::Color32, italic: bool) -> egui::Rect {
    if !italic {
        return p.text(at, align, text, font, color);
    }
    let mut job = egui::text::LayoutJob::simple_singleline(text, font, color);
    if let Some(section) = job.sections.first_mut() {
        section.format.italics = true;
    }
    let galley = p.layout_job(job);
    let rect = align.anchor_size(at, galley.size());
    p.galley(rect.min, galley, color);
    rect
}

/// The mark on a symbolic link's icon, as other file managers show one: a small round badge in
/// the icon's lower left corner with an arrow leaving it, so a link never passes for the file it
/// points to. Drawn by hand, in the theme's colors, so every icon theme gets the same one. A link
/// whose target is gone has it in the error color.
fn link_badge(p: &egui::Painter, icon: egui::Rect, theme: &Theme, alpha: f32, broken: bool) {
    let d = (icon.width() * 0.42).clamp(9.0, 26.0);
    let c = egui::pos2(icon.min.x + d * 0.42, icon.max.y - d * 0.42);
    let r = d / 2.0;
    let ink = if broken { theme.error } else { theme.text }.gamma_multiply(alpha);
    p.circle_filled(c, r, p.ctx().global_style().visuals.window_fill.gamma_multiply(alpha));
    p.circle_stroke(c, r - 0.5, egui::Stroke::new(1.0, if broken { theme.error.gamma_multiply(alpha) } else { theme.text.gamma_multiply(0.55 * alpha) }));
    // An arrow from lower left to upper right, its head two short strokes.
    let w = (d * 0.11).max(1.2);
    let (from, to) = (c + egui::vec2(-r * 0.42, r * 0.42), c + egui::vec2(r * 0.42, -r * 0.42));
    let stroke = egui::Stroke::new(w, ink);
    p.line_segment([from, to], stroke);
    p.line_segment([to, to + egui::vec2(-r * 0.5, 0.0)], stroke);
    p.line_segment([to, to + egui::vec2(0.0, r * 0.5)], stroke);
}

/// The mark on the file that is the wallpaper now: a small screen in the accent, in the upper
/// right corner of its icon or picture.
fn wallpaper_badge(p: &egui::Painter, icon: egui::Rect, theme: &Theme, alpha: f32) {
    let w = (icon.width() * 0.5).clamp(9.0, 22.0);
    let h = (w * 0.66).round();
    // On a small icon it stands out over the corner, so the icon is still seen.
    let out = if icon.width() < 24.0 { w * 0.3 } else { -4.0 };
    let screen = egui::Rect::from_min_size(egui::pos2(icon.max.x - w + out, icon.min.y - out.min(2.0)), egui::vec2(w, h));
    let under = p.ctx().global_style().visuals.window_fill.gamma_multiply(alpha);
    let ink = theme.accent.gamma_multiply(alpha);
    p.rect_filled(screen.expand(1.0), 2.0, under);
    p.rect_filled(screen, 1.5, ink);
    if w >= 14.0 {
        // A picture on it: two hills and a sun.
        let at = |x: f32, y: f32| egui::pos2(screen.min.x + screen.width() * x, screen.min.y + screen.height() * y);
        for hill in [[at(0.1, 0.85), at(0.38, 0.35), at(0.64, 0.85)], [at(0.45, 0.85), at(0.68, 0.52), at(0.9, 0.85)]] {
            p.add(egui::Shape::convex_polygon(hill.to_vec(), under, egui::Stroke::NONE));
        }
        p.circle_filled(at(0.75, 0.28), h * 0.1, under);
    }
    // Its foot.
    let foot = egui::Rect::from_center_size(egui::pos2(screen.center().x, screen.max.y + 1.5), egui::vec2(w * 0.5, 1.5));
    p.rect_filled(foot.expand(0.5), 0.0, under);
    p.rect_filled(foot, 0.0, ink);
}

/// The mark on an HDR picture's or video's thumbnail: "HDR" on a small rounded label in the
/// picture's lower right corner, across from the link badge, filled with the accent and lettered
/// in the window's color so it reads on any picture. Drawn by hand, as the link badge is, so
/// every theme gets the same one.
fn hdr_badge(p: &egui::Painter, picture: egui::Rect, theme: &Theme, alpha: f32) {
    let h = (picture.width() * 0.14).clamp(11.0, 18.0);
    let font = egui::FontId::proportional(h * 0.68);
    let ink = p.ctx().global_style().visuals.window_fill.gamma_multiply(alpha);
    let galley = p.layout_no_wrap("HDR".into(), font, ink);
    let size = egui::vec2(galley.size().x + h * 0.6, h);
    // Inset a little from the corner, so it sits on the picture rather than on its edge.
    let inset = (h * 0.25).min(4.0);
    let rect = egui::Rect::from_min_size(picture.max - size - egui::vec2(inset, inset), size);
    p.rect_filled(rect, h * 0.3, theme.accent.gamma_multiply(0.92 * alpha));
    p.galley(rect.center() - galley.size() * 0.5, galley, ink);
}

/// The other ways "Copy path as" writes a path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PathForm {
    /// `~/` for the home folder.
    Home,
    /// `file:///…`, percent-encoded.
    Uri,
    /// From the git repository's top folder.
    Git,
    /// `[name](file:///…)`.
    Markdown,
    /// `[[name]]`, inside an Obsidian vault.
    Wikilink,
}

/// The folder above `path` (or `path` itself) that holds `marker`.
fn root_with(path: &std::path::Path, marker: &str) -> Option<PathBuf> {
    path.ancestors().find(|a| a.join(marker).exists()).map(std::path::Path::to_path_buf)
}

/// `path` written as `form`, or None when it has no such form (not in a git repository or a
/// vault, or not under the home folder).
fn path_as(form: PathForm, path: &std::path::Path, home: Option<&std::path::Path>) -> Option<String> {
    let name = || path.file_name().map(|n| n.to_string_lossy().into_owned());
    match form {
        PathForm::Home => {
            let rest = path.strip_prefix(home?).ok()?;
            Some(if rest.as_os_str().is_empty() { "~".into() } else { format!("~/{}", rest.to_string_lossy()) })
        }
        PathForm::Uri => vanta_wl::dnd::file_uri(path),
        PathForm::Git => {
            let root = root_with(path, ".git")?;
            let rest = path.strip_prefix(&root).ok()?;
            Some(if rest.as_os_str().is_empty() { ".".into() } else { rest.to_string_lossy().into_owned() })
        }
        PathForm::Markdown => Some(format!("[{}]({})", name()?.replace(['[', ']'], ""), vanta_wl::dnd::file_uri(path)?)),
        PathForm::Wikilink => {
            root_with(path, ".obsidian")?;
            let name = name()?;
            // A note is linked by its name alone; anything else with its extension.
            Some(format!("[[{}]]", name.strip_suffix(".md").unwrap_or(&name)))
        }
    }
}

/// "Copy path as": the marked paths in another form, one a line. Only the forms every one of
/// them has are offered.
fn copy_path_as_menu(ui: &mut egui::Ui, paths: &[PathBuf]) {
    if paths.is_empty() {
        return;
    }
    let home = std::env::var_os("HOME").map(PathBuf::from);
    submenu(ui, "Copy path as", |ui| {
        for (form, label) in [
            (PathForm::Home, "With ~"),
            (PathForm::Uri, "file:// URI"),
            (PathForm::Git, "From the git root"),
            (PathForm::Markdown, "Markdown link"),
            (PathForm::Wikilink, "Obsidian link"),
        ] {
            let Some(lines) = paths.iter().map(|p| path_as(form, p, home.as_deref())).collect::<Option<Vec<_>>>() else { continue };
            let text = lines.join("\n");
            if ui.button(label).on_hover_text(&text).clicked() {
                ui.ctx().copy_text(text);
                ui.close();
            }
        }
    });
}

fn publish_paths(ctx: &egui::Context, paths: &[std::path::PathBuf]) {
    let text = paths_as_text(paths);
    if !text.is_empty() {
        ctx.copy_text(text);
    }
}

fn handle_shortcuts(
    ui: &egui::Ui,
    tab: &mut crate::panes::Tab,
    view: &View,
    visible: &[usize],
) -> bool {
    // Suppress shortcuts only while a TEXT FIELD has focus (rename box, path edit).
    //
    // This used to test `memory().focused().is_some()`, which is far broader: egui hands focus
    // to any clickable widget, so simply clicking a row focused it and killed every shortcut
    // in the pane, Ctrl+C did nothing after selecting a file with the mouse. Ctrl+Z appeared
    // to work only because reaching it via the context menu cleared focus on the way.
    // Ctrl+Alt+C, seen as itself by main.rs: taken whatever happens next, so it never lingers.
    let copy_path_key = ui.ctx().data_mut(|d| d.remove_temp::<bool>(egui::Id::new(COPY_PATH_KEY))).unwrap_or(false);
    // Ctrl+Shift+V from main.rs, or as the palette presses it.
    let paste_link = ui.ctx().data_mut(|d| d.remove_temp::<bool>(egui::Id::new(PASTE_LINK_KEY))).unwrap_or(false)
        || ui.input(|i| i.modifiers.ctrl && i.modifiers.shift && !i.modifiers.alt && i.key_pressed(egui::Key::V));
    if ui.ctx().text_edit_focused() || view.modal_open {
        return false;
    }
    let paths = selected_paths(tab);
    let push = |a: Action| view.actions.borrow_mut().push(a);
    // egui-winit INTERCEPTS Ctrl+C/X/V: it pushes Event::Copy/Cut/Paste and returns before
    // ever emitting Event::Key. So `key_pressed(Key::C)` can never be true for Ctrl+C, and
    // testing for it silently does nothing. Ctrl+Z is not intercepted, which is the whole
    // reason undo appeared to work while copy did not.
    //
    // Event::Copy therefore means "copy the files", unconditionally. It used to be shared
    // with Ctrl+Alt+C (copy path), told apart by `i.modifiers.alt` at that instant, but
    // `is_copy_command` ignores BOTH alt and shift, so every Ctrl+C variant arrives here
    // identical and that modifier flag was the only thing separating them. A stale alt (a
    // modifier held while focus left the window, e.g. from a compositor shortcut) turned every Ctrl+C into
    // a silent "copy path": the file clipboard was never filled, so paste had nothing to do.
    // Copy path now has its own, non-intercepted key.
    let (copy, cut, paste) = ui.input(|i| {
        let mut copy = false;
        let mut cut = false;
        let mut paste = false;
        for e in &i.events {
            match e {
                egui::Event::Copy => copy = true,
                egui::Event::Cut => cut = true,
                egui::Event::Paste(_) => paste = true,
                _ => {}
            }
        }
        (copy, cut, paste)
    });
    // Ctrl+Shift+P is the command palette (palette.rs).
    let copy_path = copy_path_key;
    // The Copy event the same keystroke made is not a file copy.
    let copy = copy && !copy_path_key;
    if std::env::var_os("VANTAEXPLORER_KEY_DEBUG").is_some()
        && (copy || cut || paste || copy_path || view.paste_key)
    {
        let m = ui.input(|i| i.modifiers);
        log::info!(
            "shortcut: copy={copy} cut={cut} paste_event={paste} paste_key={} copy_path={copy_path} | ctrl={} alt={} shift={} | selection={} clipboard_filled={}",
            view.paste_key, m.ctrl, m.alt, m.shift, paths.len(), view.clipboard_filled
        );
    }
    // Cut, paste, rename and Delete-to-trash make no sense inside the trash: they would
    // strand payloads without their .trashinfo (or trash the trash).
    let in_trash = crate::fileops::in_trash(tab.path());
    let (del, shift_del, f2, enter, select_all) = ui.input(|i| {
        (
            !i.modifiers.shift && i.key_pressed(egui::Key::Delete),
            i.modifiers.shift && i.key_pressed(egui::Key::Delete),
            i.key_pressed(egui::Key::F2),
            i.key_pressed(egui::Key::Enter),
            // Not intercepted by egui-winit the way Ctrl+C/X/V are, so a plain key test works.
            i.modifiers.ctrl && !i.modifiers.alt && i.key_pressed(egui::Key::A),
        )
    });
    // The chooser keeps what finds and names a file (Enter, F2, a new folder, select all) and
    // drops what moves, removes or leaves the window.
    let choosing = view.chooser.is_some();
    let (copy, cut, paste, copy_path, del, shift_del) = if choosing { (false, false, false, false, false, false) } else { (copy, cut, paste, copy_path, del, shift_del) };
    let paste_link = paste_link && !choosing;
    // Alt+Enter: what is marked, or the folder itself when nothing is.
    if !choosing && ui.input(|i| i.modifiers.alt && i.key_pressed(egui::Key::Enter)) {
        let what = if paths.is_empty() { vec![tab.path().to_path_buf()] } else { paths.clone() };
        if !crate::fileops::in_trash(tab.path()) || !paths.is_empty() {
            push(Action::Properties(what));
        }
        return true;
    }
    // Ctrl+Enter: open the marked folder (or archive) in a new tab of this pane.
    if !choosing && ui.input(|i| i.modifiers.ctrl && !i.modifiers.alt && !i.modifiers.shift && i.key_pressed(egui::Key::Enter)) {
        if tab.selection.len() == 1 && !paths.is_empty() {
            let folder = tab.entries().any(|e| e.path == paths[0] && e.is_dir)
                || crate::archive::opens_as_folder(&paths[0]);
            if folder {
                push(Action::OpenInNewTab(paths[0].clone()));
            }
        }
        return true;
    }
    if !choosing && ui.input(|i| i.key_pressed(egui::Key::F4)) {
        // Dolphin's binding. The terminal opens in the folder you are looking at.
        push(Action::OpenTerminal(tab.path().to_path_buf()));
        return true;
    }
    if ui.input(|i| i.modifiers.ctrl && i.modifiers.shift && i.key_pressed(egui::Key::N)) && !in_trash {
        create_in_place(tab, view, true);
        return true;
    }
    // Ctrl+Space: mark or unmark the entry under the focus frame without moving it.
    if ui.input(|i| i.modifiers.ctrl && !i.modifiers.alt && !i.modifiers.shift && i.key_pressed(egui::Key::Space)) {
        if !visible.is_empty() {
            let vi = keyboard_position(tab, visible).unwrap_or(0);
            toggle_index(tab, visible, vi);
        }
        return true;
    }
    // Home and End (Alt+Home is the home folder, handled with the navigation keys); Ctrl moves
    // only the focus frame, and Shift extends the range from the anchor.
    let (home, end, shift, ctrl) = ui.input(|i| (
        !i.modifiers.alt && i.key_pressed(egui::Key::Home),
        !i.modifiers.alt && i.key_pressed(egui::Key::End),
        i.modifiers.shift,
        i.modifiers.ctrl,
    ));
    // The first or last entry: past group titles and empty places in the grid.
    let edge = if home { visible.iter().position(|&i| !crate::groups::is_slot(i)) } else { visible.iter().rposition(|&i| !crate::groups::is_slot(i)) };
    if let Some(vi) = edge.filter(|_| home || end) {
        match (ctrl, shift) {
            (true, true) => extend_range_to(tab, visible, vi),
            (true, false) => focus_index(tab, visible, vi),
            (false, true) => select_range_to(tab, visible, vi),
            (false, false) => select_index(tab, visible, vi),
        }
        return true;
    }
    let mut used = true;
    if select_all && !visible.is_empty() {
        // Everything VISIBLE, not everything in the folder: with a filter active, selecting
        // all should mean what is on screen, or you would act on files you cannot see.
        tab.selection.clear();
        for &ei in visible {
            if let Some(name) = tab.entry(ei).map(|e| e.name.clone()) {
                tab.selection.insert(name);
            }
        }
        // Anchor at the end so a following shift+arrow extends from there rather than
        // collapsing back to wherever the cursor happened to be.
        tab.select_anchor = visible
            .last()
            .and_then(|&ei| tab.entry(ei))
            .map(|e| e.name.clone());
        tab.select_cursor = None;
        tab.focus_cursor = None;
    } else if copy_path && !paths.is_empty() {
        publish_paths(ui.ctx(), &paths);
    } else if copy && !paths.is_empty() {
        publish_paths(ui.ctx(), &paths);
        push(Action::SetClipboard { paths, cut: false });
    } else if cut && !paths.is_empty() && !in_trash {
        publish_paths(ui.ctx(), &paths);
        push(Action::SetClipboard { paths, cut: true });
    } else if paste_link {
        // Before the plain paste: the same keystroke also brought a Paste event.
        if view.clipboard_filled && !in_trash {
            push(Action::PasteLink { dest: tab.path().to_path_buf() });
        }
    } else if (paste || (view.paste_key && !choosing)) && (view.clipboard_filled || (view.clipboard_pastable && !choosing)) && !in_trash {
        push(Action::Paste { dest: tab.path().to_path_buf() });
    } else if del && !paths.is_empty() && !in_trash {
        push(Action::Submit(crate::fileops::Request::new(crate::fileops::OpKind::Trash, paths, None)));
    } else if (shift_del || del) && !paths.is_empty() {
        // In the trash view a plain Delete is already the permanent one, with the same
        // confirmation, since there is no further net below.
        push(Action::ConfirmDelete(paths));
    } else if f2 && tab.selection.len() == 1 && !in_trash {
        let name = tab.selection.iter().next().unwrap().clone();
        tab.start_rename(&name);
    } else if f2 && tab.selection.len() > 1 && !in_trash && view.chooser.is_none() {
        push(Action::BatchRename(selected_entries(tab)));
    } else if enter && !paths.is_empty() {
        // A folder, one inside an archive included, or an archive, which opens as one.
        let folder = tab.entries().any(|e| e.path == paths[0] && e.is_dir)
            || (view.chooser.is_none() && crate::archive::opens_as_folder(&paths[0]));
        if tab.selection.len() == 1 && mounts_as_drive(&paths[0], tab, view) {
            push(Action::MountImage(paths[0].clone()));
        } else if tab.selection.len() == 1 && folder {
            let p = paths[0].clone();
            tab.navigate(p);
        } else {
            push(Action::Activate(paths));
        }
    } else {
        used = false;
    }
    used
}

/// Inline rename editor placed over the given rect. Returns true while active.
fn rename_editor(
    ui: &mut egui::Ui,
    tab: &mut crate::panes::Tab,
    rect: egui::Rect,
    view: &View,
) -> bool {
    let here = tab.path().to_path_buf();
    // Where the entry is: in the folder, or in a folder open in the tree (or a search's result),
    // whose name is its path from here.
    let src = tab.renaming.as_ref().and_then(|(o, _)| tab.find(o)).map(|e| e.path.clone());
    let Some((original, buf)) = &mut tab.renaming else { return false };
    let original = original.clone();
    let src = src.unwrap_or_else(|| here.join(&original));
    let resp = ui.put(rect, egui::TextEdit::singleline(buf).margin(egui::vec2(2.0, 0.0)));

    let escape = ui.input(|i| i.key_pressed(egui::Key::Escape));
    let entered = resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
    // Clicking away KEEPS the typed name. Half-finished renaming is almost always "I typed it
    // and moved on", not "I meant to throw it away", and losing the name to a stray click
    // costs more than the rare unwanted rename, which Ctrl+Z reverses anyway. Escape is the
    // way to abandon. (Escape also surrenders focus, so it must be tested first.)
    let clicked_away = resp.lost_focus() && !entered;

    if escape {
        tab.renaming = None;
    } else if entered || clicked_away {
        let new_name = buf.trim().to_string();
        tab.renaming = None;
        // The name as the list knows it: the new name in the same place as the old one.
        let renamed = match original.rsplit_once('/') {
            Some((dir, _)) => format!("{dir}/{new_name}"),
            None => new_name.clone(),
        };
        if !new_name.is_empty() && renamed != original {
            log::debug!("rename '{original}' to '{new_name}' in {}", here.display());
            let result = if tab.admin {
                let dest = src.with_file_name(&new_name);
                crate::admin::rename(&src, &dest).map(|_| dest)
            } else {
                crate::fileops::rename(&src, &new_name)
            };
            match result {
                Ok(dest) => {
                    // Its own folder is read again: this one, or the one open in the tree.
                    if !src.parent().is_some_and(|dir| dir != here && tab.refresh(dir)) {
                        tab.reload();
                    }
                    // As administrator nothing is undone (`admin`).
                    if !tab.admin {
                        view.actions.borrow_mut().push(Action::RecordRename { from: src, to: dest });
                    }
                    tab.selection.clear();
                    tab.selection.insert(renamed.clone());
                    tab.select_anchor = Some(renamed);
                    tab.select_cursor = None;
                    tab.focus_cursor = None;
                }
                Err(e) => {
                    // Now that a click commits, a failure is no longer something the user
                    // was watching for, say it out loud rather than only in the log.
                    log::error!("rename: {e}");
                    view.actions
                        .borrow_mut()
                        .push(Action::Toast(format!("Could not rename '{original}': {e}")));
                }
            }
        }
    } else if !resp.has_focus() {
        // Only on the first frame the editor exists; see clicked_away above.
        resp.request_focus();
        // Open with the name selected, so typing replaces it: all of a folder's, and a file's
        // up to its extension, which is almost never what is being changed.
        let chars = buf.chars().count();
        let is_dir = src.is_dir();
        let stem = if is_dir {
            chars
        } else {
            buf.rfind('.').filter(|&i| i > 0).map_or(chars, |i| buf[..i].chars().count())
        };
        let mut st = egui::TextEdit::load_state(ui.ctx(), resp.id).unwrap_or_default();
        st.cursor.set_char_range(Some(egui::text::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(stem))));
        st.store(ui.ctx(), resp.id);
    }
    true
}

/// Apply a keyboard selection: single-select, re-anchor, and reveal.
/// Drag a rectangle across empty space to select everything it touches.
///
/// The band rides on the list/grid *background* response rather than an overlay of its own.
/// Rows and cells sense drag themselves for drag-and-drop and are registered later, so egui
/// hands the drag to the background only where no item sits under the pointer, which is
/// exactly the Dolphin rule (drag a file = move it, drag empty space = select).
///
/// The start point is kept in CONTENT coordinates, so if the view scrolls mid-drag the band
/// stays anchored to the files it started from instead of sliding with the viewport.
///
/// `for_each_hit` reports the visible indices a band rect touches. It takes the rect rather
/// than returning every index so a 100k-entry listing costs O(hits), not O(entries), per frame.
struct BandView {
    /// The scroll area's visible rect, in screen coordinates.
    viewport: egui::Rect,
    scroll_y: f32,
    accent: egui::Color32,
}

fn rubber_band(
    ui: &egui::Ui,
    bg: &egui::Response,
    v: &BandView,
    tab: &mut crate::panes::Tab,
    visible: &[usize],
    for_each_hit: impl FnOnce(egui::Rect, &mut dyn FnMut(usize)),
) -> bool {
    let BandView { viewport, scroll_y, accent } = *v;
    let id = bg.id.with("band");
    type Band = (egui::Pos2, bool);

    if bg.drag_started_by(egui::PointerButton::Primary) {
        if let Some(p) = bg.interact_pointer_pos() {
            // ctrl/shift keep what was already selected, so a band can extend a selection.
            let additive = ui.input(|i| i.modifiers.ctrl || i.modifiers.shift);
            ui.data_mut(|d| d.insert_temp::<Band>(id, (egui::pos2(p.x, p.y + scroll_y), additive)));
        }
    }

    let Some((start_content, additive)) = ui.data(|d| d.get_temp::<Band>(id)) else {
        return false;
    };
    // Also drop the anchor whenever the button is simply not down. Relying on drag_stopped()
    // alone strands a stale start point if the release lands outside the window (or the app
    // loses focus mid-drag), and the NEXT band then rubber-bands from that old anchor, a
    // huge, wrong selection from a small drag.
    if bg.drag_stopped() || !ui.input(|i| i.pointer.primary_down()) {
        ui.data_mut(|d| d.remove_temp::<Band>(id));
        return false;
    }
    if !bg.dragged_by(egui::PointerButton::Primary) {
        return false;
    }
    let Some(cur) = bg.interact_pointer_pos() else {
        return false;
    };

    let start = egui::pos2(start_content.x, start_content.y - scroll_y);
    let band = egui::Rect::from_two_pos(start, cur).intersect(viewport);

    let mut hits = Vec::new();
    for_each_hit(band, &mut |vi| hits.push(vi));
    if !additive {
        tab.selection.clear();
    }
    for vi in hits {
        if let Some(name) = visible.get(vi).and_then(|&ei| tab.entry(ei)).map(|e| e.name.clone()) {
            tab.selection.insert(name);
        }
    }

    ui.painter().rect_filled(band, 1.0, accent.gamma_multiply(0.18));
    ui.painter()
        .rect_stroke(band, 1.0, egui::Stroke::new(1.0, accent), egui::StrokeKind::Inside);
    true
}

/// A folder just opened has its first entry marked once all of it has arrived, so the arrows
/// and Enter work at once. Not over a folder to reveal (Left marks the one just left), not
/// once something is marked by hand, and not when the chooser saves: marking a file there
/// takes its name.
fn mark_first(tab: &mut crate::panes::Tab, visible: &[usize], view: &View) {
    if !tab.mark_first || tab.rx.is_some() {
        return;
    }
    tab.mark_first = false;
    let saving = view.chooser.is_some_and(|c| c.request.mode == crate::chooser::Mode::Save);
    if tab.pending_reveal.is_none() && tab.selection.is_empty() && !saving {
        if let Some(first) = visible.iter().position(|&i| !crate::groups::is_slot(i)) {
            select_index(tab, visible, first);
        }
    }
}

fn select_index(tab: &mut crate::panes::Tab, visible: &[usize], vi: usize) {
    let Some(name) = visible
        .get(vi)
        .and_then(|&ei| tab.entry(ei))
        .map(|e| e.name.clone())
    else {
        return;
    };
    tab.selection.clear();
    tab.selection.insert(name.clone());
    tab.select_anchor = Some(name);
    tab.select_cursor = None;
    tab.focus_cursor = None;
    tab.scroll_to = Some(vi);
}

/// Moves only the focus frame to `vi`, leaving the selection and anchor untouched.
fn focus_index(tab: &mut crate::panes::Tab, visible: &[usize], vi: usize) {
    let Some(name) = visible
        .get(vi)
        .and_then(|&ei| tab.entry(ei))
        .map(|e| e.name.clone())
    else {
        return;
    };
    tab.focus_cursor = Some(name);
    tab.scroll_to = Some(vi);
}

/// Marks or unmarks `vi` and keeps the focus frame on it (Ctrl+Space).
fn toggle_index(tab: &mut crate::panes::Tab, visible: &[usize], vi: usize) {
    let Some(name) = visible
        .get(vi)
        .and_then(|&ei| tab.entry(ei))
        .map(|e| e.name.clone())
    else {
        return;
    };
    if !tab.selection.remove(&name) {
        tab.selection.insert(name.clone());
    }
    tab.select_anchor = Some(name.clone());
    tab.select_cursor = None;
    tab.focus_cursor = Some(name);
    tab.scroll_to = Some(vi);
}

fn show_rows_view(
    ui: &mut egui::Ui,
    pane: &mut Pane,
    pane_idx: usize,
    is_active: bool,
    icons: &mut IconCache,
    view: &View,
) -> bool {
    let theme = view.theme;
    let settings = view.settings;
    let show_hidden = pane.show_hidden;
    let tab_idx = pane.active_tab;
    // List rows scale with the zoom as well; otherwise ctrl+scroll would appear to do nothing
    // until the pane flipped to grid.
    let icon_sz = pane.zoom;
    let text_h = ui.text_style_height(&egui::TextStyle::Body);
    let row_h = (icon_sz + 6.0).max(text_h + 4.0);
    let manual = settings.column_widths == crate::settings::ColumnWidths::Manual;
    // The widths dragged with manual widths, the same in every folder; read here, and what is
    // dragged this frame written back at the end.
    let manual_w = (pane.col_name_w, pane.col_size_w, pane.col_modified_w, pane.col_extra_w.clone());
    // A column dragged or double-clicked this frame: which (None: Name), and to what width
    // (None: back to automatic, or fitted with manual widths).
    let mut width_change: Option<(Option<crate::columns::Column>, Option<f32>)> = None;
    let groups_on = pane.grouped();
    let groups_menu = (pane.groups, !pane.is_tree());
    let tab = pane.tab();
    tab.groups_menu = groups_menu;
    let mut interacted = false;
    // The tree: the folders opening and closing turn their triangles and fold (`tree_motion`),
    // then the rows are laid out for what is open now (`Tab::tree_sync`).
    let tree_on = tab.tree.is_on();
    let turning = if tree_on { tree_motion(ui.ctx(), pane_idx, tab, settings.animations) } else { Default::default() };
    if tree_on {
        tab.tree_sync();
    }
    // How far in each level of the tree is, and the room its triangle takes.
    let step = tree_step(icon_sz);
    // A folder to open or close in the tree, once the rows are drawn: which, open or closed,
    // and every level under it too.
    let mut turn: Option<(PathBuf, bool, bool)> = None;

    // --- header: painter-drawn over the same column geometry the rows use ---
    let mut resort: Option<SortKey> = None;
    // The columns after Name: Size, Modified, the trash's own in the trash, the ones set, in the
    // order they were dragged into.
    let columns = crate::columns::for_folder(&crate::colstate::shown(&settings.columns), &tab.listing.path, &crate::colstate::order());
    // Folders added up, for the Size column (`folderSizes`) or the Usage bars: what is known
    // goes into the listing, sorted again when that moves anything.
    let usage = columns.contains(&crate::columns::Column::Usage);
    if settings.folder_sizes || usage {
        crate::columns::fill_folder_sizes(tab, true);
    }
    // Sorted by a column read in the background: sorted again as the values come in.
    if crate::columns::sort_as_read(tab) {
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(400));
    }
    let usage_total: u64 = if usage { tab.listing.entries.iter().map(|e| e.size).sum() } else { 0 };
    let git_stamp = tab.generation;
    let pane_w = ui.available_width();
    let fit = fitted(ui, ui.id().with(("fitted", pane_idx, tab_idx)), tab, &columns, icon_sz, tree_on.then_some(step), show_hidden, settings);
    let widths = if manual {
        let (name_w, size_w, mod_w, ref extra_w) = manual_w;
        let cells = columns
            .iter()
            .map(|&c| {
                let dragged = match c {
                    crate::columns::Column::Size => Some(size_w),
                    crate::columns::Column::Modified => (mod_w > 0.0).then_some(mod_w),
                    c => extra_w.get(&c).copied(),
                };
                (c, dragged.unwrap_or_else(|| sample_width(ui, c, &settings.date_format)).max(title_width(ui, c)))
            })
            .collect();
        Widths { name: name_w.max(MIN_NAME_W), cells }
    } else {
        auto_widths(&fit, &crate::colstate::widths(&tab.listing.path), pane_w, settings.name_fills, letter_width(ui))
    };
    // The list is as wide as its columns, and when that is wider than the pane it scrolls
    // sideways (Shift with the wheel), the titles with it.
    let content_w = pane_w.max(Cols::layout(0.0, widths.name, &widths.cells).end() + 8.0);
    // The id egui gives the list's scroll area (`ScrollArea::id_salt`), to read its state.
    let list_id = ui.make_persistent_id(egui::IdSalt::new(("list", pane_idx, tab_idx)));
    let scroll_x = egui::containers::scroll_area::State::load(ui.ctx(), list_id).map_or(0.0, |s| s.offset.x);
    let clip_before = ui.clip_rect();
    // The titles' shapes, moved after the list is drawn by however far it scrolled this frame,
    // so they never lag a frame behind the rows.
    let header_shapes = ui.painter().add(egui::Shape::Noop);
    let freeze = settings.freeze_name;
    // Where the frozen Name title's shapes are, from and to.
    let mut frozen_name: (Option<egui::layers::ShapeIdx>, Option<egui::layers::ShapeIdx>) = (None, None);
    {
        let (hrect, _) = ui.allocate_exact_size(
            egui::vec2(ui.available_width(), HEADER_H),
            egui::Sense::hover(),
        );
        ui.set_clip_rect(clip_before.intersect(hrect));
        let header_clip = ui.clip_rect();
        let hrect = egui::Rect::from_min_size(egui::pos2(hrect.min.x - scroll_x, hrect.min.y), egui::vec2(content_w, HEADER_H));
        // Name staying put (`freezeName`): where the list's left edge is, whatever the scroll; the
        // other titles pass under it, cut off at its right edge.
        let cols = Cols::layout(hrect.min.x, widths.name, &widths.cells).frozen(if freeze { scroll_x } else { 0.0 });
        let cells_clip = if freeze { header_clip.intersect(egui::Rect::everything_right_of(cols.name_end())) } else { header_clip };
        let spec = tab.listing.sort;
        let font = egui::TextStyle::Body.resolve(ui.style());
        let col = theme.text.gamma_multiply(0.7);

        // A column being moved by its title: which, from where it was taken.
        let moving_id = ui.id().with(("col-move", pane_idx));
        let moving: Option<crate::columns::Column> = ui.ctx().data(|d| d.get_temp(moving_id));
        let pointer_x = ui.ctx().pointer_interact_pos().map(|p| p.x);
        // Where a moved column would go: before the first column whose middle is right of the
        // pointer, or last.
        let drop_at = |x: f32| cols.cells.iter().position(|&(_, left, w)| x < left + w * 0.5).unwrap_or(cols.cells.len());

        // Each title: where, what it says, what a click sorts by (none: it does not sort), how
        // it is aligned, and the column (none: Name, which stays first).
        let name_rect = egui::Rect::from_min_max(egui::pos2(cols.name_left, hrect.min.y), egui::pos2(cols.name_end(), hrect.max.y));
        let mut titles = vec![(name_rect, "Name", Some(SortKey::Name), egui::Align2::LEFT_CENTER, None)];
        for &(c, left, w) in &cols.cells {
            let rect = egui::Rect::from_min_max(egui::pos2(left, hrect.min.y), egui::pos2(left + w, hrect.max.y));
            // Usage is each entry's share of the sizes, so it sorts as Size does.
            let key = match c {
                crate::columns::Column::Size | crate::columns::Column::Usage => Some(SortKey::Size),
                crate::columns::Column::Modified => Some(SortKey::Modified),
                c if c.sortable() => Some(SortKey::Extra(c)),
                _ => None,
            };
            let align = if c.right_aligned() { egui::Align2::RIGHT_CENTER } else { egui::Align2::LEFT_CENTER };
            titles.push((rect, c.title(), key, align, Some(c)));
        }
        // Right-click on the titles, or beside them: which columns to show.
        let titles_menu = |ui: &mut egui::Ui| {
            column_menu(ui, settings);
            ui.separator();
            groups_toggle(ui, groups_menu, view);
        };
        ui.interact(ui.clip_rect(), ui.id().with(("hdr-bg", pane_idx)), egui::Sense::click()).context_menu(titles_menu);
        for (rect, label, key, align, column) in titles {
            let sense = if column.is_some() { egui::Sense::click_and_drag() } else { egui::Sense::click() };
            // The frozen Name's shapes are left where they are when the titles follow the scroll.
            let first_shape = ui.painter().add(egui::Shape::Noop);
            if column.is_none() {
                frozen_name.0 = Some(first_shape);
            }
            ui.set_clip_rect(if column.is_some() { cells_clip } else { header_clip });
            // Under the frozen Name a title is not there to click.
            let hit = if column.is_some() { rect.intersect(cells_clip) } else { rect };
            let resp = ui.interact(if hit.is_positive() { hit } else { egui::Rect::NOTHING }, ui.id().with(("hdr", pane_idx, label)), sense);
            resp.context_menu(titles_menu);
            if resp.hovered() && moving.is_none() && key.is_some() {
                ui.painter().rect_filled(rect, 2.0, theme.accent.gamma_multiply(0.18));
            }
            if resp.clicked() {
                if let Some(key) = key {
                    resort = Some(key);
                }
            }
            if let Some(c) = column {
                if resp.drag_started_by(egui::PointerButton::Primary) {
                    ui.ctx().data_mut(|d| d.insert_temp(moving_id, c));
                }
                if resp.drag_stopped() && moving == Some(c) {
                    ui.ctx().data_mut(|d| d.remove::<crate::columns::Column>(moving_id));
                    if let Some(x) = pointer_x {
                        let mut order: Vec<crate::columns::Column> = cols.cells.iter().map(|e| e.0).collect();
                        let from = order.iter().position(|&o| o == c).unwrap_or(0);
                        let mut to = drop_at(x);
                        if to > from {
                            to -= 1;
                        }
                        if to != from {
                            order.remove(from);
                            order.insert(to, c);
                            crate::colstate::set_order(&order);
                            interacted = true;
                        }
                    }
                }
            }
            // The one being moved is drawn under the pointer instead of in its place.
            let lifted = column.is_some() && column == moving;
            let anchor = match align {
                egui::Align2::LEFT_CENTER => egui::pos2(rect.min.x + 2.0, rect.center().y),
                _ => egui::pos2(rect.max.x - 6.0, rect.center().y),
            };
            let galley = ui.painter().text(anchor, align, label, font.clone(), if lifted { col.gamma_multiply(0.35) } else { col });
            // Sort direction as a painted triangle, theme fonts lack the arrow code points.
            // Usage sorts by size, but the mark stays on Size.
            if key == Some(spec.key) && label != "Usage" {
                let mark = egui::Rect::from_center_size(
                    egui::pos2(galley.right() + 8.0, rect.center().y),
                    egui::vec2(12.0, 12.0),
                );
                glyph::paint(
                    ui.painter(),
                    mark,
                    if spec.ascending { Glyph::Up } else { Glyph::ChevronDown },
                    theme.accent_text,
                );
            }
            if column.is_none() {
                frozen_name.1 = Some(ui.painter().add(egui::Shape::Noop));
            }
        }
        ui.set_clip_rect(header_clip);
        // While a title is moved: it follows the pointer, and a line shows where it would go.
        if let (Some(c), Some(x)) = (moving, pointer_x) {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
            let at = drop_at(x);
            let line_x = cols.cells.get(at).map_or(cols.end(), |e| e.1);
            ui.painter().line_segment(
                [egui::pos2(line_x, hrect.min.y + 2.0), egui::pos2(line_x, hrect.max.y - 2.0)],
                egui::Stroke::new(2.0, theme.accent),
            );
            let float = egui::Rect::from_center_size(egui::pos2(x, hrect.center().y), egui::vec2(title_width(ui, c), HEADER_H - 4.0));
            ui.painter().rect_filled(float, 3.0, theme.accent.gamma_multiply(0.3));
            ui.painter().text(float.center(), egui::Align2::CENTER_CENTER, c.title(), font.clone(), theme.text);
            if !ui.input(|i| i.pointer.primary_down()) {
                ui.ctx().data_mut(|d| d.remove::<crate::columns::Column>(moving_id));
            }
        }

        // Every divider resizes the column on its left, Name's included and the last column's
        // by its own right edge, so the ones after it move along. A double click makes the
        // column automatic again, or with manual widths fits it to the folder.
        let mut grips: Vec<(Option<crate::columns::Column>, f32, f32)> = vec![(None, cols.name_end(), cols.name_w)];
        grips.extend(cols.cells.iter().map(|&(c, left, w)| (Some(c), left + w, w)));
        for (column, x, w) in grips {
            let handle = egui::Rect::from_min_max(egui::pos2(x - 3.0, hrect.min.y), egui::pos2(x + 3.0, hrect.max.y));
            let hr = ui.interact(handle, ui.id().with(("colgrip", pane_idx, column)), egui::Sense::click_and_drag());
            if hr.hovered() || hr.dragged() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
                ui.painter().rect_filled(handle, 0.0, theme.accent.gamma_multiply(0.5));
            }
            let least = column.map_or(MIN_NAME_W, |c| title_width(ui, c));
            if hr.double_clicked() {
                let fitted_w = match column {
                    None => fit.name,
                    Some(c) => fit.cells.iter().find(|e| e.0 == c).map_or(least, |e| e.1),
                };
                width_change = Some((column, manual.then_some(fitted_w.min(MAX_COL_W))));
            } else if hr.dragged() {
                width_change = Some((column, Some((w + hr.drag_delta().x).clamp(least, MAX_COL_W))));
            }
        }
    }
    ui.set_clip_rect(clip_before);
    let header_end = ui.painter().add(egui::Shape::Noop);
    match width_change {
        // Manual widths are the pane's, written back at the end; automatic ones the folder's.
        Some(change) if !manual => {
            let key = change.0.map_or(crate::colstate::NAME, |c| c.id());
            crate::colstate::set_width(&tab.listing.path, key, change.1);
        }
        _ => {}
    }
    if let Some(key) = resort {
        let spec = &mut tab.listing.sort;
        if spec.key == key {
            spec.ascending = !spec.ascending;
        } else {
            spec.key = key;
            spec.ascending = key.first_ascending();
        }
        tab.listing.apply_sort();
        interacted = true;
    }
    ui.separator();

    match tab.listing.state {
        ListingState::Error => {
            listing_error(ui, tab, view);
            return interacted;
        }
        ListingState::Loading if tab.listing.entries.is_empty() => {
            ui.weak("Loading…");
            return interacted;
        }
        _ => {}
    }
    only_hidden_hint(ui, tab, show_hidden);

    // Visible = filtered view; indices map into the tab's index space (`Tab::entry`): its
    // listing, and in the tree the rows of the open folders, each with its depth.
    let filter = tab.typeahead.to_lowercase();
    let kind = tab.kind;
    let (visible, depths) = shown_rows(tab, show_hidden, &filter, kind, view.chooser);
    // Show in Groups: the titles among the rows (`groups`).
    let arranged = if groups_on && !tree_on {
        crate::groups::arrange(&tab.listing.entries, &visible, tab.listing.sort, crate::model::folders_first(), &crate::groups::folded(ui.ctx(), &tab.listing.path), 1)
    } else {
        None
    };
    let (visible, groups) = match arranged {
        Some(g) => (g.rows, g.groups),
        None => (visible, Vec::new()),
    };

    let mut open_dir: Option<PathBuf> = None;
    let mut open_file: Option<PathBuf> = None;
    let mut new_tab: Option<PathBuf> = None;

    // Arrow-key browsing; anchor position in the visible order is "where we are".
    // Launched pointing at a file: select and reveal it the first frame it is actually in
    // the list. Name-keyed, so it survives sorting and the streaming order of the listing.
    if let Some(name) = tab.pending_reveal.clone() {
        if let Some(vi) = visible
            .iter()
            .position(|&ei| tab.entry(ei).is_some_and(|e| e.name == name))
        {
            // Marked already, with others: several were asked for (`Workspace::carry_out`).
            if !tab.selection.contains(&name) {
                tab.selection.clear();
                tab.selection.insert(name.clone());
            }
            tab.select_anchor = Some(name);
            tab.select_cursor = None;
            tab.focus_cursor = None;
            tab.scroll_to = Some(vi);
            tab.pending_reveal = None;
        }
    }
    mark_first(tab, &visible, view);
    let folder_menu_key = is_active && menu_key(ui, tab, &visible, view);
    // A group's title the keyboard is on, while nothing is marked.
    let title_vi = group_title_at(tab, &visible, &groups);
    let current_vi = title_vi.or_else(|| keyboard_position(tab, &visible));
    let page = (ui.available_height() / row_h).floor().max(1.0) as usize;
    if let Some((vi, mode)) = keyboard_nav(ui, is_active && !view.modal_open, visible.len(), current_vi, 1, page) {
        // Past the titles, except that a plain arrow stops on one to fold it.
        let vi = if groups.is_empty() { Some(vi) } else { crate::groups::land(&visible, 1, current_vi, vi, mode == NavMode::Select) };
        if let Some(vi) = vi {
            match (crate::groups::header(visible[vi]), mode) {
                (Some(g), _) => {
                    tab.selection.clear();
                    tab.select_anchor = None;
                    tab.select_cursor = None;
                    tab.focus_cursor = None;
                    tab.group_cursor = Some(groups[g].label.clone());
                    tab.scroll_to = Some(vi);
                }
                (None, NavMode::Range) => select_range_to(tab, &visible, vi),
                (None, NavMode::ExtendRange) => extend_range_to(tab, &visible, vi),
                (None, NavMode::Focus) => focus_index(tab, &visible, vi),
                (None, NavMode::Select) => select_index(tab, &visible, vi),
            }
        }
        interacted = true;
    }
    // On a title: Left folds the group, Right unfolds it, Enter turns it over.
    let title_vi = group_title_at(tab, &visible, &groups);
    if let Some(g) = title_vi.and_then(|vi| crate::groups::header(visible[vi])) {
        if is_active && !ui.ctx().text_edit_focused() && !view.modal_open {
            let fold = ui.input_mut(|i| {
                if i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowLeft) {
                    Some(Some(true))
                } else if i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowRight) {
                    Some(Some(false))
                } else if i.consume_key(egui::Modifiers::NONE, egui::Key::Enter) {
                    Some(None)
                } else {
                    None
                }
            });
            if let Some(fold) = fold {
                crate::groups::set_folded(ui.ctx(), &tab.listing.path, &groups[g].label, fold);
                interacted = true;
            }
        }
    }
    // In the list Left and Right walk the tree, as in yazi: Right into the marked folder, Left
    // up to the parent with the folder left marked. A file is never opened by an arrow, only by
    // Enter. (The grid's arrows move the selection sideways instead.) In the tree they open and
    // close the folders in place and walk their levels (`tree::arrow`).
    if is_active && !ui.ctx().text_edit_focused() && !view.modal_open {
        let (left, right) = ui.input(|i| (i.modifiers.is_none() && i.key_pressed(egui::Key::ArrowLeft), i.modifiers.is_none() && i.key_pressed(egui::Key::ArrowRight)));
        if tree_on && (left || right) && current_vi.is_some() {
            use crate::tree::Arrow;
            let at = |v: usize| visible.get(v).and_then(|&ei| tab.entry(ei));
            let went = crate::tree::arrow(
                &depths,
                |v| at(v).is_some_and(|e| e.is_dir),
                |v| at(v).is_some_and(|e| tab.tree.shows_contents(&e.path)),
                current_vi.unwrap_or(0),
                right,
            );
            match went {
                Arrow::Open(v) | Arrow::Close(v) => turn = at(v).map(|e| (e.path.clone(), matches!(went, Arrow::Open(_)), false)),
                Arrow::To(v) => select_index(tab, &visible, v),
                Arrow::Up => tab.up(),
                Arrow::Nothing => {}
            }
            interacted = true;
        } else if right {
            if let Some(entry) = current_vi.and_then(|vi| visible.get(vi)).and_then(|&ei| tab.entry(ei)).filter(|e| e.is_dir) {
                open_dir = Some(entry.path.clone());
            }
        } else if left {
            tab.up();
            interacted = true;
        }
    }
    // `*` (seen by the pane, `show_pane`): every level under the folder at the keys.
    if std::mem::take(&mut tab.tree.star) && tree_on {
        if let Some(e) = current_vi.and_then(|vi| visible.get(vi)).and_then(|&ei| tab.entry(ei)).filter(|e| e.is_dir) {
            turn = Some((e.path.clone(), true, true));
        }
    }
    if is_active {
        interacted |= handle_shortcuts(ui, tab, view, &visible);
    }

    // The background is registered BEFORE the rows, so rows sit above it in the hit-test and
    // right-clicking an entry never reaches it. Its menu is shown after the rows instead,
    // because a row can ask for it too (see `folder_menu_from_row`).
    let bg = ui.interact(
        ui.available_rect_before_wrap(),
        ui.id().with(("list-bg", pane_idx, tab_idx)),
        // Drag as well as click: empty space is where rubber-band selection starts.
        egui::Sense::click_and_drag(),
    );
    // Set by a right-click in a row's Size or Modified column, which opens the folder menu.
    let mut folder_menu_from_row = false;
    // A drag is over a row's Size or Modified column: the drop goes into this folder, which is
    // outlined to say so.
    let mut drop_here = false;

    let ppp = ui.ctx().pixels_per_point();
    let mut area = egui::ScrollArea::both()
        // Without a salt every pane shares one scroll state, so they all scrolled together.
        .id_salt(("list", pane_idx, tab_idx))
        .auto_shrink([false, false]);
    // Reveal the keyboard selection: virtualized rows cannot use scroll_to_rect, so the
    // offset is computed from the row index instead.
    if let Some(vi) = tab.scroll_to.take() {
        let viewport_h = ui.available_height();
        // Clamp against BOTH ends. egui clamps a stored offset only at frame end, so an
        // out-of-range offset renders for one frame first, and the virtualized rows are
        // chosen from it, so the whole list appeared scrolled down for that frame and
        // snapped back the next. With arrow keys held, that alternated every repeat: a
        // visible flicker whenever the selection sat below the viewport's midpoint (for a
        // list that fits on screen, the max is 0 and ANY centering target overshoots).
        // show_rows places a row every row_h PLUS the item spacing; counting row_h alone put
        // the target a little higher with every row and capped the scroll short of the end,
        // so near the bottom of a long folder the selection ran out of view.
        let gap = ui.spacing().item_spacing.y;
        let stride = row_h + gap;
        let max_scroll = (visible.len() as f32 * stride - gap - viewport_h).max(0.0);
        let target =
            (vi as f32 * stride - viewport_h * 0.5 + row_h * 0.5).clamp(0.0, max_scroll);
        start_smooth_scroll(ui, ("list", pane_idx, tab_idx), target, viewport_h, settings.animations);
        area = area.vertical_scroll_offset(target);
    }
    if let Some(at) = smooth_scroll(ui, ("list", pane_idx, tab_idx)) {
        area = area.vertical_scroll_offset(at);
    }
    // The marking glides to its new row instead of jumping there (`glide_row`).
    let glide_at = glide_entry(ui.ctx(), pane_idx, tab_idx, tab, &visible, 1, settings.animations);
    // The tree's folders opening or closing, where they are in the visible order: the rows under
    // each and after it are lifted toward where they stood while it was closed (`Fold`).
    let folds: Vec<Fold> = {
        let most = (ui.available_height() / row_h).ceil() as usize + 1;
        let mut folds: Vec<Fold> = turning
            .iter()
            .filter(|(_, &shown)| shown < 1.0)
            .filter_map(|(path, &shown)| {
                let at = visible.iter().position(|&ei| tab.entry(ei).is_some_and(|e| &e.path == path))?;
                let rows = depths[at + 1..].iter().take_while(|&&d| d > depths[at]).count();
                (rows > 0).then_some(Fold { at, rows, shown, most })
            })
            .collect();
        folds.sort_by_key(|f| f.at);
        folds
    };
    // A change to the folder: new rows light up, gone ones fade, the rest slide (`ListMotion`).
    let mut motion = ListMotion::new(
        ui.ctx(),
        tab,
        |e| (show_hidden || !e.hidden) && entry_matches(e, crate::tree::own_name(&e.name, tree_on), &filter, kind, view.chooser),
        egui::vec2(0.0, row_h + ui.spacing().item_spacing.y),
        1,
        settings.animations,
        folds,
    );
    let scroll_out = area.show_rows(ui, row_h, visible.len(), |ui, range| {
            // Held for the gliding marking: painted under the rows once their places are known.
            let glide_slot = ui.painter().add(egui::Shape::Noop);
            let mut glide_rows = None;
            // A row senses DRAG only across its Name column. Beyond that, the Size and
            // Modified columns, it senses click alone, so egui hands the drag to the
            // background instead and a rubber band can start there. Without this a folder
            // filled top to bottom offers no empty space at all, and every band attempt
            // turns into a drag-and-drop of whatever row was under the cursor.
            //
            // Every row shares the same x-extent, so the boundary is computed once here
            // rather than per row.
            let row_w = content_w;
            // Name staying put (`freezeName`): as far right as the list has scrolled.
            let row_freeze = |left: f32, clip: egui::Rect| if freeze { (clip.min.x - left).max(0.0) } else { 0.0 };
            let split_x = Cols::layout(ui.cursor().min.x, widths.name, &widths.cells).frozen(row_freeze(ui.cursor().min.x, ui.clip_rect())).name_end();
            // While the button is down, judge by where the press STARTED. Using the live
            // hover position would flip the sense mid-drag as the cursor crossed into the
            // Size column, cancelling a drag-and-drop halfway through.
            let probe_x = ui
                .input(|i| i.pointer.press_origin().or(i.pointer.hover_pos()))
                .map(|p| p.x);
            let name_area = probe_x.is_some_and(|x| x < split_x);

            // Folds in the tree lift rows into view from below the last one shown.
            let extra = motion.as_ref().map_or(0, ListMotion::extra_rows);
            for vi in range.start..(range.end + extra).min(visible.len()) {
                let ei = visible[vi];
                if let Some(g) = crate::groups::header(ei) {
                    let focused = is_active && title_vi == Some(vi);
                    if group_title(ui, egui::vec2(row_w, row_h), &groups[g], focused, theme).clicked() {
                        crate::groups::set_folded(ui.ctx(), &tab.listing.path, &groups[g].label, None);
                        tab.group_cursor = Some(groups[g].label.clone());
                        tab.selection.clear();
                        tab.select_anchor = None;
                        tab.select_cursor = None;
                        tab.focus_cursor = None;
                        interacted = true;
                    }
                    continue;
                }
                // A menu action or rename commit earlier THIS frame may have reloaded the
                // tab, emptying `entries` while `visible` still holds stale indices, and
                // indexing them would panic (reproduced: New Folder crashed the app here).
                let Some(entry) = tab.entry(ei) else { continue };
                index_tags(view, tab, entry);
                let depth = depths.get(vi).copied().unwrap_or(0);
                let selected = tab.selection.contains(&entry.name);
                if let Some(m) = motion.as_mut() {
                    let at = egui::Rect::from_min_size(ui.cursor().min, egui::vec2(row_w, row_h));
                    m.mark(ui, vi, &entry.name, at);
                }

                let (rect, resp) = ui.allocate_exact_size(
                    egui::vec2(row_w, row_h),
                    if name_area {
                        egui::Sense::click_and_drag()
                    } else {
                        egui::Sense::click()
                    },
                );
                // contains_pointer, NOT hovered: egui documents that a widget being dragged
                // stays the only hovered one even after the pointer leaves it, so during a
                // drag the highlight stuck to the row you grabbed and the folder under the
                // cursor never lit up. contains_pointer is what egui itself recommends for
                // drag-and-drop targets. The drop below reads this same binding, so what is
                // highlighted and what receives the drop cannot disagree.
                let hovered = resp.contains_pointer();
                let gliding = glide_at.is_some_and(|(_, to)| to == vi);
                if glide_at.is_some() && glide_rows.is_none() {
                    let stride = row_h + ui.spacing().item_spacing.y;
                    glide_rows = Some((rect.x_range(), rect.min.y - vi as f32 * stride, stride));
                }
                let bg = match (selected && !gliding, hovered) {
                    (true, true) => Some(theme.accent.gamma_multiply(0.42)),
                    (true, false) => Some(theme.accent.gamma_multiply(0.30)),
                    (false, true) => Some(theme.accent.gamma_multiply(0.18)),
                    (false, false) if !selected && settings.alternating_rows && vi % 2 == 1 => {
                        Some(alternating_row_fill(theme))
                    }
                    (false, false) => None,
                };
                if let Some(bg) = bg {
                    ui.painter().rect_filled(rect, 2.0, bg);
                }
                if is_active && tab.focus_cursor.as_deref() == Some(entry.name.as_str()) {
                    ui.painter().rect_stroke(rect.shrink(0.5), 2.0, egui::Stroke::new(1.5, theme.accent), egui::StrokeKind::Inside);
                }

                // icon + name | size | modified, same Cols geometry as the header
                let fdx = row_freeze(rect.min.x, ui.clip_rect());
                let cols = Cols::layout(rect.min.x, widths.name, &widths.cells).frozen(fdx);
                // In the tree the Name column is indented a step per level, with the triangle of
                // a folder in the step before its icon.
                let indent = if tree_on { (depth + 1) as f32 * step } else { 0.0 };
                let icon_rect = egui::Rect::from_min_size(
                    egui::pos2(cols.name_left + indent, rect.min.y + (row_h - icon_sz) / 2.0),
                    egui::vec2(icon_sz, icon_sz),
                );
                // Cut, waiting to be pasted: faded, as other file managers show it.
                let ghost = if view.cut.contains(&entry.path) { CUT_ALPHA } else { 1.0 };
                if tree_on && entry.is_dir {
                    let slot = egui::Rect::from_min_size(egui::pos2(cols.name_left + depth as f32 * step, rect.min.y), egui::vec2(step, row_h));
                    let hit = ui.interact(slot, ui.id().with(("tree-turn", &entry.path)), egui::Sense::click());
                    let open = tab.tree.is_open(&entry.path);
                    let state = tab.tree.state(&entry.path);
                    let error = tab.tree.error(&entry.path);
                    let mark = egui::Rect::from_center_size(slot.center(), egui::vec2(16.0, 16.0));
                    if open && state == Some(ListingState::Loading) {
                        // Being read: a small spinner where the triangle goes, until it is in.
                        egui::Spinner::new().size(11.0).color(theme.text.gamma_multiply(0.6)).paint_at(ui, mark);
                    } else {
                        let shown = turning.get(&entry.path).copied().unwrap_or(if open && state == Some(ListingState::Ready) { 1.0 } else { 0.0 });
                        // A folder that cannot be read keeps its triangle closed and dimmed, and
                        // says why under the pointer.
                        let strength = if error.is_some() { 0.3 } else if hit.hovered() { 1.0 } else { 0.7 };
                        glyph::disclosure(ui.painter(), mark, shown, theme.text.gamma_multiply(strength * ghost));
                    }
                    if let Some(why) = error {
                        hit.clone().on_hover_text(format!("Cannot be read: {why}"));
                    }
                    if hit.clicked() {
                        // Shift opens every level under it, as `*` does.
                        let all = ui.input(|i| i.modifiers.shift);
                        turn = Some((entry.path.clone(), all || !tab.tree.shows_contents(&entry.path), all));
                        interacted = true;
                    }
                }
                if let Some(tex) = icons.get_for_entry(
                    ui.ctx(),
                    &entry.path,
                    entry.is_dir,
                    icon_sz,
                    ppp,
                    theme.icon_tint,
                ) {
                    ui.painter().image(
                        tex,
                        icon_rect,
                        egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                        egui::Color32::WHITE.gamma_multiply(ghost),
                    );
                }
                if entry.is_symlink {
                    link_badge(ui.painter(), icon_rect, theme, ghost, entry.meta.broken_link);
                }
                if !entry.is_dir && crate::paper::is_up(&entry.path) {
                    wallpaper_badge(ui.painter(), icon_rect, theme, ghost);
                }

                let text_col = if entry.hidden { theme.text.gamma_multiply(0.6) } else { theme.text }.gamma_multiply(ghost);
                let font = egui::TextStyle::Body.resolve(ui.style());
                let name_left = icon_rect.max.x + 6.0;
                // Where the name is drawn: clicking it (and nothing else in the row) renames.
                let name_text_rect = name_text(
                    ui.painter(),
                    egui::pos2(name_left, rect.center().y),
                    egui::Align2::LEFT_CENTER,
                    crate::text::elide_end(ui, crate::tree::own_name(&entry.name, tree_on), cols.name_end() - 6.0 - name_left),
                    font.clone(),
                    text_col,
                    entry.is_symlink,
                );
                // Found inside the file: the line it is on, dimmed after the name, in the room
                // the Name column has left.
                if let Some((line, text)) = &entry.meta.hit {
                    let left = name_text_rect.max.x + 12.0;
                    let room = cols.name_end() - 6.0 - left;
                    if room > 40.0 {
                        let shown = crate::text::elide_end(ui, &format!("{line}: {text}"), room);
                        ui.painter().text(egui::pos2(left, rect.center().y), egui::Align2::LEFT_CENTER, shown, font.clone(), theme.text.gamma_multiply(0.5 * ghost));
                    }
                }
                // Every column after Name, in its order. Size shows a folder's size only when
                // they are added up (`folderSizes`), "…" until it is. A row in a folder open in
                // the tree belongs to that folder: its Usage is its share there, and its Git
                // state is that folder's to say.
                let own_folder = match entry.path.parent() {
                    Some(p) if depth > 0 => p,
                    _ => tab.listing.path.as_path(),
                };
                // The columns pass under a frozen Name, cut off at its right edge, with a line there.
                let row_clip = ui.clip_rect();
                if fdx > 0.0 {
                    ui.set_clip_rect(row_clip.intersect(egui::Rect::everything_right_of(cols.name_end())));
                    let x = cols.name_end();
                    ui.painter().line_segment([egui::pos2(x, rect.min.y), egui::pos2(x, rect.max.y)], egui::Stroke::new(1.0, theme.text.gamma_multiply(0.15)));
                }
                for &(c, left, w) in &cols.cells {
                    let cell = egui::Rect::from_min_max(egui::pos2(left, rect.min.y), egui::pos2(left + w, rect.max.y));
                    if c == crate::columns::Column::Usage {
                        let total = if depth > 0 { tab.tree.total(own_folder) } else { usage_total };
                        usage_bar(ui, cell, entry.size, total, theme, text_col);
                        continue;
                    }
                    let text = crate::columns::cell_text(c, entry, &settings.date_format, own_folder, git_stamp, true);
                    if text.is_empty() {
                        continue;
                    }
                    let (pos, align) = if c.right_aligned() {
                        (egui::pos2(cell.max.x - 6.0, rect.center().y), egui::Align2::RIGHT_CENTER)
                    } else {
                        (egui::pos2(cell.min.x + 2.0, rect.center().y), egui::Align2::LEFT_CENTER)
                    };
                    // A size keeps its unit when cut short; other text keeps its start.
                    let shown = if c == crate::columns::Column::Size { crate::text::elide_start(ui, &text, w - 8.0) } else { crate::text::elide_end(ui, &text, w - 8.0) };
                    let dim = if c == crate::columns::Column::Size { 0.8 } else { 0.6 };
                    // An HDR file's color stands out in the accent: the list's one mark of it.
                    let color = if c == crate::columns::Column::Color && crate::columns::hdr_state(entry, false) == Some(true) {
                        theme.accent_text.gamma_multiply(ghost)
                    } else {
                        text_col.gamma_multiply(dim)
                    };
                    ui.painter().text(pos, align, shown, font.clone(), color);
                }
                ui.set_clip_rect(row_clip);

                let entry_name = entry.name.clone();
                let entry_is_dir = entry.is_dir;
                let entry_path = entry.path.clone();

                // Inline rename overlays the name area of its row.
                if matches!(&tab.renaming, Some((orig, _)) if *orig == entry_name) {
                    let edit_rect = egui::Rect::from_min_max(
                        egui::pos2(icon_rect.max.x + 4.0, rect.min.y + 1.0),
                        egui::pos2(cols.name_end() - 6.0, rect.max.y - 1.0),
                    );
                    rename_editor(ui, tab, edit_rect, view);
                }

                // --- drag and drop ---
                if resp.drag_started_by(egui::PointerButton::Primary) || resp.drag_started_by(egui::PointerButton::Secondary) {
                    let mut paths = Vec::new();
                    if !tab.selection.contains(&entry_name) {
                        tab.selection.clear();
                        tab.selection.insert(entry_name.clone());
                        tab.select_anchor = Some(entry_name.clone());
                        tab.select_cursor = None;
                        tab.focus_cursor = None;
                    }
                    for name in &tab.selection {
                        if let Some(e) = tab.find(name) {
                            paths.push(e.path.clone());
                        }
                    }
                    let paths = outermost(paths);
                    let secondary = resp.drag_started_by(egui::PointerButton::Secondary);
                    // Out of an archive: what is dragged is unpacked first, and dropped as copies.
                    let paths = if crate::archive::split(tab.path()).is_some() { crate::archive::materialize(&paths).0 } else { paths };
                    ui.ctx().memory_mut(|m| m.data.insert_temp(egui::Id::new("dnd"), DragPayload { source_paths: paths, secondary }));
                }

                // A drop on a folder's NAME goes into it; in the Size and Modified columns it
                // goes into the folder this pane shows, the same split as for right-clicks. A
                // list full of folders would otherwise leave nowhere to drop "here".
                if dragging(ui) && hovered {
                    let on_name = ui.input(|i| i.pointer.hover_pos()).is_some_and(|p| p.x < split_x);
                    let into_row = entry_is_dir && on_name;
                    // On a file's name nothing happens, as before.
                    let into_here = !on_name;
                    if into_row {
                        ui.painter().rect_filled(rect, 2.0, theme.accent.gamma_multiply(0.5));
                        mark_drop_target(ui, &entry_path);
                    } else if into_here {
                        drop_here = true;
                    }
                    if ui.input(|i| i.pointer.any_released()) {
                        if into_row {
                            drop_into(ui, view, &entry_path);
                        } else if into_here {
                            drop_into(ui, view, tab.path());
                        }
                    }
                }

                // --- interactions ---
                // A right-click in the Size or Modified column opens the FOLDER menu. In a
                // folder filled top to bottom the only empty space left is the thin gap between
                // rows, too thin to hit, so New Folder, New File and Paste were close to
                // unreachable. The Name column is the file; the columns to its right belong to
                // the folder, the same split that already hands a drag there to the background.
                let on_name = resp.interact_pointer_pos().is_some_and(|p| p.x < split_x);
                if resp.secondary_clicked() {
                    interacted = true;
                    if on_name {
                        fix_selection_for_context(tab, &entry_name);
                    } else {
                        // Selection is left alone, as it is for a right-click on real empty
                        // space: the folder menu does not act on it.
                        folder_menu_from_row = true;
                    }
                }
                // Response::context_menu would open on ANY secondary click, so the open decision
                // is spelled out: the same rules egui uses, but only for the Name column.
                let entry_menu = if resp.secondary_clicked() {
                    Some(egui::SetOpenCommand::Bool(on_name))
                } else if resp.clicked() {
                    Some(egui::SetOpenCommand::Bool(false))
                } else {
                    None
                };
                let key_at = (tab.menu_for.as_deref() == Some(entry_name.as_str())).then(|| {
                    tab.menu_for = None;
                    egui::pos2(resp.rect.left() + 28.0, resp.rect.bottom())
                });
                context_popup(&resp, entry_menu, key_at, |ui| entry_context_menu(ui, tab, &entry_name, entry_is_dir, view));

                if resp.clicked() && tab.second_click(&entry_path) {
                    // Cancels the rename the first press of this double-click armed.
                    tab.rename_armed = None;
                    if entry_is_dir {
                        open_dir = Some(entry_path.clone());
                    } else {
                        open_file = Some(entry_path.clone());
                    }
                } else if resp.middle_clicked() && entry_is_dir && view.chooser.is_none() {
                    new_tab = Some(entry_path.clone());
                } else if resp.clicked() {
                    interacted = true;
                    let mods = ui.input(|i| i.modifiers);
                    // Clicking the NAME of a file that is already the only selection starts
                    // an inline rename, as in Dolphin. Only the name's own text counts: the
                    // icon, the space after the name and the other columns re-select without
                    // renaming.
                    let rearm = view.chooser.is_none()
                        && !mods.ctrl
                        && !mods.shift
                        && tab.renaming.is_none()
                        && tab.press_settled
                        && tab.selection.len() == 1
                        && tab.selection.contains(&entry_name)
                        && resp.interact_pointer_pos().is_some_and(|p| name_text_rect.expand(2.0).contains(p));
                    tab.rename_armed =
                        rearm.then(|| (entry_name.clone(), std::time::Instant::now()));
                    if mods.ctrl {
                        if !tab.selection.remove(&entry_name) {
                            tab.selection.insert(entry_name.clone());
                        }
                        tab.select_anchor = Some(entry_name.clone());
                        tab.select_cursor = None;
                        tab.focus_cursor = None;
                    } else if mods.shift {
                        // Range from the anchor to here within the visible order.
                        select_range_to(tab, &visible, vi);
                    } else {
                        tab.selection.clear();
                        tab.selection.insert(entry_name.clone());
                        tab.select_anchor = Some(entry_name.clone());
                        tab.select_cursor = None;
                        tab.focus_cursor = None;
                    }
                }
            }
            if let Some(m) = &motion {
                m.finish(ui, theme.accent, |ui, e, r, shown| {
                    let cols = Cols::layout(r.min.x, widths.name, &widths.cells);
                    // In the tree a row's level is in its name, one step per folder.
                    let indent = if tree_on { (e.name.matches('/').count() + 1) as f32 * step } else { 0.0 };
                    let icon_rect = egui::Rect::from_min_size(
                        egui::pos2(cols.name_left + indent, r.min.y + (row_h - icon_sz) / 2.0),
                        egui::vec2(icon_sz, icon_sz),
                    );
                    if let Some(tex) = icons.get_for_entry(ui.ctx(), &e.path, e.is_dir, icon_sz, ppp, theme.icon_tint) {
                        let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
                        ui.painter().image(tex, icon_rect, uv, egui::Color32::WHITE.gamma_multiply(shown));
                    }
                    ui.painter().text(
                        egui::pos2(icon_rect.max.x + 6.0, r.center().y),
                        egui::Align2::LEFT_CENTER,
                        crate::tree::own_name(&e.name, tree_on),
                        egui::TextStyle::Body.resolve(ui.style()),
                        theme.text.gamma_multiply(shown),
                    );
                });
            }
            if let (Some((at, _)), Some((x, y0, stride))) = (glide_at, glide_rows) {
                let y = y0 + at.y * stride;
                let r = egui::Rect::from_x_y_ranges(x, y..=y + row_h);
                ui.painter().set(glide_slot, egui::Shape::rect_filled(r, 2.0, theme.accent.gamma_multiply(0.30)));
            }
        });

    {
        let dx = scroll_out.state.offset.x - scroll_x;
        if dx != 0.0 {
            let t = egui::emath::TSTransform::from_translation(egui::vec2(-dx, 0.0));
            ui.ctx().graphics_mut(|g| {
                let list = g.entry(ui.layer_id());
                let kept = match frozen_name {
                    (Some(a), Some(b)) if freeze => a.0..b.0,
                    _ => 0..0,
                };
                for i in header_shapes.0..header_end.0 {
                    if !kept.contains(&i) {
                        list.mutate_shape(egui::layers::ShapeIdx(i), |cs| cs.shape.transform(t));
                    }
                }
            });
        }
    }
    interacted |= fire_armed_rename(ui, tab);

    // Opens at the pointer for a right-click on real empty space OR in a row's Size or
    // Modified column. Only one popup is open per viewport and keeping one open never reopens it, so
    // showing this after the rows cannot steal a file menu a row just opened.
    let folder_menu = if bg.secondary_clicked() || folder_menu_from_row {
        Some(egui::SetOpenCommand::Bool(true))
    } else if bg.clicked() {
        Some(egui::SetOpenCommand::Bool(false))
    } else {
        None
    };
    let key_at = folder_menu_key.then(|| scroll_out.inner_rect.left_top() + egui::vec2(28.0, 28.0));
    context_popup(&bg, folder_menu, key_at, |ui| folder_context_menu(ui, tab, view));

    {
        let viewport = scroll_out.inner_rect;
        let scroll_y = scroll_out.state.offset.y;
        let content_top = viewport.min.y - scroll_y;
        let n = visible.len();
        interacted |= rubber_band(
            ui,
            &bg,
            &BandView { viewport, scroll_y, accent: theme.accent },
            tab,
            &visible,
            |band, out| {
                if row_h <= 0.0 {
                    return;
                }
                let lo = ((band.min.y - content_top) / row_h).floor().max(0.0) as usize;
                let hi = ((band.max.y - content_top) / row_h).ceil().max(0.0) as usize;
                for vi in lo..hi.min(n) {
                    out(vi);
                }
            },
        );

        // Clicking empty space deselects. ctrl/shift are the "I am adding to a selection"
        // modifiers everywhere else here, so they hold it, otherwise a mis-aimed ctrl+click
        // beside a row would throw away the selection it was meant to extend.
        if bg.clicked()
            && !ui.input(|i| i.modifiers.ctrl || i.modifiers.shift)
            && (!tab.selection.is_empty() || tab.focus_cursor.is_some())
        {
            tab.selection.clear();
            tab.select_anchor = None;
            tab.select_cursor = None;
            tab.focus_cursor = None;
            interacted = true;
        }
    }

    // The folder shown here is the target: outlined, so it is never a guess whether the drop
    // goes into it or into the folder under the pointer.
    if drop_here || (dragging(ui) && bg.hovered()) {
        mark_drop_target(ui, tab.path());
        ui.painter().rect_stroke(bg.rect.shrink(1.0), 3.0, egui::Stroke::new(2.0, theme.accent), egui::StrokeKind::Inside);
    }
    if bg.hovered() {
        if ui.input(|i| i.pointer.any_released()) {
            drop_into(ui, view, tab.path());
        }
        
        let dropped = if view.chooser.is_some() { Vec::new() } else { ui.input(|i| i.raw.dropped_files.clone()) };
        if !dropped.is_empty() {
            let mut paths = Vec::new();
            for f in dropped {
                paths.push(f.path().to_path_buf());
            }
            if !paths.is_empty() {
                let copy = ui.input(|i| i.modifiers.ctrl);
                view.actions.borrow_mut().push(Action::Drop { sources: paths, dest: tab.path().to_path_buf(), copy });
            }
        }
    }

    if let Some(p) = open_dir {
        tab.navigate(p);
        interacted = true;
    }
    if let Some(p) = open_file {
        // A disk image is mounted as a drive, an archive opens as a folder of its own
        // (`archive`), and other files open in their program.
        if mounts_as_drive(&p, tab, view) {
            view.actions.borrow_mut().push(Action::MountImage(p));
        } else if crate::archive::opens_as_folder(&p) && view.chooser.is_none() {
            tab.navigate(p);
        } else {
            view.actions.borrow_mut().push(Action::Activate(vec![p]));
        }
        interacted = true;
    }
    if let Some((folder, open, all)) = turn {
        tree_turn(ui.ctx(), pane_idx, pane.tab(), &folder, open, all, show_hidden, settings.animations);
    }
    if let Some(p) = new_tab {
        pane.open_tab(p);
        interacted = true;
    }
    // Manual widths dragged or fitted this frame are the pane's.
    if let (true, Some((column, Some(w)))) = (manual, width_change) {
        match column {
            None => pane.col_name_w = w,
            Some(crate::columns::Column::Size) => pane.col_size_w = w,
            Some(crate::columns::Column::Modified) => pane.col_modified_w = w,
            Some(c) => {
                pane.col_extra_w.insert(c, w);
            }
        }
        interacted = true;
    }
    interacted
}

/// Icon grid. Cell width follows the zoom; the label sits under the thumbnail.
/// Logical icon size at which folders switch from their icon to an image collage. Below
/// this, four tiles in one cell are too small to tell apart.
const FOLDER_PREVIEW_MIN_PX: f32 = 64.0;

/// The front of a folder, as shares of its icon's square: inside the outline of Vanta Round and
/// Vanta Sharp and on the face of Breeze's folders. Only the tab's own lines, at the upper left,
/// run through it.
const FOLDER_FACE: egui::Rect = egui::Rect { min: egui::pos2(0.15, 0.275), max: egui::pos2(0.85, 0.808) };

/// Where photo `i` of `n` goes on a folder drawn in `icon`, for a picture of `size`, with room
/// for its `border` inside the face. One has the whole face, two stand side by side, more are two
/// by two. They sit against the middle, so the space between them is the same both ways.
fn folder_tile(icon: egui::Rect, i: usize, n: usize, size: egui::Vec2, border: f32) -> egui::Rect {
    let at = |p: egui::Pos2| icon.min + p.to_vec2() * icon.size();
    let face = egui::Rect::from_min_max(at(FOLDER_FACE.min), at(FOLDER_FACE.max));
    let (cols, rows) = (n.clamp(1, 2), if n > 2 { 2 } else { 1 });
    let gap = icon.width() * 0.015;
    let cell = (face.size() - egui::vec2((cols - 1) as f32, (rows - 1) as f32) * gap) / egui::vec2(cols as f32, rows as f32);
    let (col, row) = (i % cols, i / cols);
    let cell = egui::Rect::from_min_size(face.min + egui::vec2(col as f32, row as f32) * (cell + egui::Vec2::splat(gap)), cell).shrink(border);
    let toward = |k: usize, of: usize| match (of, k) {
        (1, _) => egui::Align::Center,
        (_, 0) => egui::Align::Max,
        _ => egui::Align::Min,
    };
    let fitted = crate::preview::fit(cell, size.x as u32, size.y as u32).size();
    egui::Align2([toward(col, cols), toward(row, rows)]).align_size_within_rect(fitted, cell)
}

/// Two clicks within this are a double-click (egui's `max_double_click_delay`, set in main.rs).
pub const DOUBLE_CLICK: std::time::Duration = std::time::Duration::from_millis(500);

/// Turn an armed click into an inline rename once the double-click window has passed.
///
/// Shared by both views: renaming by clicking the name of an already-selected item is not a
/// list-view feature, it is how renaming works.
fn fire_armed_rename(ui: &egui::Ui, tab: &mut crate::panes::Tab) -> bool {
    let Some((name, armed_at)) = tab.rename_armed.clone() else { return false };
    let waited = armed_at.elapsed();
    // A little longer than the double-click time, as in Windows and Finder: a second click
    // within it opens the file (and cancels this), so only a click left alone renames.
    const ARM_DELAY: std::time::Duration = DOUBLE_CLICK.saturating_add(std::time::Duration::from_millis(50));
    if waited < ARM_DELAY {
        // Nothing else will wake us in a quiet window, ask for the frame explicitly.
        ui.ctx().request_repaint_after(ARM_DELAY - waited);
        return false;
    }
    tab.rename_armed = None;
    // Re-check: the selection may have moved on while we waited.
    if tab.renaming.is_some() || tab.selection.len() != 1 || !tab.selection.contains(&name) {
        return false;
    }
    tab.start_rename(&name);
    // The rows, and with them the rename editor, were drawn earlier THIS frame, so the
    // field first appears in the next one. Ask for it: otherwise the loop goes back to sleep
    // and the edit box stays invisible until some unrelated event happens to wake it, which
    // looked like "renaming only shows up once I move the mouse".
    ui.ctx().request_repaint();
    true
}

fn show_grid(
    ui: &mut egui::Ui,
    pane: &mut Pane,
    pane_idx: usize,
    is_active: bool,
    icons: &mut IconCache,
    view: &View,
) -> bool {
    let theme = view.theme;
    let show_hidden = pane.show_hidden;
    let zoom = pane.zoom;
    let tab_idx = pane.active_tab;
    let groups_on = pane.grouped();
    let groups_menu = (pane.groups, true);
    let tab = pane.tab();
    tab.groups_menu = groups_menu;
    let mut interacted = false;

    if tab.listing.state == ListingState::Error {
        listing_error(ui, tab, view);
        return interacted;
    }

    let filter = tab.typeahead.to_lowercase();
    let kind = tab.kind;
    let visible: Vec<usize> = tab
        .listing
        .entries
        .iter()
        .enumerate()
        .filter(|(_, e)| entry_visible(e, show_hidden, &filter, kind, view.chooser))
        .map(|(i, _)| i)
        .collect();
    only_hidden_hint(ui, tab, show_hidden);

    let pad = 10.0;
    let label_h = ui.text_style_height(&egui::TextStyle::Body) + 4.0;
    let cell_w = zoom + pad * 2.0;
    let cell_h = zoom + label_h + pad;
    let cols = ((ui.available_width() / cell_w).floor() as usize).max(1);
    // Show in Groups: each title on a row of its own, each group's last row filled out.
    let arranged = if groups_on {
        crate::groups::arrange(&tab.listing.entries, &visible, tab.listing.sort, crate::model::folders_first(), &crate::groups::folded(ui.ctx(), &tab.listing.path), cols)
    } else {
        None
    };
    let (visible, groups) = match arranged {
        Some(g) => (g.rows, g.groups),
        None => (visible, Vec::new()),
    };
    let rows = visible.len().div_ceil(cols);

    let mut open_dir = None;
    let mut open_file = None;
    let ppp = ui.ctx().pixels_per_point();
    let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));

    // Launched pointing at a file: select and reveal it the first frame it is actually in
    // the list. Name-keyed, so it survives sorting and the streaming order of the listing.
    if let Some(name) = tab.pending_reveal.clone() {
        if let Some(vi) = visible
            .iter()
            .position(|&ei| tab.entry(ei).is_some_and(|e| e.name == name))
        {
            // Marked already, with others: several were asked for (`Workspace::carry_out`).
            if !tab.selection.contains(&name) {
                tab.selection.clear();
                tab.selection.insert(name.clone());
            }
            tab.select_anchor = Some(name);
            tab.select_cursor = None;
            tab.focus_cursor = None;
            tab.scroll_to = Some(vi);
            tab.pending_reveal = None;
        }
    }
    mark_first(tab, &visible, view);
    let folder_menu_key = is_active && menu_key(ui, tab, &visible, view);
    let current_vi = keyboard_position(tab, &visible);
    let page = (ui.available_height() / cell_h).floor().max(1.0) as usize;
    if let Some((vi, mode)) = keyboard_nav(ui, is_active && !view.modal_open, visible.len(), current_vi, cols, page) {
        // Past the titles and the empty places that fill out a group's last row.
        let vi = if groups.is_empty() { Some(vi) } else { crate::groups::land(&visible, cols, current_vi, vi, false) };
        if let Some(vi) = vi {
            match mode {
                NavMode::Range => select_range_to(tab, &visible, vi),
                NavMode::ExtendRange => extend_range_to(tab, &visible, vi),
                NavMode::Focus => focus_index(tab, &visible, vi),
                NavMode::Select => select_index(tab, &visible, vi),
            }
        }
        interacted = true;
    }
    if is_active {
        interacted |= handle_shortcuts(ui, tab, view, &visible);
    }
    let bg = ui.interact(
        ui.available_rect_before_wrap(),
        ui.id().with(("grid-bg", pane_idx, tab_idx)),
        // Drag as well as click: empty space is where rubber-band selection starts.
        egui::Sense::click_and_drag(),
    );
    let key_at = folder_menu_key.then(|| bg.rect.left_top() + egui::vec2(28.0, 28.0));
    context_popup(&bg, right_click_opens(&bg), key_at, |ui| folder_context_menu(ui, tab, view));

    let mut area = egui::ScrollArea::vertical()
        .id_salt(("grid", pane_idx, tab_idx))
        .auto_shrink([false, false]);
    if let Some(vi) = tab.scroll_to.take() {
        let viewport_h = ui.available_height();
        let row = (vi / cols) as f32;
        // Clamped against both ends, see the list view for the one-frame-flicker this
        // prevents.
        // Rows sit cell_h plus the item spacing apart, as in the list view.
        let gap = ui.spacing().item_spacing.y;
        let stride = cell_h + gap;
        let max_scroll = (rows as f32 * stride - gap - viewport_h).max(0.0);
        let target =
            (row * stride - viewport_h * 0.5 + cell_h * 0.5).clamp(0.0, max_scroll);
        start_smooth_scroll(ui, ("grid", pane_idx, tab_idx), target, viewport_h, view.settings.animations);
        area = area.vertical_scroll_offset(target);
    }
    if let Some(at) = smooth_scroll(ui, ("grid", pane_idx, tab_idx)) {
        area = area.vertical_scroll_offset(at);
    }
    // The marking glides to its new cell, as in the list.
    let glide_at = glide_entry(ui.ctx(), pane_idx, tab_idx, tab, &visible, cols, view.settings.animations);
    // A change to the folder, as in the list: new cells light up, gone ones fade, the rest move.
    let spacing = ui.spacing().item_spacing;
    let mut motion = ListMotion::new(
        ui.ctx(),
        tab,
        |e| entry_visible(e, show_hidden, &filter, kind, view.chooser),
        egui::vec2(cell_w + spacing.x, cell_h + spacing.y),
        cols,
        view.settings.animations,
        Vec::new(),
    );
    let scroll_out = area.show_rows(ui, cell_h, rows, |ui, range| {
            let glide_slot = ui.painter().add(egui::Shape::Noop);
            // Where cell (0, 0) would stand, and how far apart cells are.
            let mut glide_cells: Option<(egui::Pos2, egui::Vec2)> = None;
            let first_row = range.start;
            for row in range {
                ui.horizontal(|ui| {
                    for col in 0..cols {
                        let Some(&ei) = visible.get(row * cols + col) else { break };
                        // A group's title across the row; the empty places after it and at the
                        // end of a group's last row are nothing.
                        if let Some(g) = crate::groups::header(ei) {
                            let w = cols as f32 * cell_w + (cols - 1) as f32 * ui.spacing().item_spacing.x;
                            if group_title(ui, egui::vec2(w, cell_h), &groups[g], false, theme).clicked() {
                                crate::groups::set_folded(ui.ctx(), &tab.listing.path, &groups[g].label, None);
                                interacted = true;
                            }
                            break;
                        }
                        if ei == crate::groups::BLANK {
                            break;
                        }
                        // Same stale-index guard as the list view (see there).
                        let Some(entry) = tab.listing.entries.get(ei) else { break };
                        index_tags(view, tab, entry);
                        let selected = tab.selection.contains(&entry.name);
                        if let Some(m) = motion.as_mut() {
                            let at = egui::Rect::from_min_size(ui.cursor().min, egui::vec2(cell_w, cell_h));
                            m.mark(ui, row * cols + col, &entry.name, at);
                        }

                        let (rect, resp) = ui
                            .allocate_exact_size(egui::vec2(cell_w, cell_h), egui::Sense::click_and_drag());
                        let gliding = glide_at.is_some_and(|(_, to)| to == row * cols + col);
                        if glide_at.is_some() && glide_cells.is_none() && row == first_row && col == 0 {
                            let gap = ui.spacing().item_spacing;
                            let stride = egui::vec2(cell_w + gap.x, cell_h + gap.y);
                            glide_cells = Some((rect.min - egui::vec2(0.0, row as f32 * stride.y), stride));
                        }
                        let bg = match (selected && !gliding, resp.hovered()) {
                            (true, true) => Some(theme.accent.gamma_multiply(0.42)),
                            (true, false) => Some(theme.accent.gamma_multiply(0.30)),
                            (false, true) => Some(theme.accent.gamma_multiply(0.18)),
                            (false, false) => None,
                        };
                        if let Some(bg) = bg {
                            ui.painter().rect_filled(rect, 3.0, bg);
                        }
                        if is_active && tab.focus_cursor.as_deref() == Some(entry.name.as_str()) {
                            ui.painter().rect_stroke(rect.shrink(0.5), 3.0, egui::Stroke::new(1.5, theme.accent), egui::StrokeKind::Inside);
                        }

                        let img_rect = egui::Rect::from_center_size(
                            egui::pos2(rect.center().x, rect.min.y + pad + zoom * 0.5),
                            egui::vec2(zoom, zoom),
                        );

                        // Cut, waiting to be pasted: faded, as other file managers show it.
                        let tint = egui::Color32::WHITE.gamma_multiply(if view.cut.contains(&entry.path) { CUT_ALPHA } else { 1.0 });
                        // A real thumbnail when we can make one, otherwise the MIME icon.
                        let mut drew_thumb = false;
                        // Where the picture itself is: the thumbnail's own shape once it is
                        // there, so the HDR mark sits on its corner rather than out in the cell.
                        let mut picture = img_rect;
                        // Folder preview: a collage of up to four images from inside the
                        // folder, once the cell is big enough for the tiles to read as
                        // anything. Below that the plain folder icon is clearer.
                        if entry.is_dir && zoom >= FOLDER_PREVIEW_MIN_PX {
                            let samples = view.thumbs.borrow_mut().folder_sample(&entry.path, entry.modified);
                            let mut thumbs = view.thumbs.borrow_mut();
                            let mut tiles = Vec::new();
                            // Each keeps its place while the rest finish decoding; a picture
                            // that cannot be read gives its place up.
                            let mut places = 0;
                            for (path, mtime) in &samples {
                                let key = crate::thumbs::Thumbs::key(path, *mtime);
                                thumbs.request(&key, path);
                                match thumbs.get(&key) {
                                    Some(crate::thumbs::Slot::Ready(tex, born)) => tiles.push((places, tex.clone(), thumb_fade(ui.ctx(), *born, view.settings.animations))),
                                    Some(crate::thumbs::Slot::Failed) => continue,
                                    _ => {}
                                }
                                places += 1;
                            }
                            if !tiles.is_empty() {
                                // Dolphin's arrangement: the folder icon still reads as a
                                // folder, with the photos laid ON its face. A bare collage
                                // loses the "this is a folder" cue entirely.
                                if let Some(tex) = icons.get_for_entry(
                                    ui.ctx(),
                                    &entry.path,
                                    true,
                                    zoom,
                                    ppp,
                                    theme.icon_tint,
                                ) {
                                    ui.painter().image(tex, img_rect, uv, tint);
                                }

                                // A hairline of white around each photo, whole pixels wide.
                                let border = (zoom * ppp * 0.006).round().max(1.0) / ppp;
                                for (i, tex, fade) in &tiles {
                                    let tint = tint.gamma_multiply(*fade);
                                    let photo = folder_tile(img_rect, *i, places, tex.size_vec2(), border);
                                    ui.painter().rect_filled(photo.expand(border), 0.0, tint);
                                    ui.painter().image(tex.id(), photo, uv, tint);
                                }
                                drew_thumb = true;
                            }
                        }
                        if !entry.is_dir && crate::thumbs::thumbable(&entry.path) {
                            let key = crate::thumbs::Thumbs::key(&entry.path, entry.modified);
                            let mut thumbs = view.thumbs.borrow_mut();
                            thumbs.request(&key, &entry.path);
                            if let Some(crate::thumbs::Slot::Ready(tex, born)) = thumbs.get(&key) {
                                // It fades in over the icon that stood there while it was made.
                                let fade = thumb_fade(ui.ctx(), *born, view.settings.animations);
                                if fade < 1.0 {
                                    if let Some(icon) = icons.get_for_entry(ui.ctx(), &entry.path, false, zoom, ppp, theme.icon_tint) {
                                        ui.painter().image(icon, img_rect, uv, tint.gamma_multiply(1.0 - fade));
                                    }
                                }
                                let size = tex.size_vec2();
                                let fitted =
                                    crate::preview::fit(img_rect, size.x as u32, size.y as u32);
                                ui.painter().image(tex.id(), fitted, uv, tint.gamma_multiply(fade));
                                picture = fitted;
                                drew_thumb = true;
                            }
                        }
                        if !drew_thumb {
                            if let Some(tex) = icons.get_for_entry(
                                ui.ctx(),
                                &entry.path,
                                entry.is_dir,
                                zoom,
                                ppp,
                                theme.icon_tint,
                            ) {
                                ui.painter().image(tex, img_rect, uv, tint);
                            }
                        }
                        if entry.is_symlink {
                            link_badge(ui.painter(), img_rect, theme, tint.a() as f32 / 255.0, entry.meta.broken_link);
                        }
                        if !entry.is_dir && crate::paper::is_up(&entry.path) {
                            wallpaper_badge(ui.painter(), picture, theme, tint.a() as f32 / 255.0);
                        }
                        if crate::columns::hdr_state(entry, true) == Some(true) {
                            hdr_badge(ui.painter(), picture, theme, tint.a() as f32 / 255.0);
                        }

                        let text_col = if entry.hidden {
                            theme.text.gamma_multiply(0.6)
                        } else {
                            theme.text
                        }
                        .gamma_multiply(tint.a() as f32 / 255.0);
                        let name_text_rect = name_text(
                            ui.painter(),
                            egui::pos2(rect.center().x, rect.max.y - label_h * 0.5),
                            egui::Align2::CENTER_CENTER,
                            crate::text::elide_end(ui, &entry.name, cell_w - 6.0),
                            egui::TextStyle::Body.resolve(ui.style()),
                            text_col,
                            entry.is_symlink,
                        );

                        let entry_name = entry.name.clone();
                        let entry_is_dir = entry.is_dir;
                        let entry_path = entry.path.clone();

                        if matches!(&tab.renaming, Some((orig, _)) if *orig == entry_name) {
                            let edit_rect = egui::Rect::from_min_max(
                                egui::pos2(rect.min.x + 2.0, rect.max.y - label_h),
                                egui::pos2(rect.max.x - 2.0, rect.max.y - 2.0),
                            );
                            rename_editor(ui, tab, edit_rect, view);
                        }
                        // --- drag and drop ---
                        if resp.drag_started_by(egui::PointerButton::Primary) || resp.drag_started_by(egui::PointerButton::Secondary) {
                            let mut paths = Vec::new();
                            if !tab.selection.contains(&entry_name) {
                                tab.selection.clear();
                                tab.selection.insert(entry_name.clone());
                                tab.select_anchor = Some(entry_name.clone());
                                tab.select_cursor = None;
                                tab.focus_cursor = None;
                            }
                            for name in &tab.selection {
                                if let Some(e) = tab.listing.entries.iter().find(|e| &e.name == name) {
                                    paths.push(e.path.clone());
                                }
                            }
                            let secondary = resp.drag_started_by(egui::PointerButton::Secondary);
                    // Out of an archive: what is dragged is unpacked first, and dropped as copies.
                    let paths = if crate::archive::split(tab.path()).is_some() { crate::archive::materialize(&paths).0 } else { paths };
                    ui.ctx().memory_mut(|m| m.data.insert_temp(egui::Id::new("dnd"), DragPayload { source_paths: paths, secondary }));
                        }

                        let hovered = resp.contains_pointer(); // see the list view for why
                        if dragging(ui) && hovered && entry_is_dir {
                            ui.painter().rect_filled(rect, 3.0, theme.accent.gamma_multiply(0.5));
                            mark_drop_target(ui, &entry_path);
                            if ui.input(|i| i.pointer.any_released()) {
                                drop_into(ui, view, &entry_path);
                            }
                        }

                        if resp.secondary_clicked() {
                            fix_selection_for_context(tab, &entry_name);
                            interacted = true;
                        }
                        let key_at = (tab.menu_for.as_deref() == Some(entry_name.as_str())).then(|| {
                            tab.menu_for = None;
                            resp.rect.center()
                        });
                        context_popup(&resp, right_click_opens(&resp), key_at, |ui| entry_context_menu(ui, tab, &entry_name, entry_is_dir, view));

                        if resp.clicked() && tab.second_click(&entry_path) {
                            // Cancels the rename the first press of this double-click armed.
                            tab.rename_armed = None;
                            if entry_is_dir {
                                open_dir = Some(entry_path.clone());
                            } else {
                                open_file = Some(entry_path.clone());
                            }
                        } else if resp.clicked() {
                            interacted = true;
                            let mods = ui.input(|i| i.modifiers);
                            // Clicking the NAME of the single selected item starts an inline
                            // rename, exactly as in the list view: only the label's own text
                            // counts, not the icon above it or the band beside a short name.
                            let rearm = view.chooser.is_none()
                                && !mods.ctrl
                                && !mods.shift
                                && tab.renaming.is_none()
                                && tab.press_settled
                                && tab.selection.len() == 1
                                && tab.selection.contains(&entry_name)
                                && resp
                                    .interact_pointer_pos()
                                    .is_some_and(|p| name_text_rect.expand(2.0).contains(p));
                            tab.rename_armed =
                                rearm.then(|| (entry_name.clone(), std::time::Instant::now()));
                            if mods.ctrl {
                                if !tab.selection.remove(&entry_name) {
                                    tab.selection.insert(entry_name.clone());
                                }
                                tab.select_anchor = Some(entry_name.clone());
                                tab.select_cursor = None;
                                tab.focus_cursor = None;
                            } else if mods.shift {
                                // Range from the anchor to here, as in the list view.
                                select_range_to(tab, &visible, row * cols + col);
                            } else {
                                tab.selection.clear();
                                tab.selection.insert(entry_name.clone());
                                tab.select_anchor = Some(entry_name.clone());
                                tab.select_cursor = None;
                                tab.focus_cursor = None;
                            }
                        }
                    }
                });
            }
            if let Some(m) = &motion {
                m.finish(ui, theme.accent, |ui, e, r, shown| {
                    // Shrinking a little as it fades.
                    let size = zoom * (0.8 + 0.2 * shown);
                    let img = egui::Rect::from_center_size(egui::pos2(r.center().x, r.min.y + pad + zoom * 0.5), egui::vec2(size, size));
                    if let Some(tex) = icons.get_for_entry(ui.ctx(), &e.path, e.is_dir, zoom, ppp, theme.icon_tint) {
                        let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
                        ui.painter().image(tex, img, uv, egui::Color32::WHITE.gamma_multiply(shown));
                    }
                    let name = crate::text::elide_end(ui, &e.name, r.width() - 4.0);
                    ui.painter().text(
                        egui::pos2(r.center().x, r.max.y - label_h * 0.5),
                        egui::Align2::CENTER_CENTER,
                        name,
                        egui::TextStyle::Body.resolve(ui.style()),
                        theme.text.gamma_multiply(shown),
                    );
                });
            }
            if let (Some((at, _)), Some((origin, stride))) = (glide_at, glide_cells) {
                let r = egui::Rect::from_min_size(origin + at * stride, egui::vec2(cell_w, cell_h));
                ui.painter().set(glide_slot, egui::Shape::rect_filled(r, 3.0, theme.accent.gamma_multiply(0.30)));
            }
        });

    interacted |= fire_armed_rename(ui, tab);

    {
        let viewport = scroll_out.inner_rect;
        let scroll_y = scroll_out.state.offset.y;
        let content_top = viewport.min.y - scroll_y;
        let content_left = viewport.min.x;
        let n = visible.len();
        interacted |= rubber_band(
            ui,
            &bg,
            &BandView { viewport, scroll_y, accent: theme.accent },
            tab,
            &visible,
            |band, out| {
                if cell_h <= 0.0 || cell_w <= 0.0 || cols == 0 {
                    return;
                }
                let r0 = ((band.min.y - content_top) / cell_h).floor().max(0.0) as usize;
                let r1 = ((band.max.y - content_top) / cell_h).ceil().max(0.0) as usize;
                let c0 = ((band.min.x - content_left) / cell_w).floor().max(0.0) as usize;
                let c1 = ((band.max.x - content_left) / cell_w).ceil().max(0.0) as usize;
                for row in r0..r1.min(rows) {
                    for col in c0..c1.min(cols) {
                        let vi = row * cols + col;
                        if vi < n {
                            out(vi);
                        }
                    }
                }
            },
        );

        // Clicking empty space deselects. ctrl/shift are the "I am adding to a selection"
        // modifiers everywhere else here, so they hold it, otherwise a mis-aimed ctrl+click
        // beside a row would throw away the selection it was meant to extend.
        if bg.clicked()
            && !ui.input(|i| i.modifiers.ctrl || i.modifiers.shift)
            && (!tab.selection.is_empty() || tab.focus_cursor.is_some())
        {
            tab.selection.clear();
            tab.select_anchor = None;
            tab.select_cursor = None;
            tab.focus_cursor = None;
            interacted = true;
        }
    }

    if dragging(ui) && bg.hovered() {
        mark_drop_target(ui, tab.path());
        ui.painter().rect_stroke(bg.rect.shrink(1.0), 3.0, egui::Stroke::new(2.0, theme.accent), egui::StrokeKind::Inside);
    }
    if bg.hovered() {
        if ui.input(|i| i.pointer.any_released()) {
            drop_into(ui, view, tab.path());
        }
        
        let dropped = if view.chooser.is_some() { Vec::new() } else { ui.input(|i| i.raw.dropped_files.clone()) };
        if !dropped.is_empty() {
            let mut paths = Vec::new();
            for f in dropped {
                paths.push(f.path().to_path_buf());
            }
            if !paths.is_empty() {
                let copy = ui.input(|i| i.modifiers.ctrl);
                view.actions.borrow_mut().push(Action::Drop { sources: paths, dest: tab.path().to_path_buf(), copy });
            }
        }
    }

    if let Some(p) = open_dir {
        tab.navigate(p);
        interacted = true;
    }
    if let Some(p) = open_file {
        // A disk image is mounted as a drive, an archive opens as a folder of its own
        // (`archive`), and other files open in their program.
        if mounts_as_drive(&p, tab, view) {
            view.actions.borrow_mut().push(Action::MountImage(p));
        } else if crate::archive::opens_as_folder(&p) && view.chooser.is_none() {
            tab.navigate(p);
        } else {
            view.actions.borrow_mut().push(Action::Activate(vec![p]));
        }
        interacted = true;
    }
    interacted
}

/// The window-level preview panel. Shows the ACTIVE pane's selection.
pub fn show_preview(ui: &mut egui::Ui, pane: &Pane, view: &View, icons: &mut IconCache) {
    let theme = view.theme;
    let settings = view.settings;
    if view.preview_focused {
        // Where the keys are, as the sidebar marks its entry.
        ui.painter().rect_stroke(ui.max_rect().shrink(1.0), 3.0, egui::Stroke::new(1.5, theme.accent), egui::StrokeKind::Inside);
    }
    // Keep the preview's content clear of the focus outline on all four sides.
    let inner = ui.max_rect().shrink2(egui::vec2(8.0, 4.0));
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(inner)
            .layout(egui::Layout::top_down(egui::Align::Min)),
    );
    let ui = &mut child;
    ui.separator();
    ui.heading(egui::RichText::new("Preview").color(theme.accent_text).size(14.0));

    let tab = pane.tab_ref();
    let selected: Vec<&crate::model::Entry> = tab.entries().filter(|e| tab.selection.contains(&e.name)).collect();

    match selected.as_slice() {
        [] => {
            ui.weak("Nothing selected");
        }
        [e] => {
            PREVIEW_HIT.with(|h| *h.borrow_mut() = e.meta.hit.as_ref().map(|(line, _)| (e.path.clone(), *line)));
            let editable = !e.is_dir && view.chooser.is_none() && crate::docs::is_text(&e.path) && !e.path.extension().is_some_and(|x| x.eq_ignore_ascii_case("svg"));
            let editing = view.editor.borrow().as_ref().is_some_and(|ed| ed.path == e.path);
            // One row, as high as a line: a right-to-left layout on its own would take all the
            // height there is and push the preview out of sight.
            let row_h = ui.text_style_height(&egui::TextStyle::Body) + 4.0;
            ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), row_h), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                if editable && !editing {
                    let why = crate::editor::refusal(&e.path, tab.admin);
                    let button = ui.add_enabled(why.is_none(), egui::Button::new("Edit").small());
                    let button = match why {
                        Some(w) => button.on_disabled_hover_text(w),
                        None => button.on_hover_text("Edit the text here (Ctrl+E)"),
                    };
                    if button.clicked() || view.edit_key {
                        match crate::editor::Editor::open(&e.path, tab.admin) {
                            Ok(ed) => *view.editor.borrow_mut() = Some(ed),
                            Err(why) => view.editor_event.set(Some(crate::editor::Event::Failed(why))),
                        }
                    }
                }
                ui.add(egui::Label::new(egui::RichText::new(crate::tree::own_name(&e.name, tab.tree.is_on())).strong()).truncate());
            });
            if !e.is_dir {
                ui.label(human_size(e.size));
            } else {
                let roots = vec![e.path.clone()];
                if !view.dir_size.matches(&roots) {
                    view.actions.borrow_mut().push(Action::CalculateDirSize(roots.clone()));
                }
                let b = view.dir_size.bytes;
                let f = view.dir_size.files;
                if view.dir_size.matches(&roots) {
                    if view.dir_size.done {
                        ui.label(format!("{} ({} items)", human_size(b), f));
                    } else {
                        ui.label(format!("{} ({} items)...", human_size(b), f));
                    }
                }
            }
            ui.label(format_mtime(e.modified, &settings.date_format));
            if e.is_symlink {
                ui.weak("symlink");
            }
            if let Some(crate::probe::Value::Attrs(a)) = crate::probe::get(&e.path, crate::probe::Kind::Attrs, e.meta.changed) {
                if !a.comment.is_empty() {
                    // At most a few lines: the preview under it is what the pane is for.
                    let job = egui::RichText::new(&a.comment).italics().color(theme.text.gamma_multiply(0.85));
                    egui::ScrollArea::vertical().id_salt("comment").max_height(row_h * 4.0).show(ui, |ui| ui.add(egui::Label::new(job).wrap()));
                }
            }
            if !e.is_dir && view.chooser.is_none() && !crate::fileops::in_trash(tab.path()) && crate::archive::split(tab.path()).is_none() {
                let (viewable, wallpaper) = (crate::paper::viewable([e.path.as_path()]), crate::paper::can_be_wallpaper(&e.path));
                if viewable || wallpaper {
                    ui.horizontal_wrapped(|ui| {
                        if viewable && ui.add(egui::Button::new("Open in Vanta Viewer").small()).clicked() {
                            view.actions.borrow_mut().push(Action::View(vec![e.path.clone()]));
                        }
                        if wallpaper {
                            let up = crate::paper::is_up(&e.path);
                            let button = egui::Button::new(if up { "Is the wallpaper" } else { "Set as wallpaper" }).small();
                            if ui.add_enabled(!up, button).on_hover_text("On every screen, through Vanta Paper").clicked() {
                                view.actions.borrow_mut().push(Action::Wallpaper(e.path.clone()));
                            }
                        }
                    });
                }
            }
            ui.add_space(6.0);

            if let Some(ed) = view.editor.borrow_mut().as_mut().filter(|ed| ed.path == e.path) {
                // Still the preview's subject, so leaving the file is noticed.
                view.want_preview.set(Some((e.path.clone(), 0)));
                let asked = crate::editor::show(ui, ed, view.theme);
                if asked.save {
                    view.editor_event.set(Some(crate::editor::Event::Save));
                } else if asked.cancel {
                    view.editor_event.set(Some(crate::editor::Event::Cancel));
                }
                return;
            }
            if e.is_dir {
                folder_contents(ui, view, icons, e, pane.show_hidden);
            }
            if !e.is_dir && crate::preview::supported(&e.path) {
                let current_page = if view.preview.current_path() == Some(&e.path) {
                    view.preview.current_page().unwrap_or(0)
                } else {
                    0
                };
                view.want_preview.set(Some((e.path.clone(), current_page)));
                image_area(ui, view, &e.path);
            }
        }
        many => {
            ui.label(format!("{} items", many.len()));
            let (files, _, file_bytes) = crate::model::selection_totals(many.iter().copied());
            let roots: Vec<std::path::PathBuf> =
                many.iter().filter(|e| e.is_dir).map(|e| e.path.clone()).collect();
            if roots.is_empty() {
                ui.label(human_size(file_bytes));
            } else {
                // Folders are walked in the background; until that finishes the total is a
                // lower bound, marked with an ellipsis rather than shown as if it were final.
                // The status bar asks for the walk; this panel only reads the result, so a
                // single selection cannot start two.
                let (dir_bytes, settled) = if view.dir_size.matches(&roots) {
                    (view.dir_size.bytes, view.dir_size.done)
                } else {
                    (0, false)
                };
                ui.label(format!(
                    "{}{}",
                    human_size(file_bytes + dir_bytes),
                    if settled { "" } else { "..." }
                ));
                ui.weak(format!("{files} files + {} folders", roots.len()));
            }
        }
    }
}

/// A marked folder in the preview: how many folders and files it holds, a mosaic of its first
/// pictures, and its first names with their icons. Read in the background (`peek`), so until it
/// is, it says so.
fn folder_contents(ui: &mut egui::Ui, view: &View, icons: &mut IconCache, e: &crate::model::Entry, show_hidden: bool) {
    let Some(peek) = crate::peek::get(ui.ctx(), &e.path, show_hidden, e.modified) else {
        ui.weak("Reading...");
        return;
    };
    // In an archive, or not readable: the lines above say what there is to say.
    if peek.failed {
        return;
    }
    ui.label(crate::peek::counts(peek.folders, peek.files));
    let whole = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
    if !peek.pictures.is_empty() {
        ui.add_space(6.0);
        const COLS: usize = 3;
        let gap = 4.0;
        let cell = ((ui.available_width() - gap * (COLS - 1) as f32) / COLS as f32).clamp(24.0, 140.0);
        let rows = peek.pictures.len().div_ceil(COLS);
        let (area, _) = ui.allocate_exact_size(egui::vec2(cell * COLS as f32 + gap * (COLS - 1) as f32, rows as f32 * (cell + gap) - gap), egui::Sense::hover());
        let mut thumbs = view.thumbs.borrow_mut();
        for (i, (path, mtime)) in peek.pictures.iter().enumerate() {
            let r = egui::Rect::from_min_size(area.min + egui::vec2((i % COLS) as f32 * (cell + gap), (i / COLS) as f32 * (cell + gap)), egui::vec2(cell, cell));
            ui.painter().rect_filled(r, 3.0, view.theme.text.gamma_multiply(0.06));
            let key = crate::thumbs::Thumbs::key(path, *mtime);
            thumbs.request(&key, path);
            if let Some(crate::thumbs::Slot::Ready(tex, born)) = thumbs.get(&key) {
                // Square tiles, each picture cut to fill its own from the middle.
                let sz = tex.size_vec2();
                let uv = if sz.x > sz.y {
                    let cut = (1.0 - sz.y / sz.x) / 2.0;
                    egui::Rect::from_min_max(egui::pos2(cut, 0.0), egui::pos2(1.0 - cut, 1.0))
                } else {
                    let cut = (1.0 - sz.x / sz.y.max(1.0)) / 2.0;
                    egui::Rect::from_min_max(egui::pos2(0.0, cut), egui::pos2(1.0, 1.0 - cut))
                };
                let fade = thumb_fade(ui.ctx(), *born, view.settings.animations);
                ui.painter().image(tex.id(), r, uv, egui::Color32::WHITE.gamma_multiply(fade));
            }
        }
    }
    if !peek.first.is_empty() {
        ui.add_space(6.0);
        let ppp = ui.ctx().pixels_per_point();
        let icon = 16.0;
        for item in &peek.first {
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(egui::vec2(icon, icon), egui::Sense::hover());
                if let Some(tex) = icons.get_for_entry(ui.ctx(), &item.path, item.is_dir, icon, ppp, view.theme.icon_tint) {
                    ui.painter().image(tex, r, whole, egui::Color32::WHITE);
                }
                ui.add(egui::Label::new(&item.name).truncate());
            });
        }
        let more = peek.folders + peek.files - peek.first.len();
        if more > 0 {
            ui.weak(format!("and {more} more"));
        }
    }
}

/// What a preview shows, for `draw_shown`: the file's own, or the one held before it.
struct Drawn<'a> {
    shown: &'a crate::preview::Shown,
    texture_size: Option<(u32, u32)>,
    is_hdr: bool,
    primaries: vanta_hdr::Primaries,
}

thread_local! {
    /// The file in the preview when it was found by searching its contents, and the line found:
    /// the text preview shows that line marked, scrolled to once.
    static PREVIEW_HIT: std::cell::RefCell<Option<(PathBuf, u32)>> = const { std::cell::RefCell::new(None) };
    /// The hit last scrolled to, so the preview is scrolled to it once and then left to the user.
    static HIT_SCROLLED: std::cell::RefCell<Option<(PathBuf, u32)>> = const { std::cell::RefCell::new(None) };
}

/// Draws a preview at `opacity` in `rect`. An image on the GPU is only framed here; where it
/// goes is returned for the GPU to draw beneath. `live` is the file's own preview, which takes
/// the scroll keys; the one held before it only shows.
fn draw_shown(ui: &mut egui::Ui, view: &View, rect: egui::Rect, d: &Drawn, opacity: f32, live: bool) -> Option<HdrPlace> {
    use crate::preview::Shown;
    let opacity_before = ui.opacity();
    ui.multiply_opacity(opacity);
    let frame = |ui: &egui::Ui, fitted: egui::Rect| {
        // A hairline frame so the image reads as a deliberate element even when it is mostly
        // black, true black is indistinguishable from the background here.
        ui.painter().rect_stroke(fitted, 2.0, egui::Stroke::new(1.0, view.theme.text.gamma_multiply(0.2)), egui::StrokeKind::Outside);
    };
    let mut place = None;
    match d.shown {
        Shown::Hdr => {
            if let Some((iw, ih)) = d.texture_size {
                let fitted = crate::preview::fit(rect, iw, ih);
                let as_sdr = view.preview.show_sdr.get();
                place = Some(HdrPlace { rect: fitted, opacity, primaries: d.primaries, hdr: d.is_hdr, as_sdr });
                frame(ui, fitted);
                if d.is_hdr {
                    // What is on screen: the HDR picture, or the tone mapped one an SDR screen
                    // gets, asked for with H or because this screen is SDR.
                    let hdr_screen = ui.ctx().data(|m| m.get_temp::<bool>(egui::Id::new(HDR_SCREEN))).unwrap_or(false);
                    let (mark, color) = if as_sdr || !hdr_screen {
                        ("SDR (tone mapped)", view.theme.text.gamma_multiply(0.7))
                    } else {
                        ("HDR", view.theme.accent_text)
                    };
                    ui.painter().text(egui::pos2(fitted.max.x - 4.0, fitted.min.y + 2.0), egui::Align2::RIGHT_TOP, mark, egui::FontId::proportional(10.0), color);
                }
            }
        }
        Shown::Raster(tex) => {
            if let Some((iw, ih)) = d.texture_size {
                let fitted = crate::preview::fit(rect, iw, ih);
                ui.painter().image(
                    tex.id(),
                    fitted,
                    egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                    egui::Color32::WHITE,
                );
                frame(ui, fitted);
            }
        }
        Shown::Text(job) => {
            let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect).layout(egui::Layout::top_down(egui::Align::Min)));
            egui::ScrollArea::both().id_salt("preview-text").auto_shrink([false, false]).show(&mut child, |ui| {
                if live {
                    take_preview_scroll(ui);
                }
                let text = ui.horizontal_top(|ui| {
                    line_numbers(ui, &job.text, view.theme);
                    ui.label(egui::text::LayoutJob::clone(job))
                });
                // The line a content search found, marked across the preview and scrolled to.
                let hit = PREVIEW_HIT.with(|h| h.borrow().clone()).filter(|(p, _)| live && matches!(&view.preview.state, crate::preview::PreviewState::Ready(shown, ..) if shown == p));
                if let Some((path, line)) = hit {
                    let lines = job.text.lines().count().max(1);
                    if (line as usize) <= lines {
                        let body = text.inner.rect;
                        let h = body.height() / lines as f32;
                        let y = body.min.y + h * (line - 1) as f32;
                        let band = egui::Rect::from_min_max(egui::pos2(text.response.rect.min.x, y), egui::pos2(text.response.rect.max.x.max(ui.max_rect().max.x), y + h));
                        ui.painter().rect_filled(band, 2.0, view.theme.accent.gamma_multiply(0.22));
                        let first = HIT_SCROLLED.with(|s| s.borrow().as_ref() != Some(&(path.clone(), line)));
                        if first {
                            ui.scroll_to_rect(band, Some(egui::Align::Center));
                            HIT_SCROLLED.with(|s| *s.borrow_mut() = Some((path, line)));
                        }
                    }
                }
            });
        }
        Shown::Rich(rich) => {
            let dark = view.settings.dark_pages.applies(false, view.theme.is_dark()) && !view.preview.show_original.get();
            crate::office::view::show(ui, rect, rich, view.theme, dark)
        }
        Shown::Nothing => {}
    }
    ui.set_opacity(opacity_before);
    place
}

/// Reserves space for the image and reports the fitted rect. Nothing is painted here on
/// purpose: the area must stay TRANSPARENT in the egui layer so the HDR pass, which drew
/// underneath, shows through the composite.
fn image_area(ui: &mut egui::Ui, view: &View, path: &std::path::Path) {
    use crate::preview::PreviewState;

    let mut avail = ui.available_size();
    if let PreviewState::Ready(p, _, total_pages, file_info) = &view.preview.state {
        if p == path {
            if *total_pages > 1 {
                avail.y -= 24.0;
            }
            if file_info.is_some() {
                avail.y -= 36.0;
            }
            avail.y -= 16.0; // padding
        }
    }
    
    // The file shown before stays on screen until this one is decoded, and while this one fades
    // in over it, instead of the pane going blank between them. Only a new file fades: turning a
    // document's page or seeking in a video keeps the same file and holds the last frame.
    let ready = matches!(&view.preview.state, PreviewState::Ready(p, ..) if p == path);
    let held = view.preview.held.as_ref();
    let fade = preview_fade(ui.ctx(), ready.then_some(path), view.settings.animations);

    // Text fills the pane; images/rasters keep a square-ish stage. Until this file is ready the
    // stage is the one for what is held.
    let staged = match held {
        Some(h) if !ready => &h.shown,
        _ => &view.preview.shown,
    };
    let is_text = matches!(staged, crate::preview::Shown::Text(_) | crate::preview::Shown::Rich(_));
    let height = if is_text { avail.y.max(48.0) } else { avail.x.min(avail.y).max(48.0) };
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), height), egui::Sense::hover());

    let mut places = HdrPlaces::default();
    if let Some(h) = held {
        // On the GPU, the held image is in the second place once this file's image took the
        // first; until then it is still in the first.
        let shown = Drawn { shown: &h.shown, texture_size: h.texture_size, is_hdr: h.is_hdr, primaries: h.primaries };
        let place = ui.push_id("preview-held", |ui| draw_shown(ui, view, rect, &shown, if ready { 1.0 - fade } else { 1.0 }, false)).inner;
        if h.in_prev_slot {
            places.prev = place;
        } else {
            places.current = place;
        }
    }
    match &view.preview.state {
        PreviewState::Ready(p, ..) if p == path => {
            let shown = Drawn {
                shown: &view.preview.shown,
                texture_size: view.preview.texture_size,
                is_hdr: view.preview.is_hdr,
                primaries: view.preview.primaries,
            };
            if let Some(place) = draw_shown(ui, view, rect, &shown, fade, true) {
                places.current = Some(place);
            }
        }
        PreviewState::Failed(p, err) if p == path => {
            ui.painter().text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                crate::text::elide_end(ui, err, rect.width() - 8.0),
                egui::TextStyle::Body.resolve(ui.style()),
                view.theme.error,
            );
        }
        _ if held.is_some() => {}
        _ => {
            ui.painter().text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                "Decoding…",
                egui::TextStyle::Body.resolve(ui.style()),
                view.theme.text.gamma_multiply(0.6),
            );
        }
    }
    view.hdr_rect.set(places);

    if let PreviewState::Ready(p, current_page, total_pages, file_info) = &view.preview.state {
        if p == path {
            // The controls follow the page that was ASKED for, not the one that happens to be
            // decoded: while a seek is in flight the state still describes the held frame, and
            // reading it here would drag the slider back out from under the pointer.
            let asked_page = view.preview.current_page().unwrap_or(*current_page);
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
                    ui.weak(ext.to_uppercase());
                }
                // The file's own size, from its header: the preview is decoded at most 2048 px
                // on its long side, so the texture's size would make a 4K picture look small.
                let stamp = crate::probe::stamp(std::fs::metadata(p).and_then(|m| m.modified()).ok());
                let (real, fps) = match crate::probe::get(p, crate::probe::Kind::Media, stamp) {
                    Some(crate::probe::Value::Media(size, _, fps)) => (size, fps),
                    _ => (None, None),
                };
                if let Some((w, h)) = real.or(view.preview.texture_size) {
                    ui.weak(format!("• {}x{} px", w, h));
                }
                if let Some(fps) = fps {
                    ui.weak(format!("• {} fps", crate::columns::frame_rate(fps)));
                }
                // The picture's or video's color, as the Color column says it.
                if matches!(view.preview.shown, crate::preview::Shown::Hdr) {
                    let stamp = crate::probe::stamp(std::fs::metadata(p).and_then(|m| m.modified()).ok());
                    if let Some(crate::probe::Value::Color(info)) = crate::probe::get(p, crate::probe::Kind::Color, stamp) {
                        ui.weak(format!("• {}", crate::columns::color_text(&info)));
                    }
                }
                let dark_theme = view.theme.is_dark();
                let mode = view.settings.dark_pages;
                let offered = match &view.preview.shown {
                    crate::preview::Shown::Raster(_) => view.preview.raster_is_page() && mode.applies(true, dark_theme),
                    crate::preview::Shown::Rich(r) => r.doc.sheets.is_none() && mode.applies(false, dark_theme),
                    _ => false,
                };
                if offered {
                    let mut dark = !view.preview.show_original.get();
                    if ui.toggle_value(&mut dark, "Dark pages").on_hover_text("Off: the pages as they print (darkPages in explorer.local.jsonc)").changed() {
                        view.preview.show_original.set(!dark);
                        ui.ctx().request_repaint();
                    }
                }
            });
            if let Some(info) = file_info {
                ui.weak(info);
            }
            let sheet = match &view.preview.shown {
                crate::preview::Shown::Rich(r) if r.doc.sheets.is_some() => Some(r.clone()),
                _ => None,
            };
            // H switches an HDR picture or video between HDR and the SDR an SDR screen would
            // show, to compare. Only in the preview: in the list, a letter filters.
            if view.preview_focused && view.preview.is_hdr && ui.input(|i| i.modifiers.is_none() && i.key_pressed(egui::Key::H)) {
                view.preview.show_sdr.set(!view.preview.show_sdr.get());
                ui.ctx().request_repaint();
            }
            if view.preview_focused {
                // A PDF's pages are shown one at a time, so Page Up and Down turn them; a video's
                // hundred "pages" are its seek steps, and stay with Ctrl.
                let one_at_a_time = matches!(view.preview.shown, crate::preview::Shown::Raster(_)) && *total_pages > 1 && *total_pages != 100;
                let step = preview_keys(ui, one_at_a_time);
                let to = asked_page as i64 + step;
                if step != 0 && to >= 0 && to < *total_pages as i64 {
                    view.want_preview.set(Some((p.clone(), to as u32)));
                    ui.ctx().request_repaint();
                }
            }
            if *total_pages > 1 {
                if let Some(book) = sheet {
                    // A workbook: the pages are its sheets, by name.
                    ui.horizontal(|ui| {
                        if ui.add_enabled(asked_page > 0, egui::Button::new("<")).clicked() {
                            view.want_preview.set(Some((p.clone(), asked_page - 1)));
                            ui.ctx().request_repaint();
                        }
                        let name = book.sheet_name(asked_page).unwrap_or("");
                        ui.label(format!("{name} ({} of {})", asked_page + 1, total_pages));
                        if ui.add_enabled(asked_page + 1 < *total_pages, egui::Button::new(">")).clicked() {
                            view.want_preview.set(Some((p.clone(), asked_page + 1)));
                            ui.ctx().request_repaint();
                        }
                    });
                } else if *total_pages == 100 {
                    ui.horizontal(|ui| {
                        ui.label("Seek:");
                        let mut pct = asked_page as f32;
                        let w = ui.available_width();
                        ui.spacing_mut().slider_width = w - ui.spacing().item_spacing.x;
                        if ui.add(egui::Slider::new(&mut pct, 0.0..=99.0).show_value(false)).changed() {
                            view.want_preview.set(Some((p.clone(), pct as u32)));
                            ui.ctx().request_repaint();
                        }
                    });
                } else {
                    ui.horizontal(|ui| {
                        if ui.button("<").clicked() {
                            let prev = asked_page.saturating_sub(1);
                            view.want_preview.set(Some((p.clone(), prev)));
                            ui.ctx().request_repaint();
                        }
                        ui.label(format!("Page {} of {}", asked_page + 1, total_pages));
                        if ui.button(">").clicked() {
                            let nxt = (asked_page + 1).min(total_pages - 1);
                            view.want_preview.set(Some((p.clone(), nxt)));
                            ui.ctx().request_repaint();
                        }
                    });
                }
            }
        }
    }
}

fn _test_drag_btn(resp: &egui::Response) {
    let _b = resp.drag_started_by(egui::PointerButton::Secondary);
}

/// Line numbers for `text`, in the monospace size the text is drawn in, to stand beside it.
pub fn line_numbers(ui: &mut egui::Ui, text: &str, theme: &Theme) {
    let lines = text.split('\n').count().max(1);
    let digits = lines.to_string().len();
    let numbers: String = (1..=lines).map(|n| format!("{n:>digits$}")).collect::<Vec<_>>().join("\n");
    ui.add(egui::Label::new(egui::RichText::new(numbers).font(egui::FontId::monospace(12.0)).color(theme.text.gamma_multiply(0.35))).selectable(false));
    ui.add_space(6.0);
}

#[cfg(test)]
mod tests {

    fn file(name: &str, mode: u32) -> crate::model::Entry {
        crate::model::Entry {
            path: std::path::PathBuf::from(name),
            name: name.into(),
            is_dir: false,
            is_symlink: false,
            size: 0,
            modified: None,
            hidden: false,
            meta: crate::model::Meta { mode, ..Default::default() },
        }
    }

    /// Copy path as: each form, and none where the path has no such form.
    #[test]
    fn a_path_is_copied_in_each_form() {
        use super::{path_as, PathForm};
        let d = std::env::temp_dir().join(format!("vx-pathas-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("repo/.git")).unwrap();
        std::fs::create_dir_all(d.join("repo/src")).unwrap();
        std::fs::create_dir_all(d.join("vault/.obsidian")).unwrap();
        let file = d.join("repo/src/my file.rs");
        let note = d.join("vault/Some note.md");

        assert_eq!(path_as(PathForm::Home, &file, Some(&d)).as_deref(), Some("~/repo/src/my file.rs"));
        assert_eq!(path_as(PathForm::Home, &d, Some(&d)).as_deref(), Some("~"));
        assert_eq!(path_as(PathForm::Home, &file, Some(std::path::Path::new("/nowhere"))), None);
        assert!(path_as(PathForm::Uri, &file, None).unwrap().ends_with("/repo/src/my%20file.rs"));
        assert_eq!(path_as(PathForm::Git, &file, None).as_deref(), Some("src/my file.rs"));
        assert_eq!(path_as(PathForm::Git, &note, None), None);
        assert!(path_as(PathForm::Markdown, &file, None).unwrap().starts_with("[my file.rs](file://"));
        assert_eq!(path_as(PathForm::Wikilink, &note, None).as_deref(), Some("[[Some note]]"));
        assert_eq!(path_as(PathForm::Wikilink, &d.join("vault/a.pdf"), None).as_deref(), Some("[[a.pdf]]"));
        assert_eq!(path_as(PathForm::Wikilink, &file, None), None);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A script that may not run is offered to be made runnable; one that may, the other way;
    /// a plain document or a folder is offered neither.
    #[test]
    fn a_script_is_offered_its_run_permission() {
        let sh = file("go.sh", 0o100644);
        let (on, modes) = super::run_toggle(&[&sh]).unwrap();
        assert!(on);
        assert_eq!(modes, vec![(std::path::PathBuf::from("go.sh"), 0o755)]);

        let ran = file("Tool.AppImage", 0o100755);
        assert_eq!(super::run_toggle(&[&ran]), Some((false, vec![(std::path::PathBuf::from("Tool.AppImage"), 0o644)])));
        // Mixed: made to run, both of them.
        assert!(super::run_toggle(&[&sh, &ran]).unwrap().0);

        assert_eq!(super::run_toggle(&[&file("notes.txt", 0o100644)]), None);
        let mut dir = file("bin", 0o040755);
        dir.is_dir = true;
        assert_eq!(super::run_toggle(&[&sh, &dir]), None);
    }

    /// A selectable label stays the size it was when the pointer comes over it, chosen or not,
    /// in Explorer's own look: what is after it does not move.
    #[test]
    fn a_selectable_label_keeps_its_size_under_the_pointer() {
        let ctx = egui::Context::default();
        vanta_ui::theme::apply_visuals(&ctx, &crate::config::Config::default().colors);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0));
        let mut seen = Vec::new();
        for f in 0..6 {
            let mut input = egui::RawInput { screen_rect: Some(screen), ..Default::default() };
            if f >= 3 {
                input.events.push(egui::Event::PointerMoved(egui::pos2(20.0, 9.0)));
            }
            // No GPU here takes the font atlas, so its update is let go on purpose.
            ctx.run_ui(input, |ui| {
                ui.horizontal(|ui| {
                    let a = super::selectable(ui, false, "Hidden");
                    let b = super::selectable(ui, true, "Preview");
                    let after = ui.label("after");
                    seen.push((a.rect, b.rect, after.rect.min));
                });
            })
            .drop_without_applying_deltas();
        }
        assert!(seen.windows(2).all(|w| w[0] == w[1]), "{seen:?}");
    }
    use super::*;

    /// A dark palette keeps the light red and its own accent for letters; a light one gets its
    /// own error color and an accent dark enough to read on the window.
    #[test]
    fn letters_in_the_accent_and_errors_follow_the_palette() {
        let theme = |json: serde_json::Value| Theme::from_config(&Config::from_value(&json));
        let dark = theme(serde_json::json!({ "color": { "background": "#ff202326", "text": "#fcfcfc", "accent": "#3daee9", "error": "#da4453" } }));
        assert_eq!((dark.accent_text, dark.error), (dark.accent, egui::Color32::LIGHT_RED));
        let light = theme(serde_json::json!({ "color": { "background": "#ffeff0f1", "text": "#232629", "accent": "#3daee9", "error": "#da4453" } }));
        let window = egui::Color32::from_rgb(0xef, 0xf0, 0xf1);
        assert_eq!(light.accent, egui::Color32::from_rgb(0x3d, 0xae, 0xe9), "fills keep the accent");
        assert!(vanta_ui::theme::contrast(light.accent_text, window) >= 3.0);
        assert_eq!(light.error, egui::Color32::from_rgb(0xda, 0x44, 0x53));
    }

    /// Columns flow left to right from Name, each at its width, the last ending where the
    /// list does: dragging one wider moves the ones after it, nothing overlaps.
    #[test]
    fn columns_follow_each_other_at_their_widths() {
        use crate::columns::Column;
        let c = Cols::layout(10.0, 300.0, &[(Column::Size, 90.0), (Column::Modified, 150.0), (Column::Type, 120.0)]);
        assert_eq!(c.name_left, 14.0);
        assert_eq!(c.name_end(), 314.0);
        let lefts: Vec<f32> = c.cells.iter().map(|e| e.1).collect();
        assert_eq!(lefts, vec![314.0, 404.0, 554.0]);
        assert_eq!(c.end(), 674.0);
        let wider = Cols::layout(10.0, 300.0, &[(Column::Size, 190.0), (Column::Modified, 150.0), (Column::Type, 120.0)]);
        assert_eq!(wider.cells[1].1, 504.0, "Modified moves along with Size");
    }

    /// Scrolled sideways with Name frozen: Name stays at the list's edge, the rest scroll.
    #[test]
    fn a_frozen_name_stays_while_the_rest_scroll() {
        use crate::columns::Column;
        // Scrolled 200 to the right: the rows start at -190, the list's edge is at 10.
        let c = Cols::layout(-190.0, 300.0, &[(Column::Size, 90.0), (Column::Modified, 150.0)]).frozen(200.0);
        assert_eq!(c.name_left, 14.0);
        assert_eq!(c.name_end(), 314.0);
        assert_eq!(c.cells[0].1, 114.0, "Size scrolls on, under Name");
    }

    /// Automatic widths: each column as fitted (up to its limit) unless dragged, and Name the
    /// room left, never less than its names need, never more than its limit.
    #[test]
    fn automatic_widths_give_name_the_room_left() {
        use crate::columns::Column;
        let fit = Fitted {
            path: PathBuf::from("/x"),
            generation: 0,
            entries: 0,
            complete: true,
            columns: vec![Column::Size, Column::Modified, Column::Target],
            icon: 0,
            tree: None,
            probes: 0,
            at: std::time::Instant::now(),
            name: 200.0,
            cells: vec![(Column::Size, 70.0), (Column::Modified, 130.0), (Column::Target, 900.0)],
        };
        let none = std::collections::BTreeMap::new();
        // Letters 8 wide: other columns at most 240, Name at most 480 and 60% of the pane.
        let w = auto_widths(&fit, &none, 1200.0, true, 8.0);
        assert_eq!(w.cells[2].1, 240.0, "a long link target is cut at 30 letters");
        assert_eq!(w.name, 1200.0 - 12.0 - 70.0 - 130.0 - 240.0);
        // A pane with room to spare: Name takes all of it, the others at the right edge.
        let w = auto_widths(&fit, &none, 4000.0, true, 8.0);
        assert_eq!(w.name, 4000.0 - 12.0 - 70.0 - 130.0 - 240.0);
        // A narrow pane: Name at most 60% of it (180), so the others stay in view.
        let w = auto_widths(&fit, &none, 300.0, true, 8.0);
        assert_eq!(w.name, 180.0);
        // Names longer than the limit: at most 60 letters however wide the pane...
        let long = Fitted { name: 1500.0, ..fit.clone() };
        assert_eq!(auto_widths(&long, &none, 4000.0, false, 8.0).name, 480.0);
        // ...and never fewer than 20 letters however narrow.
        assert_eq!(auto_widths(&long, &none, 100.0, false, 8.0).name, 160.0);
        // nameFills off: Name as narrow as its names, whatever room there is.
        assert_eq!(auto_widths(&fit, &none, 4000.0, false, 8.0).name, 200.0);
        // Dragged in this folder: that width, Name's too.
        let dragged = std::collections::BTreeMap::from([("modified".to_string(), 300.0), ("name".to_string(), 250.0)]);
        let w = auto_widths(&fit, &dragged, 1200.0, true, 8.0);
        assert_eq!((w.name, w.cells[1].1), (250.0, 300.0));
    }
}

#[cfg(test)]
mod menu_marking_tests {
    /// A menu opened from the keys (F10) is marked on its first item from the first frame the
    /// marking shows: never over the whole menu, which its own area and a widget over all of
    /// it are, until the items are known.
    #[test]
    fn the_keys_marking_starts_on_the_first_item() {
        let ctx = egui::Context::default();
        let ring = ctx.global_style().visuals.selection.stroke.color;
        let mut first = None;
        for frame in 0..6 {
            let mut out = ctx.run_ui(egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 800.0))), ..Default::default() }, |ui| {
                let resp = ui.button("target");
                super::context_popup(&resp, None, (frame == 0).then_some(egui::pos2(100.0, 100.0)), |ui| {
                    for t in ["Open", "Copy", "Cut", "Rename", "Properties"] {
                        let _ = ui.button(t);
                    }
                    first = ctx_first_item(ui);
                });
            });
            for c in &out.shapes {
                if let egui::Shape::Rect(r) = &c.shape {
                    if r.stroke.color == ring && r.stroke.width == 1.5 {
                        assert!(r.rect.height() < 30.0, "frame {frame}: marking over {:?}", r.rect);
                        assert_eq!(Some(r.rect.min.y), first.map(|f: egui::Rect| f.min.y), "frame {frame}");
                    }
                }
            }
            out.textures_delta.clear();
        }
    }

    /// The first item's place, as the menu's ui has it after the items.
    fn ctx_first_item(ui: &egui::Ui) -> Option<egui::Rect> {
        let layer = ui.layer_id();
        ui.ctx().viewport(|v| v.this_pass.widgets.get_layer(layer).filter(|w| w.rect.height() < 30.0).map(|w| w.rect).min_by(|a, b| a.min.y.total_cmp(&b.min.y)))
    }
}

#[cfg(test)]
mod submenu_key_tests {
    fn tap(k: egui::Key) -> Vec<egui::Event> {
        vec![
            egui::Event::Key { key: k, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE },
            egui::Event::Key { key: k, physical_key: None, pressed: false, repeat: false, modifiers: egui::Modifiers::NONE },
        ]
    }

    /// Steers a menu with a submenu from the keys, opened by F10 or by a right-click with the
    /// pointer left resting on another item, checking after each key where the keys are and
    /// whether the submenu is open.
    fn steer(mouse: bool) {
        let ctx = egui::Context::default();
        let screen = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 800.0)));
        let target = std::cell::Cell::new(egui::Rect::NOTHING);
        let frame = |events: Vec<egui::Event>, key_at: Option<egui::Pos2>| {
            let mut out = ctx.run_ui(egui::RawInput { screen_rect: screen, events, ..Default::default() }, |ui| {
                let resp = ui.add(egui::Button::new("target").sense(egui::Sense::click()));
                target.set(resp.rect);
                super::context_popup(&resp, super::right_click_opens(&resp), key_at, |ui| {
                    let _ = ui.button("Open");
                    super::submenu(ui, "Open with", |ui| {
                        let _ = ui.button("App A");
                        let _ = ui.button("App B");
                    });
                    let _ = ui.button("Copy");
                    let _ = ui.button("Rename");
                });
            });
            out.textures_delta.clear();
        };
        frame(vec![], None);
        if mouse {
            let p = target.get().center();
            frame(vec![egui::Event::PointerMoved(p)], None);
            frame(vec![egui::Event::PointerButton { pos: p, button: egui::PointerButton::Secondary, pressed: true, modifiers: Default::default() }], None);
            frame(vec![egui::Event::PointerButton { pos: p, button: egui::PointerButton::Secondary, pressed: false, modifiers: Default::default() }], None);
            // Left resting on "Rename".
            frame(vec![egui::Event::PointerMoved(p + egui::vec2(30.0, 75.0))], None);
        } else {
            frame(vec![], Some(egui::pos2(100.0, 100.0)));
        }
        for _ in 0..3 {
            frame(vec![], None);
        }
        // Two levels with items on them: the menu and its submenu.
        let open = || ctx.viewport(|v| v.prev_pass.widgets.layer_ids().filter(|l| l.order == egui::Order::Foreground && v.prev_pass.widgets.get_layer(*l).next().is_some()).count() == 2);
        use egui::Key::*;
        let mut script = vec![(ArrowDown, vec![1], false), (ArrowRight, vec![1, 0], true), (ArrowLeft, vec![1], false), (ArrowRight, vec![1, 0], true), (ArrowDown, vec![1, 1], true), (ArrowLeft, vec![1], false), (ArrowRight, vec![1, 0], true), (ArrowLeft, vec![1], false), (ArrowDown, vec![2], false)];
        if mouse {
            // The first key takes the menu over, on its first item.
            script.insert(0, (ArrowDown, vec![0], false));
        }
        for (n, (key, path, sub)) in script.into_iter().enumerate() {
            frame(tap(key), None);
            for _ in 0..3 {
                frame(vec![], None);
            }
            let k = ctx.data(|d| d.get_temp::<super::KeyMenu>(egui::Id::new(super::KEY_MENU))).expect("menu open");
            assert_eq!(k.path, path, "step {n} ({key:?}), mouse {mouse}");
            assert_eq!(open(), sub, "step {n} ({key:?}), mouse {mouse}: submenu open");
        }
    }

    #[test]
    fn right_and_left_open_and_close_a_submenu_every_time() {
        steer(false);
        steer(true);
    }

    #[test]
    fn focus_cursor_moves_without_changing_selection_and_ctrl_space_toggles() {
        let mut tab = crate::panes::Tab::new(std::path::PathBuf::from("/tmp"));
        tab.listing.entries = (1..=10)
            .map(|n| crate::model::Entry {
                name: format!("file-{n:02}.txt"),
                path: std::path::PathBuf::from(format!("/tmp/file-{n:02}.txt")),
                is_dir: false,
                is_symlink: false,
                hidden: false,
                size: 0,
                modified: None,
                meta: Default::default(),
            })
            .collect();
        let visible: Vec<usize> = (0..10).collect();

        // Select all, then unmark 9, 7 and 4 via the independent focus frame.
        for e in &tab.listing.entries {
            tab.selection.insert(e.name.clone());
        }
        tab.select_anchor = Some("file-10.txt".into());
        assert_eq!(super::keyboard_position(&tab, &visible), Some(9));

        super::focus_index(&mut tab, &visible, 8);
        assert_eq!(tab.selection.len(), 10);
        assert_eq!(tab.focus_cursor.as_deref(), Some("file-09.txt"));
        super::toggle_index(&mut tab, &visible, 8);
        assert!(!tab.selection.contains("file-09.txt"));

        super::focus_index(&mut tab, &visible, 6);
        super::toggle_index(&mut tab, &visible, 6);
        super::focus_index(&mut tab, &visible, 3);
        super::toggle_index(&mut tab, &visible, 3);

        let mut kept: Vec<&str> = tab.selection.iter().map(String::as_str).collect();
        kept.sort();
        assert_eq!(
            kept,
            ["file-01.txt", "file-02.txt", "file-03.txt", "file-05.txt", "file-06.txt", "file-08.txt", "file-10.txt"]
        );

        // Plain arrow selection collapses back to one entry and clears the focus frame.
        super::select_index(&mut tab, &visible, 0);
        assert_eq!(tab.selection.len(), 1);
        assert!(tab.selection.contains("file-01.txt"));
        assert!(tab.focus_cursor.is_none());

        // Additive range (Ctrl+Shift+arrows): select 1-3, jump focus to 7, add 7-9, shrink back to 7-8.
        super::select_range_to(&mut tab, &visible, 2);
        super::focus_index(&mut tab, &visible, 6);
        super::extend_range_to(&mut tab, &visible, 7);
        super::extend_range_to(&mut tab, &visible, 8);
        super::extend_range_to(&mut tab, &visible, 7);
        let mut kept: Vec<&str> = tab.selection.iter().map(String::as_str).collect();
        kept.sort();
        assert_eq!(kept, ["file-01.txt", "file-02.txt", "file-03.txt", "file-07.txt", "file-08.txt"]);
    }

    #[test]
    fn alternating_row_fill_stays_subtle_on_dark_and_light_themes() {
        let dark = super::Theme::from_config(&crate::config::Config::from_value(&serde_json::json!({
            "color": { "background": "#d1000000", "text": "#bd97f7", "accent": "#bd97f7" }
        })));
        let light = super::Theme::from_config(&crate::config::Config::from_value(&serde_json::json!({
            "color": { "background": "#eff0f1", "text": "#232629", "accent": "#3daee9" }
        })));
        let hover_alpha = dark.accent.gamma_multiply(0.18).a();
        let d = super::alternating_row_fill(&dark);
        let l = super::alternating_row_fill(&light);
        assert!(d.a() > 0 && d.a() < hover_alpha);
        assert!(l.a() > 0 && l.a() < hover_alpha);
    }

    #[test]
    fn patterns_match_names_as_a_shell_would_but_ignore_case() {
        use super::glob_match;
        assert!(glob_match("*.jpg", "Photo.JPG"));
        assert!(!glob_match("*.jpg", "photo.jpeg"));
        assert!(glob_match("IMG_2026*", "img_20260101.heic"));
        assert!(!glob_match("IMG_2026*", "old IMG_2026.heic"));
        assert!(glob_match("a?c", "abc") && !glob_match("a?c", "abbc"));
        assert!(glob_match("*a*b*", "xxaYYbzz"));
        // Without a wildcard, the names containing it.
        assert!(glob_match("report", "Q3 Report.pdf"));
        assert!(glob_match("*", ""));
    }

    #[test]
    fn marking_by_pattern_type_and_inverting() {
        let mut tab = crate::panes::Tab::new(std::path::PathBuf::from("/tmp"));
        let entry = |name: &str, is_dir: bool| crate::model::Entry {
            name: name.into(),
            path: std::path::PathBuf::from("/tmp").join(name),
            is_dir,
            is_symlink: false,
            hidden: false,
            size: 0,
            modified: None,
            meta: Default::default(),
        };
        tab.listing.entries = vec![entry("Pics", true), entry("Docs", true), entry("a.jpg", false), entry("b.JPG", false), entry("c.png", false), entry("notes", false)];
        // The filter hides "c.png", so nothing below may mark it.
        let visible = vec![0, 1, 2, 3, 5];
        let sorted = |tab: &crate::panes::Tab| {
            let mut v: Vec<String> = tab.selection.iter().cloned().collect();
            v.sort();
            v
        };

        assert_eq!(super::select_where(&mut tab, &visible, |e| super::glob_match("*.jpg", &e.name)), 2);
        assert_eq!(sorted(&tab), ["a.jpg", "b.JPG"]);
        assert_eq!(tab.select_anchor.as_deref(), Some("a.jpg"));

        assert_eq!(super::invert_selection(&mut tab, &visible), 3);
        assert_eq!(sorted(&tab), ["Docs", "Pics", "notes"]);

        // The same type as the one at the cursor: a folder means the folders.
        tab.focus_cursor = Some("Pics".into());
        assert_eq!(super::select_same_type(&mut tab, &visible), 2);
        assert_eq!(sorted(&tab), ["Docs", "Pics"]);
        // An extension, whatever its case.
        tab.selection = ["b.JPG".to_string()].into();
        tab.select_anchor = Some("b.JPG".into());
        assert_eq!(super::select_same_type(&mut tab, &visible), 2);
        assert_eq!(sorted(&tab), ["a.jpg", "b.JPG"]);
        // Nothing at the cursor: nothing to go by.
        tab.selection.clear();
        tab.select_anchor = None;
        assert_eq!(super::select_same_type(&mut tab, &visible), 0);
    }

    #[test]
    fn a_folder_s_photos_fill_its_face_and_stay_inside_it() {
        let icon = egui::Rect::from_min_size(egui::pos2(100.0, 50.0), egui::Vec2::splat(240.0));
        // Inside the outline of Vanta Round's folder, in its 24 units.
        let inside = egui::Rect::from_min_max(icon.min + egui::vec2(3.0, 6.0) * 10.0, icon.min + egui::vec2(21.0, 20.0) * 10.0);
        let sizes = [egui::vec2(256.0, 144.0), egui::vec2(144.0, 256.0), egui::vec2(256.0, 256.0), egui::vec2(256.0, 20.0)];
        for n in 1..=4 {
            for size in sizes {
                let photos: Vec<_> = (0..n).map(|i| super::folder_tile(icon, i, n, size, 1.0).expand(1.0)).collect();
                for (i, p) in photos.iter().enumerate() {
                    assert!(inside.contains_rect(*p), "{i} of {n}, {size}: {p}");
                    assert!(photos[..i].iter().all(|q| !q.intersects(*p)), "{i} of {n}, {size}: over another");
                }
            }
        }
        // Four wide pictures: as wide as the face allows, and as close one way as the other.
        let p: Vec<_> = (0..4).map(|i| super::folder_tile(icon, i, 4, sizes[0], 1.0)).collect();
        assert!(p[0].width() > 240.0 * 0.33, "{}", p[0]);
        assert!(((p[1].min.x - p[0].max.x) - (p[2].min.y - p[0].max.y)).abs() < 0.1, "{p:?}");
        // One alone has the face to itself.
        assert!(super::folder_tile(icon, 0, 1, sizes[0], 1.0).width() > 240.0 * 0.65);
    }
}
