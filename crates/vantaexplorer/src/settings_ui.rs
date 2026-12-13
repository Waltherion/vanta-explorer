//! The settings window: Explorer's own settings (`explorer.local.jsonc`) in a panel over the
//! window, opened by the gear, Ctrl+, or the palette. A change is written at once
//! (`settings_file`) and the files are read again, so it shows behind the panel as it is made;
//! there is no OK. A setting that is not at its default has a button that puts it back.
//!
//! The panel works on the settings as the file has them, by key (`settings_file::to_json`),
//! and writes a key when its value changes; typing in a field is written when it pauses.
//!
//! The keyboard has its own way through it (`Nav`), not egui's focus, which wanders to
//! whatever lies nearest: Up and Down choose a section, Right or Enter goes into it, and there
//! Up, Down and Tab go from setting to setting, Space or Enter turns one on or off, Left and
//! Right choose among options, and Escape goes back out, then closes.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use serde_json::{json, Map, Value};

use crate::glyph::Glyph;
use crate::settings::Settings;

const OPEN: &str = "settings-open";
/// Typing is written once it pauses this long.
const SETTLE: Duration = Duration::from_millis(400);

#[derive(Clone, Copy, PartialEq, Debug)]
enum Section {
    General,
    Columns,
    Icons,
    Files,
    Previews,
    Actions,
    Keys,
}

const SECTIONS: [(Section, &str); 7] = [
    (Section::General, "General"),
    (Section::Columns, "Columns"),
    (Section::Icons, "Icons"),
    (Section::Files, "Files"),
    (Section::Previews, "Previews"),
    (Section::Actions, "Actions"),
    (Section::Keys, "Keys"),
];

/// Every column the setting takes, in the order the list offers them.
const COLUMNS: &[(&str, &str)] = &[
    ("type", "Type"),
    ("extension", "Extension"),
    ("created", "Created"),
    ("accessed", "Accessed"),
    ("permissions", "Permissions"),
    ("owner", "Owner"),
    ("group", "Group"),
    ("target", "Link target"),
    ("items", "Items (in a folder)"),
    ("dimensions", "Dimensions (images and video)"),
    ("duration", "Duration (video and audio)"),
    ("color", "Color (HDR or SDR)"),
    ("pages", "Pages (PDF)"),
    ("git", "Git state"),
    ("usage", "Usage bar"),
];

struct State {
    section: Section,
    /// The settings as the panel has them now, and as last written.
    draft: Map<String, Value>,
    written: Map<String, Value>,
    defaults: Map<String, Value>,
    /// Text being typed into a field whose value is not text (a list), by field.
    buffers: HashMap<String, String>,
    last_edit: Instant,
    error: Option<String>,
    themes: Vec<String>,
    /// Waiting for a key for this command or action: to put in place of its key at this
    /// place, or after its keys (`None`).
    recording: Option<(String, Option<usize>)>,
    /// What the last key set did, or why it was not set.
    key_note: Option<String>,
    /// The commands shown in Keys, narrowed by name.
    key_filter: String,
    /// Where the keyboard is: the sections, or a setting in the section shown.
    zone: Zone,
    /// The keyboard's place among the settings, counted as they are drawn (`stop`).
    cursor: usize,
    /// How many places there were last frame, and the count so far this one.
    count: usize,
    next: usize,
    /// The keys pressed this frame.
    nav: Nav,
    /// The keyboard was used last (not the pointer): only then is its place outlined.
    keyboard: bool,
    /// The keyboard's place moved: scrolled into view as it is drawn.
    scroll: bool,
    /// Left or Right was used by the setting the keyboard is on (to choose an option); else it
    /// goes to the setting that lies that way, and Left with none there to the sections.
    side_used: bool,
    /// Where each place was drawn last frame, and this frame so far: the arrows go by them.
    rects: Vec<egui::Rect>,
    rects_now: Vec<egui::Rect>,
    /// In Keys: which of a command's keys the keyboard is on (its count: the +).
    sub: usize,
    /// An action was just added: the keyboard goes to its name.
    to_new_action: bool,
    ring: egui::Color32,
}

#[derive(Clone, Copy, PartialEq)]
enum Zone {
    Sections,
    Settings,
}

/// The keys the panel goes by, read once a frame. In a text field the arrows Left and Right,
/// Space, Delete and Backspace are the field's.
#[derive(Clone, Copy, Default)]
struct Nav {
    up: bool,
    down: bool,
    left: bool,
    right: bool,
    /// Space or Enter.
    activate: bool,
    back: bool,
    /// Tab, and whether with Shift.
    tab: Option<bool>,
    /// Ctrl+PageDown or Ctrl+PageUp: the next or previous section from anywhere.
    section: i32,
    delete: bool,
    backspace: bool,
    /// Ctrl+Up or Ctrl+Down: moves the item the keyboard is on.
    shift_item: i32,
}

impl Nav {
    fn any(&self) -> bool {
        self.up || self.down || self.left || self.right || self.activate || self.back || self.tab.is_some() || self.section != 0 || self.delete || self.backspace || self.shift_item != 0
    }
}

