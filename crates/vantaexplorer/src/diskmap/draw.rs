//! The disk map's picture: rings around the folder in the middle, each piece as wide as the
//! share of the folder it takes, its subfolders in the ring outside it.

use super::scan::Tree;
use std::f32::consts::{FRAC_PI_2, TAU};

/// How many rings are drawn around the middle.
pub const RINGS: usize = 4;
/// The narrowest a piece is drawn, in points along its inner edge; narrower ones are put
/// together into one piece at the end of their folder's.
const MIN_ARC: f32 = 4.0;
/// The space between pieces, in points.
const GAP: f32 = 1.5;

/// What a piece of the map stands for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Piece {
    Dir(u32),
    /// One of a folder's files kept by name: the folder, and which of its `big` it is.
    File(u32, usize),
    /// The rest of a folder's own files, together.
    Rest(u32),
    /// Pieces too narrow to draw, together.
    Small,
}

#[derive(Clone, Copy, Debug)]
pub struct Seg {
    pub piece: Piece,
    /// The ring, 0 the innermost.
    pub ring: usize,
    /// Where it begins and ends, clockwise from the top, in radians.
    pub a0: f32,
    pub a1: f32,
    pub size: u64,
    pub files: u64,
    /// Every other piece among its folder's, drawn a shade apart from its neighbors.
    pub odd: bool,
}

/// The pieces around folder `center`, ring by ring outward. `min_angle[ring]` is the narrowest
/// a piece in that ring is drawn; narrower ones are put together into one `Small` piece.
pub fn layout(tree: &Tree, center: u32, min_angle: &[f32; RINGS]) -> Vec<Seg> {
    let mut out = Vec::new();
    place(tree, center, 0, 0.0, TAU, min_angle, &mut out);
    out
}

fn place(tree: &Tree, d: u32, ring: usize, a0: f32, span: f32, min_angle: &[f32; RINGS], out: &mut Vec<Seg>) {
    let dir = &tree.dirs[d as usize];
    let total = dir.size.max(1) as f64;
    let mut parts: Vec<(Piece, u64, u64)> = dir.dirs.iter().map(|&c| (Piece::Dir(c), tree.dirs[c as usize].size, tree.dirs[c as usize].files)).collect();
    parts.extend(dir.big.iter().enumerate().map(|(i, (_, b))| (Piece::File(d, i), *b, 1)));
    if dir.rest > 0 {
        parts.push((Piece::Rest(d), dir.rest, dir.rest_files));
    }
    parts.sort_by_key(|p| std::cmp::Reverse(p.1));
    let mut a = a0;
    let (mut small, mut small_files) = (0u64, 0u64);
    let mut odd = false;
    for (piece, size, files) in parts {
        let s = (span as f64 * size as f64 / total) as f32;
        if s < min_angle[ring] {
            small += size;
            small_files += files;
            continue;
        }
        out.push(Seg { piece, ring, a0: a, a1: a + s, size, files, odd });
        odd = !odd;
        if let Piece::Dir(c) = piece {
            if ring + 1 < RINGS {
                place(tree, c, ring + 1, a, s, min_angle, out);
            }
        }
        a += s;
    }
    let s = (span as f64 * small as f64 / total) as f32;
    if s >= min_angle[ring] {
        out.push(Seg { piece: Piece::Small, ring, a0: a, a1: a + s, size: small, files: small_files, odd });
    }
}

/// Where the map stands: its middle, the radius of the hole in it, and how wide a ring is.
#[derive(Clone, Copy)]
pub struct Geometry {
    pub center: egui::Pos2,
    pub hole: f32,
    pub ring: f32,
}

impl Geometry {
    pub fn fit(rect: egui::Rect) -> Self {
        let outer = (rect.width().min(rect.height()) * 0.5 - 16.0).max(60.0);
        let hole = (outer * 0.2).max(36.0);
        Self { center: rect.center(), hole, ring: (outer - hole) / RINGS as f32 }
    }

