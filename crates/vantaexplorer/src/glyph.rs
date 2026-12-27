//! Painter-drawn UI glyphs.
//!
//! Theme fonts are arbitrary, decorative ones included, and many of them reliably carry arrow, chevron or split code points. Any glyph we picked
//! rendered as a tofu square in at least one theme. Drawing the shapes ourselves is the only
//! option that survives every theme.

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Glyph {
    ChevronDown,
    ChevronRight,
    ChevronLeft,
    Up,
    Cross,
    Plus,
    Reload,
    SplitH,
    SplitV,
    /// Triangle over a bar: the standard eject mark.
    Eject,
    /// A pencil, for editing the path as text.
    Edit,
    /// A window with a column at its left: the sidebar, filled while it is shown.
    Sidebar(bool),
    /// A padlock: an encrypted drive that is locked.
    Lock,
    /// A cogwheel: the settings.
    Gear,
    /// The views, in the order of Ctrl+1 to Ctrl+4: lines, four squares, lines stepping in, and
    /// a ring around a dot.
    ListView,
    GridView,
    TreeView,
    MapView,
    /// A label with a hole for its string: a tag.
    Tag,
    /// A magnifying glass: a saved search.
    Search,
}

pub fn paint(p: &egui::Painter, rect: egui::Rect, glyph: Glyph, col: egui::Color32) {
    let c = rect.center();
    let r = rect.width() * 0.26;
    let stroke = egui::Stroke::new(1.6, col);
    let tri = |pts: Vec<egui::Pos2>| egui::Shape::convex_polygon(pts, col, egui::Stroke::NONE);

    match glyph {
        Glyph::ChevronDown => {
            p.add(tri(vec![
                egui::pos2(c.x - r, c.y - r * 0.6),
                egui::pos2(c.x + r, c.y - r * 0.6),
                egui::pos2(c.x, c.y + r * 0.9),
            ]));
        }
        Glyph::Up => {
            p.add(tri(vec![
                egui::pos2(c.x - r, c.y + r * 0.6),
                egui::pos2(c.x + r, c.y + r * 0.6),
                egui::pos2(c.x, c.y - r * 0.9),
            ]));
        }
        Glyph::Eject => {
            p.add(tri(vec![
                egui::pos2(c.x - r, c.y + r * 0.3),
                egui::pos2(c.x + r, c.y + r * 0.3),
                egui::pos2(c.x, c.y - r * 1.0),
            ]));
            p.line_segment(
                [egui::pos2(c.x - r, c.y + r * 0.85), egui::pos2(c.x + r, c.y + r * 0.85)],
                stroke,
            );
        }
        Glyph::ChevronRight => {
            p.add(tri(vec![
                egui::pos2(c.x - r * 0.6, c.y - r),
                egui::pos2(c.x - r * 0.6, c.y + r),
                egui::pos2(c.x + r * 0.9, c.y),
            ]));
        }
        Glyph::ChevronLeft => {
            p.add(tri(vec![
                egui::pos2(c.x + r * 0.6, c.y - r),
                egui::pos2(c.x + r * 0.6, c.y + r),
                egui::pos2(c.x - r * 0.9, c.y),
            ]));
        }
        Glyph::Cross => {
            p.line_segment(
                [egui::pos2(c.x - r, c.y - r), egui::pos2(c.x + r, c.y + r)],
                stroke,
            );
            p.line_segment(
                [egui::pos2(c.x + r, c.y - r), egui::pos2(c.x - r, c.y + r)],
                stroke,
            );
        }
        Glyph::Plus => {
            p.line_segment([egui::pos2(c.x - r, c.y), egui::pos2(c.x + r, c.y)], stroke);
            p.line_segment([egui::pos2(c.x, c.y - r), egui::pos2(c.x, c.y + r)], stroke);
        }
        Glyph::Sidebar(shown) => {
            let frame = egui::Rect::from_center_size(c, egui::vec2(r * 3.4, r * 2.8));
            let thin = egui::Stroke::new(1.3, col);
            let column = egui::Rect::from_min_max(frame.min, egui::pos2(frame.min.x + frame.width() * 0.36, frame.max.y));
            if shown {
                p.rect_filled(column, egui::CornerRadius { nw: 2, sw: 2, ne: 0, se: 0 }, col);
            } else {
                p.line_segment([column.right_top(), column.right_bottom()], thin);
            }
            p.rect_stroke(frame, 2.0, thin, egui::StrokeKind::Middle);
        }
        Glyph::Lock => {
            // A filled body, and the shackle over it as an arch of line segments.
            let body = egui::Rect::from_center_size(egui::pos2(c.x, c.y + r * 0.45), egui::vec2(r * 2.3, r * 1.6));
            p.rect_filled(body, 1.5, col);
            let (w, top) = (r * 0.7, body.min.y);
            let steps = 10;
            let pts: Vec<egui::Pos2> = (0..=steps)
                .map(|i| {
                    let a = std::f32::consts::PI * (i as f32 / steps as f32);
                    egui::pos2(c.x - w * a.cos(), top - r * 0.35 - w * a.sin())
                })
                .collect();
            let mut shackle = vec![egui::pos2(c.x - w, top)];
            shackle.extend(pts);
            shackle.push(egui::pos2(c.x + w, top));
            p.add(egui::Shape::line(shackle, egui::Stroke::new(1.4, col)));
        }
        Glyph::Gear => {
            // Eight teeth round a ring, the hole left open.
            let (outer, inner) = (r * 1.25, r * 0.85);
            for i in 0..8 {
                let a = std::f32::consts::TAU * i as f32 / 8.0;
                let d = egui::vec2(a.cos(), a.sin());
                p.add(egui::Shape::line_segment([c + d * inner, c + d * outer], egui::Stroke::new(r * 0.55, col)));
            }
            p.circle_stroke(c, r * 0.72, egui::Stroke::new(r * 0.42, col));
        }
        Glyph::Edit => {
            // A pencil lying corner to corner: a thick body with a pointed tip at the lower left.
            let d = r * 0.9;
            let (top, low) = (egui::pos2(c.x + d, c.y - d), egui::pos2(c.x - d * 0.45, c.y + d * 0.45));
            p.add(egui::Shape::line_segment([top, low], egui::Stroke::new(r * 0.62, col)));
            // Across the body (perpendicular to it), half its thickness each way.
            let n = egui::vec2(0.707, 0.707) * r * 0.31;
            p.add(tri(vec![low + n, egui::pos2(c.x - d, c.y + d), low - n]));
        }
        Glyph::Reload => {
            // Three-quarter arc plus an arrowhead, approximated with line segments.
            let steps = 14;
            let mut pts = Vec::with_capacity(steps + 1);
            for i in 0..=steps {
                let t = i as f32 / steps as f32;
                let a = std::f32::consts::PI * 0.35 + t * std::f32::consts::PI * 1.55;
                pts.push(egui::pos2(c.x + r * a.cos(), c.y + r * a.sin()));
            }
            p.add(egui::Shape::line(pts.clone(), stroke));
            if let Some(end) = pts.last() {
                let head = r * 0.5;
                p.add(tri(vec![
                    egui::pos2(end.x - head * 0.5, end.y - head * 0.2),
                    egui::pos2(end.x + head * 0.6, end.y - head * 0.1),
                    egui::pos2(end.x, end.y + head * 0.8),
                ]));
            }
        }
        Glyph::ListView | Glyph::TreeView => {
            let (w, thin) = (r * 1.9, egui::Stroke::new(1.5, col));
            for i in 0..3 {
                let y = c.y + (i as f32 - 1.0) * r * 0.8;
                let step = if glyph == Glyph::TreeView { i as f32 * r * 0.5 } else { 0.0 };
                p.line_segment([egui::pos2(c.x - w * 0.5 + step, y), egui::pos2(c.x + w * 0.5, y)], thin);
            }
        }
        Glyph::GridView => {
            let (side, off) = (r * 0.78, r * 0.55);
            for (dx, dy) in [(-off, -off), (off, -off), (-off, off), (off, off)] {
                p.rect_filled(egui::Rect::from_center_size(egui::pos2(c.x + dx, c.y + dy), egui::vec2(side, side)), 1.0, col);
            }
        }
        Glyph::MapView => {
            p.circle_stroke(c, r * 0.95, egui::Stroke::new(1.5, col));
            p.circle_filled(c, r * 0.38, col);
        }
        Glyph::Tag => {
            // Pointed at the left, where the hole is.
            let (w, h) = (r * 1.25, r * 0.85);
            let pts = [(-w, 0.0), (-w * 0.35, -h), (w, -h), (w, h), (-w * 0.35, h)].map(|(x, y)| egui::pos2(c.x + x, c.y + y));
            p.add(egui::Shape::closed_line(pts.to_vec(), egui::Stroke::new(1.3, col)));
            p.circle_filled(egui::pos2(c.x - w * 0.35, c.y), r * 0.2, col);
        }
        Glyph::Search => {
            let o = egui::pos2(c.x - r * 0.25, c.y - r * 0.25);
            let thin = egui::Stroke::new(1.3, col);
            p.circle_stroke(o, r * 0.85, thin);
            p.line_segment([o + egui::vec2(0.6, 0.6) * r, o + egui::vec2(1.4, 1.4) * r], egui::Stroke::new(1.8, col));
        }
        Glyph::SplitH => {
            // Two panes side by side.
            let h = r * 1.6;
            let w = r * 0.75;
            let gap = 1.5;
            for dx in [-(w + gap * 0.5), gap * 0.5] {
                p.rect_stroke(
                    egui::Rect::from_min_size(
                        egui::pos2(c.x + dx, c.y - h * 0.5),
                        egui::vec2(w, h),
                    ),
                    1.0,
                    stroke,
                    egui::StrokeKind::Middle,
                );
            }
        }
        Glyph::SplitV => {
            // Two panes stacked.
            let w = r * 1.9;
            let h = r * 0.65;
            let gap = 1.5;
            for dy in [-(h + gap * 0.5), gap * 0.5] {
                p.rect_stroke(
                    egui::Rect::from_min_size(
                        egui::pos2(c.x - w * 0.5, c.y + dy),
                        egui::vec2(w, h),
                    ),
                    1.0,
                    stroke,
                    egui::StrokeKind::Middle,
                );
            }
        }
    }
}