fn read_nav(ctx: &egui::Context) -> Nav {
    use egui::Key;
    let text = ctx.text_edit_focused();
    ctx.input_mut(|i| {
        let m = i.modifiers;
        let bare = !m.ctrl && !m.alt && !m.shift;
        let back = i.consume_key(egui::Modifiers::NONE, Key::Escape);
        let enter = bare && i.key_pressed(Key::Enter);
        Nav {
            // Enter in a field is done with it: on to the next.
            up: bare && i.key_pressed(Key::ArrowUp),
            down: (bare && i.key_pressed(Key::ArrowDown)) || (text && enter),
            left: !text && bare && i.key_pressed(Key::ArrowLeft),
            right: !text && bare && i.key_pressed(Key::ArrowRight),
            activate: !text && (enter || (bare && i.key_pressed(Key::Space))),
            back,
            tab: (!m.ctrl && !m.alt && i.key_pressed(Key::Tab)).then_some(m.shift),
            section: if m.ctrl && i.key_pressed(Key::PageDown) {
                1
            } else if m.ctrl && i.key_pressed(Key::PageUp) {
                -1
            } else {
                0
            },
            delete: !text && bare && i.key_pressed(Key::Delete),
            backspace: !text && bare && i.key_pressed(Key::Backspace),
            shift_item: if m.ctrl && !m.alt && i.key_pressed(Key::ArrowUp) {
                -1
            } else if m.ctrl && !m.alt && i.key_pressed(Key::ArrowDown) {
                1
            } else {
                0
            },
        }
    })
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Dir {
    Up,
    Down,
    Left,
    Right,
}

/// The place an arrow goes to from `from`: the nearest that lies that way. Up and Down take
/// the next line first and, on it, the one most nearly above or below; Left and Right only
/// what shares the line.
fn nearest(rects: &[egui::Rect], from: egui::Rect, dir: Dir) -> Option<usize> {
    // How far apart two ranges are, 0 when they overlap.
    let gap = |a: egui::Rangef, b: egui::Rangef| (b.min - a.max).max(a.min - b.max).max(0.0);
    let c = from.center();
    rects
        .iter()
        .enumerate()
        .filter(|(_, r)| **r != from)
        .filter_map(|(i, r)| {
            let rc = r.center();
            let score = match dir {
                Dir::Down if rc.y > from.bottom() - 2.0 && r.top() > c.y => (r.top() - from.bottom()).max(0.0) + 0.3 * gap(from.x_range(), r.x_range()),
                Dir::Up if rc.y < from.top() + 2.0 && r.bottom() < c.y => (from.top() - r.bottom()).max(0.0) + 0.3 * gap(from.x_range(), r.x_range()),
                Dir::Right if rc.x > c.x && r.y_range().contains(c.y) || rc.x > c.x && from.y_range().contains(rc.y) => (r.left() - from.right()).max(0.0) + (rc.y - c.y).abs(),
                Dir::Left if rc.x < c.x && r.y_range().contains(c.y) || rc.x < c.x && from.y_range().contains(rc.y) => (from.left() - r.right()).max(0.0) + (rc.y - c.y).abs(),
                _ => return None,
            };
            Some((i, score))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(i, _)| i)
}

/// The section `step` away from `now`, not past either end.
fn section_step(now: Section, step: i32) -> Section {
    let at = SECTIONS.iter().position(|(s, _)| *s == now).unwrap_or(0) as i32;
    SECTIONS[(at + step).clamp(0, SECTIONS.len() as i32 - 1) as usize].0
}

/// Goes by this frame's keys before anything is drawn: from section to section, into one and
/// out again, and from setting to setting. What a setting does with a key is its own (`stop`).
fn navigate(ctx: &egui::Context, st: &mut State) {
    let nav = st.nav;
    if nav.any() {
        st.keyboard = true;
    }
    // Only a field keeps egui's focus, and only as `field` gives it: egui's own Tab and arrows
    // hand it to a checkbox or a button too, and Space there would then press it twice.
    if !ctx.text_edit_focused() {
        ctx.memory_mut(|m| {
            if let Some(id) = m.focused() {
                m.surrender_focus(id);
            }
        });
    }
    if ctx.input(|i| i.pointer.any_pressed()) {
        st.keyboard = false;
    }
    if nav.section != 0 {
        st.section = section_step(st.section, nav.section);
        st.cursor = 0;
        st.scroll = true;
        return;
    }
    match st.zone {
        Zone::Sections => {
            if nav.up || nav.down {
                st.section = section_step(st.section, if nav.up { -1 } else { 1 });
                st.cursor = 0;
            } else if nav.right || nav.activate || nav.tab == Some(false) {
                st.zone = Zone::Settings;
                st.cursor = 0;
                st.scroll = true;
            } else if nav.back {
                close(ctx);
            }
        }
        Zone::Settings => {
            if nav.back || (nav.tab == Some(true) && st.cursor == 0) {
                st.zone = Zone::Sections;
            } else if nav.tab == Some(false) {
                st.cursor = (st.cursor + 1).min(st.count.saturating_sub(1));
                st.scroll = true;
                st.sub = 0;
            } else if nav.tab == Some(true) {
                st.cursor = st.cursor.saturating_sub(1);
                st.scroll = true;
                st.sub = 0;
            } else if nav.up || nav.down {
                // The one that lies that way on screen; in order where none was drawn yet.
                let dir = if nav.up { Dir::Up } else { Dir::Down };
                let to = match st.rects.get(st.cursor) {
                    Some(from) => nearest(&st.rects, *from, dir),
                    None if nav.down => Some((st.cursor + 1).min(st.count.saturating_sub(1))),
                    None => Some(st.cursor.saturating_sub(1)),
                };
                if let Some(to) = to {
                    st.cursor = to;
                    st.scroll = true;
                    st.sub = 0;
                }
            }
        }
    }
    if st.zone == Zone::Sections {
        // Nothing in the settings is to keep the keys meant for the sections.
        ctx.memory_mut(|m| {
            if let Some(id) = m.focused() {
                m.surrender_focus(id);
            }
        });
    }
}

/// The next place the keyboard can be among the settings, at `rect`; whether it is there now.
/// `clicked`: the pointer chose it, so the keyboard goes on from there.
fn stop_at(ui: &egui::Ui, st: &mut State, rect: egui::Rect, clicked: bool) -> bool {
    let n = st.next;
    st.next += 1;
    st.rects_now.push(rect);
    if clicked {
        st.cursor = n;
        st.zone = Zone::Settings;
    }
    let on = st.zone == Zone::Settings && st.cursor == n;
    if on && st.keyboard {
        ui.painter().rect_stroke(rect.expand(3.0), 4.0, egui::Stroke::new(1.5, st.ring), egui::StrokeKind::Outside);
        if st.scroll {
            ui.scroll_to_rect(rect.expand(28.0), None);
            st.scroll = false;
        }
    }
    on
}

/// `stop_at` for a widget: chosen when clicked, and pressed with Space or Enter.
fn stop(ui: &egui::Ui, st: &mut State, resp: &egui::Response) -> bool {
    stop_at(ui, st, resp.rect, resp.clicked())
}

/// A button the keyboard can reach: clicked, or Space or Enter on it.
fn pressed(ui: &egui::Ui, st: &mut State, resp: &egui::Response) -> bool {
    let on = stop(ui, st, resp);
    resp.clicked() || (on && st.nav.activate)
}

/// A one-line field the keyboard can reach: it has the typing while the keyboard is on it.
fn field(ui: &egui::Ui, st: &mut State, resp: &egui::Response) {
    let on = stop(ui, st, resp);
    if on {
        st.side_used = true;
        if st.keyboard && !resp.has_focus() {
            resp.request_focus();
        }
    } else if resp.has_focus() {
        resp.surrender_focus();
    }
}

thread_local! {
    static STATE: std::cell::RefCell<Option<State>> = const { std::cell::RefCell::new(None) };
    /// A command to wait for a key for, from the palette, as the panel opens.
    static SET_KEY: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

/// Opens the panel at Keys, waiting for a key for `label` (Ctrl+Enter in the palette).
pub fn set_key(ctx: &egui::Context, label: &str) {
    SET_KEY.with(|k| *k.borrow_mut() = Some(label.to_string()));
    open(ctx);
}

pub fn open(ctx: &egui::Context) {
    ctx.data_mut(|d| d.insert_temp(egui::Id::new(OPEN), true));
}

pub fn is_open(ctx: &egui::Context) -> bool {
    ctx.data(|d| d.get_temp::<bool>(egui::Id::new(OPEN)).unwrap_or(false))
}

fn close(ctx: &egui::Context) {
    ctx.data_mut(|d| d.insert_temp(egui::Id::new(OPEN), false));
}

/// Ctrl+, opens and closes it.
pub fn handle_key(ctx: &egui::Context) {
    // Waiting for a key: Ctrl+, is the key.
    if crate::keys::recording() {
        return;
    }
    if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::Comma)) {
        if is_open(ctx) {
            close(ctx);
        } else {
            open(ctx);
        }
    }
}

pub fn show(ctx: &egui::Context, theme: &crate::browser::Theme, settings: &Settings) {
    if !is_open(ctx) {
        STATE.with(|s| {
            // Closed with typing not yet written: written now.
            if let Some(st) = s.borrow_mut().as_mut() {
                flush(st, true);
            }
            *s.borrow_mut() = None;
        });
        crate::keys::set_recording(false);
        return;
    }
    STATE.with(|cell| {
        let mut cell = cell.borrow_mut();
        let st = cell.get_or_insert_with(|| {
            let now = crate::settings_file::to_json(settings);
            State {
                section: Section::General,
                draft: now.clone(),
                written: now,
                defaults: crate::settings_file::to_json(&Settings::default()),
                buffers: HashMap::new(),
                last_edit: Instant::now(),
                error: None,
                themes: installed_icon_themes(),
                recording: None,
                key_note: None,
                key_filter: String::new(),
                zone: Zone::Sections,
                cursor: 0,
                count: 0,
                next: 0,
                nav: Nav::default(),
                keyboard: false,
                scroll: false,
                side_used: false,
                rects: Vec::new(),
                rects_now: Vec::new(),
                sub: 0,
                to_new_action: false,
                ring: theme.accent,
            }
        });
        if let Some(label) = SET_KEY.with(|k| k.borrow_mut().take()) {
            st.section = Section::Keys;
            st.key_filter.clear();
            st.key_note = None;
            st.recording = Some((label, None));
        }
        if st.section != Section::Keys {
            st.recording = None;
        }
        // Where the keyboard was before this frame's keys: the Right that goes into a section
        // is not also the Right that moves along in it.
        let mut was = st.zone;
        if st.recording.is_some() {
            record(st);
            st.nav = Nav::default();
        } else {
            crate::keys::take_recorded();
            st.nav = read_nav(ctx);
            was = st.zone;
            navigate(ctx, st);
        }
        if !is_open(ctx) {
            return;
        }
        let resp = egui::Modal::new(egui::Id::new("settings"))
            // Light, so what a change does shows behind it.
            .backdrop_color(egui::Color32::from_black_alpha(60))
            .show(ctx, |ui| panel(ui, st, theme));
        if resp.should_close() {
            close(ctx);
        }
        // Left or Right on a setting that has no use for it: the setting that lies that way, and
        // Left with none there goes back to the sections.
        if (st.nav.left || st.nav.right) && st.zone == Zone::Settings && was == Zone::Settings && !st.side_used {
            let dir = if st.nav.left { Dir::Left } else { Dir::Right };
            match st.rects.get(st.cursor).and_then(|from| nearest(&st.rects, *from, dir)) {
                Some(to) => {
                    st.cursor = to;
                    st.scroll = true;
                    st.sub = 0;
                    ctx.request_repaint();
                }
                None if st.nav.left => st.zone = Zone::Sections,
                None => {}
            }
        }
        st.side_used = false;
        if let Some(wait) = flush(st, false) {
            ctx.request_repaint_after(wait);
        }
        if crate::settings_file::written() {
            ctx.request_repaint();
        }
        crate::keys::set_recording(st.recording.is_some());
    });
}

/// Writes what changed. Typing waits until it pauses, unless `now`; returns how long is left to
/// wait when something is still waiting.
fn flush(st: &mut State, now: bool) -> Option<Duration> {
    let changed: Vec<String> = st.draft.iter().filter(|(k, v)| st.written.get(*k) != Some(*v)).map(|(k, _)| k.clone()).collect();
    if changed.is_empty() {
        return None;
    }
    let left = SETTLE.saturating_sub(st.last_edit.elapsed());
    if !now && !left.is_zero() {
        return Some(left);
    }
    // Tests drive the panel without writing the real file.
    if cfg!(test) {
        return None;
    }
    for key in changed {
        let value = st.draft[&key].clone();
        match crate::settings_file::write(&key, &value) {
            Ok(()) => {
                st.written.insert(key, value);
                st.error = None;
            }
            Err(e) => {
                log::warn!("settings: {key}: {e:#}");
                st.error = Some(format!("Could not save {key}: {e:#}"));
                // Not tried again until it changes once more.
                st.written.insert(key, value);
            }
        }
    }
    None
}

fn panel(ui: &mut egui::Ui, st: &mut State, theme: &crate::browser::Theme) {
    let screen = ui.ctx().content_rect();
    let size = egui::vec2((screen.width() * 0.8).clamp(480.0, 820.0), (screen.height() * 0.7).clamp(260.0, 600.0));
    ui.set_width(size.x);
    let text = ui.visuals().strong_text_color();
    ui.horizontal(|ui| {
        ui.heading(egui::RichText::new("Settings").color(theme.accent_text));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.button("Close").clicked() {
                close(ui.ctx());
            }
        });
    });
    ui.add_space(6.0);
    // A fixed size: in a panel over the window nothing else bounds it, and the line between the
    // sections and the settings would take every bit of height there is.
    ui.allocate_ui_with_layout(size, egui::Layout::left_to_right(egui::Align::Min), |ui| {
        ui.set_min_size(size);
        ui.set_max_size(size);
        ui.vertical(|ui| {
            ui.set_width(130.0);
            sections(ui, st, theme);
        });
        ui.add(egui::Separator::default().vertical());
        ui.vertical(|ui| {
            egui::ScrollArea::vertical().max_height(size.y).auto_shrink([false, false]).show(ui, |ui| {
                ui.set_width(ui.available_width() - 12.0);
                st.next = 0;
                st.rects_now.clear();
                match st.section {
                    Section::General => general(ui, st),
                    Section::Columns => columns(ui, st),
                    Section::Icons => icons(ui, st),
                    Section::Files => files(ui, st),
                    Section::Previews => previews(ui, st),
                    Section::Actions => actions(ui, st),
                    Section::Keys => keys(ui, st),
                }
                st.count = st.next;
                st.rects = std::mem::take(&mut st.rects_now);
                st.cursor = st.cursor.min(st.count.saturating_sub(1));
            });
        });
    });
    ui.add_space(6.0);
    if let Some(e) = &st.error {
        ui.colored_label(ui.visuals().error_fg_color, e);
    }
    ui.label(
        egui::RichText::new(if st.keyboard {
            "Arrows: move · Tab: next · Space or Enter: turn on or off · Ctrl+PageUp/PageDown: section · Escape: back"
        } else {
            "Changes are saved at once in explorer.local.jsonc. Colors and font come from the theme."
        })
        .color(text.gamma_multiply(0.5))
        .small(),
    );
}