    /// Ring `r`'s inner and outer radius.
    pub fn radii(&self, r: usize) -> (f32, f32) {
        let r0 = self.hole + self.ring * r as f32;
        (r0, r0 + self.ring)
    }

    /// The narrowest a piece is drawn in each ring.
    pub fn min_angles(&self) -> [f32; RINGS] {
        std::array::from_fn(|r| MIN_ARC / self.radii(r).0)
    }

    fn at(&self, a: f32, r: f32) -> egui::Pos2 {
        let (s, c) = (a - FRAC_PI_2).sin_cos();
        self.center + egui::vec2(c, s) * r
    }

    /// What is under `p`: `Some(None)` the hole in the middle, `Some(Some(i))` piece `i`.
    pub fn hit(&self, segs: &[Seg], p: egui::Pos2) -> Option<Option<usize>> {
        let v = p - self.center;
        let dist = v.length();
        if dist < self.hole {
            return Some(None);
        }
        let ring = ((dist - self.hole) / self.ring) as usize;
        if ring >= RINGS {
            return None;
        }
        let a = (v.y.atan2(v.x) + FRAC_PI_2).rem_euclid(TAU);
        segs.iter().position(|s| s.ring == ring && s.a0 <= a && a < s.a1).map(Some)
    }

    /// Paints piece `s` in `color` with soft edges all round and a little room on every side.
    pub fn paint(&self, painter: &egui::Painter, s: &Seg, color: egui::Color32) {
        let f = 1.0 / painter.ctx().pixels_per_point().max(0.1);
        let g = GAP * 0.5;
        let (r0, r1) = self.radii(s.ring);
        let radii = [r0 + g - f * 0.5, r0 + g + f * 0.5, r1 - g - f * 0.5, r1 - g + f * 0.5];
        // Rows across the piece from its start to its end: the soft edge at each end, and
        // between them enough to bend smoothly, about one every three points on the outside.
        let steps = (((s.a1 - s.a0) * r1 / 3.0).ceil() as usize).clamp(1, 720);
        let rows = steps + 3;
        let clear = egui::Color32::TRANSPARENT;
        let mut mesh = egui::Mesh::default();
        for row in 0..=rows {
            for (k, &r) in radii.iter().enumerate() {
                // The ends are a fixed distance in points from the piece's edges, so the angle
                // they are at depends on how far out they are.
                let lo = s.a0 + (g + f * 0.5) / r;
                let hi = (s.a1 - (g + f * 0.5) / r).max(lo);
                let a = match row {
                    0 => s.a0 + (g - f * 0.5) / r,
                    1 => lo,
                    _ if row == rows - 1 => hi,
                    _ if row == rows => s.a1 - (g - f * 0.5) / r,
                    _ => (s.a0 + (s.a1 - s.a0) * (row - 1) as f32 / steps as f32).clamp(lo, hi),
                };
                let solid = row != 0 && row != rows && k != 0 && k != 3;
                mesh.vertices.push(egui::epaint::Vertex { pos: self.at(a, r), uv: egui::epaint::WHITE_UV, color: if solid { color } else { clear } });
            }
        }
        for row in 0..rows as u32 {
            for k in 0..3u32 {
                let (a, b) = (row * 4 + k, (row + 1) * 4 + k);
                mesh.indices.extend_from_slice(&[a, a + 1, b + 1, a, b + 1, b]);
            }
        }
        painter.add(egui::Shape::Mesh(mesh.into()));
    }

    /// Where a label on piece `s` goes, and how wide it may be.
    pub fn label_at(&self, s: &Seg) -> (egui::Pos2, f32) {
        let (r0, r1) = self.radii(s.ring);
        let mid = (r0 + r1) * 0.5;
        (self.at((s.a0 + s.a1) * 0.5, mid), ((s.a1 - s.a0) * mid).min(self.ring) - 8.0)
    }
}