/// The tree's disclosure triangle before a folder's name: `ChevronRight`'s triangle, pointing
/// right for a closed folder, turned `open` of a quarter turn clockwise (0 to 1), so it points
/// down for an open one and turns smoothly while the folder opens or closes.
pub fn disclosure(p: &egui::Painter, rect: egui::Rect, open: f32, col: egui::Color32) {
    let c = rect.center();
    let r = rect.width() * 0.26;
    let (sin, cos) = (open.clamp(0.0, 1.0) * std::f32::consts::FRAC_PI_2).sin_cos();
    let turned = |x: f32, y: f32| egui::pos2(c.x + x * cos - y * sin, c.y + x * sin + y * cos);
    p.add(egui::Shape::convex_polygon(
        vec![turned(-r * 0.6, -r), turned(-r * 0.6, r), turned(r * 0.9, 0.0)],
        col,
        egui::Stroke::NONE,
    ));
}

/// The faint wash behind a small button under the pointer: white on a dark palette, as it has
/// always been, and the text color on a light one, where white would not show. Read from egui's
/// look, which follows the palette (`vanta_ui::theme::visuals`).
pub fn hover_wash(ui: &egui::Ui) -> egui::Color32 {
    if ui.visuals().dark_mode {
        egui::Color32::from_white_alpha(20)
    } else {
        ui.visuals().text_color().gamma_multiply(0.1)
    }
}