/// The sections, one under the other. Drawn here rather than as egui's buttons: those got a
/// border under the pointer, which made the one pointed at bigger and pushed the names about.
/// Every row is the same size whatever it is; the marking glides to the one chosen.
fn sections(ui: &mut egui::Ui, st: &mut State, theme: &crate::browser::Theme) {
    let h = ui.text_style_height(&egui::TextStyle::Body) + 10.0;
    let enabled = ui.ctx().data(|d| d.get_temp::<bool>(egui::Id::new(crate::browser::ANIMATIONS)).unwrap_or(true));
    let radius = ui.visuals().widgets.inactive.corner_radius.nw as f32;
    let mut rows = Vec::new();
    for (s, label) in SECTIONS {
        let (rect, r) = ui.allocate_exact_size(egui::vec2(ui.available_width(), h), egui::Sense::click());
        if r.clicked() {
            st.section = s;
            st.zone = Zone::Sections;
            st.cursor = 0;
        }
        rows.push((s, label, rect, r.hovered()));
    }
    let chosen = rows.iter().find(|(s, ..)| *s == st.section).map(|r| r.2);
    if let Some(to) = chosen {
        let at = crate::browser::glide_rect(ui.ctx(), egui::Id::new("settings-section-glide"), to, enabled);
        ui.painter().rect_filled(at, radius, theme.accent.gamma_multiply(0.35));
        if st.keyboard && st.zone == Zone::Sections {
            ui.painter().rect_stroke(to, radius, egui::Stroke::new(1.5, theme.accent), egui::StrokeKind::Inside);
        }
    }
    let text = ui.visuals().strong_text_color();
    for (s, label, rect, hovered) in rows {
        if hovered && s != st.section {
            ui.painter().rect_filled(rect, radius, text.gamma_multiply(0.08));
        }
        let font = egui::TextStyle::Body.resolve(ui.style());
        ui.painter().text(rect.left_center() + egui::vec2(8.0, 0.0), egui::Align2::LEFT_CENTER, label, font, text);
    }
}