/// The colors the map's folders are drawn in: the theme's own band (`rainbow.stops` in the
/// palette, the one Vanta Bar runs through its text), when the files write one. Without one the
/// folders take every hue in turn, beginning at the accent.
#[derive(Clone, Debug, Default)]
pub struct Paint {
    /// The band, each color made to stand out from the window. Empty: every hue.
    stops: Vec<egui::Color32>,
    /// How far every other piece is moved toward white (on a dark window) or black: more when
    /// the band is one color or nearly, since then nothing else tells neighbors apart.
    alternate: f32,
}

impl Paint {
    pub fn new(stops: &[egui::Color32], background: egui::Color32, dark: bool) -> Self {
        let toward = if dark { egui::Color32::WHITE } else { egui::Color32::BLACK };
        let background = background.to_opaque();
        // A theme's band is made for text and outlines on its window, and may hold colors that
        // vanish on it as a fill (black in Negative Space, deep green in Forrest): those are
        // lifted until they stand out.
        let stops: Vec<egui::Color32> = stops
            .iter()
            .map(|c| {
                let c = c.to_opaque();
                (0..=10).map(|k| mix(c, toward, k as f32 / 10.0)).find(|m| vanta_ui::theme::contrast(*m, background) >= 2.0).unwrap_or(c)
            })
            .collect();
        let spread = stops.iter().flat_map(|a| stops.iter().map(move |b| distance(*a, *b))).fold(0.0, f32::max);
        Self { alternate: if !stops.is_empty() && spread < 60.0 { 0.18 } else { 0.06 }, stops }
    }

    /// The band at `t`, 0 at its first color and 1 at its last.
    fn at(&self, t: f32) -> egui::Color32 {
        let last = self.stops.len() - 1;
        let pos = t.clamp(0.0, 1.0) * last as f32;
        let i = (pos as usize).min(last);
        mix(self.stops[i], self.stops[(i + 1).min(last)], pos - i as f32)
    }
}

fn mix(a: egui::Color32, b: egui::Color32, t: f32) -> egui::Color32 {
    let m = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    egui::Color32::from_rgb(m(a.r(), b.r()), m(a.g(), b.g()), m(a.b(), b.b()))
}

fn distance(a: egui::Color32, b: egui::Color32) -> f32 {
    let d = |x: u8, y: u8| (x as f32 - y as f32).powi(2);
    (d(a.r(), b.r()) + d(a.g(), b.g()) + d(a.b(), b.b())).sqrt()
}