/// `button` for one of a few, marked while it is the one: the accent over a faint wash of it.
pub fn choice(ui: &mut egui::Ui, glyph: Glyph, on: bool, tip: &str, normal: egui::Color32, accent: egui::Color32) -> bool {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(20.0, 18.0), egui::Sense::click());
    if on {
        ui.painter().rect_filled(rect, 2.0, accent.gamma_multiply(0.22));
    } else if resp.hovered() {
        ui.painter().rect_filled(rect, 2.0, hover_wash(ui));
    }
    paint(ui.painter(), rect, glyph, if on || resp.hovered() { accent } else { normal });
    resp.on_hover_text(tip).clicked()
}

/// A compact icon-only button. `tint` supplies the theme's normal/hover colors.
pub fn button(
    ui: &mut egui::Ui,
    glyph: Glyph,
    enabled: bool,
    tip: &str,
    normal: egui::Color32,
    hover: egui::Color32,
) -> bool {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(18.0, 18.0), egui::Sense::click());
    let col = if !enabled {
        normal.gamma_multiply(0.35)
    } else if resp.hovered() {
        hover
    } else {
        normal
    };
    if enabled && resp.hovered() {
        ui.painter().rect_filled(rect, 2.0, hover_wash(ui));
    }
    paint(ui.painter(), rect, glyph, col);
    if !tip.is_empty() {
        let _ = resp.clone().on_hover_text(tip);
    }
    enabled && resp.clicked()
}