/// A setting's title, what it does, and the button putting it back to its default when it is
/// not; `control` draws the rest.
fn row(ui: &mut egui::Ui, st: &mut State, key: &str, title: &str, about: &str, control: impl FnOnce(&mut egui::Ui, &mut State)) {
    ui.add_space(10.0);
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new(title).strong());
        let reset = (st.draft.get(key) != st.defaults.get(key)).then(|| ui.small_button("↺").on_hover_text("Back to the default"));
        if reset.is_some_and(|b| pressed(ui, st, &b)) {
            if let Some(d) = st.defaults.get(key).cloned() {
                st.draft.insert(key.into(), d);
                st.buffers.retain(|k, _| !k.starts_with(key));
                st.last_edit = Instant::now() - SETTLE;
            }
        }
    });
    if !about.is_empty() {
        ui.label(egui::RichText::new(about).weak());
    }
    control(ui, st);
}

fn checkbox(ui: &mut egui::Ui, st: &mut State, key: &str, title: &str, about: &str) {
    ui.add_space(10.0);
    let mut on = st.draft.get(key).and_then(Value::as_bool).unwrap_or(false);
    let default = st.defaults.get(key).and_then(Value::as_bool).unwrap_or(false);
    ui.horizontal(|ui| {
        let r = ui.checkbox(&mut on, egui::RichText::new(title).strong());
        let mut changed = r.changed();
        if stop(ui, st, &r) && st.nav.activate {
            on = !on;
            changed = true;
        }
        if changed {
            st.draft.insert(key.into(), json!(on));
            st.last_edit = Instant::now() - SETTLE;
        }
        if on != default {
            ui.label(egui::RichText::new(format!("(default: {})", if default { "on" } else { "off" })).weak().small());
        }
    });
    if !about.is_empty() {
        ui.indent(key, |ui| ui.label(egui::RichText::new(about).weak()));
    }
}

/// One of a few, as radio buttons; Left and Right choose with the keyboard, Space goes round.
fn choice(ui: &mut egui::Ui, st: &mut State, key: &str, options: &[(&str, &str)]) {
    let now = st.draft.get(key).and_then(Value::as_str).unwrap_or("").to_string();
    let mut picked = None;
    let r = ui.horizontal_wrapped(|ui| {
        for (value, label) in options {
            if ui.radio(now == *value, *label).clicked() {
                picked = Some(*value);
            }
        }
    });
    if stop_at(ui, st, r.response.rect, picked.is_some()) {
        let at = options.iter().position(|(v, _)| *v == now).unwrap_or(0);
        let n = options.len();
        // Past the first or last option, the arrow goes on to what lies that way.
        let to = if st.nav.left {
            (at > 0).then(|| at - 1)
        } else if st.nav.right {
            (at + 1 < n).then_some(at + 1)
        } else if st.nav.activate {
            Some((at + 1) % n)
        } else {
            None
        };
        if (st.nav.left || st.nav.right) && to.is_some() {
            st.side_used = true;
        }
        if let Some(to) = to {
            picked = Some(options[to].0);
        }
    }
    if let Some(value) = picked {
        st.draft.insert(key.into(), json!(value));
        st.last_edit = Instant::now() - SETTLE;
    }
}

fn text_field(ui: &mut egui::Ui, st: &mut State, key: &str, hint: &str) {
    let mut t = st.draft.get(key).and_then(Value::as_str).unwrap_or("").to_string();
    let r = ui.add(egui::TextEdit::singleline(&mut t).hint_text(hint).desired_width(320.0));
    field(ui, st, &r);
    if r.changed() {
        st.draft.insert(key.into(), json!(t));
        st.last_edit = Instant::now();
    }
}

/// A list of words typed as one line, split on spaces (`terminalArgs`).
fn words_field(ui: &mut egui::Ui, st: &mut State, key: &str, hint: &str) {
    let now = || st.draft.get(key).and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(" ")).unwrap_or_default();
    let initial = now();
    let mut buf = st.buffers.entry(key.into()).or_insert(initial).clone();
    let r = ui.add(egui::TextEdit::singleline(&mut buf).hint_text(hint).desired_width(320.0));
    field(ui, st, &r);
    if r.changed() {
        let words: Vec<String> = buf.split_whitespace().map(String::from).collect();
        st.draft.insert(key.into(), json!(words));
        st.last_edit = Instant::now();
    }
    st.buffers.insert(key.into(), buf);
}

fn general(ui: &mut egui::Ui, st: &mut State) {
    row(ui, st, "dateFormat", "Date format", "The Modified column and the other dates, strftime-style. Always a date, never \"3 days ago\".", |ui, st| {
        text_field(ui, st, "dateFormat", "%Y-%m-%d %H:%M");
        let f = st.draft.get("dateFormat").and_then(Value::as_str).unwrap_or("").to_string();
        ui.horizontal_wrapped(|ui| {
            ui.label(egui::RichText::new(format!("Now: {}", crate::model::format_mtime(Some(std::time::SystemTime::now()), &f))).weak());
            ui.add_space(12.0);
            for preset in ["%Y-%m-%d %H:%M", "%d-%m-%Y %H:%M", "%m/%d/%Y %I:%M %p"] {
                let b = ui.small_button(preset);
                if pressed(ui, st, &b) {
                    st.draft.insert("dateFormat".into(), json!(preset));
                    st.last_edit = Instant::now() - SETTLE;
                }
            }
        });
    });
    checkbox(ui, st, "foldersFirst", "Folders first", "Folders before files, whichever column the list is sorted by.");
    row(ui, st, "viewPer", "View remembered", "List, tree or grid and its size, kept for each folder or for each pane.", |ui, st| {
        choice(ui, st, "viewPer", &[("folder", "For each folder"), ("pane", "For each pane")]);
    });
    checkbox(ui, st, "animations", "Animations", "Lists slide in and out as you go into and out of folders, the tree unfolds, the marking glides.");
}