/// The color of piece `s`. Folders take theirs from where they are around the map, from the
/// theme's band or from every hue in turn, a shade lighter (darker on a light window) the
/// further out they are, and every other one a shade apart; files are gray.
pub fn color(s: &Seg, paint: &Paint, accent: egui::Color32, text: egui::Color32, dark: bool, hovered: bool) -> egui::Color32 {
    let toward = if dark { egui::Color32::WHITE } else { egui::Color32::BLACK };
    match s.piece {
        Piece::Dir(_) => {
            let t = (s.a0 + s.a1) * 0.5 / TAU;
            let (base, deeper) = if paint.stops.is_empty() {
                let h = (egui::ecolor::Hsva::from(accent).h + t).fract();
                let (sat, val) = if dark { (0.55, 0.78) } else { (0.5, 0.86) };
                let sat = sat - 0.07 * s.ring as f32;
                let val = (val + 0.04 * s.ring as f32).min(1.0);
                (egui::Color32::from(egui::ecolor::Hsva::new(h, sat, val, 1.0)), 0.0)
            } else {
                (paint.at(t), 0.08 * s.ring as f32)
            };
            let k = deeper + if s.odd { paint.alternate.max(0.06) } else { 0.0 } + if hovered { 0.25 } else { 0.0 };
            mix(base, toward, k.min(0.85))
        }
        Piece::File(..) | Piece::Rest(_) => text.gamma_multiply(if hovered { 0.45 } else { 0.3 }),
        Piece::Small => text.gamma_multiply(if hovered { 0.3 } else { 0.16 }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diskmap::scan::{Dir, Tree};

    fn dir(name: &str, parent: Option<u32>, size: u64, dirs: Vec<u32>) -> Dir {
        let mut d = Dir::new(std::ffi::OsStr::new(name).into(), parent, size);
        d.dirs = dirs;
        d
    }

    #[test]
    fn shares_and_hits() {
        // A root of 1000 bytes: a folder of 600 (with one of 300 in it), one of 399, one of 1.
        let tree = Tree { root: "/r".into(), done: true, dev: 0, links: Default::default(), dirs: vec![
            dir("root", None, 1000, vec![1, 2, 3]),
            dir("a", Some(0), 600, vec![4]),
            dir("b", Some(0), 399, vec![]),
            dir("tiny", Some(0), 1, vec![]),
            dir("deep", Some(1), 300, vec![]),
        ] };
        let segs = layout(&tree, 0, &[0.01; RINGS]);
        assert_eq!(segs.iter().filter(|s| s.ring == 0).map(|s| s.odd).collect::<Vec<_>>(), [false, true]);
        let a = segs.iter().find(|s| s.piece == Piece::Dir(1)).unwrap();
        assert!((a.a1 - a.a0 - TAU * 0.6).abs() < 1e-4);
        let deep = segs.iter().find(|s| s.piece == Piece::Dir(4)).unwrap();
        assert_eq!(deep.ring, 1);
        assert!((deep.a1 - deep.a0 - TAU * 0.3).abs() < 1e-4);
        // The 1-byte folder is too narrow and goes into the small piece.
        assert!(!segs.iter().any(|s| s.piece == Piece::Dir(3)));

        let g = Geometry { center: egui::pos2(0.0, 0.0), hole: 50.0, ring: 50.0 };
        assert_eq!(g.hit(&segs, egui::pos2(0.0, 10.0)), Some(None));
        // Straight right of the middle, a quarter of the way round: inside the 60% folder.
        let i = g.hit(&segs, egui::pos2(75.0, 0.0)).unwrap().unwrap();
        assert_eq!(segs[i].piece, Piece::Dir(1));
        // Straight left in the second ring: three quarters round, past "deep" (0 to 30%), and
        // outside the rings: nothing.
        assert_eq!(g.hit(&segs, egui::pos2(-125.0, 0.0)), None);
        assert_eq!(g.hit(&segs, egui::pos2(0.0, -400.0)), None);
    }
}

#[cfg(test)]
mod paint_tests {
    use super::*;
    use egui::Color32;

    #[test]
    fn a_band_stands_out_from_the_window() {
        let black = Color32::from_rgb(0x0a, 0x1a, 0x1a);
        // Black in the band is lifted off a dark window; a one-color band alternates strongly.
        let p = Paint::new(&[Color32::BLACK, Color32::from_rgb(0xff, 0x7a, 0x00)], black, true);
        assert!(vanta_ui::theme::contrast(p.stops[0], black) >= 2.0);
        assert_eq!(p.stops[1], Color32::from_rgb(0xff, 0x7a, 0x00));
        assert!(p.alternate < 0.1);
        let mono = Paint::new(&[Color32::WHITE], Color32::from_rgb(0xf0, 0xf0, 0xf0), false);
        assert!(vanta_ui::theme::contrast(mono.stops[0], Color32::from_rgb(0xf0, 0xf0, 0xf0)) >= 2.0);
        assert!(mono.alternate > 0.1);
        // Halfway along a two-color band is the color between them.
        let two = Paint::new(&[Color32::from_rgb(200, 0, 0), Color32::from_rgb(0, 200, 0)], black, true);
        assert_eq!(two.at(0.5), Color32::from_rgb(100, 100, 0));
    }
}
