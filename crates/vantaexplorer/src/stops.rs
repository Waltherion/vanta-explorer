//! The keyboard in a dialog of buttons, boxes and fields: Tab and Shift+Tab go through them in
//! order, the arrows to the one that lies that way, and Space or Enter presses the one with the
//! ring. egui's own focus would go through the window behind the dialog first, so its moves are
//! taken back here; what it does with the widget that has the focus is left to it.

use egui::{Id, Key, Modifiers, Rect};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Dir {
    Up,
    Down,
    Left,
    Right,
}

/// The place an arrow goes to from `from`: the nearest that lies that way. Up and Down take
/// the next line first and, on it, the one most nearly above or below; Left and Right only
/// what shares the line.
pub fn nearest(rects: &[Rect], from: Rect, dir: Dir) -> Option<usize> {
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

/// The places the keyboard can be in one dialog.
#[derive(Default)]
pub struct Stops {
    /// As drawn in the last frame, and so far in this one.
    was: Vec<(Id, Rect)>,
    now: Vec<(Id, Rect)>,
    /// Where the focus was last, and the how manieth that is: from where the keys go on once a
    /// field is done with, or a button pressed has made way for another.
    last: Option<(Id, usize)>,
    /// The one that had the focus when it was drawn.
    held: Option<Id>,
    /// A key moved the focus in this frame: what it went to is scrolled to.
    moved: bool,
}

impl Stops {
    /// Goes by this frame's keys, before anything of the dialog is drawn. `field`: the focus is
    /// in a field with several lines, which keeps the arrows.
    pub fn keys(&mut self, ctx: &egui::Context, field: bool) {
        self.was = std::mem::take(&mut self.now);
        self.moved = false;
        let typing = ctx.text_edit_focused();
        let place = |was: &[(Id, Rect)], id: Id| was.iter().position(|(w, _)| *w == id);
        let focused = ctx.memory_mut(|m| {
            m.move_focus(egui::FocusDirection::None);
            // Not the one that had it: Tab gave it to whatever came first, most often something
            // behind the dialog.
            m.focused().filter(|f| self.held != Some(*f)).into_iter().for_each(|f| m.surrender_focus(f));
            m.focused()
        });
        self.held = None;
        self.last = focused.and_then(|f| Some((f, place(&self.was, f)?))).or(self.last);
        let (tab, dir) = ctx.input_mut(|i| {
            let back = i.consume_key(Modifiers::SHIFT, Key::Tab);
            let tab = i.consume_key(Modifiers::NONE, Key::Tab).then_some(1).or(back.then_some(-1));
            let mut arrow = |key, dir, on: bool| (on && i.consume_key(Modifiers::NONE, key)).then_some(dir);
            let up = arrow(Key::ArrowUp, Dir::Up, !field);
            let down = arrow(Key::ArrowDown, Dir::Down, !field);
            // Left and Right are the field's own.
            let left = arrow(Key::ArrowLeft, Dir::Left, !typing);
            (tab, up.or(down).or(left).or(arrow(Key::ArrowRight, Dir::Right, !typing)))
        });
        let at = self.last.and_then(|(id, _)| place(&self.was, id));
        let len = self.was.len() as isize;
        let to = match (tab, dir, at) {
            _ if len == 0 || (tab.is_none() && dir.is_none()) => None,
            // It is gone: to what is in its place now.
            (_, _, None) if self.last.is_some() => self.last.map(|(_, n)| n.min(len as usize - 1)),
            (Some(by), _, Some(at)) => Some((at as isize + by).rem_euclid(len) as usize),
            (Some(-1), _, None) | (None, Some(Dir::Up), None) => Some(len as usize - 1),
            (Some(_), _, None) | (None, Some(_), None) => Some(0),
            (None, Some(dir), Some(at)) => {
                let rects: Vec<Rect> = self.was.iter().map(|(_, r)| *r).collect();
                // Nothing further that way: it stays, and shows where it is.
                nearest(&rects, rects[at], dir).or(Some(at))
            }
            (None, None, _) => None,
        };
        if let Some(to) = to {
            ctx.memory_mut(|m| m.request_focus(self.was[to].0));
            self.last = Some((self.was[to].0, to));
            self.moved = true;
        }
    }

    /// The focus is on one of them, so Enter and Space are that one's.
    pub fn any(&self, ctx: &egui::Context) -> bool {
        ctx.memory(|m| m.focused()).is_some_and(|f| self.was.iter().chain(&self.now).any(|(id, _)| *id == f))
    }

    /// One place more: ringed while the keyboard is there. Gives the response back.
    pub fn add(&mut self, r: egui::Response, ui: &egui::Ui, ring: egui::Color32) -> egui::Response {
        self.now.push((r.id, r.rect));
        if r.has_focus() {
            self.held = Some(r.id);
            ui.painter().rect_stroke(r.rect.expand(2.0), 4.0, egui::Stroke::new(1.5, ring), egui::StrokeKind::Outside);
            if self.moved {
                ui.scroll_to_rect(r.rect.expand(28.0), None);
            }
        }
        r
    }
}

#[cfg(test)]
mod tests {
    use super::{nearest, Dir};

    /// The arrows go by where things are: in two columns Right goes across, Down goes down the
    /// same column, and from the last of the right one down to the next line on the left.
    #[test]
    fn the_arrows_go_where_things_lie() {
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
}