fn columns(ui: &mut egui::Ui, st: &mut State) {
    row(ui, st, "columns", "Columns", "Shown after Name, Size and Modified. The ones read in the background fill in as you look.", |ui, st| {
        let mut list: Vec<String> = st.draft.get("columns").and_then(Value::as_array).map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect()).unwrap_or_default();
        let mut changed = false;
        egui::Grid::new("settings-columns").num_columns(2).spacing([24.0, 4.0]).show(ui, |ui| {
            for (i, (id, label)) in COLUMNS.iter().enumerate() {
                let mut on = list.iter().any(|c| c == id);
                let r = ui.checkbox(&mut on, *label);
                let mut changed_here = r.changed();
                if stop(ui, st, &r) && st.nav.activate {
                    on = !on;
                    changed_here = true;
                }
                if changed_here {
                    if on {
                        list.push(id.to_string());
                    } else {
                        list.retain(|c| c != id);
                    }
                    changed = true;
                }
                if i % 2 == 1 {
                    ui.end_row();
                }
            }
        });
        if changed {
            st.draft.insert("columns".into(), json!(list));
            st.last_edit = Instant::now() - SETTLE;
        }
    });
    checkbox(ui, st, "folderSizes", "Folder sizes", "Everything in each folder added up in the background, so sorting by size puts the biggest first.");
    row(ui, st, "columnWidths", "Column widths", "", |ui, st| {
        choice(ui, st, "columnWidths", &[("auto", "Fit each folder"), ("manual", "As dragged, the same everywhere")]);
    });
    checkbox(ui, st, "nameFills", "Name takes the room left", "Off: Name is as narrow as its names, the other columns right after it.");
    checkbox(ui, st, "freezeName", "Name stays put", "When the columns are wider than the pane and the list scrolls sideways, Name stays at the left and the other columns pass under it.");
    checkbox(ui, st, "alternatingRows", "Striped rows", "Every second row tinted, so a wide row is easy to follow.");
}

fn icons(ui: &mut egui::Ui, st: &mut State) {
    row(ui, st, "iconThemes", "Icon themes", "Looked in, the first first. None: Vanta Round, Explorer's own outline icons, or Vanta Sharp on a theme with square corners (cornerRadius 0), then the desktop's icons. vanta-sharp is the same icons with sharp corners. \"desktop\" follows the desktop's theme. vanta-breeze is Breeze's full folders in the accent, a theme such as breeze-dark its own.", |ui, st| {
        let mut list: Vec<String> = st.draft.get("iconThemes").and_then(Value::as_array).map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect()).unwrap_or_default();
        let mut changed = false;
        let mut action: Option<(usize, i32)> = None;
        let n = list.len();
        for (i, name) in list.iter().enumerate() {
            let r = ui.horizontal(|ui| {
                ui.label(name);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    // Every row has all three, grayed where they cannot act, so they line up.
                    if mark(ui, Glyph::Cross, true, "Remove (Delete)") {
                        action = Some((i, 0));
                    }
                    if mark(ui, Glyph::ChevronDown, i + 1 < n, "Move down (Ctrl+Down)") {
                        action = Some((i, 1));
                    }
                    if mark(ui, Glyph::Up, i > 0, "Move up (Ctrl+Up)") {
                        action = Some((i, -1));
                    }
                });
            });
            if stop_at(ui, st, r.response.rect, false) {
                if st.nav.delete || st.nav.backspace {
                    action = Some((i, 0));
                } else if st.nav.shift_item < 0 && i > 0 || st.nav.shift_item > 0 && i + 1 < n {
                    action = Some((i, st.nav.shift_item));
                    // The keyboard goes with the theme it moves.
                    st.cursor = (st.cursor as i32 + st.nav.shift_item) as usize;
                    st.scroll = true;
                }
            }
        }
        if let Some((i, step)) = action {
            match step {
                0 => {
                    list.remove(i);
                }
                s => list.swap(i, (i as i32 + s) as usize),
            }
            changed = true;
        }
        if list.is_empty() {
            ui.label(egui::RichText::new("Vanta Round (Vanta Sharp when the theme's corners are square), then the desktop's").weak());
        }
        // The ones not in the list, each a button, so the keyboard reaches them as it does the rest.
        ui.add_space(4.0);
        ui.label(egui::RichText::new("Add").weak());
        let offered: Vec<String> = std::iter::once("desktop".to_string()).chain(st.themes.iter().cloned()).filter(|t| !list.contains(t)).collect();
        ui.horizontal_wrapped(|ui| {
            for name in offered {
                let b = ui.button(format!("+ {name}"));
                if pressed(ui, st, &b) {
                    list.push(name);
                    changed = true;
                }
            }
        });
        if changed {
            st.draft.insert("iconThemes".into(), json!(list));
            st.last_edit = Instant::now() - SETTLE;
        }
    });
}

fn files(ui: &mut egui::Ui, st: &mut State) {
    checkbox(ui, st, "keepDates", "A copy keeps the original's date", "As cp -a, Dolphin and Nautilus do. Off: a copy is dated when it was made.");
    let found = vanta_config::terminal::program().unwrap_or_else(|| "none found".into());
    row(ui, st, "terminal", "Terminal", "For Open Terminal Here (F4). Empty: found by itself.", |ui, st| {
        text_field(ui, st, "terminal", &found);
    });
    row(ui, st, "terminalArgs", "Terminal arguments", "{dir} is the folder, e.g. --directory {dir} for kitty. Empty: the found terminal's own.", |ui, st| {
        words_field(ui, st, "terminalArgs", "--directory {dir}");
    });
}

fn previews(ui: &mut egui::Ui, st: &mut State) {
    row(ui, st, "darkPages", "Dark pages", "Document previews on a dark theme, with light text and their hues kept.", |ui, st| {
        choice(ui, st, "darkPages", &[("off", "Off"), ("documents", "Word and Writer"), ("all", "PDFs too")]);
    });
    row(ui, st, "numberLocale", "Numbers in sheets", "The locale spreadsheet previews write numbers in, e.g. da_DK (1.234,56). Empty: the system's.", |ui, st| {
        text_field(ui, st, "numberLocale", "system");
    });
}

fn actions(ui: &mut egui::Ui, st: &mut State) {
    ui.label(egui::RichText::new("Actions").strong());
    ui.label(egui::RichText::new("Your own commands, under Actions in the right-click menu. In the command, {file} is the item, {name}, {stem} and {ext} its name, without extension and the extension, {dir} its folder; {files} runs it once with every marked item. It is run by sh, in the item's folder, in the background.").weak());
    ui.label(egui::RichText::new("On: extensions (jpg, png), file, folder, or here for a folder's own menu. Empty: anything.").weak());
    let mut list: Vec<Value> = st.draft.get("actions").and_then(Value::as_array).cloned().unwrap_or_default();
    let mut changed = false;
    let mut typed = false;
    let mut action: Option<(usize, i32)> = None;
    let n = list.len();
    for (i, a) in list.iter_mut().enumerate() {
        ui.add_space(8.0);
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            egui::Grid::new(("settings-action", i)).num_columns(2).spacing([10.0, 4.0]).show(ui, |ui| {
                ui.label("Name");
                ui.horizontal(|ui| {
                    let mut name = a.get("name").and_then(Value::as_str).unwrap_or("").to_string();
                    let r = ui.add(egui::TextEdit::singleline(&mut name).desired_width(260.0));
                    if std::mem::take(&mut st.to_new_action) && i + 1 == n {
                        st.zone = Zone::Settings;
                        st.cursor = st.next;
                        st.scroll = true;
                        st.keyboard = true;
                    }
                    let first = st.next;
                    field(ui, st, &r);
                    if r.changed() {
                        a["name"] = json!(name);
                        typed = true;
                    }
                    // Ctrl+Up and Ctrl+Down on any of its fields move it.
                    let step = st.nav.shift_item;
                    if st.zone == Zone::Settings && (first..first + 4).contains(&st.cursor) && (step < 0 && i > 0 || step > 0 && i + 1 < n) {
                        action = Some((i, step));
                    }
                    let r = mark_response(ui, Glyph::Cross, true, "Remove");
                    if pressed(ui, st, &r) {
                        action = Some((i, 0));
                    }
                    if mark(ui, Glyph::ChevronDown, i + 1 < n, "Move down (Ctrl+Down)") {
                        action = Some((i, 1));
                    }
                    if mark(ui, Glyph::Up, i > 0, "Move up (Ctrl+Up)") {
                        action = Some((i, -1));
                    }
                });
                ui.end_row();
                ui.label("Command");
                let key = format!("actions#command#{i}");
                let initial = match a.get("command") {
                    Some(Value::String(s)) => s.clone(),
                    Some(Value::Array(argv)) => shell_line(argv),
                    _ => String::new(),
                };
                let mut buf = st.buffers.entry(key.clone()).or_insert(initial).clone();
                let r = ui.add(egui::TextEdit::singleline(&mut buf).desired_width(f32::INFINITY).font(egui::TextStyle::Monospace));
                field(ui, st, &r);
                if r.changed() {
                    a["command"] = json!(buf.clone());
                    typed = true;
                }
                st.buffers.insert(key, buf);
                ui.end_row();
                ui.label("On");
                let key = format!("actions#on#{i}");
                let initial = a.get("on").and_then(Value::as_array).map(|o| o.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", ")).unwrap_or_default();
                let mut buf = st.buffers.entry(key.clone()).or_insert(initial).clone();
                let r = ui.add(egui::TextEdit::singleline(&mut buf).hint_text("anything").desired_width(260.0));
                field(ui, st, &r);
                if r.changed() {
                    let on: Vec<String> = buf.split([',', ' ']).map(str::trim).filter(|w| !w.is_empty()).map(String::from).collect();
                    if on.is_empty() {
                        if let Some(o) = a.as_object_mut() {
                            o.remove("on");
                        }
                    } else {
                        a["on"] = json!(on);
                    }
                    typed = true;
                }
                st.buffers.insert(key, buf);
                ui.end_row();
            });
        });
    }
    if let Some((i, step)) = action {
        match step {
            0 => {
                list.remove(i);
            }
            s => {
                let j = i as i32 + s;
                if (0..list.len() as i32).contains(&j) {
                    list.swap(i, j as usize);
                }
            }
        }
        // The fields are the rows' by place: made again from the list.
        st.buffers.retain(|k, _| !k.starts_with("actions#"));
        changed = true;
        // The keyboard goes with the action it moves: three fields and a mark further.
        if let Some(step) = action.map(|a| a.1).filter(|s| *s != 0) {
            st.cursor = (st.cursor as i32 + step * 4).max(0) as usize;
            st.scroll = true;
        }
    }
    ui.add_space(8.0);
    let b = ui.button("Add an action");
    if pressed(ui, st, &b) {
        list.push(json!({ "name": "New action", "command": "" }));
        changed = true;
        st.to_new_action = true;
    }
    if changed || typed {
        st.draft.insert("actions".into(), Value::Array(list));
        st.last_edit = if typed { Instant::now() } else { Instant::now() - SETTLE };
    }
}

/// `mark`, giving its response, for one the keyboard can reach.
fn mark_response(ui: &mut egui::Ui, glyph: Glyph, enabled: bool, tip: &str) -> egui::Response {
    let text = ui.visuals().strong_text_color();
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(18.0, 18.0), egui::Sense::click());
    if enabled && resp.hovered() {
        ui.painter().rect_filled(rect, 2.0, crate::glyph::hover_wash(ui));
    }
    crate::glyph::paint(ui.painter(), rect, glyph, if resp.hovered() { text } else { text.gamma_multiply(0.7) });
    resp.on_hover_text(tip)
}

/// A small drawn mark as a button: the font may not have ✕ or the arrows.
fn mark(ui: &mut egui::Ui, glyph: Glyph, enabled: bool, tip: &str) -> bool {
    let text = ui.visuals().strong_text_color();
    crate::glyph::button(ui, glyph, enabled, tip, text.gamma_multiply(0.7), text)
}

/// The keys set now (`keys`), by command or action.
fn own_keys(st: &State) -> std::collections::BTreeMap<String, Vec<String>> {
    let mut out = std::collections::BTreeMap::new();
    if let Some(map) = st.draft.get("keys").and_then(Value::as_object) {
        for (name, v) in map {
            let list = match v {
                Value::String(k) if k.trim().is_empty() => Vec::new(),
                Value::String(k) => vec![k.clone()],
                Value::Array(a) => a.iter().filter_map(Value::as_str).map(String::from).collect(),
                _ => continue,
            };
            out.insert(name.clone(), list);
        }
    }
    out
}

/// `keys` as the file has it: one key as text, none as "", more as a list.
fn put_keys(st: &mut State, set: &std::collections::BTreeMap<String, Vec<String>>) {
    let map: Map<String, Value> = set
        .iter()
        .map(|(name, keys)| {
            let v = match keys.as_slice() {
                [] => json!(""),
                [one] => json!(one),
                many => json!(many),
            };
            (name.clone(), v)
        })
        .collect();
    st.draft.insert("keys".into(), Value::Object(map));
    st.last_edit = Instant::now() - SETTLE;
}

/// A command's own keys, as the palette lists them; an action has none.
fn own_default(label: &str) -> Vec<String> {
    crate::palette::COMMANDS
        .iter()
        .find(|c| c.label == label)
        .map(|c| c.keys.split(", ").filter(|k| !k.is_empty()).map(String::from).collect())
        .unwrap_or_default()
}

/// Gives `label` these keys: written only where they are not its own.
fn give_keys(set: &mut std::collections::BTreeMap<String, Vec<String>>, label: &str, keys: Vec<String>) {
    if keys == own_default(label) {
        set.remove(label);
    } else {
        set.insert(label.to_string(), keys);
    }
}

/// While waiting for a key: the first one pressed is set (`keys::translate` takes it before
/// anything else sees it), Escape stops waiting.
fn record(st: &mut State) {
    use crate::keys::Chord;
    let Some(chord) = crate::keys::take_recorded() else { return };
    let Some((label, at)) = st.recording.take() else { return };
    if chord.key == egui::Key::Escape && !chord.ctrl && !chord.alt && !chord.shift {
        st.key_note = None;
        return;
    }
    let mine: Vec<Chord> = own_default(&label).iter().filter_map(|k| Chord::parse(k)).collect();
    if !chord.allowed() && !mine.contains(&chord) {
        st.key_note = Some(format!("{} is typing or moving about: a key goes with Ctrl or Alt, or is F1 to F12, Delete or Insert.", chord.text()));
        st.recording = Some((label, at));
        return;
    }
    let mut set = own_keys(st);
    let mut note = None;
    if let Some(other) = crate::keys::taken_by(chord, &set, &label) {
        let left: Vec<String> = crate::keys::keys_of(&other, &own_default(&other).join(", "), &set).into_iter().filter(|k| Chord::parse(k) != Some(chord)).collect();
        note = Some(if left.is_empty() { format!("{} was {other}'s; it has no key now.", chord.text()) } else { format!("{} was {other}'s; it keeps {}.", chord.text(), left.join(", ")) });
        give_keys(&mut set, &other, left);
    }
    let mut keys = crate::keys::keys_of(&label, &own_default(&label).join(", "), &set);
    let text = chord.text();
    match at {
        Some(i) if i < keys.len() => keys[i] = text,
        _ if !keys.contains(&text) => keys.push(text),
        _ => {}
    }
    keys.dedup();
    give_keys(&mut set, &label, keys);
    put_keys(st, &set);
    st.key_note = note;
}

fn keys(ui: &mut egui::Ui, st: &mut State) {
    ui.label(egui::RichText::new("Keys").strong());
    ui.label(egui::RichText::new("The palette's commands and your actions, with their keys. Click a key to change it, + to add one, ✕ to take it away; ↺ gives a command its own keys back. A key goes with Ctrl or Alt, or is F1 to F12, Delete or Insert. With the keyboard: Left and Right choose a key or +, Enter sets it, Delete takes it away, Backspace gives the command its own keys back.").weak());
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        let mut filter = std::mem::take(&mut st.key_filter);
        let r = ui.add(egui::TextEdit::singleline(&mut filter).hint_text("Find a command").desired_width(260.0));
        st.key_filter = filter;
        field(ui, st, &r);
        let set = own_keys(st);
        let all_back = (!set.is_empty()).then(|| ui.button("All back to their own"));
        if all_back.is_some_and(|b| pressed(ui, st, &b)) {
            put_keys(st, &Default::default());
            st.recording = None;
            st.key_note = None;
        }
    });
    if let Some(note) = &st.key_note {
        ui.colored_label(ui.visuals().warn_fg_color, note);
    }
    ui.add_space(6.0);
    let set = own_keys(st);
    let actions: Vec<String> = st.draft.get("actions").and_then(Value::as_array).map(|a| a.iter().filter_map(|a| a.get("name")?.as_str().map(String::from)).collect()).unwrap_or_default();
    let labels: Vec<(String, bool)> = crate::palette::COMMANDS
        .iter()
        .filter(|c| !crate::keys::fixed(c.label))
        .map(|c| (c.label.to_string(), false))
        .chain(actions.into_iter().filter(|a| !a.trim().is_empty()).map(|a| (a, true)))
        .collect();
    let needle = st.key_filter.trim().to_lowercase();
    let mut change: Option<(String, Vec<String>)> = None;
    let mut start: Option<(String, Option<usize>)> = None;
    let weak = ui.visuals().weak_text_color();
    egui::Grid::new("settings-keys").num_columns(2).spacing([16.0, 4.0]).striped(true).show(ui, |ui| {
        for (label, is_action) in &labels {
            if !needle.is_empty() && !label.to_lowercase().contains(&needle) {
                continue;
            }
            let own = own_default(label);
            let keys = crate::keys::keys_of(label, &own.join(", "), &set);
            let mut name = egui::RichText::new(label.as_str());
            if *is_action {
                name = name.italics();
            }
            // The keyboard is on this command: which of its keys, or the + (`sub`).
            let on = st.zone == Zone::Settings && st.cursor == st.next && st.recording.is_none();
            let at = st.sub.min(keys.len());
            let ring = st.keyboard && on;
            let ring_color = st.ring;
            let mut parts: Vec<egui::Rect> = Vec::new();
            let mut clicked = false;
            let name_r = ui.label(name);
            let row = ui.horizontal(|ui| {
                for (i, k) in keys.iter().enumerate() {
                    let waiting = st.recording.as_ref().is_some_and(|(l, at)| l == label && *at == Some(i));
                    let shown = if waiting { "Press a key...".to_string() } else { k.clone() };
                    let b = ui.add(egui::Button::new(egui::RichText::new(shown).monospace()).selected(waiting)).on_hover_text("Click, then press the new key");
                    parts.push(b.rect);
                    if b.clicked() {
                        start = Some((label.clone(), Some(i)));
                        clicked = true;
                    }
                    if mark(ui, Glyph::Cross, true, "Take this key away") {
                        let mut rest = keys.clone();
                        rest.remove(i);
                        change = Some((label.clone(), rest));
                        clicked = true;
                    }
                }
                let adding = st.recording.as_ref().is_some_and(|(l, at)| l == label && at.is_none());
                if adding {
                    let b = ui.add(egui::Button::new(egui::RichText::new("Press a key...").monospace()).selected(true));
                    parts.push(b.rect);
                } else {
                    let b = ui.small_button("+").on_hover_text("Add a key");
                    parts.push(b.rect);
                    if b.clicked() {
                        start = Some((label.clone(), None));
                        clicked = true;
                    }
                }
                if set.contains_key(label) && !*is_action && ui.small_button("↺").on_hover_text(if own.is_empty() { "No key, as it was".to_string() } else { format!("Back to {}", own.join(", ")) }).clicked() {
                    change = Some((label.clone(), own.clone()));
                    clicked = true;
                }
                if keys.is_empty() && !adding {
                    ui.label(egui::RichText::new("none").color(weak));
                }
            });
            ui.end_row();
            let _ = stop_at(ui, st, name_r.rect.union(row.response.rect), clicked);
            if ring {
                if let Some(r) = parts.get(at) {
                    ui.painter().rect_stroke(r.expand(2.0), 3.0, egui::Stroke::new(1.5, ring_color), egui::StrokeKind::Outside);
                }
            }
            if on {
                let nav = st.nav;
                if nav.left && at > 0 {
                    st.sub = at - 1;
                    st.side_used = true;
                } else if nav.right && at < keys.len() {
                    st.sub = at + 1;
                    st.side_used = true;
                } else if nav.activate {
                    start = Some((label.clone(), (at < keys.len()).then_some(at)));
                } else if nav.delete && at < keys.len() {
                    let mut rest = keys.clone();
                    rest.remove(at);
                    change = Some((label.clone(), rest));
                } else if nav.backspace && set.contains_key(label) && !*is_action {
                    change = Some((label.clone(), own.clone()));
                }
            }
        }
    });
    if st.recording.is_some() {
        ui.add_space(6.0);
        ui.label(egui::RichText::new("Press the key, or Escape to leave it as it is.").weak());
    }
    if let Some((label, keys)) = change {
        let mut set = set.clone();
        give_keys(&mut set, &label, keys);
        put_keys(st, &set);
        st.recording = None;
        st.key_note = None;
    }
    if let Some(r) = start {
        // Clicked again: stops waiting.
        st.recording = if st.recording.as_ref() == Some(&r) { None } else { Some(r) };
        st.key_note = None;
    }
}

/// A command written as a list, as one line for sh: the placeholders bare (filled in quoted),
/// the rest quoted where the shell would read it otherwise.
fn shell_line(argv: &[Value]) -> String {
    argv.iter()
        .filter_map(Value::as_str)
        .map(|arg| {
            let mut out = String::new();
            let mut rest = arg;
            while !rest.is_empty() {
                let next = ["{files}", "{file}", "{name}", "{stem}", "{ext}", "{dir}"].iter().filter_map(|p| rest.find(p).map(|i| (i, *p))).min();
                let (lit, ph) = match next {
                    Some((i, p)) => (&rest[..i], Some(p)),
                    None => (rest, None),
                };
                if !lit.is_empty() {
                    let plain = lit.chars().all(|c| c.is_ascii_alphanumeric() || "-_./=:,+@%".contains(c));
                    if plain {
                        out.push_str(lit);
                    } else {
                        out.push_str(&format!("'{}'", lit.replace('\'', r"'\''")));
                    }
                }
                match ph {
                    Some(p) => {
                        out.push_str(p);
                        rest = &rest[lit.len() + p.len()..];
                    }
                    None => rest = "",
                }
            }
            if out.is_empty() { "''".to_string() } else { out }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// The icon themes installed for the user and the system, not the cursor themes.
fn installed_icon_themes() -> Vec<String> {
    let mut dirs = vec![vanta_config::paths::data_home().join("icons")];
    if let Some(home) = std::env::var_os("HOME") {
        dirs.push(std::path::PathBuf::from(home).join(".icons"));
    }
    dirs.push("/usr/share/icons".into());
    let mut out: Vec<String> = Vec::new();
    for d in dirs {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let index = e.path().join("index.theme");
            let Ok(text) = std::fs::read_to_string(&index) else { continue };
            // A cursor theme has an index too, but no folders of icons.
            if !text.lines().any(|l| l.trim_start().starts_with("Directories=")) {
                continue;
            }
            let name = e.file_name().to_string_lossy().into_owned();
            if name != "default" && !out.contains(&name) {
                out.push(name);
            }
        }
    }
    out.sort_by_key(|n| n.to_lowercase());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_listed_command_reads_the_same_as_a_line() {
        let argv = json!(["magick", "{file}", "-resize", "1920x1920>", "{dir}/{stem}-1920.{ext}"]);
        assert_eq!(shell_line(argv.as_array().unwrap()), "magick {file} -resize '1920x1920>' {dir}/{stem}-1920.{ext}");
        let argv = json!(["kitty", "--directory", "{dir}", "nvim", "."]);
        assert_eq!(shell_line(argv.as_array().unwrap()), "kitty --directory {dir} nvim .");
        let argv = json!(["echo", "it's {name} here", ""]);
        assert_eq!(shell_line(argv.as_array().unwrap()), r"echo 'it'\''s '{name}' here' ''");
    }
}

#[cfg(test)]
mod keyboard_tests {
    /// The arrows go by where things are: in two columns Right goes across, Down goes down the
    /// same column, and from the last of the right one down to the next line on the left.
    #[test]
    fn the_arrows_go_where_things_lie() {
        use super::{nearest, Dir};
        let r = |x: f32, y: f32, w: f32| egui::Rect::from_min_size(egui::pos2(x, y), egui::vec2(w, 20.0));
        // Type | Extension, Created | Accessed, Usage bar, then a setting under them.
        let rects = [r(0.0, 0.0, 60.0), r(260.0, 0.0, 90.0), r(0.0, 28.0, 80.0), r(260.0, 28.0, 90.0), r(0.0, 56.0, 100.0), r(0.0, 100.0, 150.0)];
        assert_eq!(nearest(&rects, rects[0], Dir::Right), Some(1));
        assert_eq!(nearest(&rects, rects[1], Dir::Left), Some(0));
        assert_eq!(nearest(&rects, rects[0], Dir::Down), Some(2));
        assert_eq!(nearest(&rects, rects[1], Dir::Down), Some(3));
        assert_eq!(nearest(&rects, rects[3], Dir::Down), Some(4));
        assert_eq!(nearest(&rects, rects[3], Dir::Up), Some(1));
        assert_eq!(nearest(&rects, rects[4], Dir::Right), None);
        assert_eq!(nearest(&rects, rects[0], Dir::Left), None);
        assert_eq!(nearest(&rects, rects[0], Dir::Up), None);
        assert_eq!(nearest(&rects, rects[5], Dir::Down), None);
    }

    fn press(key: egui::Key, modifiers: egui::Modifiers) -> egui::Event {
        egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers }
    }

    /// With the keyboard alone: Down to Columns, Right into it, Space turns the first column on
    /// (once, not twice), Escape goes back to the sections and Escape again closes the panel.
    #[test]
    fn the_settings_are_reached_with_the_keyboard() {
        let ctx = egui::Context::default();
        let theme = crate::browser::Theme::from_config(&crate::config::Config::default());
        let settings = crate::settings::Settings::default();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 900.0));
        let frame = |events: Vec<egui::Event>| {
            let input = egui::RawInput { screen_rect: Some(screen), events, ..Default::default() };
            ctx.run_ui(input, |ui| super::show(ui.ctx(), &theme, &settings)).drop_without_applying_deltas();
        };
        let columns = || super::STATE.with(|s| s.borrow().as_ref().map(|st| st.draft.get("columns").cloned()).flatten());
        let none = egui::Modifiers::NONE;
        super::open(&ctx);
        frame(vec![]);
        let before = columns();
        frame(vec![press(egui::Key::ArrowDown, none)]);
        assert!(super::STATE.with(|s| s.borrow().as_ref().unwrap().section == super::Section::Columns));
        frame(vec![press(egui::Key::ArrowRight, none)]);
        frame(vec![]);
        frame(vec![press(egui::Key::Space, none)]);
        for _ in 0..4 {
            frame(vec![]);
        }
        let after = columns();
        let has_type = |v: &Option<serde_json::Value>| v.as_ref().and_then(|v| v.as_array()).is_some_and(|a| a.iter().any(|c| c == "type"));
        assert_ne!(has_type(&before), has_type(&after), "Space turned Type over once: {before:?} -> {after:?}");
        frame(vec![press(egui::Key::Escape, none)]);
        assert!(super::is_open(&ctx));
        assert!(super::STATE.with(|s| s.borrow().as_ref().unwrap().zone == super::Zone::Sections));
        frame(vec![press(egui::Key::Escape, none)]);
        frame(vec![]);
        assert!(!super::is_open(&ctx));
    }
}

#[cfg(test)]
mod layout_tests {
    /// The panel fits the window: drawn in a window of 1567 × 888 (a laptop's), every part of it
    /// is on screen. It once grew without end, its heading and settings pushed off the top.
    #[test]
    fn the_panel_fits_the_window() {
        let ctx = egui::Context::default();
        let theme = crate::browser::Theme::from_config(&crate::config::Config::default());
        let settings = crate::settings::Settings::default();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1567.0, 888.0));
        super::open(&ctx);
        // Many frames: it grew a little with each.
        for _ in 0..40 {
            let input = egui::RawInput { screen_rect: Some(screen), ..Default::default() };
            ctx.run_ui(input, |ui| super::show(ui.ctx(), &theme, &settings)).drop_without_applying_deltas();
        }
        let rect = ctx.memory(|m| m.area_rect(egui::Id::new("settings"))).expect("the panel is shown");
        assert!(screen.contains_rect(rect), "{rect:?} is not inside the window");
        assert!(rect.height() < 760.0, "{rect:?}");
    }
}



